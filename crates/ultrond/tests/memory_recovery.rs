//! Çökme/uzlaştırma: disk commit ile DB indeksi arasındaki aralar, yeniden kurulum (Aşama 5a, Task 6).
//! Yalnız sentetik veri, geçici kasa ve DB. Çökme, kasa `FaultHook`'u ve doğrudan `Db` işlem
//! kayıtlarıyla kurulur; servis içinde üretim derlemesine giren bir hata enjeksiyonu yoktur.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::Utc;
use tempfile::TempDir;
use ultron_core::db::{Db, StoredEvent};
use ultron_core::events::EngineEvent;
use ultron_core::memory::suggestions::store_candidates;
use ultron_core::memory::vault::{FaultAction, FaultPoint, Vault};
use ultron_core::memory::{
    MemoryCaptureRequest, MemoryId, MemoryOperation, MemoryOperationKind, MemoryOperationState,
    MemoryPatch, MemorySuggestion, MemoryUpdateRequest, OperationSource, SuggestionStatus,
};
use ultron_core::summarizer::RawCandidate;
use ultron_core::trash::Trash;
use ultron_core::Paths;
use ultrond::memory_contracts::{MemoryApplication, MemoryError};
use ultrond::memory_service::{MemoryService, MemoryServiceConfig, delete_fingerprint, update_fingerprint};

struct Env {
    _tmp: TempDir,
    paths: Paths,
    root: PathBuf,
}

fn env() -> Env {
    let tmp = TempDir::new().unwrap();
    let base = std::fs::canonicalize(tmp.path()).unwrap();
    let paths = Paths::from_root(base.join("ultron"));
    paths.ensure().unwrap();
    let root = base.join("brain");
    Env { _tmp: tmp, paths, root }
}

/// "Yeniden başlatma": DB ve kasa baştan açılır. `vault_fault`: kasa commit hattında çökme.
fn boot(e: &Env, vault_fault: Option<FaultPoint>) -> (MemoryService, Arc<Db>) {
    let db = Arc::new(Db::open(&e.paths.db).unwrap());
    let mut vault = Vault::open(&e.root, &e.paths).unwrap();
    if let Some(point) = vault_fault {
        vault = vault.with_fault_hook(Arc::new(move |p| if p == point { FaultAction::Crash } else { FaultAction::Proceed }));
    }
    let svc = MemoryService::new(MemoryServiceConfig {
        db: db.clone(),
        vault,
        trash: Trash::new(&e.paths),
        telegram_user_id: None,
    });
    (svc, db)
}

fn cap(id: &str, text: &str) -> MemoryCaptureRequest {
    MemoryCaptureRequest { request_id: id.into(), text: text.into(), title: None, project: None, tags: vec![], chat_ref: None }
}

fn stored(seq: i64, ev: EngineEvent) -> StoredEvent {
    let payload = serde_json::to_value(&ev).unwrap();
    let kind = payload["type"].as_str().unwrap().to_string();
    StoredEvent { id: format!("e{seq}"), chat_id: "chat-1".into(), session_id: None, seq, ts: Utc::now(), kind, payload }
}

async fn seed_suggestions(db: &Db, svc: &MemoryService, titles: &[&str]) -> Vec<MemorySuggestion> {
    db.insert_chat("chat-1", None, "t", Utc::now()).unwrap();
    let events = vec![
        stored(1, EngineEvent::UserText { text: "Kuralları not al".into() }),
        stored(2, EngineEvent::AssistantText { text: "Tamam".into() }),
    ];
    for ev in &events {
        db.insert_event(ev).unwrap();
    }
    let raws: Vec<RawCandidate> = titles
        .iter()
        .map(|t| RawCandidate {
            memory_type: Some("rule".into()),
            title: Some((*t).into()),
            summary: Some(format!("{t} özeti")),
            body: Some(format!("{t} gövdesi")),
            tags: Some(vec![]),
            source_seq: Some(vec![1]),
        })
        .collect();
    store_candidates(db, "chat-1", "turn-1", 2, &events, &raws).unwrap();
    svc.suggestions(Some(SuggestionStatus::Pending), None, None).await.unwrap().items
}

fn md_count(root: &Path, dir: &str) -> usize {
    std::fs::read_dir(root.join(dir)).map(|d| d.filter_map(Result::ok).filter(|f| f.path().extension().is_some_and(|x| x == "md")).count()).unwrap_or(0)
}

fn pending_op(db: &Db, request_id: &str, hash: ultron_core::memory::Sha256Hash, kind: MemoryOperationKind, target: MemoryId, rev: Option<u64>) {
    let op = MemoryOperation {
        request_id: request_id.into(),
        request_hash: hash,
        source: OperationSource::Desktop,
        kind,
        target_id: Some(target),
        expected_revision: rev.map(|r| ultron_core::memory::Revision::new(r).unwrap()),
        state: MemoryOperationState::Pending,
        result_revision: None,
        content_hash: None,
        receipt_hash: None,
    };
    db.memory_begin_operation(&op).unwrap();
}

fn only_note(root: &Path, dir: &str) -> PathBuf {
    std::fs::read_dir(root.join(dir)).unwrap().filter_map(Result::ok).map(|f| f.path()).find(|p| p.extension().is_some_and(|x| x == "md")).unwrap()
}

#[tokio::test]
async fn capture_crash_after_rename_is_recovered_on_restart() {
    let e = env();
    let (svc, _db) = boot(&e, Some(FaultPoint::AfterRename));
    assert!(svc.capture(cap("rc-1", "kurtarilacak kalem")).await.is_err());
    assert_eq!(md_count(&e.root, "inbox"), 1, "disk commit oldu");
    drop(svc);
    let (svc2, _db2) = boot(&e, None);
    assert!(svc2.search("kurtarilacak".into(), None, None).await.unwrap().items.is_empty());
    let report = svc2.recover_on_startup().await.unwrap();
    assert_eq!((report.completed, report.failed, report.deferred), (1, 0, 0));
    let hits = svc2.search("kurtarilacak".into(), None, None).await.unwrap();
    assert_eq!(hits.items.len(), 1);
    // İstemcinin aynı request_id ile yeniden denemesi aynı notu verir; ikinci not yok.
    let again = svc2.capture(cap("rc-1", "kurtarilacak kalem")).await.unwrap();
    assert_eq!(again.item.id, hits.items[0].item.id);
    assert_eq!(md_count(&e.root, "inbox"), 1);
    let r2 = svc2.recover_on_startup().await.unwrap();
    assert_eq!((r2.completed, r2.failed, r2.deferred), (0, 0, 0));
}

#[tokio::test]
async fn crash_before_rename_leaves_no_note_and_op_fails_cleanly() {
    let e = env();
    let (svc, _db) = boot(&e, Some(FaultPoint::AfterTempSync));
    assert!(svc.capture(cap("rc-2", "yarim kalan not")).await.is_err());
    drop(svc);
    let (svc2, _db2) = boot(&e, None);
    let report = svc2.recover_on_startup().await.unwrap();
    assert_eq!((report.completed, report.failed), (0, 1));
    assert_eq!(md_count(&e.root, "inbox"), 0);
    assert!(svc2.search("yarim".into(), None, None).await.unwrap().items.is_empty());
}

#[tokio::test]
async fn update_crash_is_recovered_to_the_committed_revision() {
    let e = env();
    let (svc, _db) = boot(&e, None);
    let d = svc.capture(cap("ru-0", "guncelleme oncesi")).await.unwrap();
    drop(svc);
    let (svc, _db) = boot(&e, Some(FaultPoint::AfterRename));
    let req = MemoryUpdateRequest {
        request_id: "ru-1".into(),
        id: d.item.id.clone(),
        expected_revision: d.item.revision,
        patch: MemoryPatch { body: Some("guncelleme sonrasi".into()), ..MemoryPatch::default() },
    };
    assert!(svc.update(req.clone()).await.is_err());
    drop(svc);
    let (svc2, _db2) = boot(&e, None);
    assert_eq!(svc2.get(d.item.id.clone()).await.unwrap().item.revision.get(), 1);
    let report = svc2.recover_on_startup().await.unwrap();
    assert_eq!(report.completed, 1);
    let after = svc2.get(d.item.id.clone()).await.unwrap();
    assert_eq!(after.item.revision.get(), 2);
    assert_eq!(after.body, "guncelleme sonrasi");
    assert_eq!(svc2.update(req).await.unwrap().item.revision.get(), 2);
}

#[tokio::test]
async fn accept_crash_finishes_with_same_note_id_and_decision_on_restart() {
    let e = env();
    let (svc, db) = boot(&e, None);
    let sug = seed_suggestions(&db, &svc, &["kurtar-kabul"]).await.remove(0);
    drop(svc);
    drop(db);
    let (svc, _db) = boot(&e, Some(FaultPoint::AfterRename));
    assert!(svc.resolve_suggestion("acc-1".into(), sug.id.clone(), true, sug.candidate_hash.clone()).await.is_err());
    assert_eq!(md_count(&e.root, "me"), 1);
    drop(svc);
    let (svc2, _db2) = boot(&e, None);
    let pending = svc2.suggestions(Some(SuggestionStatus::Pending), None, None).await.unwrap();
    assert_eq!(pending.items.len(), 1);
    assert!(svc2.get(sug.id.clone()).await.is_err());
    let report = svc2.recover_on_startup().await.unwrap();
    assert_eq!(report.completed, 1);
    let note = svc2.get(sug.id.clone()).await.unwrap();
    assert_eq!(note.receipts[0].hash, sug.receipts[0]);
    let accepted = svc2.suggestions(Some(SuggestionStatus::Accepted), None, None).await.unwrap();
    assert_eq!(accepted.items.len(), 1);
    let again = svc2.resolve_suggestion("acc-1".into(), sug.id.clone(), true, sug.candidate_hash.clone()).await.unwrap();
    assert_eq!(again.status, SuggestionStatus::Accepted);
    assert_eq!(md_count(&e.root, "me"), 1);
}

#[tokio::test]
async fn reject_after_a_pending_accept_cannot_turn_a_rejected_suggestion_into_a_note() {
    let e = env();
    let (svc, db) = boot(&e, None);
    let sug = seed_suggestions(&db, &svc, &["ret-yarisi"]).await.remove(0);
    drop((svc, db));
    let (svc, _db) = boot(&e, Some(FaultPoint::AfterRename));
    assert!(svc.resolve_suggestion("acc-1".into(), sug.id.clone(), true, sug.candidate_hash.clone()).await.is_err());
    drop(svc);
    // Kurtarma çalışmadan ret gelir: bekleyen kabul ÖNCE sonuçlanır; karar tutarlı kalır.
    let (svc2, _db2) = boot(&e, None);
    let r = svc2.resolve_suggestion("rj-1".into(), sug.id.clone(), false, sug.candidate_hash.clone()).await.unwrap();
    assert_eq!(r.status, SuggestionStatus::Accepted, "ilk (kasaya yazılmış) karar kazanır");
    assert!(svc2.get(sug.id.clone()).await.is_ok());
    assert!(svc2.suggestions(Some(SuggestionStatus::Rejected), None, None).await.unwrap().items.is_empty());
    assert_eq!(md_count(&e.root, "me"), 1);
}

#[tokio::test]
async fn accept_with_a_new_request_id_after_a_pending_accept_is_not_a_conflict() {
    let e = env();
    let (svc, db) = boot(&e, None);
    let sug = seed_suggestions(&db, &svc, &["yeni-kimlik"]).await.remove(0);
    drop((svc, db));
    let (svc, _db) = boot(&e, Some(FaultPoint::AfterRename));
    assert!(svc.resolve_suggestion("acc-1".into(), sug.id.clone(), true, sug.candidate_hash.clone()).await.is_err());
    drop(svc);
    let (svc2, _db2) = boot(&e, None);
    let r = svc2.resolve_suggestion("acc-2".into(), sug.id.clone(), true, sug.candidate_hash.clone()).await.unwrap();
    assert_eq!(r.status, SuggestionStatus::Accepted);
    assert!(svc2.suggestions(Some(SuggestionStatus::Conflict), None, None).await.unwrap().items.is_empty());
    assert_eq!(md_count(&e.root, "me"), 1);
}

#[tokio::test]
async fn delete_crash_after_trash_is_recovered_as_inactive() {
    let e = env();
    let (svc, db) = boot(&e, None);
    let d = svc.capture(cap("rd-0", "silinirken coken not")).await.unwrap();
    // Süreç: op kaydı yazıldı, not Trash'e taşındı, DB güncellenmeden öldü.
    pending_op(
        &db,
        "rd-1",
        delete_fingerprint(&d.item.id, d.item.revision).unwrap(),
        MemoryOperationKind::Delete,
        d.item.id.clone(),
        Some(d.item.revision.get()),
    );
    let vault = Vault::open(&e.root, &e.paths).unwrap();
    vault.delete_to_trash(&Trash::new(&e.paths), &format!("inbox/{}.md", d.item.id), None).unwrap();
    drop((svc, db));
    let (svc2, _db2) = boot(&e, None);
    assert_eq!(svc2.search("coken".into(), None, None).await.unwrap().items.len(), 1, "kurtarma öncesi eski önbellek");
    let report = svc2.recover_on_startup().await.unwrap();
    assert_eq!(report.completed, 1);
    assert!(svc2.search("coken".into(), None, None).await.unwrap().items.is_empty());
    assert_eq!(svc2.get(d.item.id).await.unwrap_err(), MemoryError::NotFound);
}

#[tokio::test]
async fn delete_recovery_requires_trash_evidence_not_just_a_missing_file() {
    let e = env();
    let (svc, db) = boot(&e, None);
    let d = svc.capture(cap("rd2-0", "kendiliginden kaybolan not")).await.unwrap();
    pending_op(&db, "rd2-1", delete_fingerprint(&d.item.id, d.item.revision).unwrap(), MemoryOperationKind::Delete, d.item.id.clone(), Some(1));
    std::fs::remove_file(e.root.join("inbox").join(format!("{}.md", d.item.id))).unwrap();
    drop((svc, db));
    let (svc2, _db2) = boot(&e, None);
    let report = svc2.recover_on_startup().await.unwrap();
    assert_eq!((report.completed, report.failed), (0, 1), "Trash kaydı yok: silme kanıtlanamadı");
}

#[tokio::test]
async fn recovery_does_not_index_a_note_that_gained_a_secret_before_restart() {
    let e = env();
    let (svc, _db) = boot(&e, Some(FaultPoint::AfterRename));
    assert!(svc.capture(cap("sr-1", "sirsiz baslangic kalem")).await.is_err());
    drop(svc);
    let note = only_note(&e.root, "inbox");
    let mut text = std::fs::read_to_string(&note).unwrap();
    text.push_str("\napi_key = sk-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n");
    std::fs::write(&note, text).unwrap();
    let (svc2, _db2) = boot(&e, None);
    let report = svc2.recover_on_startup().await.unwrap();
    assert_eq!((report.completed, report.failed), (0, 1));
    assert!(svc2.search("baslangic".into(), None, None).await.unwrap().items.is_empty());
    assert!(svc2.search("aaaaaaaaaa".into(), None, None).await.unwrap().items.is_empty());
}

#[tokio::test]
async fn recovery_does_not_treat_an_external_edit_as_the_pending_update() {
    let e = env();
    let (svc, db) = boot(&e, None);
    let d = svc.capture(cap("ev-0", "dis duzenleme oncesi")).await.unwrap();
    // Dış düzenleme + yenileme: revision 2 (bizim işlemimizden değil).
    let path = e.root.join("inbox").join(format!("{}.md", d.item.id));
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, text.replace("oncesi", "sonrasi")).unwrap();
    svc.refresh("ev-rf".into()).await.unwrap();
    assert_eq!(svc.get(d.item.id.clone()).await.unwrap().item.revision.get(), 2);
    // Hiç uygulanmamış bekleyen güncelleme (expected_revision=1).
    let req = MemoryUpdateRequest {
        request_id: "ev-1".into(),
        id: d.item.id.clone(),
        expected_revision: d.item.revision,
        patch: MemoryPatch { body: Some("hic uygulanmayan duzenleme".into()), ..MemoryPatch::default() },
    };
    pending_op(&db, "ev-1", update_fingerprint(&req).unwrap(), MemoryOperationKind::Update, d.item.id.clone(), Some(1));
    drop((svc, db));
    let (svc2, _db2) = boot(&e, None);
    let report = svc2.recover_on_startup().await.unwrap();
    assert_eq!((report.completed, report.failed), (0, 1), "revision artışı tek başına kanıt değildir");
    assert!(!svc2.get(d.item.id).await.unwrap().body.contains("hic uygulanmayan"));
}

fn junk_files(root: &Path, n: usize) {
    std::fs::create_dir_all(root.join("inbox")).unwrap();
    for i in 0..n {
        std::fs::write(root.join("inbox").join(format!("j{i}.md")), "x").unwrap();
    }
}

#[tokio::test]
async fn truncated_scan_defers_only_when_a_committed_file_cannot_be_located() {
    let e = env();
    let (svc, db) = boot(&e, None);
    // `file_committed` ama dosya yok (taşınmış olabilir) + eşik üstü dosya sayısı: karar ertelenir.
    let missing = MemoryId::new();
    pending_op(&db, "tr-1", ultron_core::memory::Sha256Hash::of(b"tr"), MemoryOperationKind::Capture, missing, None);
    db.memory_advance_operation(&ultron_core::db::memory::OperationAdvance {
        request_id: "tr-1",
        to: MemoryOperationState::FileCommitted,
        result_revision: None,
        content_hash: None,
        receipt_hash: None,
        error_code: None,
    })
    .unwrap();
    junk_files(&e.root, 5050);
    let report = svc.recover_on_startup().await.unwrap();
    assert_eq!((report.completed, report.failed, report.deferred), (0, 0, 1), "eksik tarama yıkıcı karar vermez");
    assert_eq!(db.memory_pending_operations().unwrap().len(), 1);
    assert_eq!(svc.rebuild_index().await.unwrap_err(), MemoryError::IndexUnavailable);
    // Ertelenen işlem yenilemeyi kilitlemez: Degraded ile sürer.
    let rep = svc.refresh("tr-rf".into()).await.unwrap();
    assert_eq!(rep.index_status, ultron_core::memory::MemoryIndexStatus::Degraded);
    // Ertelenen not varken tarama "tamam" sayılmaz; liste eksik olarak işaretlenir.
    assert!(!svc.problems().await.unwrap().scan_complete);
}

#[tokio::test]
async fn pending_operations_complete_without_a_full_scan_in_an_over_limit_vault() {
    let e = env();
    junk_files(&e.root, 5050);
    // Yazım yolu kimlikten deterministiktir: dosya varsa eksik tarama gerekmez.
    let (svc, _db) = boot(&e, Some(FaultPoint::AfterRename));
    assert!(svc.capture(cap("ol-1", "buyuk kasada tamamlanan not")).await.is_err());
    drop(svc);
    let (svc2, _db2) = boot(&e, None);
    let report = svc2.recover_on_startup().await.unwrap();
    assert_eq!((report.completed, report.failed, report.deferred), (1, 0, 0));
    assert_eq!(svc2.search("tamamlanan".into(), None, None).await.unwrap().items.len(), 1);
    // Rename öncesi çökme: yol yok -> commit olmamıştır, ertelenmez.
    let (svc3, _db3) = boot(&e, Some(FaultPoint::AfterTempSync));
    assert!(svc3.capture(cap("ol-2", "yazilamayan not")).await.is_err());
    drop(svc3);
    let (svc4, _db4) = boot(&e, None);
    let r = svc4.recover_on_startup().await.unwrap();
    assert_eq!((r.completed, r.failed, r.deferred), (0, 1, 0));
}

#[tokio::test]
async fn filecommitted_update_needs_receipt_and_content_hash_together() {
    let e = env();
    let (svc, _db) = boot(&e, None);
    let d = svc.capture(cap("fc-0", "dogrulama oncesi")).await.unwrap();
    drop(svc);
    let (svc, db) = boot(&e, Some(FaultPoint::AfterRename));
    let req = MemoryUpdateRequest {
        request_id: "fc-1".into(),
        id: d.item.id.clone(),
        expected_revision: d.item.revision,
        patch: MemoryPatch { body: Some("dogrulama sonrasi".into()), ..MemoryPatch::default() },
    };
    assert!(svc.update(req).await.is_err());
    drop(svc);
    // Süreç işlemi file_committed yazmış gibi: kayıtlı makbuz + içerik hash'i.
    let path = e.root.join("inbox").join(format!("{}.md", d.item.id));
    let bytes = std::fs::read(&path).unwrap();
    let hash = ultron_core::memory::Sha256Hash::of(&bytes);
    let vault = Vault::open(&e.root, &e.paths).unwrap();
    let note = vault.read_note(&format!("inbox/{}.md", d.item.id)).unwrap();
    let receipt = note.front.receipts.last().unwrap().clone();
    db.memory_advance_operation(&ultron_core::db::memory::OperationAdvance {
        request_id: "fc-1",
        to: MemoryOperationState::FileCommitted,
        result_revision: None,
        content_hash: Some(&hash),
        receipt_hash: Some(&receipt),
        error_code: None,
    })
    .unwrap();
    // Yeniden başlatmadan önce dosya dışarıdan değişir (makbuz hâlâ listede, içerik farklı).
    let mut text = String::from_utf8(bytes).unwrap();
    text.push_str("\ndisaridan eklenen satir\n");
    std::fs::write(&path, text).unwrap();
    let (svc2, _db2) = boot(&e, None);
    let report = svc2.recover_on_startup().await.unwrap();
    assert_eq!((report.completed, report.failed), (0, 1), "makbuz VE içerik hash'i birlikte aranır");
}

#[tokio::test]
async fn evidence_state_is_downgraded_and_lost_receipts_are_unlinked() {
    let e = env();
    let (svc, _db) = boot(&e, None);
    let d = svc.capture(cap("ev2-0", "kaynak goruntusu olan not")).await.unwrap();
    // Kaynak görüntüsü silinir: makbuz kalır ama kanıt yok.
    std::fs::remove_file(e.root.join("receipts").join("sources").join("ev2-0.md")).unwrap();
    svc.refresh("ev2-rf".into()).await.unwrap();
    let after = svc.get(d.item.id.clone()).await.unwrap();
    assert!(!after.receipts[0].evidence_available, "SourceMissing: present kalmamalı");
    // İkinci makbuz eklenir, sonra ilki tamamen kaybolur: bağlantı düşer.
    let u = svc
        .update(MemoryUpdateRequest {
            request_id: "ev2-1".into(),
            id: d.item.id.clone(),
            expected_revision: d.item.revision,
            patch: MemoryPatch { title: Some("Yeni baslik".into()), ..MemoryPatch::default() },
        })
        .await
        .unwrap();
    assert_eq!(u.receipts.len(), 2);
    let first = &u.receipts.iter().find(|r| r.hash == d.receipts[0].hash).unwrap().hash;
    std::fs::remove_file(e.root.join("receipts").join(format!("{}.json", first.hex()))).unwrap();
    svc.refresh("ev2-rf2".into()).await.unwrap();
    assert_eq!(svc.get(d.item.id).await.unwrap().receipts.len(), 1);
}

#[tokio::test]
async fn refresh_finishes_pending_own_operations_before_scanning() {
    let e = env();
    let (svc, _db) = boot(&e, None);
    let d = svc.capture(cap("rp-0", "refresh oncesi not")).await.unwrap();
    drop(svc);
    let (svc, _db) = boot(&e, Some(FaultPoint::AfterRename));
    let req = MemoryUpdateRequest {
        request_id: "rp-1".into(),
        id: d.item.id.clone(),
        expected_revision: d.item.revision,
        patch: MemoryPatch { body: Some("refresh sirasinda guncel".into()), ..MemoryPatch::default() },
    };
    assert!(svc.update(req).await.is_err());
    drop(svc);
    let (svc2, _db2) = boot(&e, None);
    // Kurtarma çağrılmadan yenileme: kendi yazımız "dış düzenleme" olarak ikinci kez sürümlenmez.
    svc2.refresh("rp-rf".into()).await.unwrap();
    let after = svc2.get(d.item.id).await.unwrap();
    assert_eq!(after.item.revision.get(), 2);
    assert_eq!(after.body, "refresh sirasinda guncel");
}

#[tokio::test]
async fn rebuild_finds_accepted_files_and_never_accepts_pending_or_rejected() {
    let e = env();
    let (svc, db) = boot(&e, None);
    let sugs = seed_suggestions(&db, &svc, &["kabul-edilen", "bekleyen-olan", "reddedilen-ki"]).await;
    let by = |t: &str| sugs.iter().find(|s| s.candidate.title == t).unwrap().clone();
    let (acc, pen, rej) = (by("kabul-edilen"), by("bekleyen-olan"), by("reddedilen-ki"));
    svc.resolve_suggestion("b-acc".into(), acc.id.clone(), true, acc.candidate_hash.clone()).await.unwrap();
    svc.resolve_suggestion("b-rej".into(), rej.id.clone(), false, rej.candidate_hash.clone()).await.unwrap();
    let cap_note = svc.capture(cap("b-cap", "yakalanan rebuildkalem")).await.unwrap();
    let conn = rusqlite::Connection::open(&e.paths.db).unwrap();
    conn.execute_batch("DELETE FROM memory_item_receipts; DELETE FROM memory_fts; DELETE FROM memory_items;").unwrap();
    drop(conn);
    assert!(svc.get(acc.id.clone()).await.is_err());
    let report = svc.rebuild_index().await.unwrap();
    assert_eq!(report.changed, 2);
    assert!(svc.get(acc.id.clone()).await.is_ok(), "kabul edilmiş dosya geri bulundu");
    assert!(svc.get(cap_note.item.id.clone()).await.is_ok());
    assert!(svc.get(pen.id.clone()).await.is_err(), "bekleyen öneri not olmadı");
    assert!(svc.get(rej.id.clone()).await.is_err(), "reddedilen öneri not olmadı");
    assert_eq!(md_count(&e.root, "me"), 1);
    let pending = svc.suggestions(Some(SuggestionStatus::Pending), None, None).await.unwrap();
    assert_eq!(pending.items.len(), 1);
    assert_eq!(pending.items[0].id, pen.id);
    let rejected = svc.suggestions(Some(SuggestionStatus::Rejected), None, None).await.unwrap();
    assert_eq!(rejected.items.len(), 1);
    assert_eq!(svc.get(acc.id).await.unwrap().receipts.len(), 1);
}

#[tokio::test]
async fn corrupt_db_surfaces_a_real_error_not_an_empty_success() {
    let e = env();
    let (svc, _db) = boot(&e, None);
    svc.capture(cap("cd-0", "bozulacak veri")).await.unwrap();
    let conn = rusqlite::Connection::open(&e.paths.db).unwrap();
    conn.execute_batch("DROP TABLE memory_operations;").unwrap();
    drop(conn);
    assert_eq!(svc.recover_on_startup().await.unwrap_err(), MemoryError::Unavailable);
    assert!(svc.capture(cap("cd-1", "yeni")).await.is_err());
}

#[tokio::test]
async fn escaped_tab_secret_in_front_matter_is_not_indexed_on_recovery() {
    let e = env();
    let (svc, _db) = boot(&e, Some(FaultPoint::AfterRename));
    assert!(svc.capture(cap("tb-1", "sekme kacis denemesi")).await.is_err());
    drop(svc);
    let note = only_note(&e.root, "inbox");
    let text = std::fs::read_to_string(&note).unwrap();
    assert!(text.contains("summary:"), "{text}");
    let edited: String = text
        .lines()
        .map(|l| if l.starts_with("summary:") { r#"summary: "Bearer\tabcdefghijklmnopqrstuvwxyz0123456789ABCDEF""#.to_string() } else { l.to_string() })
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(&note, edited + "\n").unwrap();
    let (svc2, _db2) = boot(&e, None);
    let report = svc2.recover_on_startup().await.unwrap();
    assert_eq!((report.completed, report.failed), (0, 1));
    assert!(svc2.search("sekme".into(), None, None).await.unwrap().items.is_empty());
}

const ESC_SECRET: &str = r#""Bearer\tabcdefghijklmnopqrstuvwxyz0123456789ABCDEF""#;

fn set_front_line(note: &Path, key: &str, value: &str) {
    let text = std::fs::read_to_string(note).unwrap();
    assert!(text.lines().any(|l| l.starts_with(&format!("{key}:"))), "{text}");
    let edited: String = text
        .lines()
        .map(|l| if l.starts_with(&format!("{key}:")) { format!("{key}: {value}") } else { l.to_string() })
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(note, edited + "\n").unwrap();
}

fn ext_snapshots(root: &Path) -> usize {
    std::fs::read_dir(root.join("receipts").join("sources"))
        .map(|d| d.filter_map(Result::ok).filter(|f| f.file_name().to_string_lossy().starts_with("ext-")).count())
        .unwrap_or(0)
}

#[tokio::test]
async fn yaml_escaped_secrets_never_reach_an_immutable_snapshot_via_refresh() {
    for (key, value) in [("summary", ESC_SECRET.to_string()), ("facts", format!("{{\"auth\": {ESC_SECRET}}}"))] {
        let e = env();
        let (svc, _db) = boot(&e, None);
        let d = svc.capture(cap("ys-1", "kacisli sir denemesi")).await.unwrap();
        let note = e.root.join("inbox").join(format!("{}.md", d.item.id));
        set_front_line(&note, key, &value);
        let rep = svc.refresh("ys-rf".into()).await.unwrap();
        assert_eq!(rep.conflicts, 1, "{key}: çözümlenmiş sır çakışma sayılmalı");
        assert_eq!(ext_snapshots(&e.root), 0, "{key}: sır değişmez anlık görüntüye yazılmamalı");
        assert_eq!(svc.get(d.item.id.clone()).await.unwrap_err(), MemoryError::NotFound, "{key}: indekslenmemeli");
        let hits = svc.search("kacisli".into(), None, None).await.unwrap();
        assert!(hits.items.is_empty(), "{key}");
    }
}

#[tokio::test]
async fn yaml_escaped_facts_secret_is_not_indexed_on_recovery() {
    let e = env();
    let (svc, _db) = boot(&e, Some(FaultPoint::AfterRename));
    assert!(svc.capture(cap("yf-1", "facts kacis denemesi")).await.is_err());
    drop(svc);
    set_front_line(&only_note(&e.root, "inbox"), "facts", &format!("{{\"auth\": {ESC_SECRET}}}"));
    let (svc2, _db2) = boot(&e, None);
    let report = svc2.recover_on_startup().await.unwrap();
    assert_eq!((report.completed, report.failed), (0, 1));
    assert!(svc2.search("facts".into(), None, None).await.unwrap().items.is_empty());
}

#[tokio::test]
async fn decoded_key_value_pairs_catch_escaped_keys_and_multiline_mappings() {
    let cases = [
        ("flow", "facts: {\"\\u0070assword\": \"hunter2hunter2xyz\"}"),
        ("multiline", "facts:\n  password:\n    \"hunter2hunter2xyz\""),
        ("nested", "facts: {cfg: {\"\\u0070assword\": \"hunter2hunter2xyz\"}}"),
    ];
    for (name, facts) in cases {
        let e = env();
        let (svc, _db) = boot(&e, None);
        let d = svc.capture(cap("kv-1", "anahtar deger denemesi")).await.unwrap();
        let note = e.root.join("inbox").join(format!("{}.md", d.item.id));
        let text = std::fs::read_to_string(&note).unwrap();
        let edited: String = text
            .lines()
            .map(|l| if l.starts_with("facts:") { facts.to_string() } else { l.to_string() })
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(&note, edited + "\n").unwrap();
        let rep = svc.refresh("kv-rf".into()).await.unwrap();
        assert_eq!(rep.conflicts, 1, "{name}");
        assert_eq!(ext_snapshots(&e.root), 0, "{name}");
        assert_eq!(svc.get(d.item.id).await.unwrap_err(), MemoryError::NotFound, "{name}");
    }
}

#[tokio::test]
async fn external_markdown_and_unicode_secret_edits_are_quarantined() {
    let variants = [
        "- `api_key`: SENTETIKSIR123456",
        "\u{201c}api_key\u{201d}: SENTETIKSIR123456",
        "api_k\u{200B}ey=SENTETIKSIR123456",
        "password\u{00A0}=\u{00A0}SENTETIKSIR123456",
        "Bearer\u{00A0}SENTETIKSIR123456abcdef0123456789",
        "Sunucu **password:** MySuperSecret123",
    ];
    for v in variants {
        let e = env();
        let (svc, _db) = boot(&e, None);
        let d = svc.capture(cap("xe-1", "dis duzenleme kurbani")).await.unwrap();
        let note = e.root.join("inbox").join(format!("{}.md", d.item.id));
        let mut text = std::fs::read_to_string(&note).unwrap();
        text.push_str(&format!("\n{v}\n"));
        std::fs::write(&note, text).unwrap();
        let rep = svc.refresh("xe-rf".into()).await.unwrap();
        assert_eq!(rep.conflicts + rep.quarantined, 1, "{v:?}");
        assert_eq!(ext_snapshots(&e.root), 0, "{v:?}");
        assert_eq!(svc.get(d.item.id).await.unwrap_err(), MemoryError::NotFound, "{v:?}");
    }
}

#[tokio::test]
async fn multiline_numeric_and_spaced_key_values_in_facts_are_caught() {
    let cases = [
        "facts:\n  password: |\n    satir bir\n    hunter2hunter2xyz",
        "facts: {password: 123456789012}",
        "facts: {nested: {\"pass\\u0077ord\": 123456789012}}",
    ];
    for facts in cases {
        let e = env();
        let (svc, _db) = boot(&e, None);
        let d = svc.capture(cap("mv-1", "cok satirli deger")).await.unwrap();
        let note = e.root.join("inbox").join(format!("{}.md", d.item.id));
        let text = std::fs::read_to_string(&note).unwrap();
        let edited: String = text
            .lines()
            .map(|l| if l.starts_with("facts:") { facts.to_string() } else { l.to_string() })
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(&note, edited + "\n").unwrap();
        let rep = svc.refresh("mv-rf".into()).await.unwrap();
        assert_eq!(rep.conflicts + rep.quarantined, 1, "{facts:?}");
        assert_eq!(svc.get(d.item.id).await.unwrap_err(), MemoryError::NotFound, "{facts:?}");
    }
}
