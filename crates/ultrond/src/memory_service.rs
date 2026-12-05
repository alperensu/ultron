//! Ortak daemon hafıza uygulama servisi (Aşama 5a, Task 6).
//!
//! `memory_contracts.rs` arayüzlerinin tek uygulaması. Üç ayrı giriş vardır ve yetki her girişte
//! `ultron_core::memory::authorize` ile yeniden denetlenir:
//!
//! - [`MemoryApplication`]: masaüstü approver (tam yetki; `require_approver` çağıranındır).
//! - [`MemoryTelegramPort`]: doğrulanmış Telegram uygulama capability'si (metin yakalama,
//!   yalnız `remote_allowed` arama, yalnız yeni-not önerisi çözümü; düzenleme/silme yok).
//! - [`MemoryToolPort`]: motor token-bound okuyucu (yalnız arama/getirme; kitle ve proje canlı tur
//!   belirtecinden daemon tarafından çözülür, istekte yoktur).
//!
//! # Yazma hattı
//! Tüm kasa yazımları tek `Mutex` altında, `spawn_blocking` içinde yürür (kilit hiçbir `await`
//! boyunca tutulmaz; model/ağ beklemesi yoktur). Sıra: yeniden oynatma denetimi → ön koşul
//! denetimleri → `memory_begin_operation` → kasa commit'i (`create_note`/`update_note` revision +
//! içerik-hash CAS) → işlem `file_committed` → DB indeks upsert'i → (öneri kararı) → işlem
//! `completed`. Disk ile DB arasındaki çökme aralarını [`MemoryService::recover_on_startup`]
//! (`memory_pending_operations` + kasa taraması) kapatır.
//!
//! # Kilit süresi
//! `refresh`/`rebuild` yazma kilidi altında bekleyen işlemleri kurtarır ve kasayı tarar; en kötü
//! durumda kilit süresi iki tarama bütçesi (her biri ~30 sn) kadardır ve bu sürede diğer yazmalar
//! bekler. Okumalar kilitsizdir.
//!
//! # Güvenlik değişmezleri
//! - Maskeleme her zaman kırpmadan ÖNCE yapılır (başlık, alıntı, makbuz).
//! - İndeks kaydı kurarken (normal yazma, kurtarma, yenileme, yeniden kurulum) aynı sır denetimi
//!   çalışır: sır içeren dosya hiçbir kitleye indekslenmez (`Quarantined`).
//! - Kurtarma güçlü kanıt ister (makbuz/anlık görüntü eşleşmesi); eksik taramada yıkıcı karar yok.
//! - `request_id` ad alanı: `tg-` ve `ext-` önekleri dahili kullanıma ayrılmıştır.
//! - Test amaçlı hata enjeksiyonu yoktur; çökme senaryoları kasa `FaultHook`'u ve doğrudan
//!   `Db` işlem kayıtlarıyla testlerde kurulur.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, MutexGuard};

use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use ultron_core::Db;
use ultron_core::db::memory::{
    DeactivateOutcome, MemoryItemRecord, OperationAdvance, OperationBegin, ReceiptRecord,
    SuggestionDecision, SuggestionDecisionRequest, UpsertOutcome,
};
use ultron_core::db::memory_read::MemoryItemMeta;
use ultron_core::memory::reconcile::{CleanNote, Delta, KnownEntry, ScanLimits};
use ultron_core::memory::suggestions::turn_receipt_from_db;
use ultron_core::memory::vault::{
    NewNote, NoteRead, ReceiptSource, ReceiptSpec, Vault, VaultError,
};
use ultron_core::memory::{
    Audience, ChatRef, ClaimStatus, ContractError, DEFAULT_PAGE_LIMIT, DecisionSource, FrontMatter,
    IndexState, MAX_PAGE_LIMIT, MAX_SUGGESTION_PAGE_LIMIT, MemoryBudget, MemoryCaller,
    MemoryChangePage, MemoryCaptureRequest, MemoryContext, MemoryContextItem, MemoryId, MemoryItemDetail,
    MemoryItemView, MemoryOp, MemoryOperation, MemoryOperationKind, MemoryOperationState,
    MemoryPage, MemoryPatch, MemoryProblem, MemoryProblemCode, MemoryProblemKind, MemoryProblemList, MemoryRefreshReport, MemoryIndexStatus, MemorySearchHit,
    MemorySuggestion, MemoryType, MemoryUpdateRequest, OperationSource, Receipt, Revision,
    Sensitivity, Sha256Hash, ShadowReport, SourceRef, SuggestionStatus, SuggestionTarget,
    authorize, check_visibility_pair, request_fingerprint, validate_cursor,
    validate_page_limit, validate_project_name, validate_query, validate_request_id, render_note,
};
use ultron_core::trash::Trash;
use ultron_core::turn_grant;

use crate::memory_contracts::{
    BoxFuture, ChatRefVerifier, MemoryApplication, MemoryError, MemoryTelegramPort, MemoryToolPort,
    PendingSuggestionRef, TelegramCaller, TelegramCaptureRequest,
};

/// Motor aracı bağlam bütçesi (Aşama 5a varsayılanı: en çok 2.000 token üst tahmini).
pub const ENGINE_MAX_TOKENS: u32 = 2000;
pub const ENGINE_MAX_CHARS: u32 = 8000;
const ENGINE_DEFAULT_LIMIT: u32 = 5;
const ENGINE_MAX_LIMIT: u32 = 20;
const LIST_MAX_PAGES: usize = 100;

/// Servis kurulum girdileri (Task 8 bunu doldurur).
pub struct MemoryServiceConfig {
    pub db: Arc<Db>,
    pub vault: Vault,
    pub trash: Trash,
    /// İzinli Telegram kullanıcısı. `None`: Telegram girişi tümden kapalı.
    pub telegram_user_id: Option<i64>,
}

/// Başlangıç uzlaştırma sonucu (içerik taşımaz).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RecoveryReport {
    pub completed: u32,
    pub failed: u32,
    /// İndeks yazılamadı; işlem bir sonraki başlangıçta yeniden denenir.
    pub deferred: u32,
    pub temps_swept: u32,
}

#[derive(Clone)]
pub struct MemoryService {
    inner: Arc<Inner>,
}

struct Inner {
    db: Arc<Db>,
    vault: Vault,
    trash: Trash,
    telegram_user_id: Option<i64>,
    /// Canlı izinli kullanıcı listesi (varsa statik `telegram_user_id` yerine geçer).
    live_allow: std::sync::OnceLock<std::sync::Arc<std::sync::RwLock<ultron_core::config::TelegramConfig>>>,
    write_lock: Mutex<()>,
    /// Son tamamlanan taramanın çakışma/karantina listesi (bellek içi; ham içerik yok).
    problems: std::sync::Mutex<MemoryProblemList>,
}

impl MemoryService {
    pub fn new(config: MemoryServiceConfig) -> MemoryService {
        MemoryService {
            inner: Arc::new(Inner {
                db: config.db,
                vault: config.vault,
                trash: config.trash,
                telegram_user_id: config.telegram_user_id,
                live_allow: std::sync::OnceLock::new(),
                write_lock: Mutex::new(()),
                problems: std::sync::Mutex::new(MemoryProblemList::default()),
            }),
        }
    }

    /// Telegram izinli kullanıcı listesini canlı ayara bağlar: kaldırılan kullanıcı hemen reddedilir.
    #[must_use]
    pub fn with_live_telegram(
        self,
        settings: std::sync::Arc<std::sync::RwLock<ultron_core::config::TelegramConfig>>,
    ) -> Self {
        let _ = self.inner.live_allow.set(settings);
        self
    }

    /// Açılışta bir kez çağrılır: yarım işlemleri ve yarım temp dosyalarını uzlaştırır. Hatalı
    /// işlem yalnız o işlemi etkiler; DB'nin kendisi okunamıyorsa gerçek hata döner.
    pub async fn recover_on_startup(&self) -> Result<RecoveryReport, MemoryError> {
        self.blocking(|s| {
            let _guard = s.lock()?;
            s.recover_all().map(|r| r.0)
        })
        .await
    }

    /// İndeksi kasadan sıfırdan kurar (yalnız kabul edilmiş dosyalar; öneri/iş/işlem tabloları
    /// değişmez). Tarama tam değilse DB'ye dokunulmaz ve hata döner.
    pub async fn rebuild_index(&self) -> Result<MemoryRefreshReport, MemoryError> {
        self.blocking(|s| {
            let _guard = s.lock()?;
            s.rebuild()
        })
        .await
    }

    async fn blocking<T, F>(&self, f: F) -> Result<T, MemoryError>
    where
        T: Send + 'static,
        F: FnOnce(&Inner) -> Result<T, MemoryError> + Send + 'static,
    {
        let inner = Arc::clone(&self.inner);
        tokio::task::spawn_blocking(move || f(&inner)).await.map_err(|_| MemoryError::Unavailable)?
    }
}

// -------------------------------------------------------------------------------------------
// Hata eşleme
// -------------------------------------------------------------------------------------------

fn map_anyhow(e: &anyhow::Error) -> MemoryError {
    match e.downcast_ref::<ContractError>() {
        Some(ContractError::RequestConflict) => MemoryError::Conflict,
        Some(_) => MemoryError::InvalidRequest,
        None => MemoryError::Unavailable,
    }
}

fn map_contract(_: ContractError) -> MemoryError {
    MemoryError::InvalidRequest
}

fn map_vault(e: &VaultError) -> MemoryError {
    match e {
        VaultError::Conflict { .. } | VaultError::AlreadyExists => MemoryError::Conflict,
        VaultError::NotFound => MemoryError::NotFound,
        VaultError::Contract(ContractError::RequestConflict) => MemoryError::Conflict,
        VaultError::Contract(
            ContractError::MalformedFrontMatter
            | ContractError::YamlAlias
            | ContractError::YamlTag
            | ContractError::YamlUnsupported
            | ContractError::UnknownSchemaVersion,
        )
        | VaultError::Tampered
        | VaultError::Reparse
        | VaultError::PathEscape
        | VaultError::HardLink
        | VaultError::NotAFile
        | VaultError::NotUtf8 => MemoryError::Quarantined,
        VaultError::Contract(_) | VaultError::TooLarge => MemoryError::InvalidRequest,
        VaultError::Unauthorized => MemoryError::Unauthorized(ultron_core::memory::AuthzDenied::NotAllowed),
        VaultError::InvalidRoot(_) | VaultError::Io(_) | VaultError::Injected(_) => MemoryError::Unavailable,
    }
}

fn mask(s: &str) -> String {
    ultron_core::text_guard::mask_for_storage(s).0
}

// -------------------------------------------------------------------------------------------
// Parmak izleri (maskeli kanonik yük; testlerle sabitlenir)
// -------------------------------------------------------------------------------------------

fn masked_patch(patch: &MemoryPatch) -> MemoryPatch {
    MemoryPatch {
        title: patch.title.as_deref().map(mask),
        summary: patch.summary.as_deref().map(mask),
        body: patch.body.as_deref().map(mask),
        tags: patch.tags.as_ref().map(|t| t.iter().map(|x| mask(x)).collect()),
        project: patch.project.as_ref().map(|p| p.as_deref().map(mask)),
        visibility: patch.visibility,
        remote_allowed: patch.remote_allowed,
        sensitivity: patch.sensitivity,
    }
}

/// `MemoryUpdate` parmak izi: tür + kaynak + {hedef kimlik, expected_revision, maskeli yama}.
pub fn update_fingerprint(req: &MemoryUpdateRequest) -> Result<Sha256Hash, ContractError> {
    request_fingerprint(
        MemoryOperationKind::Update,
        OperationSource::Desktop,
        &json!({
            "target_id": req.id,
            "expected_revision": req.expected_revision,
            "patch": masked_patch(&req.patch),
        }),
    )
}

/// `MemoryDelete` parmak izi.
pub fn delete_fingerprint(id: &MemoryId, expected_revision: Revision) -> Result<Sha256Hash, ContractError> {
    request_fingerprint(
        MemoryOperationKind::Delete,
        OperationSource::Desktop,
        &json!({"target_id": id, "expected_revision": expected_revision}),
    )
}

/// Masaüstü `MemoryCapture` parmak izi.
pub fn capture_fingerprint(req: &MemoryCaptureRequest) -> Result<Sha256Hash, ContractError> {
    request_fingerprint(
        MemoryOperationKind::Capture,
        OperationSource::Desktop,
        &json!({
            "target_id": Value::Null,
            "expected_revision": Value::Null,
            "text": mask(&req.text),
            "title": req.title.as_deref().map(mask),
            "project": req.project.as_deref().map(mask),
            "tags": req.tags.iter().map(|t| mask(t)).collect::<Vec<_>>(),
            "chat_ref": req.chat_ref,
        }),
    )
}

/// Telegram `/not` parmak izi (etkin işlem kimliği `tg-<update_id>`).
pub fn telegram_capture_fingerprint(req: &TelegramCaptureRequest) -> Result<Sha256Hash, ContractError> {
    request_fingerprint(
        MemoryOperationKind::Capture,
        OperationSource::Telegram,
        &json!({
            "target_id": Value::Null,
            "expected_revision": Value::Null,
            "text": mask(&req.text),
            "update_id": req.update.update_id,
            "request_id": req.request_id,
        }),
    )
}

fn resolve_fingerprint(
    source: OperationSource,
    id: &MemoryId,
    accept: bool,
    candidate_hash: &Sha256Hash,
    target: Option<(&MemoryId, Revision)>,
) -> Result<Sha256Hash, ContractError> {
    request_fingerprint(
        MemoryOperationKind::AcceptSuggestion,
        source,
        &json!({
            "suggestion_id": id,
            "accept": accept,
            "candidate_hash": candidate_hash.prefixed(),
            "target_id": target.map(|t| t.0.as_str().to_string()),
            "expected_revision": target.map(|t| t.1),
        }),
    )
}

// -------------------------------------------------------------------------------------------
// Okumalar (hepsi `Db` üzerinden; ikinci bağlantı yok)
// -------------------------------------------------------------------------------------------

type ItemRow = MemoryItemMeta;

enum Replay {
    Fresh,
    Done(Option<MemoryId>),
}

/// `tg-` (Telegram yakalama) ve `ext-` (dış değişiklik anlık görüntüsü) önekleri dahili ad alanıdır.
fn reserved_request_id(id: &str) -> bool {
    // NTFS büyük/küçük harf duyarsızdır: `TG-100` da `tg-100` anlık görüntü adıyla çakışırdı.
    let lower = id.to_ascii_lowercase();
    lower.starts_with("tg-") || lower.starts_with("ext-")
}

/// Doğrular ve kanonik (küçük harf) biçimi döndürür: işlem anahtarı ve anlık görüntü dosya adı
/// aynı kimliğin harf varyantlarında çakışmaz (`AbC` ve `abc` aynı istektir).
fn check_request_id(id: &str) -> Result<String, MemoryError> {
    validate_request_id(id).map_err(map_contract)?;
    if reserved_request_id(id) {
        return Err(MemoryError::InvalidRequest);
    }
    Ok(id.to_ascii_lowercase())
}

impl Inner {
    fn lock(&self) -> Result<MutexGuard<'_, ()>, MemoryError> {
        // Zehirlenmiş kilit: kilit altında panik oldu, durum bilinmiyor; yazma yapılmaz.
        self.write_lock.lock().map_err(|_| MemoryError::Unavailable)
    }

    fn item_row(&self, id: &MemoryId) -> Result<Option<ItemRow>, MemoryError> {
        self.db.memory_item_meta(Audience::Desktop, id).map_err(|e| map_anyhow(&e))
    }

    fn item_row_by_path(&self, path: &str) -> Result<Option<ItemRow>, MemoryError> {
        self.db.memory_item_meta_by_path(Audience::Desktop, path).map_err(|e| map_anyhow(&e))
    }

    /// Yalnız etkin (indekslenmiş, çöpte olmayan) satırlar bilinen envanterdir; çöpten geri
    /// yüklenen dosya böylece yeni dosya olarak görünür ve yeniden indekslenir.
    fn known_inventory(&self) -> Result<Vec<KnownEntry>, MemoryError> {
        let rows = self.db.memory_known_inventory(Audience::Desktop).map_err(|e| map_anyhow(&e))?;
        Ok(rows
            .into_iter()
            .map(|r| KnownEntry { locator: r.relative_path, content_hash: r.content_hash, id: Some(r.id) })
            .collect())
    }

    fn op_lookup(&self, request_id: &str) -> Result<Option<ultron_core::db::memory_read::MemoryOperationLookup>, MemoryError> {
        self.db.memory_operation_lookup(Audience::Desktop, request_id).map_err(|e| map_anyhow(&e))
    }

    fn chat_range_exists(&self, chat_id: &str, from: i64, to: i64) -> Result<bool, MemoryError> {
        let has = |seq: i64| -> Result<bool, MemoryError> {
            let rows = self
                .db
                .events_for_chat_page(chat_id, Some(seq - 1), 1)
                .map_err(|e| map_anyhow(&e))?;
            Ok(rows.first().is_some_and(|e| e.seq == seq))
        };
        Ok(has(from)? && has(to)?)
    }

}

// -------------------------------------------------------------------------------------------
// İşlem kaydı yardımcıları
// -------------------------------------------------------------------------------------------

impl Inner {
    fn begin_op(
        &self,
        request_id: &str,
        hash: Sha256Hash,
        source: OperationSource,
        kind: MemoryOperationKind,
        target_id: Option<MemoryId>,
        expected_revision: Option<Revision>,
    ) -> Result<(), MemoryError> {
        let op = MemoryOperation {
            request_id: request_id.to_string(),
            request_hash: hash,
            source,
            kind,
            target_id,
            expected_revision,
            state: MemoryOperationState::Pending,
            result_revision: None,
            content_hash: None,
            receipt_hash: None,
        };
        match self.db.memory_begin_operation(&op) {
            Ok(OperationBegin::Started) => Ok(()),
            // Kilit altında ve önceki `op_lookup` sonrası beklenmeyen: güvenli tarafta çakışma.
            Ok(OperationBegin::Replay(_)) => Err(MemoryError::Conflict),
            Err(e) => Err(map_anyhow(&e)),
        }
    }

    fn advance(
        &self,
        request_id: &str,
        to: MemoryOperationState,
        revision: Option<Revision>,
        content_hash: Option<&Sha256Hash>,
        receipt_hash: Option<&Sha256Hash>,
        error_code: Option<&str>,
    ) -> Result<(), MemoryError> {
        self.db
            .memory_advance_operation_outcome(&OperationAdvance {
                request_id,
                to,
                result_revision: revision,
                content_hash,
                receipt_hash,
                error_code,
            })
            .map(|_| ())
            .map_err(|e| map_anyhow(&e))
    }

    /// Kasa hatasını işleme yansıtır. `Injected` süreç ölümüdür: işlem durumu bilerek bırakılır.
    fn vault_failed(&self, request_id: &str, e: &VaultError) -> MemoryError {
        if !matches!(e, VaultError::Injected(_)) {
            let _ = self.advance(request_id, MemoryOperationState::Failed, None, None, None, Some("vault_failed"));
        }
        map_vault(e)
    }

    fn replay_check(&self, request_id: &str, hash: &Sha256Hash) -> Result<Replay, MemoryError> {
        let Some(op) = self.op_lookup(request_id)? else { return Ok(Replay::Fresh) };
        if &op.request_hash != hash {
            return Err(MemoryError::Conflict);
        }
        match op.state {
            MemoryOperationState::Completed => Ok(Replay::Done(op.target_id)),
            MemoryOperationState::Pending | MemoryOperationState::FileCommitted => {
                // Aynı süreçte kilit altında yarım işlem ancak önceki çökme/hatadan kalır: bitir.
                let pending = self.db.memory_pending_operations().map_err(|e| map_anyhow(&e))?;
                if let Some(op) = pending.into_iter().find(|o| o.request_id == request_id) {
                    self.recover_op(&op, &mut ScanCache::default())?;
                }
                match self.op_lookup(request_id)? {
                    Some(o) if o.state == MemoryOperationState::Completed => Ok(Replay::Done(o.target_id)),
                    _ => Err(MemoryError::Unavailable),
                }
            }
            MemoryOperationState::Failed => Err(MemoryError::Unavailable),
        }
    }
}

// -------------------------------------------------------------------------------------------
// İndeks kaydı kurma
// -------------------------------------------------------------------------------------------

impl Inner {
    fn record_from(
        &self,
        locator: &str,
        front: &FrontMatter,
        body: &str,
        content_hash: &Sha256Hash,
        trashed_at: Option<DateTime<Utc>>,
    ) -> Result<MemoryItemRecord, MemoryError> {
        // Her indeks yolu (yazma, kurtarma, yenileme, yeniden kurulum) aynı sır denetimini yapar.
        let rendered = render_note(front, body).map_err(map_contract)?;
        // Çözümlenmiş alanlar ayrıca denetlenir: diskteki kaçışlı biçim (`	`) ham metin
        // desenini atlatsa da çözülmüş değer sır deseni oluşturabilir.
        let decoded_clean = !ultron_core::memory::secret_scan::front_has_unmasked_secret(front, body);
        if ultron_core::text_guard::has_secret(&rendered) || !decoded_clean {
            return Err(MemoryError::Quarantined);
        }
        let issues = self.vault.verify_receipts(front);
        let unreadable: HashSet<&Sha256Hash> = issues
            .iter()
            .filter(|(_, i)| {
                matches!(i, ultron_core::memory::receipts::ReceiptIssue::Missing | ultron_core::memory::receipts::ReceiptIssue::Tampered)
            })
            .map(|(h, _)| h)
            .collect();
        let no_evidence: HashSet<&Sha256Hash> = issues.iter().map(|(h, _)| h).collect();
        let mut receipts = Vec::new();
        for hash in &front.receipts {
            if unreadable.contains(hash) {
                continue;
            }
            let Ok(r) = self.vault.read_receipt(hash) else { continue };
            receipts.push(ReceiptRecord {
                hash: hash.clone(),
                relative_path: Receipt::relative_path(hash),
                source: r.source,
                claim_status: r.claim_status,
                excerpt: r.excerpt,
                captured_at: r.captured_at,
                evidence_available: !no_evidence.contains(hash),
            });
        }
        if receipts.is_empty() {
            return Err(MemoryError::Quarantined);
        }
        Ok(MemoryItemRecord {
            id: front.id.clone(),
            relative_path: locator.to_string(),
            memory_type: front.memory_type,
            project: front.project.clone(),
            visibility: front.visibility,
            remote_allowed: front.remote_allowed,
            sensitivity: front.sensitivity,
            title: front.title.clone(),
            summary: front.summary.clone(),
            body: body.to_string(),
            tags: front.tags.clone(),
            revision: front.revision,
            content_hash: content_hash.clone(),
            created_at: front.created_at,
            updated_at: front.updated_at,
            review_at: front.review_at,
            index_state: if trashed_at.is_some() { IndexState::Inactive } else { IndexState::Indexed },
            trashed_at,
            receipts,
        })
    }

    fn upsert_record(&self, record: &MemoryItemRecord) -> Result<UpsertOutcome, MemoryError> {
        let outcome = self.db.memory_upsert_item(record).map_err(|_| MemoryError::IndexUnavailable)?;
        match outcome {
            UpsertOutcome::HashMismatch | UpsertOutcome::PathConflict => Err(MemoryError::Conflict),
            other => Ok(other),
        }
    }

    /// Diskteki notu yeniden okuyup indeksler (hiçbir önbellek kullanılmaz).
    fn index_locator(&self, locator: &str) -> Result<NoteRead, MemoryError> {
        let note = self.vault.read_note(locator).map_err(|e| map_vault(&e))?;
        self.index_note(&note)?;
        Ok(note)
    }

    fn index_note(&self, note: &NoteRead) -> Result<(), MemoryError> {
        let record = self.record_from(&note.locator, &note.front, &note.body, &note.content_hash, None)?;
        self.upsert_record(&record)?;
        let dropped: Vec<Sha256Hash> = note
            .front
            .receipts
            .iter()
            .filter(|h| !record.receipts.iter().any(|r| &r.hash == *h))
            .cloned()
            .collect();
        self.sync_evidence(&record, &dropped)
    }

    /// Kanıt durumunu çift yönlü senkronlar (kayıp/tahrif edilmiş kaynak `present` kalmaz) ve
    /// okunamayan makbuzların bu revizyondaki bağlantılarını kaldırır.
    fn sync_evidence(&self, record: &MemoryItemRecord, dropped: &[Sha256Hash]) -> Result<(), MemoryError> {
        let present: Vec<(Sha256Hash, bool)> =
            record.receipts.iter().map(|r| (r.hash.clone(), r.evidence_available)).collect();
        self.db
            .memory_sync_receipt_evidence(Audience::Desktop, &record.id, record.revision, &present, dropped)
            .map_err(|_| MemoryError::IndexUnavailable)
    }

    fn detail(&self, id: &MemoryId) -> Result<MemoryItemDetail, MemoryError> {
        self.db
            .memory_get(id, Audience::Desktop)
            .map_err(|e| map_anyhow(&e))?
            .ok_or(MemoryError::NotFound)
    }
}

// -------------------------------------------------------------------------------------------
// Yazma işlemleri (hepsi yazma kilidi altında, bloklayan iş parçacığında)
// -------------------------------------------------------------------------------------------

struct CaptureParams {
    request_id: String,
    source: OperationSource,
    fingerprint: Sha256Hash,
    text: String,
    title: Option<String>,
    project: Option<String>,
    tags: Vec<String>,
    event_source: Option<SourceRef>,
}

fn default_title(text: &str) -> String {
    // `text` ZATEN maskelenmiş olmalıdır (kırpma maskelemeden sonra gelir).
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    let cleaned: String = line
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '\u{2028}' | '\u{2029}' | '\u{feff}' | '\u{fffe}' | '\u{ffff}'))
        .take(80)
        .collect();
    let cleaned = cleaned.trim().to_string();
    if cleaned.is_empty() { "Hızlı not".to_string() } else { cleaned }
}

impl Inner {
    fn capture(&self, p: CaptureParams) -> Result<MemoryItemDetail, MemoryError> {
        match self.replay_check(&p.request_id, &p.fingerprint)? {
            Replay::Done(Some(id)) => return self.detail(&id),
            Replay::Done(None) => return Err(MemoryError::Unavailable),
            Replay::Fresh => {}
        }
        if let Some(SourceRef::Event { chat_id, seq_from, seq_to }) = &p.event_source
            && !self.chat_range_exists(chat_id, *seq_from, *seq_to)?
        {
            return Err(MemoryError::InvalidRequest);
        }
        let id = MemoryId::new();
        self.begin_op(&p.request_id, p.fingerprint.clone(), p.source, MemoryOperationKind::Capture, Some(id.clone()), None)?;
        let masked_text = mask(&p.text);
        let title = p.title.clone().unwrap_or_else(|| default_title(&masked_text));
        let new = NewNote {
            id: Some(id.clone()),
            memory_type: MemoryType::User,
            inbox: true,
            title,
            summary: String::new(),
            body: p.text.clone(),
            project: p.project.clone(),
            tags: p.tags.clone(),
            aliases: Vec::new(),
            facts: Default::default(),
            // `/not` ve masaüstü yakalama otomatik paylaşıma açılmaz: varsayılan private+remote kapalı.
            sensitivity: Sensitivity::Personal,
            visibility: None,
            review_at: None,
        };
        let (source, claim) = match &p.event_source {
            Some(src) => (ReceiptSource::Existing(src.clone()), ClaimStatus::Claimed),
            None => (
                ReceiptSource::Snapshot { id: p.request_id.clone(), text: p.text.clone() },
                ClaimStatus::UserAuthored,
            ),
        };
        let spec = ReceiptSpec {
            source,
            excerpt: masked_text.chars().take(ultron_core::memory::MAX_RECEIPT_EXCERPT_CHARS).collect(),
            claim_status: claim,
            harness_verified: false,
        };
        let outcome = self
            .vault
            .create_note(new, spec, Utc::now())
            .map_err(|e| self.vault_failed(&p.request_id, &e))?;
        self.advance(
            &p.request_id,
            MemoryOperationState::FileCommitted,
            Some(outcome.revision),
            Some(&outcome.content_hash),
            Some(&outcome.receipt_hash),
            None,
        )?;
        self.index_locator(&outcome.locator)?;
        self.advance(&p.request_id, MemoryOperationState::Completed, Some(outcome.revision), None, None, None)?;
        self.detail(&id)
    }

    fn update(&self, req: MemoryUpdateRequest) -> Result<MemoryItemDetail, MemoryError> {
        let mut req = req;
        req.validate().map_err(map_contract)?;
        req.request_id = check_request_id(&req.request_id)?;
        let fingerprint = update_fingerprint(&req).map_err(map_contract)?;
        match self.replay_check(&req.request_id, &fingerprint)? {
            Replay::Done(Some(id)) => return self.detail(&id),
            Replay::Done(None) => return Err(MemoryError::Unavailable),
            Replay::Fresh => {}
        }
        let row = self.item_row(&req.id)?.filter(|r| r.active).ok_or(MemoryError::NotFound)?;
        if row.revision != req.expected_revision {
            return Err(MemoryError::Conflict);
        }
        let current = self.vault.read_note(&row.relative_path).map_err(|e| map_vault(&e))?;
        if current.content_hash != row.content_hash || current.front.id != req.id {
            // Dış düzenleme henüz uzlaştırılmadı: son yazan kazanmaz.
            return Err(MemoryError::Conflict);
        }
        check_merged_visibility(&current.front, &req.patch)?;
        self.begin_op(
            &req.request_id,
            fingerprint,
            OperationSource::Desktop,
            MemoryOperationKind::Update,
            Some(req.id.clone()),
            Some(req.expected_revision),
        )?;
        let spec = edit_receipt_spec(&req.request_id, &req.patch);
        let outcome = self
            .vault
            .update_note(&row.relative_path, req.expected_revision, &row.content_hash, &req.patch, spec, Utc::now())
            .map_err(|e| self.vault_failed(&req.request_id, &e))?;
        self.advance(
            &req.request_id,
            MemoryOperationState::FileCommitted,
            Some(outcome.revision),
            Some(&outcome.content_hash),
            Some(&outcome.receipt_hash),
            None,
        )?;
        self.index_locator(&outcome.locator)?;
        self.advance(&req.request_id, MemoryOperationState::Completed, Some(outcome.revision), None, None, None)?;
        self.detail(&req.id)
    }

    fn delete(&self, request_id: &str, id: &MemoryId, expected: Revision) -> Result<(), MemoryError> {
        let request_id = check_request_id(request_id)?;
        let request_id = request_id.as_str();
        let fingerprint = delete_fingerprint(id, expected).map_err(map_contract)?;
        match self.replay_check(request_id, &fingerprint)? {
            Replay::Done(_) => return Ok(()),
            Replay::Fresh => {}
        }
        let row = self.item_row(id)?.filter(|r| r.active).ok_or(MemoryError::NotFound)?;
        if row.revision != expected {
            return Err(MemoryError::Conflict);
        }
        let note = self.vault.read_note(&row.relative_path).map_err(|e| map_vault(&e))?;
        if note.content_hash != row.content_hash || note.front.id != *id {
            return Err(MemoryError::Conflict);
        }
        // Çöpe taşınacak son sürümün indeks kaydı (yalnız `Trash::put` başarılıysa yazılır).
        // Makbuzu bozuk/eksik not yine de silinebilmelidir: kayıt kurulamazsa pasifleştirilir.
        let record = self.record_from(&note.locator, &note.front, &note.body, &note.content_hash, Some(Utc::now())).ok();
        self.begin_op(request_id, fingerprint, OperationSource::Desktop, MemoryOperationKind::Delete, Some(id.clone()), Some(expected))?;
        let outcome = self
            .vault
            .delete_to_trash(&self.trash, &row.relative_path, None)
            .map_err(|e| self.vault_failed(request_id, &e))?;
        self.advance(request_id, MemoryOperationState::FileCommitted, None, Some(&outcome.last_hash), None, None)?;
        match record {
            Some(record) => {
                self.upsert_record(&record)?;
            }
            None => {
                self.db
                    .memory_deactivate_item(id, row.revision, &row.content_hash)
                    .map_err(|_| MemoryError::IndexUnavailable)?;
            }
        }
        self.advance(request_id, MemoryOperationState::Completed, None, None, None, None)
    }
}

fn edit_receipt_spec(request_id: &str, patch: &MemoryPatch) -> ReceiptSpec {
    let mut fields = Vec::new();
    for (name, present) in [
        ("title", patch.title.is_some()),
        ("summary", patch.summary.is_some()),
        ("body", patch.body.is_some()),
        ("tags", patch.tags.is_some()),
        ("project", patch.project.is_some()),
        ("visibility", patch.visibility.is_some()),
        ("remote_allowed", patch.remote_allowed.is_some()),
        ("sensitivity", patch.sensitivity.is_some()),
    ] {
        if present {
            fields.push(name);
        }
    }
    let text = format!("Kullanıcı düzenlemesi; alanlar: {}", fields.join(", "));
    ReceiptSpec {
        source: ReceiptSource::Snapshot { id: request_id.to_string(), text: text.clone() },
        excerpt: text,
        claim_status: ClaimStatus::UserAuthored,
        harness_verified: false,
    }
}

/// Birleşik (mevcut not + yama) görünürlük denetimi; yama tek başına geçerli olsa da birleşik
/// durum `private + remote_allowed` olamaz.
fn check_merged_visibility(current: &FrontMatter, patch: &MemoryPatch) -> Result<(), MemoryError> {
    let visibility = patch.visibility.unwrap_or(current.visibility);
    let remote = match (patch.remote_allowed, patch.visibility) {
        (Some(r), _) => r,
        (None, Some(ultron_core::memory::Visibility::Private)) => false,
        (None, _) => current.remote_allowed,
    };
    check_visibility_pair(visibility, remote).map_err(map_contract)
}

// -------------------------------------------------------------------------------------------
// Öneri çözümü
// -------------------------------------------------------------------------------------------

impl Inner {
    fn resolve_suggestion(
        &self,
        source: OperationSource,
        audience: Audience,
        request_id: &str,
        id: &MemoryId,
        accept: bool,
        expected_hash: &Sha256Hash,
    ) -> Result<MemorySuggestion, MemoryError> {
        let request_id = check_request_id(request_id)?;
        let request_id = request_id.as_str();
        // Kitle eşlemesi fail-closed: yalnız Desktop ve Telegram öneri çözebilir.
        let caller = match audience {
            Audience::Desktop => MemoryCaller::Desktop,
            Audience::Telegram => MemoryCaller::Telegram,
            Audience::Engine => return Err(MemoryError::Unauthorized(ultron_core::memory::AuthzDenied::NotAllowed)),
        };
        let mut suggestion = self.reload_suggestion(id, audience)?;
        // Önce aday hash'i: yetkisiz çağıran hash bilmeden öneri türünü ayırt edemez.
        if &suggestion.candidate_hash != expected_hash {
            return Err(MemoryError::Conflict);
        }
        // Yetki: Telegram mevcut notu değiştiren adayı çözemez (düzenleme yasağını dolanamaz).
        authorize(caller, MemoryOp::ResolveSuggestion { modifies_existing: suggestion.candidate.modifies_existing() })?;
        // Bu öneri için yarım kalmış kabul işlemi varsa ÖNCE bitirilir; böylece ret/ikinci kabul
        // diskte duran bir notla çelişen karar veremez.
        if self.recover_pending_accepts(id)? {
            suggestion = self.reload_suggestion(id, audience)?;
        }
        let target = match &suggestion.candidate.target {
            SuggestionTarget::New => None,
            SuggestionTarget::Update { id, expected_revision } => Some((id.clone(), *expected_revision)),
        };
        let fingerprint = resolve_fingerprint(
            source,
            id,
            accept,
            expected_hash,
            target.as_ref().map(|(i, r)| (i, *r)),
        )
        .map_err(map_contract)?;
        let by = if source == OperationSource::Telegram { DecisionSource::Telegram } else { DecisionSource::Desktop };

        if suggestion.status != SuggestionStatus::Pending {
            // İlk karar kazanır; aynı request_id/parmak izi ilk sonucu, farklı parmak izi çakışmayı verir.
            return self.finish_decided(id, audience, request_id, &fingerprint, expected_hash, by, accept, &suggestion);
        }
        if !accept {
            if let Some(op) = self.op_lookup(request_id)?
                && op.request_hash != fingerprint
            {
                return Err(MemoryError::Conflict);
            }
            let req = SuggestionDecisionRequest {
                id,
                to: SuggestionStatus::Rejected,
                by,
                request_id,
                request_hash: &fingerprint,
                candidate_hash: expected_hash,
                accepted_item_id: None,
            };
            self.db.memory_resolve_suggestion(&req, audience).map_err(|e| map_anyhow(&e))?;
            return self.reload_suggestion(id, audience);
        }
        match self.replay_check(request_id, &fingerprint)? {
            // Yarım kalan aynı istek bitirildi (öneri kararı dahil): güncel durumu döndür.
            Replay::Done(_) => return self.reload_suggestion(id, audience),
            Replay::Fresh => {}
        }
        self.accept_pending(source, audience, request_id, &fingerprint, &suggestion, target, by)
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_decided(
        &self,
        id: &MemoryId,
        audience: Audience,
        request_id: &str,
        fingerprint: &Sha256Hash,
        expected_hash: &Sha256Hash,
        by: DecisionSource,
        accept: bool,
        suggestion: &MemorySuggestion,
    ) -> Result<MemorySuggestion, MemoryError> {
        let to = if accept { SuggestionStatus::Accepted } else { SuggestionStatus::Rejected };
        let accepted_item = match &suggestion.candidate.target {
            SuggestionTarget::New => id.clone(),
            SuggestionTarget::Update { id: target, .. } => target.clone(),
        };
        let req = SuggestionDecisionRequest {
            id,
            to,
            by,
            request_id,
            request_hash: fingerprint,
            candidate_hash: expected_hash,
            accepted_item_id: accept.then_some(&accepted_item),
        };
        match self.db.memory_resolve_suggestion(&req, audience).map_err(|e| map_anyhow(&e))? {
            SuggestionDecision::NotFound => Err(MemoryError::NotFound),
            _ => self.reload_suggestion(id, audience),
        }
    }

    /// Öneriye bağlı `pending`/`file_committed` kabul işlemlerini sonuçlandırır; en az biri
    /// işlendiyse `true` döner.
    fn recover_pending_accepts(&self, suggestion_id: &MemoryId) -> Result<bool, MemoryError> {
        let pending = self.db.memory_pending_operations().map_err(|e| map_anyhow(&e))?;
        let mut cache = ScanCache::default();
        let mut any = false;
        for op in pending {
            if op.kind == MemoryOperationKind::AcceptSuggestion && op.target_id.as_ref() == Some(suggestion_id) {
                self.recover_op(&op, &mut cache)?;
                any = true;
            }
        }
        Ok(any)
    }

    fn reload_suggestion(&self, id: &MemoryId, audience: Audience) -> Result<MemorySuggestion, MemoryError> {
        self.db
            .memory_get_suggestion(id, audience)
            .map_err(|e| map_anyhow(&e))?
            .ok_or(MemoryError::NotFound)
    }

    fn mark_conflict(&self, s: &MemorySuggestion, audience: Audience, request_id: &str, fp: &Sha256Hash, by: DecisionSource) {
        let req = SuggestionDecisionRequest {
            id: &s.id,
            to: SuggestionStatus::Conflict,
            by,
            request_id,
            request_hash: fp,
            candidate_hash: &s.candidate_hash,
            accepted_item_id: None,
        };
        let _ = self.db.memory_resolve_suggestion(&req, audience);
    }

    #[allow(clippy::too_many_arguments)]
    fn accept_pending(
        &self,
        source: OperationSource,
        audience: Audience,
        request_id: &str,
        fingerprint: &Sha256Hash,
        suggestion: &MemorySuggestion,
        target: Option<(MemoryId, Revision)>,
        by: DecisionSource,
    ) -> Result<MemorySuggestion, MemoryError> {
        let candidate = &suggestion.candidate;
        // Etiket/proje de kabulden önce taranır (aday doğrulaması yalnız başlık/özet/gövdeyi denetler).
        if candidate.tags.iter().any(|t| ultron_core::text_guard::has_secret(t))
            || candidate.project.as_deref().is_some_and(ultron_core::text_guard::has_secret) {
            self.mark_conflict(suggestion, audience, request_id, fingerprint, by);
            return Err(MemoryError::Quarantined);
        }
        // Makbuz: öneri anındaki olaylardan yeniden kurulur ve adayın bağlı olduğu hash ile eşleşmelidir.
        let receipt = turn_receipt_from_db(&self.db, &suggestion.chat_id, suggestion.end_seq)
            .map_err(|_| MemoryError::Conflict)?;
        let expected_receipt = receipt.hash().map_err(map_contract)?;
        if suggestion.receipts != vec![expected_receipt.clone()] {
            self.mark_conflict(suggestion, audience, request_id, fingerprint, by);
            return Err(MemoryError::Conflict);
        }
        let spec = ReceiptSpec {
            source: ReceiptSource::Existing(receipt.source.clone()),
            excerpt: receipt.excerpt.clone(),
            claim_status: receipt.claim_status,
            harness_verified: false,
        };
        let target_row = match &target {
            Some((tid, rev)) => {
                let row = self.item_row(tid)?.filter(|r| r.active);
                match row {
                    Some(row) if row.revision == *rev => {
                        let current = self.vault.read_note(&row.relative_path).map_err(|e| map_vault(&e));
                        match current {
                            Ok(note) if note.content_hash == row.content_hash && note.front.id == *tid => Some(row),
                            _ => {
                                self.mark_conflict(suggestion, audience, request_id, fingerprint, by);
                                return Err(MemoryError::Conflict);
                            }
                        }
                    }
                    _ => {
                        // Hedef yok/yeni revision: öneri bayat; terminal `conflict`.
                        self.mark_conflict(suggestion, audience, request_id, fingerprint, by);
                        return Err(MemoryError::Conflict);
                    }
                }
            }
            None => None,
        };
        // Birleşik görünürlük: mevcut not + aday yaması (aday görünürlüğe dokunmaz, yine de denetlenir).
        let patch = MemoryPatch {
            title: Some(candidate.title.clone()),
            summary: Some(candidate.summary.clone()),
            body: Some(candidate.body.clone()),
            tags: Some(candidate.tags.clone()),
            project: candidate.project.clone().map(Some),
            ..MemoryPatch::default()
        };
        if let Some(row) = &target_row {
            let current = self.vault.read_note(&row.relative_path).map_err(|e| map_vault(&e))?;
            check_merged_visibility(&current.front, &patch)?;
        }
        let begin_target = Some(suggestion.id.clone());
        let begin_rev = target.as_ref().map(|(_, r)| *r);
        self.begin_op(request_id, fingerprint.clone(), source, MemoryOperationKind::AcceptSuggestion, begin_target, begin_rev)?;
        let now = receipt.captured_at;
        let committed = match (&target, &target_row) {
            (Some((_, rev)), Some(row)) => self.vault.update_note(&row.relative_path, *rev, &row.content_hash, &patch, spec, now),
            _ => {
                let (visibility, remote) = ultron_core::memory::default_visibility_for(Sensitivity::Personal);
                let new = NewNote {
                    id: Some(suggestion.id.clone()),
                    memory_type: candidate.memory_type,
                    inbox: false,
                    title: candidate.title.clone(),
                    summary: candidate.summary.clone(),
                    body: candidate.body.clone(),
                    project: candidate.project.clone(),
                    tags: candidate.tags.clone(),
                    aliases: Vec::new(),
                    facts: Default::default(),
                    sensitivity: Sensitivity::Personal,
                    visibility: Some((visibility, remote)),
                    review_at: None,
                };
                self.vault.create_note(new, spec, now)
            }
        };
        let outcome = match committed {
            Ok(o) => o,
            Err(e) => {
                let err = self.vault_failed(request_id, &e);
                if matches!(e, VaultError::Conflict { .. } | VaultError::AlreadyExists) {
                    self.mark_conflict(suggestion, audience, request_id, fingerprint, by);
                }
                return Err(err);
            }
        };
        self.advance(
            request_id,
            MemoryOperationState::FileCommitted,
            Some(outcome.revision),
            Some(&outcome.content_hash),
            Some(&outcome.receipt_hash),
            None,
        )?;
        self.index_locator(&outcome.locator)?;
        let req = SuggestionDecisionRequest {
            id: &suggestion.id,
            to: SuggestionStatus::Accepted,
            by,
            request_id,
            request_hash: fingerprint,
            candidate_hash: &suggestion.candidate_hash,
            accepted_item_id: Some(&outcome.id),
        };
        self.db.memory_resolve_suggestion(&req, audience).map_err(|e| map_anyhow(&e))?;
        self.advance(request_id, MemoryOperationState::Completed, Some(outcome.revision), None, None, None)?;
        self.reload_suggestion(&suggestion.id, audience)
    }
}

// -------------------------------------------------------------------------------------------
// Çökme sonrası uzlaştırma
// -------------------------------------------------------------------------------------------

enum Recovered {
    Completed,
    Failed,
}

/// Tam (kesilmemiş) kasa taramasının sonucu; kurtarma boyunca bir kez yapılır.
#[derive(Default)]
struct ScanCache {
    notes: Option<Vec<NoteRead>>,
}

fn norm_path(p: &str) -> String {
    p.strip_prefix(r"\\?\").unwrap_or(p).replace('\\', "/").trim_end_matches('/').to_lowercase()
}

impl Inner {
    fn recover_all(&self) -> Result<(RecoveryReport, HashSet<MemoryId>), MemoryError> {
        let swept = u32::try_from(self.vault.sweep_temps().unwrap_or(0)).unwrap_or(u32::MAX);
        let mut report = RecoveryReport { temps_swept: swept, ..RecoveryReport::default() };
        let ops = self.db.memory_pending_operations().map_err(|e| map_anyhow(&e))?;
        let mut cache = ScanCache::default();
        let mut deferred_ids = HashSet::new();
        for op in ops {
            match self.recover_op(&op, &mut cache) {
                Ok(Recovered::Completed) => report.completed += 1,
                Ok(Recovered::Failed) => report.failed += 1,
                Err(_) => {
                    report.deferred += 1;
                    if let Some(id) = self.affected_note_id(&op) {
                        deferred_ids.insert(id);
                    }
                }
            }
        }
        Ok((report, deferred_ids))
    }

    /// Ertelenen işlemin dokunduğu not kimliği (yenileme bu notları atlar).
    fn affected_note_id(&self, op: &MemoryOperation) -> Option<MemoryId> {
        let target = op.target_id.clone()?;
        if op.kind != MemoryOperationKind::AcceptSuggestion {
            return Some(target);
        }
        let s = self.db.memory_get_suggestion(&target, Audience::Desktop).ok().flatten()?;
        Some(match s.candidate.target {
            SuggestionTarget::New => s.id,
            SuggestionTarget::Update { id, .. } => id,
        })
    }

    /// Yenileme öncesi: yarım işlemler bitirilir. Bitirilemeyen (ertelenen) işlemlerin notları
    /// döndürülür; yenileme bunları atlayıp `Degraded` ile sürer (tek ertelenen işlem tüm
    /// yenilemeyi kilitlemez, ama kendi yazımız "dış düzenleme" diye yeniden sürümlenmez).
    fn recover_before_scan(&self) -> Result<HashSet<MemoryId>, MemoryError> {
        Ok(self.recover_all()?.1)
    }

    fn fail_op(&self, op: &MemoryOperation, code: &str) -> Result<Recovered, MemoryError> {
        self.advance(&op.request_id, MemoryOperationState::Failed, None, None, None, Some(code))?;
        Ok(Recovered::Failed)
    }

    /// Kasada kimliğe göre not bulur. Yol DB satırından ya da `hint` (kimlikten deterministik
    /// türetilen yazım yolu: `create_note` notu yalnız orada oluşturur) alınır; tam tarama gerekmez.
    /// Yol yoksa ve işlem henüz `file_committed` değilse commit olmamıştır (`None`). `committed`
    /// iken dosya yoksa (taşınmış olabilir) tam tarama yapılır; eksik tarama "yok" demek değildir:
    /// gerçek hata döner, karar ertelenir.
    fn find_note(
        &self,
        id: &MemoryId,
        hint: Option<&str>,
        committed: bool,
        cache: &mut ScanCache,
    ) -> Result<Option<NoteRead>, MemoryError> {
        let mut paths: Vec<String> = Vec::new();
        if let Some(row) = self.item_row(id)? {
            paths.push(row.relative_path);
        }
        if let Some(h) = hint {
            paths.push(h.to_string());
        }
        for path in &paths {
            match self.vault.read_note(path) {
                Ok(note) if note.front.id == *id => return Ok(Some(note)),
                Ok(_) | Err(VaultError::NotFound) => {}
                Err(e) => return Err(map_vault(&e)),
            }
        }
        if !committed {
            return Ok(None);
        }
        if cache.notes.is_none() {
            let report = self.vault.scan(&[], &ScanLimits::default()).map_err(|e| map_vault(&e))?;
            if report.truncated {
                return Err(MemoryError::IndexUnavailable);
            }
            cache.notes = Some(
                report
                    .deltas
                    .into_iter()
                    .filter_map(|d| match d {
                        Delta::New { note } => Some(clean_to_read(note)),
                        _ => None,
                    })
                    .collect(),
            );
        }
        Ok(cache.notes.as_ref().and_then(|n| n.iter().find(|x| x.front.id == *id)).cloned())
    }

    fn has_snapshot_receipt(&self, note: &NoteRead, locator: &str) -> bool {
        note.front.receipts.iter().any(|h| {
            self.vault
                .read_receipt(h)
                .is_ok_and(|r| matches!(&r.source, SourceRef::File { locator: l, .. } if l == locator))
        })
    }

    /// Notu indeksler; sır/bozuk/çakışma kurtarmada işlemi güvenle kapatır (asla indekslenmez).
    fn index_recovered(&self, op: &MemoryOperation, note: &NoteRead) -> Result<Option<Recovered>, MemoryError> {
        match self.index_note(note) {
            Ok(()) => Ok(None),
            Err(MemoryError::Quarantined) => {
                if let Some(row) = self.item_row(&note.front.id)?
                    && row.active
                {
                    self.db
                        .memory_deactivate_item(&row.id, row.revision, &row.content_hash)
                        .map_err(|_| MemoryError::IndexUnavailable)?;
                }
                self.fail_op(op, "quarantined").map(Some)
            }
            Err(MemoryError::Conflict) => self.fail_op(op, "index_conflict").map(Some),
            Err(e) => Err(e),
        }
    }

    fn recover_op(&self, op: &MemoryOperation, cache: &mut ScanCache) -> Result<Recovered, MemoryError> {
        match self.recover_op_inner(op, cache) {
            // Okunamayan/bozuk dosya kurtarmada sonsuz yeniden denenmez: işlem güvenle kapatılır.
            Err(MemoryError::Quarantined) => self.fail_op(op, "quarantined"),
            other => other,
        }
    }

    fn recover_op_inner(&self, op: &MemoryOperation, cache: &mut ScanCache) -> Result<Recovered, MemoryError> {
        let Some(target) = op.target_id.clone() else { return self.fail_op(op, "no_target") };
        // Kasa taşıma kanıtı: kayıtlı makbuz hash'i varsa notta bulunmalıdır; yoksa tür-özel kanıt.
        let receipt_recorded = op.receipt_hash.as_ref();
        match op.kind {
            MemoryOperationKind::Capture => {
                let hint = format!("inbox/{target}.md");
                let committed = op.state == MemoryOperationState::FileCommitted;
                let Some(note) = self.find_note(&target, Some(&hint), committed, cache)? else {
                    return self.fail_op(op, "not_committed");
                };
                if receipt_recorded.is_some_and(|h| !note.front.receipts.contains(h)) || !hash_matches(op, &note) {
                    return self.fail_op(op, "unverified");
                }
                if let Some(done) = self.index_recovered(op, &note)? {
                    return Ok(done);
                }
                self.complete_op(op, &note)
            }
            MemoryOperationKind::Update => {
                let committed = op.state == MemoryOperationState::FileCommitted;
                let Some(note) = self.find_note(&target, None, committed, cache)? else {
                    return self.fail_op(op, "not_committed");
                };
                let snapshot = format!("receipts/sources/{}.md", op.request_id);
                // Kanıt VE: kayıtlı makbuz notta + kayıtlı içerik hash'i diskle eşleşmeli; kayıt yoksa
                // değişmez anlık görüntü makbuzu aranır (revision artışı tek başına kanıt değildir).
                let evidence = match receipt_recorded {
                    Some(h) => note.front.receipts.contains(h) && hash_matches(op, &note),
                    None => self.has_snapshot_receipt(&note, &snapshot),
                };
                let advanced = op.expected_revision.is_none_or(|e| note.front.revision.get() > e.get());
                if !(advanced && evidence) {
                    return self.fail_op(op, if op.state == MemoryOperationState::Pending { "not_committed" } else { "unverified" });
                }
                if let Some(done) = self.index_recovered(op, &note)? {
                    return Ok(done);
                }
                self.complete_op(op, &note)
            }
            MemoryOperationKind::AcceptSuggestion => self.recover_accept(op, &target, cache),
            MemoryOperationKind::Delete => {
                let Some(row) = self.item_row(&target)? else { return self.fail_op(op, "not_found") };
                match self.vault.read_note(&row.relative_path) {
                    Ok(_) => return self.fail_op(op, "not_committed"),
                    Err(VaultError::NotFound) => {}
                    // Okunamıyor ama yok da değil (bozuk/reparse): çöpe taşındığı kanıtlanamaz.
                    Err(_) => return self.fail_op(op, "unverified"),
                }
                // Dosya yokluğu tek başına silme kanıtı değildir: Trash kaydı da aranır.
                let original = norm_path(&format!("{}/{}", self.vault.root().to_string_lossy(), row.relative_path));
                let trashed = self.trash.list().map_err(|_| MemoryError::Unavailable)?;
                if !trashed.iter().any(|e| norm_path(&e.original_path.to_string_lossy()) == original) {
                    return self.fail_op(op, "unverified");
                }
                match self.db.memory_deactivate_item(&target, row.revision, &row.content_hash) {
                    Ok(DeactivateOutcome::Deactivated | DeactivateOutcome::AlreadyInactive) => {}
                    Ok(_) => return self.fail_op(op, "index_conflict"),
                    Err(_) => return Err(MemoryError::IndexUnavailable),
                }
                self.advance(&op.request_id, MemoryOperationState::Completed, None, None, None, None)?;
                Ok(Recovered::Completed)
            }
            MemoryOperationKind::Reconcile | MemoryOperationKind::Restore => self.fail_op(op, "unsupported"),
        }
    }

    fn complete_op(&self, op: &MemoryOperation, note: &NoteRead) -> Result<Recovered, MemoryError> {
        self.advance(
            &op.request_id,
            MemoryOperationState::Completed,
            Some(note.front.revision),
            Some(&note.content_hash),
            None,
            None,
        )?;
        Ok(Recovered::Completed)
    }

    fn recover_accept(&self, op: &MemoryOperation, suggestion_id: &MemoryId, cache: &mut ScanCache) -> Result<Recovered, MemoryError> {
        let Some(suggestion) = self
            .db
            .memory_get_suggestion(suggestion_id, Audience::Desktop)
            .map_err(|e| map_anyhow(&e))?
        else {
            return self.fail_op(op, "no_suggestion");
        };
        // Reddedilmiş/çakışmış öneri asla nota dönüşmez: dosya varsa bile indekslenmez.
        if matches!(suggestion.status, SuggestionStatus::Rejected | SuggestionStatus::Conflict) {
            return self.fail_op(op, "decided_otherwise");
        }
        let (note_id, expected) = match &suggestion.candidate.target {
            SuggestionTarget::New => (suggestion.id.clone(), None),
            SuggestionTarget::Update { id, expected_revision } => (id.clone(), Some(*expected_revision)),
        };
        let hint = match &suggestion.candidate.target {
            SuggestionTarget::New => Some(format!(
                "{}/{}.md",
                ultron_core::memory::vault::type_dir(suggestion.candidate.memory_type),
                suggestion.id
            )),
            SuggestionTarget::Update { .. } => None,
        };
        let committed = op.state == MemoryOperationState::FileCommitted;
        let Some(note) = self.find_note(&note_id, hint.as_deref(), committed, cache)? else {
            return self.fail_op(op, "not_committed");
        };
        // Kanıt: aday hash'ine bağlı tur makbuzu notta bulunmalı (ve güncellemede revision ilerlemeli).
        let receipt_ok = suggestion.receipts.first().is_some_and(|h| note.front.receipts.contains(h))
            || op.receipt_hash.as_ref().is_some_and(|h| note.front.receipts.contains(h));
        let advanced = expected.is_none_or(|e| note.front.revision.get() > e.get());
        if !(receipt_ok && advanced && hash_matches(op, &note)) {
            return self.fail_op(op, if op.state == MemoryOperationState::Pending { "not_committed" } else { "unverified" });
        }
        if let Some(done) = self.index_recovered(op, &note)? {
            return Ok(done);
        }
        if suggestion.status == SuggestionStatus::Pending {
            let req = SuggestionDecisionRequest {
                id: &suggestion.id,
                to: SuggestionStatus::Accepted,
                by: DecisionSource::Recovery,
                request_id: &op.request_id,
                request_hash: &op.request_hash,
                candidate_hash: &suggestion.candidate_hash,
                accepted_item_id: Some(&note.front.id),
            };
            self.db.memory_resolve_suggestion(&req, Audience::Desktop).map_err(|e| map_anyhow(&e))?;
        }
        self.complete_op(op, &note)
    }
}

/// Kayıtlı içerik hash'i (`file_committed`) varsa diskteki notla eşleşmelidir.
fn hash_matches(op: &MemoryOperation, note: &NoteRead) -> bool {
    op.content_hash.as_ref().is_none_or(|h| *h == note.content_hash)
}

fn clean_to_read(note: CleanNote) -> NoteRead {
    NoteRead { locator: note.locator, front: note.front, body: note.body, content_hash: note.content_hash }
}

// -------------------------------------------------------------------------------------------
// Yenileme (dış değişiklik uzlaştırma) ve yeniden kurulum
// -------------------------------------------------------------------------------------------

#[derive(Default)]
struct Counts {
    changed: u32,
    conflicts: u32,
    quarantined: u32,
    problems: Vec<MemoryProblem>,
}

/// Konum kasaya göreli, biçim/yön denetim karakterlerinden arındırılmış ve maskelidir; mesaj kodun
/// sabit eşlemesinden gelir (ham dosya/hata metni ve içerik özeti yok).
fn problem(kind: MemoryProblemKind, locator: &str, code: MemoryProblemCode) -> MemoryProblem {
    MemoryProblem {
        kind,
        locator: ultron_core::text_guard::mask_for_storage(&strip_format_chars(locator)).0,
        code,
        message: code.message_tr().to_string(),
    }
}

/// Cc/Cf (bidi, sıfır genişlik, BOM, etiket, U+0600 sınıfı dahil) ve diğer izinli olmayan
/// karakterleri atar: `text_guard::normalize` allowlist'tir (Cc, Cf, Co, Cn atılır); Unicode genel
/// kategori tablosu için yeni bağımlılık gerekmez.
fn strip_format_chars(text: &str) -> String {
    ultron_core::text_guard::normalize(text).0
}

fn publish_problems(slot: &std::sync::Mutex<MemoryProblemList>, mut problems: Vec<MemoryProblem>, scan_complete: bool) {
    let truncated = problems.len() > ultron_core::memory::MAX_PROBLEMS;
    problems.truncate(ultron_core::memory::MAX_PROBLEMS);
    if let Ok(mut slot) = slot.lock() {
        *slot = MemoryProblemList { scanned_at: Some(Utc::now()), items: problems, truncated, scan_complete };
    }
}

/// Altyapı hatası (DB/kilit/G-Ç) çakışma değildir: yukarı verilir, sayaca yazılmaz.
fn is_infra(e: &MemoryError) -> bool {
    matches!(e, MemoryError::Unavailable | MemoryError::IndexUnavailable)
}

impl Inner {
    fn refresh(&self) -> Result<MemoryRefreshReport, MemoryError> {
        // Yarım kalmış kendi işlemlerimiz önce bitirilir; yoksa "dış düzenleme" diye yeniden sürümlenir.
        let skip = self.recover_before_scan()?;
        let known = self.known_inventory()?;
        let receipt_states =
            self.db.memory_current_receipt_states(Audience::Desktop).map_err(|e| map_anyhow(&e))?;
        let report = self
            .vault
            .scan_with_db_receipts(&known, &ScanLimits::default(), &receipt_states)
            .map_err(|e| map_vault(&e))?;
        let mut counts = Counts::default();
        let now = Utc::now();
        for delta in report.deltas {
            // Ertelenen işlemin notu: kendi yazımızı "dış düzenleme" saymamak için atlanır.
            let skipped = match &delta {
                Delta::New { note } | Delta::Restored { note } | Delta::Changed { note, .. } | Delta::Moved { note, .. } => {
                    skip.contains(&note.front.id)
                }
                _ => false,
            };
            if skipped {
                continue;
            }
            match delta {
                Delta::New { note } | Delta::Restored { note } => {
                    let r = self.reconcile_note(&note, now, &mut counts);
                    self.settle(&note.locator, r, &mut counts)?;
                }
                Delta::Changed { previous_hash, note } => {
                    let row = self.item_row(&note.front.id)?;
                    let known = row.map(|r| (r.revision, previous_hash.clone()));
                    let r = self.adopt(&note.locator, known, now, &mut counts);
                    self.settle(&note.locator, r, &mut counts)?;
                }
                Delta::Moved { note, content_changed, .. } => {
                    let r = if content_changed {
                        let row = self.item_row(&note.front.id)?;
                        let known = row.map(|r| (r.revision, r.content_hash));
                        self.adopt(&note.locator, known, now, &mut counts)
                    } else {
                        let r = self.index_note(&clean_to_read(note.clone()));
                        if r.is_ok() {
                            counts.changed += 1;
                        }
                        r
                    };
                    self.settle(&note.locator, r, &mut counts)?;
                }
                Delta::Deleted { locator, .. } => {
                    self.deactivate_path(&locator)?;
                    counts.changed += 1;
                }
                Delta::Conflict { locator, code, .. } => {
                    counts.conflicts += 1;
                    counts.problems.push(problem(MemoryProblemKind::Conflict, &locator, code.into()));
                    self.deactivate_path(&locator)?;
                }
                Delta::Quarantined { locator, code, .. } => {
                    counts.quarantined += 1;
                    counts.problems.push(problem(MemoryProblemKind::Quarantined, &locator, code.into()));
                    self.deactivate_path(&locator)?;
                }
                // Makbuz zinciri bozuldu: yeniden indekslenir; okunur makbuz kalmadıysa not
                // karantinaya (indeks dışı) alınır.
                Delta::ReceiptIssues { locator, .. } => {
                    let r = self.index_locator(&locator).map(|_| ());
                    self.settle(&locator, r, &mut counts)?;
                }
            }
        }
        publish_problems(&self.problems, std::mem::take(&mut counts.problems), !report.truncated && skip.is_empty());
        Ok(MemoryRefreshReport {
            scanned: u32::try_from(report.files_seen).unwrap_or(u32::MAX),
            changed: counts.changed,
            conflicts: counts.conflicts,
            quarantined: counts.quarantined,
            index_status: if report.truncated || !skip.is_empty() {
                MemoryIndexStatus::Degraded
            } else {
                MemoryIndexStatus::Ready
            },
        })
    }

    /// Delta sonucunu sınıflar: gerçek çakışma/karantina sayılır ve yol pasifleştirilir; altyapı
    /// hatası yukarı verilir.
    fn settle(&self, locator: &str, result: Result<(), MemoryError>, counts: &mut Counts) -> Result<(), MemoryError> {
        match result {
            Ok(()) => Ok(()),
            Err(e) if is_infra(&e) => Err(e),
            Err(e) => {
                if e == MemoryError::Quarantined {
                    counts.quarantined += 1;
                    counts.problems.push(problem(MemoryProblemKind::Quarantined, locator, MemoryProblemCode::Quarantined));
                } else {
                    counts.conflicts += 1;
                    counts.problems.push(problem(MemoryProblemKind::Conflict, locator, MemoryProblemCode::Conflict));
                }
                self.deactivate_path(locator)
            }
        }
    }

    fn reconcile_note(&self, note: &CleanNote, now: DateTime<Utc>, counts: &mut Counts) -> Result<(), MemoryError> {
        match self.item_row(&note.front.id)? {
            Some(row) if row.content_hash == note.content_hash => {
                // Çöpten geri dönen/pasif dosya: içerik aynı, yeniden indeksle (disk yeniden okunur).
                self.index_locator(&note.locator)?;
                if !row.active {
                    counts.changed += 1;
                }
                Ok(())
            }
            Some(row) => self.adopt(&note.locator, Some((row.revision, row.content_hash)), now, counts),
            None => self.adopt(&note.locator, None, now, counts),
        }
    }

    /// Dış düzenlemeyi yeni revision + makbuzla uzlaştırır ve indeksler.
    fn adopt(
        &self,
        locator: &str,
        known: Option<(Revision, Sha256Hash)>,
        now: DateTime<Utc>,
        counts: &mut Counts,
    ) -> Result<(), MemoryError> {
        match self.vault.adopt_external(locator, known, now) {
            Ok(Some(outcome)) => {
                self.index_locator(&outcome.locator)?;
                counts.changed += 1;
                Ok(())
            }
            Ok(None) => Ok(()),
            Err(VaultError::Injected(_)) => Err(MemoryError::Unavailable),
            // Tek dosyanın G/Ç sorunu (ör. düzenleyicide kilitli) tüm yenilemeyi durdurmaz.
            Err(VaultError::Io(_)) => Err(MemoryError::Conflict),
            Err(e) => Err(map_vault(&e)),
        }
    }

    fn deactivate_path(&self, locator: &str) -> Result<(), MemoryError> {
        if let Some(row) = self.item_row_by_path(locator)?
            && row.active
        {
            self.db
                .memory_deactivate_item(&row.id, row.revision, &row.content_hash)
                .map_err(|_| MemoryError::IndexUnavailable)?;
        }
        Ok(())
    }

    fn rebuild(&self) -> Result<MemoryRefreshReport, MemoryError> {
        if !self.recover_before_scan()?.is_empty() {
            // Eksik envanterle yeniden kurmak yarım işlemin notunu düşürürdü.
            return Err(MemoryError::IndexUnavailable);
        }
        let report = self.vault.scan(&[], &ScanLimits::default()).map_err(|e| map_vault(&e))?;
        if report.truncated {
            // Eksik envanterle yeniden kurmak notları sessizce düşürürdü.
            return Err(MemoryError::IndexUnavailable);
        }
        let now = Utc::now();
        let mut records = Vec::new();
        let (mut conflicts, mut quarantined) = (0u32, 0u32);
        let mut problems: Vec<MemoryProblem> = Vec::new();
        for delta in report.deltas {
            match delta {
                Delta::New { note } => {
                    let mut rec = self.record_from(&note.locator, &note.front, &note.body, &note.content_hash, None);
                    // Yalnız hiç makbuzu olmayan (elle yazılmış) not dış değişiklik olarak uzlaştırılır;
                    // tahrif edilmiş makbuzlu not aklanmaz.
                    if rec.is_err()
                        && note.front.receipts.is_empty()
                        && let Ok(Some(o)) = self.vault.adopt_external(&note.locator, None, now)
                        && let Ok(read) = self.vault.read_note(&o.locator)
                    {
                        rec = self.record_from(&read.locator, &read.front, &read.body, &read.content_hash, None);
                    }
                    match rec {
                        Ok(r) => records.push(r),
                        Err(MemoryError::Quarantined) => {
                            quarantined += 1;
                            problems.push(problem(MemoryProblemKind::Quarantined, &note.locator, MemoryProblemCode::Quarantined));
                        }
                        Err(_) => {
                            conflicts += 1;
                            problems.push(problem(MemoryProblemKind::Conflict, &note.locator, MemoryProblemCode::Conflict));
                        }
                    }
                }
                Delta::Conflict { locator, code, .. } => {
                    conflicts += 1;
                    problems.push(problem(MemoryProblemKind::Conflict, &locator, code.into()));
                }
                Delta::Quarantined { locator, code, .. } => {
                    quarantined += 1;
                    problems.push(problem(MemoryProblemKind::Quarantined, &locator, code.into()));
                }
                _ => {}
            }
        }
        let scanned = u32::try_from(report.files_seen).unwrap_or(u32::MAX);
        let changed = u32::try_from(records.len()).unwrap_or(u32::MAX);
        let evidence: Vec<MemoryItemRecord> = records.clone();
        self.db.memory_rebuild_index(records).map_err(|_| MemoryError::IndexUnavailable)?;
        for record in &evidence {
            self.sync_evidence(record, &[])?;
        }
        publish_problems(&self.problems, problems, true);
        Ok(MemoryRefreshReport { scanned, changed, conflicts, quarantined, index_status: MemoryIndexStatus::Ready })
    }
}

// -------------------------------------------------------------------------------------------
// Okuma yardımcıları
// -------------------------------------------------------------------------------------------

impl Inner {
    fn list_filtered(
        &self,
        cursor: Option<String>,
        limit: Option<u32>,
        project: Option<String>,
        memory_type: Option<MemoryType>,
    ) -> Result<MemoryPage<MemoryItemView>, MemoryError> {
        validate_page_limit(limit, MAX_PAGE_LIMIT).map_err(map_contract)?;
        if let Some(c) = &cursor {
            validate_cursor(c).map_err(map_contract)?;
        }
        let want = limit.unwrap_or(DEFAULT_PAGE_LIMIT) as usize;
        let mut out: Vec<MemoryItemView> = Vec::new();
        let mut cur = cursor;
        for _ in 0..LIST_MAX_PAGES {
            let page = self.db.memory_list(Audience::Desktop, cur.as_deref()).map_err(|e| map_anyhow(&e))?;
            let total = page.items.len();
            for (i, item) in page.items.into_iter().enumerate() {
                if project.as_deref().is_some_and(|p| item.project.as_deref() != Some(p))
                    || memory_type.is_some_and(|t| item.memory_type != t)
                {
                    continue;
                }
                out.push(item);
                if out.len() == want {
                    let more = i + 1 < total || page.next_cursor.is_some();
                    let next_cursor = more.then(|| {
                        let last = out.last().expect("öğe eklendi");
                        format!(
                            "{}|{}",
                            last.updated_at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                            last.id.as_str()
                        )
                    });
                    return Ok(MemoryPage { items: out, next_cursor });
                }
            }
            match page.next_cursor {
                Some(c) => cur = Some(c),
                None => return Ok(MemoryPage { items: out, next_cursor: None }),
            }
        }
        Ok(MemoryPage { items: out, next_cursor: cur })
    }

    fn list_suggestions(
        &self,
        status: Option<SuggestionStatus>,
        cursor: Option<String>,
        limit: Option<u32>,
    ) -> Result<MemoryPage<MemorySuggestion>, MemoryError> {
        validate_page_limit(limit, MAX_SUGGESTION_PAGE_LIMIT).map_err(map_contract)?;
        let want = limit.unwrap_or(MAX_SUGGESTION_PAGE_LIMIT) as usize;
        let parsed = match &cursor {
            Some(c) => {
                validate_cursor(c).map_err(map_contract)?;
                let (ts, id) = c.split_once('|').ok_or(MemoryError::InvalidRequest)?;
                Some((ts.to_string(), MemoryId::parse(id).map_err(map_contract)?))
            }
            None => None,
        };
        let rows = self
            .db
            .memory_list_suggestion_ids(Audience::Desktop, status, parsed.as_ref().map(|(t, i)| (t.as_str(), i)), want + 1)
            .map_err(|e| map_anyhow(&e))?;
        let more = rows.len() > want;
        let rows: Vec<_> = rows.into_iter().take(want).collect();
        let next_cursor = if more { rows.last().map(|(id, ts)| format!("{ts}|{id}")) } else { None };
        let mut items = Vec::new();
        for (id, _) in rows {
            if let Some(s) = self.db.memory_get_suggestion(&id, Audience::Desktop).map_err(|e| map_anyhow(&e))? {
                items.push(s);
            }
        }
        Ok(MemoryPage { items, next_cursor })
    }
}

/// Alanları `sanitize_untrusted` ile (tam metinde maskele, sonra kısalt) temizler.
fn sanitize_hit(mut hit: MemorySearchHit) -> (MemorySearchHit, bool) {
    use ultron_core::text_guard::sanitize_untrusted;
    let one_line = hit.item.title.split_whitespace().collect::<Vec<_>>().join(" ");
    let (title, a) = sanitize_untrusted(&one_line, ultron_core::memory::MAX_TITLE_CHARS);
    let (summary, b) = sanitize_untrusted(&hit.item.summary, ultron_core::memory::MAX_SUMMARY_CHARS);
    let (snippet, c) = sanitize_untrusted(&hit.snippet, ultron_core::memory::MAX_SNIPPET_CHARS);
    let mut d = false;
    hit.item.tags = hit
        .item
        .tags
        .iter()
        .map(|t| {
            let (t, cut) = sanitize_untrusted(t, ultron_core::memory::MAX_TAG_CHARS);
            d |= cut;
            t
        })
        .collect();
    hit.item.project = hit.item.project.take().map(|p| {
        let (p, cut) = sanitize_untrusted(&p, ultron_core::memory::MAX_PROJECT_CHARS);
        d |= cut;
        p
    });
    hit.item.title = title;
    hit.item.summary = summary;
    hit.snippet = snippet;
    (hit, a || b || c || d)
}

/// UTF-8 sınırında en çok `max_bytes` bayta kırpar.
fn clip_bytes(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut end = max_bytes;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

/// Zarf (çit/atıf) için ayrılan sabit üst tahmin (bayt).
const ENVELOPE_BYTES: usize = 256;

/// Motor bağlamı: bütçe SINIRLI (ilk öğe dahil), kimlik/revision/makbuz atıflı ham madde. Makbuzlar
/// yalnız kitle yeniden doğrulanıp revision eşleştikten sonra okunur.
fn build_context(
    db: &Db,
    hits: Vec<MemorySearchHit>,
    audience: Audience,
    scope: Option<&str>,
) -> Result<MemoryContext, MemoryError> {
    let budget = MemoryBudget { max_tokens: ENGINE_MAX_TOKENS, max_chars: ENGINE_MAX_CHARS };
    let mut items = Vec::new();
    let (mut used_chars, mut used_bytes, mut truncated) = (0usize, 0usize, false);
    for hit in hits {
        // Motora giden her alan KIRPMADAN ÖNCE tam metinde temizlenir (normalize + sır maskesi +
        // yapısal taklit etkisizleştirme); ham ya da ön-kırpılmış metin motora gitmez.
        let (hit, cut) = sanitize_hit(hit);
        // Kitle ve revision yeniden doğrulanır (arama ile makbuz okuma arasında yetki değişmiş olabilir).
        // Kitle ve proje SQL'de uygulanır (`memory_get_scoped`); makbuzlar yalnız izinli kayıt için okunur.
        let Some(detail) = db.memory_get_scoped(&hit.item.id, audience, scope).map_err(|e| map_anyhow(&e))? else { continue };
        if detail.item.revision != hit.item.revision {
            continue;
        }
        let receipts: Vec<Sha256Hash> = detail.receipts.iter().map(|r| r.hash.clone()).collect();
        let fixed = hit.item.title.len() + receipts.len() * 71 + ENVELOPE_BYTES;
        let byte_room = (budget.max_tokens as usize).saturating_sub(used_bytes);
        let char_room = (budget.max_chars as usize).saturating_sub(used_chars);
        if fixed > byte_room || hit.item.title.chars().count() > char_room {
            truncated = true;
            break;
        }
        let mut room = byte_room - fixed;
        let summary = clip_bytes(&hit.item.summary, room);
        room -= summary.len();
        let snippet = clip_bytes(&hit.snippet, room);
        let mut item_truncated = cut || summary.len() < hit.item.summary.len() || snippet.len() < hit.snippet.len();
        // Karakter bütçesi.
        let mut chars = hit.item.title.chars().count() + summary.chars().count() + snippet.chars().count();
        let (summary, snippet) = if chars > char_room {
            item_truncated = true;
            let keep = char_room.saturating_sub(hit.item.title.chars().count());
            let summary: String = summary.chars().take(keep).collect();
            let rest = keep.saturating_sub(summary.chars().count());
            let snippet: String = snippet.chars().take(rest).collect();
            chars = hit.item.title.chars().count() + summary.chars().count() + snippet.chars().count();
            (summary, snippet)
        } else {
            (summary, snippet)
        };
        used_chars += chars;
        used_bytes += hit.item.title.len() + summary.len() + snippet.len() + receipts.len() * 71 + ENVELOPE_BYTES;
        truncated |= item_truncated;
        items.push(MemoryContextItem {
            item_id: hit.item.id.clone(),
            revision: hit.item.revision,
            title: hit.item.title.clone(),
            summary,
            snippet,
            receipts,
            index_state: hit.item.index_state,
            truncated: item_truncated,
        });
    }
    let used_chars = u32::try_from(used_chars).unwrap_or(u32::MAX);
    let tokens = u32::try_from(used_bytes).unwrap_or(u32::MAX);
    Ok(MemoryContext { items, truncated, budget, used_chars, token_upper_bound: tokens })
}

// -------------------------------------------------------------------------------------------
// Arayüz uygulamaları
// -------------------------------------------------------------------------------------------

impl MemoryApplication for MemoryService {
    fn list(
        &self,
        cursor: Option<String>,
        limit: Option<u32>,
        project: Option<String>,
        memory_type: Option<MemoryType>,
    ) -> BoxFuture<'_, Result<MemoryPage<MemoryItemView>, MemoryError>> {
        Box::pin(async move {
            authorize(MemoryCaller::Desktop, MemoryOp::List)?;
            if let Some(p) = &project {
                validate_project_name(p).map_err(map_contract)?;
            }
            self.blocking(move |s| s.list_filtered(cursor, limit, project, memory_type)).await
        })
    }

    fn get(&self, id: MemoryId) -> BoxFuture<'_, Result<MemoryItemDetail, MemoryError>> {
        Box::pin(async move {
            authorize(MemoryCaller::Desktop, MemoryOp::Get)?;
            self.blocking(move |s| s.detail(&id)).await
        })
    }

    fn search(
        &self,
        query: String,
        project: Option<String>,
        limit: Option<u32>,
    ) -> BoxFuture<'_, Result<MemoryPage<MemorySearchHit>, MemoryError>> {
        Box::pin(async move {
            let audience = authorize(MemoryCaller::Desktop, MemoryOp::Search)?;
            validate_query(&query).map_err(map_contract)?;
            validate_page_limit(limit, MAX_PAGE_LIMIT).map_err(map_contract)?;
            if let Some(p) = &project {
                validate_project_name(p).map_err(map_contract)?;
            }
            self.blocking(move |s| {
                s.db.memory_search(&query, audience, project.as_deref(), limit, None).map_err(|e| map_anyhow(&e))
            })
            .await
        })
    }

    fn capture(&self, request: MemoryCaptureRequest) -> BoxFuture<'_, Result<MemoryItemDetail, MemoryError>> {
        Box::pin(async move {
            authorize(MemoryCaller::Desktop, MemoryOp::Capture)?;
            request.validate().map_err(map_contract)?;
            let mut request = request;
            request.request_id = check_request_id(&request.request_id)?;
            let fingerprint = capture_fingerprint(&request).map_err(map_contract)?;
            self.blocking(move |s| {
                let _guard = s.lock()?;
                s.capture(CaptureParams {
                    request_id: request.request_id,
                    source: OperationSource::Desktop,
                    fingerprint,
                    text: request.text,
                    title: request.title,
                    project: request.project,
                    tags: request.tags,
                    event_source: request.chat_ref.map(|c| SourceRef::Event {
                        chat_id: c.chat_id,
                        seq_from: c.seq_from,
                        seq_to: c.seq_to,
                    }),
                })
            })
            .await
        })
    }

    fn update(&self, request: MemoryUpdateRequest) -> BoxFuture<'_, Result<MemoryItemDetail, MemoryError>> {
        Box::pin(async move {
            authorize(MemoryCaller::Desktop, MemoryOp::Update)?;
            self.blocking(move |s| {
                let _guard = s.lock()?;
                s.update(request)
            })
            .await
        })
    }

    fn delete(
        &self,
        request_id: String,
        id: MemoryId,
        expected_revision: Revision,
    ) -> BoxFuture<'_, Result<(), MemoryError>> {
        Box::pin(async move {
            authorize(MemoryCaller::Desktop, MemoryOp::Delete)?;
            self.blocking(move |s| {
                let _guard = s.lock()?;
                s.delete(&request_id, &id, expected_revision)
            })
            .await
        })
    }

    fn suggestions(
        &self,
        status: Option<SuggestionStatus>,
        cursor: Option<String>,
        limit: Option<u32>,
    ) -> BoxFuture<'_, Result<MemoryPage<MemorySuggestion>, MemoryError>> {
        Box::pin(async move {
            authorize(MemoryCaller::Desktop, MemoryOp::ListSuggestions)?;
            self.blocking(move |s| s.list_suggestions(status, cursor, limit)).await
        })
    }

    fn resolve_suggestion(
        &self,
        request_id: String,
        id: MemoryId,
        accept: bool,
        expected_candidate_hash: Sha256Hash,
    ) -> BoxFuture<'_, Result<MemorySuggestion, MemoryError>> {
        Box::pin(async move {
            self.blocking(move |s| {
                let _guard = s.lock()?;
                s.resolve_suggestion(
                    OperationSource::Desktop,
                    Audience::Desktop,
                    &request_id,
                    &id,
                    accept,
                    &expected_candidate_hash,
                )
            })
            .await
        })
    }

    fn problems(&self) -> BoxFuture<'_, Result<MemoryProblemList, MemoryError>> {
        Box::pin(async move {
            authorize(MemoryCaller::Desktop, MemoryOp::List)?;
            self.inner.problems.lock().map(|list| list.clone()).map_err(|_| MemoryError::Unavailable)
        })
    }

    fn changes_since(
        &self,
        cursor: Option<i64>,
        limit: Option<u32>,
    ) -> BoxFuture<'_, Result<MemoryChangePage, MemoryError>> {
        Box::pin(async move {
            authorize(MemoryCaller::Desktop, MemoryOp::List)?;
            self.blocking(move |s| {
                let Some(cursor) = cursor else {
                    let head = s.db.memory_changes_head(Audience::Desktop).map_err(|e| map_anyhow(&e))?;
                    return Ok(MemoryChangePage { changes: Vec::new(), next_cursor: head });
                };
                if cursor < 0 {
                    return Err(MemoryError::InvalidRequest);
                }
                let changes = s
                    .db
                    .memory_changes_since(Audience::Desktop, cursor, limit)
                    .map_err(|e| map_anyhow(&e))?;
                let next_cursor = changes.last().map_or(cursor, |c| c.cursor);
                Ok(MemoryChangePage { changes, next_cursor })
            })
            .await
        })
    }

    fn refresh(&self, request_id: String) -> BoxFuture<'_, Result<MemoryRefreshReport, MemoryError>> {
        Box::pin(async move {
            authorize(MemoryCaller::Desktop, MemoryOp::Refresh)?;
            check_request_id(&request_id)?;
            self.blocking(|s| {
                let _guard = s.lock()?;
                s.refresh()
            })
            .await
        })
    }

    fn shadow_report(
        &self,
        since_days: Option<u32>,
        from: Option<String>,
        to: Option<String>,
    ) -> BoxFuture<'_, Result<ShadowReport, MemoryError>> {
        Box::pin(async move {
            authorize(MemoryCaller::Desktop, MemoryOp::ShadowReport)?;
            let db = self.inner.db.clone();
            tokio::task::spawn_blocking(move || {
                ultron_core::shadow_report::report_from_db(&db, since_days, from.as_deref(), to.as_deref(), Utc::now())
            })
            .await
            .map_err(|_| MemoryError::Unavailable)?
            // Pencere ayrıştırma hatası da güvenli genel hata olarak döner (ham metin yok).
            .map_err(|_| MemoryError::InvalidRequest)
        })
    }
}

/// Telegram'a yalnız kimlik/durum döner: not sonradan masaüstünde düzenlenip gizlileşse bile
/// (replay yolu dahil) başlık/özet/etiket/proje Telegram'a sızmaz.
fn telegram_safe_view(mut item: MemoryItemView) -> MemoryItemView {
    item.title = "Not kaydedildi".to_string();
    item.summary = String::new();
    item.tags = Vec::new();
    item.project = None;
    item
}

/// Telegram yanıtı aday içeriğini TAŞIMAZ: yalnız öneri kimliği (yeni-not önerisinde sonuç not
/// kimliği ile aynıdır), aday hash'i, durum ve karar bilgisi. Başlık/özet/gövde/etiket/proje boş.
fn telegram_safe_suggestion(s: MemorySuggestion) -> MemorySuggestion {
    MemorySuggestion {
        id: s.id,
        chat_id: String::new(),
        logical_turn_id: String::new(),
        end_seq: 0,
        candidate: ultron_core::memory::SuggestionCandidate {
            target: s.candidate.target,
            memory_type: s.candidate.memory_type,
            title: "Not önerisi".to_string(),
            summary: String::new(),
            body: String::new(),
            tags: Vec::new(),
            project: None,
        },
        candidate_hash: s.candidate_hash,
        receipts: Vec::new(),
        status: s.status,
        created_at: s.created_at,
        decided_at: s.decided_at,
        decided_by: s.decided_by,
    }
}

impl MemoryService {
    /// Savunma derinliği: ağ geçidi süzgecinden bağımsız olarak özel sohbet + izinli kullanıcı.
    fn check_telegram(&self, caller: TelegramCaller) -> Result<(), MemoryError> {
        let TelegramCaller { user_id, private_chat_id } = caller;
        let allowed = user_id > 0
            && user_id == private_chat_id
            && match self.inner.live_allow.get() {
                Some(settings) => settings.read().is_ok_and(|cfg| cfg.validate().is_ok() && cfg.allowed_user_ids.contains(&user_id)),
                None => self.inner.telegram_user_id == Some(user_id),
            };
        match allowed {
            true => Ok(()),
            false => Err(MemoryError::Unauthorized(ultron_core::memory::AuthzDenied::NotAllowed)),
        }
    }
}

impl MemoryTelegramPort for MemoryService {
    fn capture_memory(&self, caller: TelegramCaller, request: TelegramCaptureRequest) -> BoxFuture<'_, Result<MemoryItemView, MemoryError>> {
        Box::pin(async move {
            self.check_telegram(caller)?;
            authorize(MemoryCaller::Telegram, MemoryOp::Capture)?;
            request.validate().map_err(map_contract)?;
            // Sahte/boş güncelleme kimliği: Telegram güncelleme kimlikleri pozitiftir.
            if request.update.update_id <= 0 {
                return Err(MemoryError::InvalidRequest);
            }
            let fingerprint = telegram_capture_fingerprint(&request).map_err(map_contract)?;
            // Etkin işlem kimliği güncellemeye bağlıdır: aynı update başka istek kimliğiyle/içerikle
            // tekrar gelirse parmak izi uyuşmaz (replay/spoof reddi), aynıysa ilk sonuç döner.
            let effective_id = format!("tg-{}", request.update.update_id);
            let detail = self
                .blocking(move |s| {
                    let _guard = s.lock()?;
                    s.capture(CaptureParams {
                        request_id: effective_id,
                        source: OperationSource::Telegram,
                        fingerprint,
                        text: request.text,
                        title: None,
                        project: None,
                        tags: Vec::new(),
                        event_source: None,
                    })
                })
                .await?;
            Ok(telegram_safe_view(detail.item))
        })
    }

    fn search_memory(&self, caller: TelegramCaller, query: String, limit: Option<u32>) -> BoxFuture<'_, Result<Vec<MemorySearchHit>, MemoryError>> {
        Box::pin(async move {
            self.check_telegram(caller)?;
            let audience = authorize(MemoryCaller::Telegram, MemoryOp::Search)?;
            validate_query(&query).map_err(map_contract)?;
            validate_page_limit(limit, ENGINE_MAX_LIMIT).map_err(map_contract)?;
            self.blocking(move |s| {
                let page = s.db.memory_search(&query, audience, None, limit, None).map_err(|e| map_anyhow(&e))?;
                // Telegram'a yalnız temizlenmiş alanlar gider: DB'nin ön-kırpılmış önizlemesi DEĞİL, tam
                // saklı gövde (kitle SQL'de yeniden uygulanır), tam metinde temizlenip sonra kısaltılır.
                let mut out = Vec::new();
                for hit in page.items {
                    let Some(detail) =
                        s.db.memory_get_scoped(&hit.item.id, audience, None).map_err(|e| map_anyhow(&e))?
                    else {
                        continue;
                    };
                    let safe = MemorySearchHit { snippet: detail.body.clone(), item: detail.item };
                    out.push(sanitize_hit(safe).0);
                }
                Ok(out)
            })
            .await
        })
    }

    fn resolve_memory_suggestion(
        &self,
        caller: TelegramCaller,
        request_id: String,
        id: MemoryId,
        accept: bool,
        expected_candidate_hash: Sha256Hash,
    ) -> BoxFuture<'_, Result<MemorySuggestion, MemoryError>> {
        Box::pin(async move {
            self.check_telegram(caller)?;
            self.blocking(move |s| {
                let _guard = s.lock()?;
                s.resolve_suggestion(
                    OperationSource::Telegram,
                    Audience::Telegram,
                    &request_id,
                    &id,
                    accept,
                    &expected_candidate_hash,
                )
                .map(telegram_safe_suggestion)
            })
            .await
        })
    }

    fn confirm_pending(&self, caller: TelegramCaller, ids: Vec<MemoryId>) -> BoxFuture<'_, Result<Vec<MemoryId>, MemoryError>> {
        Box::pin(async move {
            self.check_telegram(caller)?;
            if ids.len() > 256 {
                return Err(MemoryError::InvalidRequest);
            }
            self.blocking(move |s| {
                s.db.memory_pending_suggestion_ids_among(Audience::Telegram, &ids).map_err(|e| map_anyhow(&e))
            })
            .await
        })
    }

    fn pending_suggestions(&self, caller: TelegramCaller, exclude: Vec<MemoryId>) -> BoxFuture<'_, Result<Vec<PendingSuggestionRef>, MemoryError>> {
        Box::pin(async move {
            self.check_telegram(caller)?;
            if exclude.len() > 1024 {
                return Err(MemoryError::InvalidRequest);
            }
            self.blocking(move |s| {
                // Uygunluk (bekleyen + yeni not) ve dışlama kümesi SQL'de LIMIT'ten önce uygulanır;
                // tarama tavanı yoktur. Aday içeriği okunmaz: yalnız kimlik ve hash döner.
                let ids = s
                    .db
                    .memory_pending_new_suggestion_ids(Audience::Telegram, &exclude, 10)
                    .map_err(|e| map_anyhow(&e))?;
                let mut out = Vec::new();
                for id in ids {
                    let Some(sug) = s.db.memory_get_suggestion(&id, Audience::Telegram).map_err(|e| map_anyhow(&e))? else {
                        continue;
                    };
                    if sug.status == SuggestionStatus::Pending && !sug.candidate.modifies_existing() {
                        out.push(PendingSuggestionRef { id: sug.id, candidate_hash: sug.candidate_hash });
                    }
                }
                Ok(out)
            })
            .await
        })
    }
}

impl MemoryToolPort for MemoryService {
    fn memory_search<'a>(
        &'a self,
        turn_token: &'a str,
        query: String,
        limit: Option<u32>,
    ) -> BoxFuture<'a, Result<MemoryContext, MemoryError>> {
        Box::pin(async move {
            let grant = turn_grant::resolve(turn_token);
            let audience = authorize(MemoryCaller::Engine { live_turn_token: grant.is_some() }, MemoryOp::Search)?;
            let grant = grant.ok_or(MemoryError::Unauthorized(ultron_core::memory::AuthzDenied::TokenRequired))?;
            validate_query(&query).map_err(map_contract)?;
            validate_page_limit(limit, ENGINE_MAX_LIMIT).map_err(map_contract)?;
            let limit = limit.unwrap_or(ENGINE_DEFAULT_LIMIT) as usize;
            self.blocking(move |s| {
                // Proje kapsamı istekten değil, turun sohbetinden daemon tarafından çözülür.
                let scope = grant.project.clone();
                // Aynı getirme hattı (retrieval): temizleme, bütçe ve çit; motor kitlesi zorunlu.
                let ctx = ultron_core::memory::retrieval::retrieve_engine(
                    &s.db,
                    &query,
                    audience,
                    scope.as_deref(),
                    limit,
                    ultron_core::memory::retrieval::default_budget(),
                )
                .map_err(|e| map_anyhow(&e))?;
                Ok(ctx.into_inner())
            })
            .await
        })
    }

    fn memory_get<'a>(&'a self, turn_token: &'a str, id: MemoryId) -> BoxFuture<'a, Result<MemoryContext, MemoryError>> {
        Box::pin(async move {
            let grant = turn_grant::resolve(turn_token);
            let audience = authorize(MemoryCaller::Engine { live_turn_token: grant.is_some() }, MemoryOp::Get)?;
            let grant = grant.ok_or(MemoryError::Unauthorized(ultron_core::memory::AuthzDenied::TokenRequired))?;
            self.blocking(move |s| {
                let scope = grant.project.clone();
                // Kitle ve proje SQL'de uygulanır; varlık sızmaz: görünmüyorsa NotFound.
                let detail = s
                    .db
                    .memory_get_scoped(&id, audience, scope.as_deref())
                    .map_err(|e| map_anyhow(&e))?
                    .ok_or(MemoryError::NotFound)?;
                let hit = MemorySearchHit { item: detail.item.clone(), snippet: snippet_of(&detail) };
                build_context(&s.db, vec![hit], audience, scope.as_deref())
            })
            .await
        })
    }
}

fn snippet_of(detail: &MemoryItemDetail) -> String {
    // Tam gövde: kırpma `sanitize_hit` içinde, maskelemeden SONRA yapılır.
    detail.body.clone()
}

impl ChatRefVerifier for MemoryService {
    fn verify(&self, chat_ref: &ChatRef) -> BoxFuture<'_, Result<(), MemoryError>> {
        let chat_ref = chat_ref.clone();
        Box::pin(async move {
            chat_ref.validate().map_err(map_contract)?;
            self.blocking(move |s| {
                if s.chat_range_exists(&chat_ref.chat_id, chat_ref.seq_from, chat_ref.seq_to)? {
                    Ok(())
                } else {
                    Err(MemoryError::NotFound)
                }
            })
            .await
        })
    }
}
