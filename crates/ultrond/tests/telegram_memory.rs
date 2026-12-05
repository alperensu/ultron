//! Telegram `/not`, `/hafiza` ve öneri onay/ret düğmeleri (Aşama 5a, Task 10).
//! Yalnız sentetik veri, geçici kasa/DB ve sahte Bot API; ağ ve gerçek Telegram yok.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use chrono::Utc;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;
use ultron_core::config::TelegramConfig;
use ultron_core::db::approvals::ApprovalStatus;
use ultron_core::db::Db;
use ultron_core::db::memory::SuggestionInsert;
use ultron_core::db::StoredEvent;
use ultron_core::events::EngineEvent;
use ultron_core::ipc::{ChatInfo, RouteResult};
use ultron_core::memory::suggestions::{store_candidates, turn_receipt_from_db};
use ultron_core::memory::vault::Vault;
use ultron_core::memory::{
    AuthzDenied, MemoryCaptureRequest, MemoryId, MemoryPatch, MemorySearchHit, MemorySuggestion, MemoryType,
    MemoryUpdateRequest, Revision, Sha256Hash, SuggestionCandidate, SuggestionStatus, SuggestionTarget, Visibility,
};
use ultron_core::quota::QuotaReport;
use ultron_core::summarizer::RawCandidate;
use ultron_core::trash::Trash;
use ultron_core::{EventLog, Paths};
use ultrond::memory_contracts::{
    BoxFuture as MemFuture, MemoryApplication, MemoryError, MemoryTelegramPort, PendingSuggestionRef,
    TelegramCaller, TelegramCaptureRequest,
};
use ultrond::memory_service::{MemoryService, MemoryServiceConfig};
use ultrond::server::approvals::Approvals;
use ultrond::telegram::approval_callbacks::CallbackError;
use ultrond::telegram::bridge::{self, GatewayCallbacks, GatewayDependencies, GatewayReport, PollSource, authorized_update};
use ultrond::telegram::client::BotApiError;
use ultrond::telegram::commands::{
    CommandProcessor, CommandResult, Command, HELP, NOTE_HELP, RECALL_HELP, memory_error_text, parse_command,
};
use ultrond::telegram::contracts::*;
use ultrond::telegram::control::{DesktopPresence, GatewayHealth};
use ultrond::telegram::control::ControlRole;
use ultrond::telegram::memory_callbacks::{
    EXPIRED_TEXT, MAX_PROMPT_ATTEMPTS, MemoryCallbacks, PromptError, STALE_TEXT, SUGGESTION_TTL, is_memory_callback,
};
use ultrond::telegram::notifications::OriginReader;

const USER: i64 = 4242;
const BOT: i64 = 100;

// ---------------------------------------------------------------------------------------------
// Sahte parçalar
// ---------------------------------------------------------------------------------------------

struct TestClock {
    offset: std::sync::atomic::AtomicU64,
    base: Instant,
}
impl TestClock {
    fn new() -> Arc<Self> { Arc::new(Self { offset: 0.into(), base: Instant::now() }) }
    fn advance(&self, secs: u64) { self.offset.fetch_add(secs, Ordering::SeqCst); }
}
impl Clock for TestClock {
    fn now_utc(&self) -> chrono::DateTime<Utc> { Utc::now() }
    fn now_monotonic(&self) -> Instant { self.base + self.base.elapsed() + Duration::from_secs(self.offset.load(Ordering::SeqCst)) }
    fn sleep_until(&self, deadline: Instant) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            while deadline > self.now_monotonic() { tokio::time::sleep(Duration::from_millis(20)).await; }
        })
    }
}

#[derive(Clone)]
struct Sent { chat: i64, text: String, buttons: Vec<String>, preview_disabled: bool }

#[derive(Default)]
struct FakeTransport {
    sent: Mutex<Vec<Sent>>,
    edited: Mutex<Vec<(i64, String, usize)>>,
    answers: Mutex<Vec<String>>,
    next: AtomicUsize,
    /// 0 normal, 1 kesin hata, 2 teslimi belirsiz (mesaj kaydedilir, hata döner), 3 hız sınırı (7 sn).
    mode: AtomicUsize,
}
impl FakeTransport {
    fn texts(&self) -> Vec<String> { self.sent.lock().unwrap().iter().map(|s| s.text.clone()).collect() }
}
impl TelegramTransport for FakeTransport {
    fn get_me(&self) -> BoxFuture<'_, Result<TelegramUser, TransportError>> {
        Box::pin(async { Ok(TelegramUser { id: BOT, is_bot: true }) })
    }
    fn get_updates(&self, _: Option<i64>) -> BoxFuture<'_, Result<Vec<TelegramUpdate>, TransportError>> { panic!("poller kullanılır") }
    fn send_message(&self, message: SendMessage) -> BoxFuture<'_, Result<SentMessage, TransportError>> {
        Box::pin(async move {
            let mode = self.mode.load(Ordering::SeqCst);
            let fail = |code, retry| Err(TransportError { code, retry_after_seconds: retry });
            if mode == 1 { return fail(ultron_core::ipc::TelegramErrorCode::Network, None); }
            if mode == 3 { return fail(ultron_core::ipc::TelegramErrorCode::RateLimited, Some(7)); }
            let wire = serde_json::to_value(&message).unwrap();
            let buttons = message.reply_markup.as_ref().map(|m| m.inline_keyboard.iter().flatten().map(|b| b.callback_data.clone()).collect()).unwrap_or_default();
            self.sent.lock().unwrap().push(Sent {
                chat: message.chat_id, text: message.text, buttons,
                preview_disabled: wire["link_preview_options"]["is_disabled"] == true,
            });
            let id = 10 + self.next.fetch_add(1, Ordering::SeqCst) as i64;
            if mode == 2 { return fail(ultron_core::ipc::TelegramErrorCode::DeliveryUncertain, None); }
            Ok(SentMessage { message_id: id })
        })
    }
    fn edit_message_text(&self, message: EditMessageText) -> BoxFuture<'_, Result<(), TransportError>> {
        Box::pin(async move {
            self.edited.lock().unwrap().push((message.message_id, message.text, message.reply_markup.inline_keyboard.len()));
            Ok(())
        })
    }
    fn answer_callback_query(&self, answer: AnswerCallbackQuery) -> BoxFuture<'_, Result<(), TransportError>> {
        Box::pin(async move { self.answers.lock().unwrap().push(answer.text); Ok(()) })
    }
}

/// Motor/LLM'e ulaşan her yol sayılır; `/not` ve `/hafiza` hiçbirine ulaşmamalı.
#[derive(Default)]
struct FakeApp { calls: AtomicUsize }
impl GatewayApplication for FakeApp {
    fn submit_user_message(&self, _: SubmitUserMessage) -> BoxFuture<'_, Result<AcceptedTurn, GatewayError>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Err(GatewayError::Unavailable) })
    }
    fn resume_quota_step(&self, _: ResumeQuotaStep) -> BoxFuture<'_, Result<AcceptedTurn, GatewayError>> { panic!("kullanılmaz") }
    fn resolve_tool_approval<'a>(&'a self, _: TurnOrigin, _: &'a str, _: bool) -> BoxFuture<'a, Result<ApprovalStatus, GatewayError>> { panic!("kullanılmaz") }
    fn status_snapshot(&self) -> BoxFuture<'_, Result<GatewayStatusSnapshot, GatewayError>> { self.calls.fetch_add(1, Ordering::SeqCst); panic!("kullanılmaz") }
    fn list_chats(&self) -> BoxFuture<'_, Result<Vec<ChatInfo>, GatewayError>> { self.calls.fetch_add(1, Ordering::SeqCst); panic!("kullanılmaz") }
    fn route<'a>(&'a self, _: &'a str, _: Option<&'a str>) -> BoxFuture<'a, Result<RouteResult, GatewayError>> { self.calls.fetch_add(1, Ordering::SeqCst); panic!("kullanılmaz") }
    fn quota_report(&self) -> BoxFuture<'_, Result<QuotaReport, GatewayError>> { panic!("kullanılmaz") }
    fn get_binding(&self, _: i64) -> BoxFuture<'_, Result<Option<String>, GatewayError>> { self.calls.fetch_add(1, Ordering::SeqCst); Box::pin(async { Ok(None) }) }
    fn set_binding<'a>(&'a self, _: i64, _: Option<&'a str>) -> BoxFuture<'a, Result<(), GatewayError>> { panic!("kullanılmaz") }
}

struct Env {
    _tmp: TempDir,
    root: std::path::PathBuf,
    db: Arc<Db>,
    svc: Arc<MemoryService>,
    transport: Arc<FakeTransport>,
    clock: Arc<TestClock>,
    settings: Arc<RwLock<TelegramConfig>>,
    app: Arc<FakeApp>,
    paths: Paths,
}

fn env() -> Env {
    let tmp = TempDir::new().unwrap();
    let base = std::fs::canonicalize(tmp.path()).unwrap();
    let paths = Paths::from_root(base.join("ultron"));
    paths.ensure().unwrap();
    let root = base.join("brain");
    let db = Arc::new(Db::open(&paths.db).unwrap());
    let settings = Arc::new(RwLock::new(TelegramConfig { allowed_user_ids: vec![USER, 5555], ..TelegramConfig::default() }));
    let svc = Arc::new(
        MemoryService::new(MemoryServiceConfig {
            db: db.clone(),
            vault: Vault::open(&root, &paths).unwrap(),
            trash: Trash::new(&paths),
            telegram_user_id: Some(USER),
        })
        .with_live_telegram(settings.clone()),
    );
    Env { _tmp: tmp, root, db, svc, transport: Arc::new(FakeTransport::default()), clock: TestClock::new(), settings, app: Arc::new(FakeApp::default()), paths }
}

impl Env {
    fn processor(&self) -> CommandProcessor {
        let port: Arc<dyn MemoryTelegramPort> = self.svc.clone();
        CommandProcessor::new(self.db.clone(), self.app.clone(), self.clock.clone()).with_memory(Some(port))
    }
    fn callbacks(&self) -> MemoryCallbacks {
        MemoryCallbacks::new(self.svc.clone(), self.transport.clone(), self.settings.clone(), self.clock.clone())
    }
    fn notes(&self) -> usize { count_md(&self.root) }
    /// Süreç yeniden başlatma: aynı geçici DB ve kasa üzerinde TÜM nesneler yeniden kurulur.
    fn reopen(&self) -> (Arc<Db>, Arc<MemoryService>) {
        let db = Arc::new(Db::open(&self.paths.db).unwrap());
        let svc = Arc::new(
            MemoryService::new(MemoryServiceConfig {
                db: db.clone(),
                vault: Vault::open(&self.root, &self.paths).unwrap(),
                trash: Trash::new(&self.paths),
                telegram_user_id: Some(USER),
            })
            .with_live_telegram(self.settings.clone()),
        );
        (db, svc)
    }
}

fn count_md(dir: &Path) -> usize {
    let Ok(read) = std::fs::read_dir(dir) else { return 0 };
    read.filter_map(Result::ok).map(|entry| {
        let path = entry.path();
        if path.is_dir() {
            if path.file_name().is_some_and(|n| n == "receipts") { 0 } else { count_md(&path) }
        } else { usize::from(path.extension().is_some_and(|x| x == "md")) }
    }).sum()
}

fn msg(user: i64, chat: i64, text: &str) -> TelegramMessage {
    serde_json::from_value(json!({"message_id": 1, "from": {"id": user, "is_bot": false}, "chat": {"id": chat, "type": "private"}, "text": text})).unwrap()
}

fn texts(result: &CommandResult) -> Vec<String> { result.outbound.iter().map(|o| o.message.text.clone()).collect() }

fn callback_query(user: i64, chat: i64, message_id: i64, data: &str, is_bot: bool, chat_kind: &str) -> TelegramCallbackQuery {
    serde_json::from_value(json!({
        "id": "cb-1", "from": {"id": user, "is_bot": is_bot},
        "message": {"message_id": message_id, "from": {"id": BOT, "is_bot": true}, "chat": {"id": chat, "type": chat_kind}, "text": "x"},
        "data": data
    })).unwrap()
}

fn utf16(text: &str) -> usize { text.encode_utf16().count() }

async fn share(svc: &MemoryService, id: &str, text: &str, shared: bool, remote: bool) -> MemoryId {
    let detail = svc.capture(MemoryCaptureRequest {
        request_id: id.into(), text: text.into(), title: None, project: None, tags: vec![], chat_ref: None,
    }).await.unwrap();
    if shared || remote {
        svc.update(MemoryUpdateRequest {
            request_id: format!("{id}-share"),
            id: detail.item.id.clone(),
            expected_revision: detail.item.revision,
            patch: MemoryPatch {
                visibility: shared.then_some(Visibility::Shared),
                remote_allowed: remote.then_some(true),
                ..MemoryPatch::default()
            },
        }).await.unwrap();
    }
    detail.item.id
}

fn stored(seq: i64, ev: EngineEvent) -> StoredEvent {
    let payload = serde_json::to_value(&ev).unwrap();
    let kind = payload["type"].as_str().unwrap().to_string();
    StoredEvent { id: format!("e{seq}"), chat_id: "chat-1".into(), session_id: None, seq, ts: Utc::now(), kind, payload }
}

async fn seed_suggestion(e: &Env, title: &str) -> MemorySuggestion {
    e.db.insert_chat("chat-1", None, "test", Utc::now()).unwrap();
    let events = vec![
        stored(1, EngineEvent::UserText { text: format!("Bundan sonra {title} kuralını uygula") }),
        stored(2, EngineEvent::AssistantText { text: "Tamam".into() }),
    ];
    for ev in &events { e.db.insert_event(ev).unwrap(); }
    let raw = RawCandidate {
        memory_type: Some("rule".into()), title: Some(title.into()), summary: Some(format!("{title} özeti")),
        body: Some(format!("{title} gövdesi")), tags: Some(vec!["test".into()]), source_seq: Some(vec![1]),
    };
    let report = store_candidates(&e.db, "chat-1", &format!("turn-{title}"), 2, &events, &[raw]).unwrap();
    assert_eq!(report.stored, 1);
    let page = e.svc.suggestions(Some(SuggestionStatus::Pending), None, None).await.unwrap();
    page.items.into_iter().find(|s| s.candidate.title == title).unwrap()
}

async fn seed_update_suggestion(e: &Env, target: &MemoryId, rev: Revision) -> MemorySuggestion {
    let _ = seed_suggestion(e, "kaynak").await;
    let receipt = turn_receipt_from_db(&e.db, "chat-1", 2).unwrap().hash().unwrap();
    let candidate = SuggestionCandidate {
        target: SuggestionTarget::Update { id: target.clone(), expected_revision: rev },
        memory_type: MemoryType::Rule, title: "Güncel başlık".into(), summary: "güncel özet".into(),
        body: "güncel gövde".into(), tags: vec![], project: None,
    };
    let s = MemorySuggestion {
        id: MemoryId::new(), chat_id: "chat-1".into(), logical_turn_id: "turn-upd".into(), end_seq: 2,
        candidate_hash: candidate.candidate_hash(std::slice::from_ref(&receipt)).unwrap(),
        candidate, receipts: vec![receipt], status: SuggestionStatus::Pending, created_at: Utc::now(),
        decided_at: None, decided_by: None,
    };
    assert!(matches!(e.db.memory_insert_suggestion(&s).unwrap(), SuggestionInsert::Inserted(_)));
    s
}

// ---------------------------------------------------------------------------------------------
// Ayrıştırma, argüman ve Unicode sınırları
// ---------------------------------------------------------------------------------------------

#[test]
fn parse_accepts_arguments_only_for_note_and_recall() {
    assert!(parse_command("/not alışveriş: süt") == Command::Note("alışveriş: süt"));
    assert!(parse_command("/not\nçok satırlı\nnot") == Command::Note("çok satırlı\nnot"));
    assert!(parse_command("  /not   boşluklu  ") == Command::Note("boşluklu"));
    assert!(parse_command("/not") == Command::Note(""));
    assert!(parse_command("/hafiza  İstanbul ışık") == Command::Recall("İstanbul ışık"));
    assert!(parse_command("/hafiza") == Command::Recall(""));
    // Ek/benzer adlar, başka bot adı ve idari komutlar yoktur: Help'e düşer, modele gitmez.
    for text in ["/notlar x", "/not@baska x", "/hafiza@baska x", "/hafizaa x", "/sil x", "/duzenle x", "/geri x", "/purge", "/restore x", "/admin"] {
        assert!(parse_command(text) == Command::Help, "{text}");
    }
    assert!(parse_command("not: x") == Command::Text("not: x"));
}

#[tokio::test]
async fn empty_argument_gives_help_and_unknown_slash_never_reaches_model() {
    let e = env();
    let mut p = e.processor();
    for (index, (text, expected)) in [("/not", NOTE_HELP), ("/not   ", NOTE_HELP), ("/hafiza", RECALL_HELP), ("/sil abc", HELP), ("/duzenle abc", HELP)].into_iter().enumerate() {
        let result = p.message(BOT, 100 + index as i64, &msg(USER, USER, text), false).await.unwrap();
        assert_eq!(texts(&result), vec![expected.to_string()], "{text}");
        assert!(result.accepted.is_none());
    }
    assert_eq!(e.app.calls.load(Ordering::SeqCst), 0, "uygulamaya/motora hiç ulaşılmamalı");
    assert_eq!(e.notes(), 0);
}

#[tokio::test]
async fn note_keeps_turkish_unicode_and_enforces_limits() {
    let e = env();
    let mut p = e.processor();
    let text = "/not İstanbul'da ığdır çiğ köfte, şöyle ünlü: 😀 𝔘𝔫𝔦";
    let result = p.message(BOT, 1, &msg(USER, USER, text), false).await.unwrap();
    assert_eq!(texts(&result), vec!["Not kaydedildi.".to_string()]);
    assert_eq!(e.notes(), 1);
    // Notlar özel varsayılanıyla kaydolur: Telegram aramada görünmez (otomatik remote_allowed yok).
    let hits = e.svc.search_memory(TelegramCaller::private(USER), "ığdır".into(), Some(5)).await.unwrap();
    assert!(hits.is_empty());
    // 64 KiB üstü metin Telegram'dan gelemez ama işlemci yine de reddeder.
    let huge = format!("/not {}", "x".repeat(70 * 1024));
    let result = p.message(BOT, 2, &msg(USER, USER, &huge), false).await.unwrap();
    assert!(texts(&result)[0].contains("çok uzun"));
    assert_eq!(e.notes(), 1);
    // Sorgu: 256 karakter ve tek satır sınırı.
    let long_query = format!("/hafiza {}", "ş".repeat(257));
    let result = p.message(BOT, 3, &msg(USER, USER, &long_query), false).await.unwrap();
    assert!(texts(&result)[0].contains("Sorgu geçersiz"));
    let ok_query = format!("/hafiza {}", "ş".repeat(256));
    let result = p.message(BOT, 4, &msg(USER, USER, &ok_query), false).await.unwrap();
    assert!(texts(&result)[0].contains("Eşleşen"));
    let multi = p.message(BOT, 5, &msg(USER, USER, "/hafiza satır1\nsatır2"), false).await.unwrap();
    assert!(texts(&multi)[0].contains("Sorgu geçersiz"));
    assert_eq!(e.app.calls.load(Ordering::SeqCst), 0);
}

// ---------------------------------------------------------------------------------------------
// /not: tekrar, restart, başarısız commit
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn note_replay_after_restart_yields_one_note() {
    let e = env();
    let result = e.processor().message(BOT, 77, &msg(USER, USER, "/not sentetik yineleme"), false).await.unwrap();
    assert_eq!(texts(&result), vec!["Not kaydedildi.".to_string()]);
    assert_eq!(e.notes(), 1);
    // Gerçek restart: DB yeniden açılır, kasa yeniden açılır, yeni servis ve yeni işlemci. Telegram
    // aynı update'i yeniden teslim eder.
    let (db2, svc2) = e.reopen();
    let port2: Arc<dyn MemoryTelegramPort> = svc2.clone();
    let mut restarted = CommandProcessor::new(db2, e.app.clone(), e.clock.clone()).with_memory(Some(port2));
    let again = restarted.message(BOT, 77, &msg(USER, USER, "/not sentetik yineleme"), false).await.unwrap();
    assert!(again.outbound.is_empty(), "yinelenen update yanıt üretmemeli");
    assert_eq!(e.notes(), 1);
    // Servis düzeyinde de aynı update kimliği tek not olur (işlem kimliği tg-<update>).
    let port: Arc<dyn MemoryTelegramPort> = svc2.clone();
    let req = || TelegramCaptureRequest { request_id: "tg-77".into(), text: "sentetik yineleme".into(), update: ultrond::memory_contracts::VerifiedTelegramUpdate { update_id: 77 } };
    let a = port.capture_memory(TelegramCaller::private(USER), req()).await.unwrap();
    let b = port.capture_memory(TelegramCaller::private(USER), req()).await.unwrap();
    assert_eq!(a.id, b.id);
    assert_eq!(e.notes(), 1);
}

struct FailingPort;
impl MemoryTelegramPort for FailingPort {
    fn capture_memory(&self, _: TelegramCaller, _: TelegramCaptureRequest) -> MemFuture<'_, Result<ultron_core::memory::MemoryItemView, MemoryError>> {
        Box::pin(async { Err(MemoryError::Unavailable) })
    }
    fn search_memory(&self, _: TelegramCaller, _: String, _: Option<u32>) -> MemFuture<'_, Result<Vec<MemorySearchHit>, MemoryError>> {
        Box::pin(async { Err(MemoryError::IndexUnavailable) })
    }
    fn resolve_memory_suggestion(&self, _: TelegramCaller, _: String, _: MemoryId, _: bool, _: Sha256Hash) -> MemFuture<'_, Result<MemorySuggestion, MemoryError>> {
        Box::pin(async { Err(MemoryError::Unavailable) })
    }
    fn confirm_pending(&self, _: TelegramCaller, ids: Vec<MemoryId>) -> MemFuture<'_, Result<Vec<MemoryId>, MemoryError>> { Box::pin(async move { Ok(ids) }) }
    fn pending_suggestions(&self, _: TelegramCaller, _: Vec<MemoryId>) -> MemFuture<'_, Result<Vec<PendingSuggestionRef>, MemoryError>> { Box::pin(async { Ok(vec![]) }) }
}

#[tokio::test]
async fn failed_commit_never_says_saved() {
    let e = env();
    let port: Arc<dyn MemoryTelegramPort> = Arc::new(FailingPort);
    let mut p = CommandProcessor::new(e.db.clone(), e.app.clone(), e.clock.clone()).with_memory(Some(port));
    let result = p.message(BOT, 1, &msg(USER, USER, "/not önemli şey"), false).await.unwrap();
    let text = texts(&result).remove(0);
    assert!(text.contains("kaydedilemedi"), "{text}");
    assert!(!text.contains("kaydedildi"));
    assert!(!text.contains("önemli"), "içerik yankılanmamalı");
    // Hafıza hiç bağlı değilse de "kaydedildi" denmez.
    let mut none = CommandProcessor::new(e.db.clone(), e.app.clone(), e.clock.clone());
    let result = none.message(BOT, 2, &msg(USER, USER, "/not x"), false).await.unwrap();
    assert!(!texts(&result)[0].contains("kaydedildi"));
    let result = none.message(BOT, 3, &msg(USER, USER, "/hafiza x"), false).await.unwrap();
    assert!(texts(&result)[0].contains("kullanılamıyor"));
    // Allowlist dışı kullanıcı servis düzeyinde de reddedilir.
    let err = e.svc.capture_memory(TelegramCaller::private(9999), TelegramCaptureRequest {
        request_id: "tg-5".into(), text: "x".into(), update: ultrond::memory_contracts::VerifiedTelegramUpdate { update_id: 5 },
    }).await.unwrap_err();
    assert!(matches!(err, MemoryError::Unauthorized(_)));
    assert_eq!(e.notes(), 0);
}

// ---------------------------------------------------------------------------------------------
// /hafiza: kitle süzgeci, sızıntı yok, 4096 sınırı, plain/preview
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn recall_hides_private_and_non_remote_items_and_their_counts() {
    let e = env();
    share(&e.svc, "r-priv", "mangozzz gizli özel not alfa", false, false).await; // private, uzak kapalı
    share(&e.svc, "r-shared-only", "mangozzz paylaşımlı ama uzak kapalı beta", true, false).await;
    let visible = share(&e.svc, "r-ok", "mangozzz herkese açık gama", true, true).await;
    let mut p = e.processor();
    let result = p.message(BOT, 1, &msg(USER, USER, "/hafiza mangozzz"), false).await.unwrap();
    let text = texts(&result).remove(0);
    assert!(text.contains("gama"), "{text}");
    assert!(!text.contains("alfa") && !text.contains("beta"), "{text}");
    assert_eq!(text.matches("\n1.").count(), 1);
    assert!(!text.contains("\n2."), "gizli kayıtlar ipucu/sayı olarak sızmamalı: {text}");
    for banned in ["gizli", "özel", "toplam", "daha fazla", "3 "] { assert!(!text.contains(banned), "{banned}: {text}"); }
    assert!(result.outbound[0].message.reply_markup.is_none());
    // Yalnız görünmeyen kayıtlara uyan sorgu, hiç eşleşmeyen sorguyla AYNI yanıtı verir.
    let hidden = p.message(BOT, 2, &msg(USER, USER, "/hafiza alfa"), false).await.unwrap();
    let nothing = p.message(BOT, 3, &msg(USER, USER, "/hafiza hicbirsey"), false).await.unwrap();
    assert_eq!(texts(&hidden), texts(&nothing));
    let _ = visible;
    // Motor/LLM yok.
    assert_eq!(e.app.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn recall_output_is_plain_bounded_masked_and_urls_are_not_fetched() {
    let e = env();
    let fake_key = format!("api_key = sk-{}", "a1b2".repeat(8));
    for index in 0..6 {
        let body = format!("kiraz{index} https://ornek.invalid/gizli?x=1 {fake_key} {} {}", "😀".repeat(900), "ğ".repeat(900));
        share(&e.svc, &format!("long-{index}"), &body, true, true).await;
    }
    let mut p = e.processor();
    let result = p.message(BOT, 1, &msg(USER, USER, "/hafiza kiraz0"), false).await.unwrap();
    let all = p.message(BOT, 2, &msg(USER, USER, "/hafiza https"), false).await.unwrap();
    for r in [&result, &all] {
        for outbound in &r.outbound {
            assert!(utf16(&outbound.message.text) <= 4096, "{}", utf16(&outbound.message.text));
            assert!(!outbound.message.text.contains(&"a1b2".repeat(8)), "ham sır sızmamalı");
            let wire = serde_json::to_value(&outbound.message).unwrap();
            assert_eq!(wire["link_preview_options"]["is_disabled"], true);
            assert!(wire.get("parse_mode").is_none(), "düz metin");
        }
    }
    let text = texts(&all).remove(0);
    assert!(text.matches("\n1.").count() == 1 && !text.contains("\n6."), "sonuç sayısı sınırlı");
    assert_eq!(e.app.calls.load(Ordering::SeqCst), 0);
}

// ---------------------------------------------------------------------------------------------
// Öneri düğmeleri
// ---------------------------------------------------------------------------------------------

async fn prompt(e: &Env, cb: &MemoryCallbacks) -> (Vec<String>, i64) {
    let n = e.transport.sent.lock().unwrap().len();
    assert_eq!(cb.prompt_pending(USER).await.unwrap(), 1);
    let sent = e.transport.sent.lock().unwrap();
    assert_eq!(sent.len(), n + 1);
    (sent[n].buttons.clone(), 10 + n as i64)
}

#[tokio::test]
async fn approve_callback_creates_new_note_once_and_reply_is_narrow() {
    let e = env();
    let sug = seed_suggestion(&e, "Çaysız sabah").await;
    let cb = e.callbacks();
    let before = e.notes();
    let (keys, message_id) = prompt(&e, &cb).await;
    let prompt_text = e.transport.texts().remove(0);
    assert!(!prompt_text.contains("Çaysız") && !prompt_text.contains("gövdesi"), "aday içeriği istemde yok");
    assert!(keys.iter().all(|k| k.starts_with("mem:") && k.len() <= 64));
    assert_ne!(keys[0], keys[1]);
    assert!(e.transport.sent.lock().unwrap()[0].preview_disabled);
    // Aynı öneri yeniden istenmez.
    assert_eq!(cb.prompt_pending(USER).await.unwrap(), 0);
    let answer = cb.handle_callback(&callback_query(USER, USER, message_id, &keys[0], false, "private")).await.unwrap();
    assert_eq!(answer, "Not kaydedildi.");
    assert_eq!(e.notes(), before + 1, "yeni dosya oluştu");
    let stored = e.db.memory_get_suggestion(&sug.id, ultron_core::memory::Audience::Desktop).unwrap().unwrap();
    assert_eq!(stored.status, SuggestionStatus::Accepted);
    let edited = e.transport.edited.lock().unwrap().clone();
    assert_eq!(edited.len(), 1);
    assert_eq!(edited[0].2, 0, "düğmeler kaldırıldı");
    assert!(!edited[0].1.contains("Çaysız"));
    // Tek kullanım: aynı veya kardeş düğme ikinci kez etki etmez.
    for key in &keys {
        let again = cb.handle_callback(&callback_query(USER, USER, message_id, key, false, "private")).await.unwrap();
        assert_eq!(again, STALE_TEXT);
    }
    assert_eq!(e.notes(), before + 1);
}

#[tokio::test]
async fn reject_callback_rejects_without_creating_a_note() {
    let e = env();
    let sug = seed_suggestion(&e, "Reddedilecek").await;
    let cb = e.callbacks();
    let before = e.notes();
    let (keys, mid) = prompt(&e, &cb).await;
    let answer = cb.handle_callback(&callback_query(USER, USER, mid, &keys[1], false, "private")).await.unwrap();
    assert_eq!(answer, "Öneri reddedildi.");
    assert_eq!(e.notes(), before);
    let stored = e.db.memory_get_suggestion(&sug.id, ultron_core::memory::Audience::Desktop).unwrap().unwrap();
    assert_eq!(stored.status, SuggestionStatus::Rejected);
}

#[tokio::test]
async fn other_user_group_bot_wrong_message_and_non_allowlisted_callbacks_are_rejected() {
    let e = env();
    seed_suggestion(&e, "Yetki testi").await;
    let cb = e.callbacks();
    let (keys, mid) = prompt(&e, &cb).await;
    // Geçerli nonce'ın başka izinli kullanıcı veya yanlış mesajla denenmesi bilinmeyen nonce ile
    // AYNI yanıtı verir (oracle yok) ve nonce'ı tüketmez.
    for stale in [callback_query(5555, 5555, mid, &keys[0], false, "private"), callback_query(USER, USER, mid + 1, &keys[0], false, "private")] {
        assert_eq!(cb.handle_callback(&stale).await.unwrap(), STALE_TEXT);
    }
    let unknown = format!("mem:a:{}", "9".repeat(48));
    assert_eq!(cb.handle_callback(&callback_query(5555, 5555, mid, &unknown, false, "private")).await.unwrap(), STALE_TEXT);
    let attempts = [
        callback_query(9999, 9999, mid, &keys[0], false, "private"), // izinli değil
        callback_query(USER, USER, mid, &keys[0], true, "private"),  // bot
        callback_query(USER, -100, mid, &keys[0], false, "group"),   // grup
    ];
    for attempt in &attempts {
        assert_eq!(cb.handle_callback(attempt).await.unwrap_err(), GatewayError::Unauthorized);
    }
    let mut inline = callback_query(USER, USER, mid, &keys[0], false, "private");
    inline.inline_message_id = Some("x".into());
    assert_eq!(cb.handle_callback(&inline).await.unwrap_err(), GatewayError::Unauthorized);
    let pending = e.svc.suggestions(Some(SuggestionStatus::Pending), None, None).await.unwrap();
    assert_eq!(pending.items.len(), 1, "hiçbiri öneriyi çözmemeli");
    // Düğme sahibi için hâlâ geçerli (reddedilen denemeler nonce'ı tüketmedi).
    let answer = cb.handle_callback(&callback_query(USER, USER, mid, &keys[0], false, "private")).await.unwrap();
    assert_eq!(answer, "Not kaydedildi.");
}

#[tokio::test]
async fn expired_nonce_cannot_decide() {
    let e = env();
    seed_suggestion(&e, "Süre testi").await;
    let cb = e.callbacks();
    let (keys, mid) = prompt(&e, &cb).await;
    e.clock.advance(SUGGESTION_TTL.as_secs() + 1);
    let before = e.notes();
    let answer = cb.handle_callback(&callback_query(USER, USER, mid, &keys[0], false, "private")).await.unwrap();
    assert_eq!(answer, EXPIRED_TEXT);
    assert_eq!(e.notes(), before);
    assert_eq!(e.svc.suggestions(Some(SuggestionStatus::Pending), None, None).await.unwrap().items.len(), 1);
    let again = cb.handle_callback(&callback_query(USER, USER, mid, &keys[1], false, "private")).await.unwrap();
    assert_eq!(again, STALE_TEXT);
}

#[tokio::test]
async fn desktop_race_never_double_applies() {
    let e = env();
    let sug = seed_suggestion(&e, "Yarış testi").await;
    let cb = e.callbacks();
    let (keys, mid) = prompt(&e, &cb).await;
    // Masaüstü önce kabul eder.
    e.svc.resolve_suggestion("desk-1".into(), sug.id.clone(), true, sug.candidate_hash.clone()).await.unwrap();
    let after_desktop = e.notes();
    let answer = cb.handle_callback(&callback_query(USER, USER, mid, &keys[0], false, "private")).await.unwrap();
    assert!(answer.contains("masaüstü"), "{answer}");
    assert_eq!(e.notes(), after_desktop, "Telegram ikinci not üretmemeli");
    // Masaüstü reddettiyse Telegram onayı not yaratamaz.
    let sug2 = seed_suggestion(&e, "Yarış testi iki").await;
    let (keys2, mid2) = prompt(&e, &cb).await;
    e.svc.resolve_suggestion("desk-2".into(), sug2.id.clone(), false, sug2.candidate_hash.clone()).await.unwrap();
    let n = e.notes();
    let answer = cb.handle_callback(&callback_query(USER, USER, mid2, &keys2[0], false, "private")).await.unwrap();
    assert!(answer.contains("masaüstü"), "{answer}");
    assert_eq!(e.notes(), n);
    let stored = e.db.memory_get_suggestion(&sug2.id, ultron_core::memory::Audience::Desktop).unwrap().unwrap();
    assert_eq!(stored.status, SuggestionStatus::Rejected);
}

#[tokio::test]
async fn update_suggestions_are_redirected_to_desktop() {
    let e = env();
    let target = share(&e.svc, "target", "hedef not", true, true).await;
    let detail = e.svc.get(target.clone()).await.unwrap();
    let upd = seed_update_suggestion(&e, &target, detail.item.revision).await;
    let cb = e.callbacks();
    // Telegram yalnız yeni-not önerisini sunar; güncelleme adayı için düğme üretilmez.
    let pending = e.svc.pending_suggestions(TelegramCaller::private(USER), vec![]).await.unwrap();
    assert!(pending.iter().all(|p| p.id != upd.id), "güncelleme adayı Telegram'da listelenmemeli");
    // "kaynak" yeni-not önerisi sunulur; güncelleme için ikinci istem yok.
    assert_eq!(cb.prompt_pending(USER).await.unwrap(), 1);
    // Doğrudan çözmeye çalışmak masaüstüne yönlendirir ve hiçbir şeyi değiştirmez.
    let err = e.svc.resolve_memory_suggestion(TelegramCaller::private(USER), "tgs-x-a".into(), upd.id.clone(), true, upd.candidate_hash.clone()).await.unwrap_err();
    assert_eq!(err, MemoryError::Unauthorized(AuthzDenied::UseDesktop));
    assert!(memory_error_text(err).contains("masaüstünden"));
    let after = e.svc.get(target).await.unwrap();
    assert_eq!(after.item.revision, detail.item.revision);
    assert_eq!(e.db.memory_get_suggestion(&upd.id, ultron_core::memory::Audience::Desktop).unwrap().unwrap().status, SuggestionStatus::Pending);
}

#[tokio::test]
async fn failed_prompt_send_is_retried_and_transient_resolve_keeps_buttons() {
    let e = env();
    seed_suggestion(&e, "Geçici hata").await;
    let cb = e.callbacks();
    e.transport.mode.store(1, Ordering::SeqCst);
    assert!(cb.prompt_pending(USER).await.is_err());
    e.transport.mode.store(0, Ordering::SeqCst);
    assert_eq!(cb.prompt_pending(USER).await.unwrap(), 1, "başarısız gönderim yeniden denenir");
    // Geçici servis hatası düğmeleri tüketmez.
    let failing: Arc<dyn MemoryTelegramPort> = Arc::new(PendingOnce);
    let cb2 = MemoryCallbacks::new(failing, e.transport.clone(), e.settings.clone(), e.clock.clone());
    assert_eq!(cb2.prompt_pending(USER).await.unwrap(), 1);
    let (keys, mid) = {
        let sent = e.transport.sent.lock().unwrap();
        (sent.last().unwrap().buttons.clone(), 10 + (sent.len() as i64 - 1))
    };
    let answer = cb2.handle_callback(&callback_query(USER, USER, mid, &keys[0], false, "private")).await.unwrap();
    assert!(answer.contains("kullanılam") || answer.contains("yeniden"), "{answer}");
    let answer = cb2.handle_callback(&callback_query(USER, USER, mid, &keys[0], false, "private")).await.unwrap();
    assert_ne!(answer, STALE_TEXT, "düğme geri konmuş olmalı");
}

struct PendingOnce;
impl MemoryTelegramPort for PendingOnce {
    fn capture_memory(&self, _: TelegramCaller, _: TelegramCaptureRequest) -> MemFuture<'_, Result<ultron_core::memory::MemoryItemView, MemoryError>> { panic!() }
    fn search_memory(&self, _: TelegramCaller, _: String, _: Option<u32>) -> MemFuture<'_, Result<Vec<MemorySearchHit>, MemoryError>> { panic!() }
    fn resolve_memory_suggestion(&self, _: TelegramCaller, _: String, _: MemoryId, _: bool, _: Sha256Hash) -> MemFuture<'_, Result<MemorySuggestion, MemoryError>> {
        Box::pin(async { Err(MemoryError::Unavailable) })
    }
    fn confirm_pending(&self, _: TelegramCaller, ids: Vec<MemoryId>) -> MemFuture<'_, Result<Vec<MemoryId>, MemoryError>> { Box::pin(async move { Ok(ids) }) }
    fn pending_suggestions(&self, _: TelegramCaller, _: Vec<MemoryId>) -> MemFuture<'_, Result<Vec<PendingSuggestionRef>, MemoryError>> {
        Box::pin(async { Ok(vec![PendingSuggestionRef { id: MemoryId::new(), candidate_hash: Sha256Hash::of(b"sentetik") }]) })
    }
}

// ---------------------------------------------------------------------------------------------
// Ad alanı çakışması ve ham içerik loglama
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<u8>>>);
impl std::io::Write for Capture {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> { self.0.lock().unwrap().extend_from_slice(bytes); Ok(bytes.len()) }
    fn flush(&mut self) -> std::io::Result<()> { Ok(()) }
}
impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Capture {
    type Writer = Self;
    fn make_writer(&'a self) -> Self { self.clone() }
}

#[tokio::test]
async fn selection_and_tool_approval_namespaces_are_untouched_and_fake_callbacks_log_nothing() {
    let capture = Capture::default();
    let _guard = tracing::subscriber::set_default(
        tracing_subscriber::fmt().with_writer(capture.clone()).with_max_level(tracing::Level::TRACE).with_ansi(false).finish(),
    );
    let e = env();
    seed_suggestion(&e, "Ad alanı").await;
    let cb = e.callbacks();
    let (keys, mid) = prompt(&e, &cb).await;
    let marker = "SENTETIK-HAM-ICERIK-ISARETI";
    // Ad alanı ayrımı.
    let tool_key = format!("a:{}", "0".repeat(48));
    for (data, expected) in [("sel:abc", false), (tool_key.as_str(), false), ("d:xyz", false), (keys[0].as_str(), true)] {
        let q = callback_query(USER, USER, mid, data, false, "private");
        assert_eq!(is_memory_callback(&q), expected, "{data}");
    }
    // `sel:` ve araç onayı verileri hafıza işleyicisinde hiçbir şeyi çözmez.
    for data in ["sel:abc".to_string(), tool_key.clone()] {
        let answer = cb.handle_callback(&callback_query(USER, USER, mid, &data, false, "private")).await.unwrap();
        assert_eq!(answer, STALE_TEXT);
    }
    // CommandProcessor: `mem:` seçim ad alanında değildir (None -> sonraki işleyiciye), `sel:` değiştirilmedi.
    let mut p = e.processor();
    let q = callback_query(USER, USER, mid, &keys[0], false, "private");
    assert!(p.selection(BOT, 900, &q, false).await.unwrap().is_none());
    let q = callback_query(USER, USER, mid, &tool_key, false, "private");
    assert!(p.selection(BOT, 901, &q, false).await.unwrap().is_none());
    let q = callback_query(USER, USER, mid, "sel:deadbeef", false, "private");
    let stale = p.selection(BOT, 902, &q, false).await.unwrap().expect("sel: işlenir");
    assert!(texts(&stale)[0].contains("Seçim eskidi"));
    // Sahte/biçimsiz düğmeler: yanıt ve loglar ham veriyi taşımaz.
    let fakes = [
        format!("mem:a:{marker}"), format!("mem:{marker}"), "mem:".to_string(), format!("mem:d:{}", "f".repeat(48)),
        format!("mem:{}", marker.repeat(5)),
    ];
    for fake in &fakes {
        let result = cb.handle_callback(&callback_query(USER, USER, mid, fake, false, "private")).await;
        if let Ok(answer) = &result { assert!(!answer.contains(marker)); }
    }
    let logs = String::from_utf8(capture.0.lock().unwrap().clone()).unwrap();
    assert!(!logs.contains(marker), "ham callback içeriği loglanmamalı");
    assert!(!logs.contains("Ad alanı"), "aday içeriği loglanmamalı");
    // Gerçek düğme hâlâ çalışır.
    let answer = cb.handle_callback(&callback_query(USER, USER, mid, &keys[0], false, "private")).await.unwrap();
    assert_eq!(answer, "Not kaydedildi.");
}

// ---------------------------------------------------------------------------------------------
// Allowlist süzgeci ve uçtan uca ağ geçidi
// ---------------------------------------------------------------------------------------------

fn update(value: Value) -> TelegramUpdate { serde_json::from_value(value).unwrap() }

#[test]
fn only_allowlisted_private_non_bot_non_edited_updates_are_accepted() {
    let base = |user: i64, chat: i64, kind: &str, bot: bool| json!({"update_id": 5, "message": {"message_id": 1, "from": {"id": user, "is_bot": bot}, "chat": {"id": chat, "type": kind}, "text": "/not x"}});
    assert_eq!(authorized_update(&update(base(USER, USER, "private", false)), &[USER]), Some(USER));
    assert_eq!(authorized_update(&update(base(USER, -7, "group", false)), &[USER]), None);
    assert_eq!(authorized_update(&update(base(USER, USER, "private", true)), &[USER]), None);
    assert_eq!(authorized_update(&update(base(5555, 5555, "private", false)), &[USER]), None);
    let mut edited = base(USER, USER, "private", false);
    edited["edited_message"] = edited["message"].clone();
    assert_eq!(authorized_update(&update(edited), &[USER]), None);
}

#[derive(Default)]
struct Poller { script: Mutex<VecDeque<Vec<TelegramUpdate>>> }
impl PollSource for Poller {
    fn poll(&self, _: Option<i64>) -> BoxFuture<'_, Result<Vec<TelegramUpdate>, BotApiError>> {
        Box::pin(async move {
            let next = self.script.lock().unwrap().pop_front();
            match next {
                Some(batch) => Ok(batch),
                None => { tokio::time::sleep(Duration::from_millis(40)).await; Ok(vec![]) }
            }
        })
    }
}

#[derive(Default)]
struct ToolCallbacks { handled: AtomicUsize }
impl GatewayCallbacks for ToolCallbacks {
    fn handle<'a>(&'a self, _: &'a TelegramCallbackQuery, _: TurnOrigin) -> BoxFuture<'a, Result<(), GatewayError>> {
        self.handled.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(()) })
    }
    fn notify<'a>(&'a self, _: &'a str, _: i64) -> BoxFuture<'a, Result<(), CallbackError>> { Box::pin(async { Ok(()) }) }
}
struct NoOrigins;
impl OriginReader for NoOrigins {
    fn origins_for_chat<'a>(&'a self, _: &'a str) -> BoxFuture<'a, Result<Vec<ultron_core::db::telegram::TelegramTurnOrigin>, GatewayError>> { Box::pin(async { Ok(vec![]) }) }
}

struct Gateway {
    cancel: CancellationToken,
    handle: tokio::task::JoinHandle<Result<GatewayReport, bridge::GatewayRunError>>,
}
fn run_gateway(e: &Env, poller: Arc<Poller>, callbacks: Arc<ToolCallbacks>, memory: bool) -> Gateway {
    let log = Arc::new(EventLog::new(e.db.clone(), e.paths.clone()));
    let approvals = Arc::new(Approvals::new(e.db.clone(), log.clone(), e.paths.clone()));
    let (health, _rx) = tokio::sync::watch::channel(GatewayHealth::default());
    let port: Option<Arc<dyn MemoryTelegramPort>> = memory.then(|| e.svc.clone() as Arc<dyn MemoryTelegramPort>);
    let deps = GatewayDependencies {
        db: e.db.clone(), log, approvals, app: e.app.clone(), transport: e.transport.clone(), poller,
        callbacks, origins: Arc::new(NoOrigins), clock: e.clock.clone(),
        presence: Arc::new(DesktopPresence::new(e.clock.clone())), config: e.settings.clone(), memory: port,
        health, on_verified: Arc::new(|_| Ok(())),
    };
    let cancel = CancellationToken::new();
    Gateway { cancel: cancel.clone(), handle: tokio::spawn(bridge::run_gateway(deps, cancel)) }
}

async fn wait_for(mut condition: impl FnMut() -> bool) {
    for _ in 0..200 {
        if condition() { return; }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("koşul zamanında sağlanmadı");
}

#[tokio::test]
async fn gateway_end_to_end_filters_updates_routes_callbacks_and_replays_once() {
    let e = env();
    let poller = Arc::new(Poller::default());
    let tool = Arc::new(ToolCallbacks::default());
    let mut edited = json!({"update_id": 13, "message": {"message_id": 1, "from": {"id": USER, "is_bot": false}, "chat": {"id": USER, "type": "private"}, "text": "/not düzenlenmiş"}});
    edited["edited_message"] = edited["message"].clone();
    {
        let mut script = poller.script.lock().unwrap();
        script.push_back(vec![
            update(json!({"update_id": 10, "message": {"message_id": 1, "from": {"id": USER, "is_bot": false}, "chat": {"id": USER, "type": "private"}, "text": "/not gateway notu"}})),
            update(json!({"update_id": 11, "message": {"message_id": 2, "from": {"id": USER, "is_bot": false}, "chat": {"id": -9, "type": "group"}, "text": "/not grup notu"}})),
            update(json!({"update_id": 12, "message": {"message_id": 3, "from": {"id": USER, "is_bot": true}, "chat": {"id": USER, "type": "private"}, "text": "/not bot notu"}})),
            update(edited),
            // Araç onayı namespace'i hafıza işleyicisine gitmez, mevcut işleyiciye gider.
            update(json!({"update_id": 14, "callback_query": {"id": "c1", "from": {"id": USER, "is_bot": false},
                "message": {"message_id": 5, "from": {"id": BOT, "is_bot": true}, "chat": {"id": USER, "type": "private"}, "text": "x"}, "data": format!("a:{}", "1".repeat(48))}})),
            // mem: namespace'i araç onayı işleyicisine ASLA gitmez.
            update(json!({"update_id": 15, "callback_query": {"id": "c2", "from": {"id": USER, "is_bot": false},
                "message": {"message_id": 5, "from": {"id": BOT, "is_bot": true}, "chat": {"id": USER, "type": "private"}, "text": "x"}, "data": format!("mem:a:{}", "2".repeat(48))}})),
        ]);
    }
    let gateway = run_gateway(&e, poller.clone(), tool.clone(), true);
    wait_for(|| e.transport.texts().iter().any(|t| t == "Not kaydedildi.") && e.transport.answers.lock().unwrap().len() >= 2).await;
    gateway.cancel.cancel();
    let report = gateway.handle.await.unwrap().unwrap();
    assert_eq!(report.rejected_updates, 3, "grup, bot ve edited reddedilir");
    assert_eq!(e.notes(), 1);
    assert_eq!(tool.handled.load(Ordering::SeqCst), 1, "yalnız araç onayı verisi eski işleyiciye gider");
    assert_eq!(e.app.calls.load(Ordering::SeqCst), 0, "motor/LLM hiç çağrılmadı");
    assert!(e.transport.sent.lock().unwrap().iter().all(|s| s.chat == USER && s.preview_disabled));
    // Restart + Telegram aynı update'i yeniden teslim eder: ikinci not/yanıt yok.
    let before = e.transport.texts().len();
    poller.script.lock().unwrap().push_back(vec![update(json!({"update_id": 10, "message": {"message_id": 1, "from": {"id": USER, "is_bot": false}, "chat": {"id": USER, "type": "private"}, "text": "/not gateway notu"}}))]);
    let gateway = run_gateway(&e, poller, tool, true);
    tokio::time::sleep(Duration::from_millis(600)).await;
    gateway.cancel.cancel();
    gateway.handle.await.unwrap().unwrap();
    assert_eq!(e.notes(), 1);
    assert_eq!(e.transport.texts().len(), before);
}

#[tokio::test]
async fn gateway_prompts_pending_suggestion_and_button_resolves_it() {
    let e = env();
    let sug = seed_suggestion(&e, "Ağ geçidi önerisi").await;
    let poller = Arc::new(Poller::default());
    let gateway = run_gateway(&e, poller.clone(), Arc::new(ToolCallbacks::default()), true);
    wait_for(|| e.transport.sent.lock().unwrap().iter().any(|s| s.buttons.len() == 2)).await;
    let (keys, mid) = {
        let sent = e.transport.sent.lock().unwrap();
        let index = sent.iter().position(|s| s.buttons.len() == 2).unwrap();
        (sent[index].buttons.clone(), 10 + index as i64)
    };
    let before = e.notes();
    poller.script.lock().unwrap().push_back(vec![update(json!({"update_id": 30, "callback_query": {"id": "c9", "from": {"id": USER, "is_bot": false},
        "message": {"message_id": mid, "from": {"id": BOT, "is_bot": true}, "chat": {"id": USER, "type": "private"}, "text": "x"}, "data": keys[0]}}))]);
    wait_for(|| e.transport.answers.lock().unwrap().iter().any(|a| a == "Not kaydedildi.")).await;
    gateway.cancel.cancel();
    gateway.handle.await.unwrap().unwrap();
    assert_eq!(e.notes(), before + 1);
    assert_eq!(e.db.memory_get_suggestion(&sug.id, ultron_core::memory::Audience::Desktop).unwrap().unwrap().status, SuggestionStatus::Accepted);
}

// ---------------------------------------------------------------------------------------------
// Düzeltme turu 1
// ---------------------------------------------------------------------------------------------

/// C1: sayfa-başı uygun olmayan (güncelleme) adaylar eski uygun öneriyi aç bırakmaz.
#[tokio::test]
async fn pending_suggestions_apply_eligibility_before_the_limit() {
    let e = env();
    let eligible = seed_suggestion(&e, "Eski uygun öneri").await;
    let target = share(&e.svc, "c1-target", "hedef not c1", true, true).await;
    let rev = e.svc.get(target.clone()).await.unwrap().item.revision;
    let receipt = turn_receipt_from_db(&e.db, "chat-1", 2).unwrap().hash().unwrap();
    // 12 daha yeni güncelleme adayı: ilk sayfa (10) ve ikinci sayfa uygun değil.
    for index in 0..12 {
        tokio::time::sleep(Duration::from_millis(3)).await;
        let candidate = SuggestionCandidate {
            target: SuggestionTarget::Update { id: target.clone(), expected_revision: rev },
            memory_type: MemoryType::Rule, title: format!("Güncelleme {index}"), summary: "özet".into(),
            body: format!("gövde {index}"), tags: vec![], project: None,
        };
        let s = MemorySuggestion {
            id: MemoryId::new(), chat_id: "chat-1".into(), logical_turn_id: format!("turn-upd-{index}"), end_seq: 2,
            candidate_hash: candidate.candidate_hash(std::slice::from_ref(&receipt)).unwrap(),
            candidate, receipts: vec![receipt.clone()], status: SuggestionStatus::Pending, created_at: Utc::now(),
            decided_at: None, decided_by: None,
        };
        assert!(matches!(e.db.memory_insert_suggestion(&s).unwrap(), SuggestionInsert::Inserted(_)));
    }
    let pending = e.svc.pending_suggestions(TelegramCaller::private(USER), vec![]).await.unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].id, eligible.id);
    assert_eq!(pending[0].candidate_hash, eligible.candidate_hash);
}

/// C2: yakalama kalıcı kabulden ÖNCE yapılır; çökme pencerelerinde not ne kaybolur ne çoğalır.
#[tokio::test]
async fn note_survives_crash_between_capture_and_acceptance() {
    let e = env();
    // Pencere 1: servis notu yazdı, süreç kabul/ofset yazılmadan öldü (update yeniden teslim edilir).
    let port: Arc<dyn MemoryTelegramPort> = e.svc.clone();
    port.capture_memory(TelegramCaller::private(USER), TelegramCaptureRequest {
        request_id: "tg-55".into(), text: "çökme notu".into(),
        update: ultrond::memory_contracts::VerifiedTelegramUpdate { update_id: 55 },
    }).await.unwrap();
    assert_eq!(e.notes(), 1);
    assert!(e.db.telegram_inbox_entry(BOT, 55).unwrap().is_none(), "kabul henüz yazılmadı");
    let (db2, svc2) = e.reopen();
    let port2: Arc<dyn MemoryTelegramPort> = svc2.clone();
    let mut restarted = CommandProcessor::new(db2.clone(), e.app.clone(), e.clock.clone()).with_memory(Some(port2));
    let result = restarted.message(BOT, 55, &msg(USER, USER, "/not çökme notu"), false).await.unwrap();
    assert_eq!(texts(&result), vec!["Not kaydedildi.".to_string()], "yeniden teslimde kullanıcı yanıt alır");
    assert_eq!(e.notes(), 1, "ikinci not yok");
    assert!(db2.telegram_inbox_entry(BOT, 55).unwrap().is_some());
    // Pencere 2: hiç yakalama olmadan çökme -> yeniden teslimde not yazılır.
    let again = restarted.message(BOT, 56, &msg(USER, USER, "/not ikinci not"), false).await.unwrap();
    assert_eq!(texts(&again), vec!["Not kaydedildi.".to_string()]);
    assert_eq!(e.notes(), 2);
    // Kabulden sonra aynı update: sessiz.
    assert!(restarted.message(BOT, 56, &msg(USER, USER, "/not ikinci not"), false).await.unwrap().outbound.is_empty());
    assert_eq!(e.notes(), 2);
}

/// C3: teslimi belirsiz istem yeniden gönderilmez; kesin hata sınırlı denenir; hız sınırı süre taşır.
#[tokio::test]
async fn uncertain_prompt_is_not_resent_and_retries_are_capped() {
    let e = env();
    seed_suggestion(&e, "Belirsiz teslim").await;
    let cb = e.callbacks();
    e.transport.mode.store(2, Ordering::SeqCst);
    assert_eq!(cb.prompt_pending(USER).await.unwrap(), 0);
    for _ in 0..3 { assert_eq!(cb.prompt_pending(USER).await.unwrap(), 0); }
    assert_eq!(e.transport.sent.lock().unwrap().len(), 1, "mesaj tek kez gönderildi, tekrar yok");
    assert_eq!(cb.uncertain_prompts(), 1);
    // Mesaj gitmiş olabilir ama düğmeleri bağlanamadığı için ölüdür.
    let (key, mid) = { let sent = e.transport.sent.lock().unwrap(); (sent[0].buttons[0].clone(), 10) };
    assert_eq!(cb.handle_callback(&callback_query(USER, USER, mid, &key, false, "private")).await.unwrap(), STALE_TEXT);
    // Kesin hata: en çok MAX_PROMPT_ATTEMPTS deneme, sonra vazgeçilir.
    let e2 = env();
    seed_suggestion(&e2, "Kesin hata").await;
    let cb2 = e2.callbacks();
    e2.transport.mode.store(1, Ordering::SeqCst);
    for _ in 0..MAX_PROMPT_ATTEMPTS { assert_eq!(cb2.prompt_pending(USER).await.unwrap_err(), PromptError::Gateway(GatewayError::Unavailable)); }
    e2.transport.mode.store(0, Ordering::SeqCst);
    assert_eq!(cb2.prompt_pending(USER).await.unwrap(), 0, "deneme sınırından sonra otomatik yeniden gönderim yok");
    assert!(e2.transport.sent.lock().unwrap().is_empty());
    // Hız sınırı bekleme süresini taşır ve sayacı tüketir.
    let e3 = env();
    seed_suggestion(&e3, "Hız sınırı").await;
    let cb3 = e3.callbacks();
    e3.transport.mode.store(3, Ordering::SeqCst);
    assert_eq!(cb3.prompt_pending(USER).await.unwrap_err(), PromptError::RateLimited(Duration::from_secs(7)));
    e3.transport.mode.store(0, Ordering::SeqCst);
    assert_eq!(cb3.prompt_pending(USER).await.unwrap(), 1);
}

/// C4: gerçek eşzamanlı yarış: masaüstü ve Telegram aynı anda çözer; tam bir uygulama olur.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_desktop_and_telegram_resolution_applies_exactly_once() {
    for round in 0..4 {
        let e = env();
        let sug = seed_suggestion(&e, &format!("Eşzamanlı {round}")).await;
        let cb = e.callbacks();
        let (keys, mid) = prompt(&e, &cb).await;
        let before = e.notes();
        let q = callback_query(USER, USER, mid, &keys[0], false, "private");
        let (desktop, telegram) = tokio::join!(
            e.svc.resolve_suggestion(format!("desk-race-{round}"), sug.id.clone(), true, sug.candidate_hash.clone()),
            cb.handle_callback(&q),
        );
        let _ = (desktop, telegram);
        assert_eq!(e.notes(), before + 1, "tur {round}: tam bir not");
        let stored = e.db.memory_get_suggestion(&sug.id, ultron_core::memory::Audience::Desktop).unwrap().unwrap();
        assert_eq!(stored.status, SuggestionStatus::Accepted);
    }
}

/// S1: işlemci ve port düzeyinde bot/grup/uyumsuz sohbet reddi.
#[tokio::test]
async fn processor_and_port_recheck_private_chat_and_identity() {
    let e = env();
    let mut p = e.processor();
    let bot: TelegramMessage = serde_json::from_value(json!({"message_id": 1, "from": {"id": USER, "is_bot": true}, "chat": {"id": USER, "type": "private"}, "text": "/not bot"})).unwrap();
    let group: TelegramMessage = serde_json::from_value(json!({"message_id": 1, "from": {"id": USER, "is_bot": false}, "chat": {"id": -50, "type": "group"}, "text": "/not grup"})).unwrap();
    let mismatch = msg(USER, 5555, "/not uyumsuz");
    let group_same_id: TelegramMessage = serde_json::from_value(json!({"message_id": 1, "from": {"id": USER, "is_bot": false}, "chat": {"id": USER, "type": "supergroup"}, "text": "/hafiza x"})).unwrap();
    for (index, message) in [bot, group, mismatch, group_same_id].iter().enumerate() {
        let result = p.message(BOT, 300 + index as i64, message, false).await.unwrap();
        assert!(result.outbound.is_empty() && result.accepted.is_none());
        assert!(e.db.telegram_inbox_entry(BOT, 300 + index as i64).unwrap().is_none(), "kabul/yan etki yok");
    }
    assert_eq!(e.notes(), 0);
    assert_eq!(e.app.calls.load(Ordering::SeqCst), 0);
    // Port düzeyi.
    let req = |id: i64| TelegramCaptureRequest { request_id: format!("tg-{id}"), text: "x".into(), update: ultrond::memory_contracts::VerifiedTelegramUpdate { update_id: id } };
    for caller in [
        TelegramCaller { user_id: USER, private_chat_id: -50 },
        TelegramCaller { user_id: USER, private_chat_id: 5555 },
        TelegramCaller { user_id: -1, private_chat_id: -1 },
        TelegramCaller { user_id: 0, private_chat_id: 0 },
        TelegramCaller::private(9999),
    ] {
        assert!(matches!(e.svc.capture_memory(caller, req(9)).await, Err(MemoryError::Unauthorized(_))), "{caller:?}");
        assert!(matches!(e.svc.search_memory(caller, "x".into(), None).await, Err(MemoryError::Unauthorized(_))));
        assert!(matches!(e.svc.pending_suggestions(caller, vec![]).await, Err(MemoryError::Unauthorized(_))));
        assert!(matches!(
            e.svc.resolve_memory_suggestion(caller, "tgs-x".into(), MemoryId::new(), true, Sha256Hash::of(b"s")).await,
            Err(MemoryError::Unauthorized(_))
        ));
    }
    // Canlı listesi yok (statik kullanıcı): pozitif olmayan kimlik eşit olsa da reddedilir.
    let tmp = TempDir::new().unwrap();
    let paths = Paths::from_root(std::fs::canonicalize(tmp.path()).unwrap().join("u"));
    paths.ensure().unwrap();
    let svc = MemoryService::new(MemoryServiceConfig {
        db: Arc::new(Db::open(&paths.db).unwrap()),
        vault: Vault::open(&paths.root.join("v"), &paths).unwrap(),
        trash: Trash::new(&paths),
        telegram_user_id: Some(-5),
    });
    assert!(matches!(svc.capture_memory(TelegramCaller::private(-5), req(10)).await, Err(MemoryError::Unauthorized(_))));
    // Geçersiz canlı yapılandırma (çok kullanıcı) fail-closed.
    e.settings.write().unwrap().allowed_user_ids = vec![USER; 1000];
    assert!(matches!(e.svc.search_memory(TelegramCaller::private(USER), "x".into(), None).await, Err(MemoryError::Unauthorized(_))));
}

/// S2: istem, masaüstünde aktif kullanıcıya (Away modu) gitmez; uzaktayken gider.
#[tokio::test]
async fn gateway_prompt_respects_away_mode_and_desktop_presence() {
    let e = env();
    e.settings.write().unwrap().notify = ultron_core::config::NotifyMode::Away;
    seed_suggestion(&e, "Away kapısı").await;
    let presence = Arc::new(DesktopPresence::new(e.clock.clone()));
    presence.heartbeat(ControlRole::Approver, "test-desktop").unwrap();
    let log = Arc::new(EventLog::new(e.db.clone(), e.paths.clone()));
    let approvals = Arc::new(Approvals::new(e.db.clone(), log.clone(), e.paths.clone()));
    let (health, _rx) = tokio::sync::watch::channel(GatewayHealth::default());
    let port: Arc<dyn MemoryTelegramPort> = e.svc.clone();
    let deps = GatewayDependencies {
        db: e.db.clone(), log, approvals, app: e.app.clone(), transport: e.transport.clone(), poller: Arc::new(Poller::default()),
        callbacks: Arc::new(ToolCallbacks::default()), origins: Arc::new(NoOrigins), clock: e.clock.clone(),
        presence, config: e.settings.clone(), memory: Some(port), health, on_verified: Arc::new(|_| Ok(())),
    };
    let cancel = CancellationToken::new();
    let handle = tokio::spawn(bridge::run_gateway(deps, cancel.clone()));
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert!(e.transport.sent.lock().unwrap().is_empty(), "kullanıcı masaüstünde aktifken istem gitmemeli");
    // Masaüstü uzaklaşır (kira süresi dolar): istem gönderilir.
    e.clock.advance(3600);
    wait_for(|| e.transport.sent.lock().unwrap().iter().any(|s| s.buttons.len() == 2)).await;
    cancel.cancel();
    handle.await.unwrap().unwrap();
}

/// S2: allowlist'ten çıkarılan kullanıcıya gönderimden önce yeniden denetimle istem gitmez.
#[tokio::test]
async fn prompt_rechecks_authorization_before_sending() {
    let e = env();
    seed_suggestion(&e, "Yetki yeniden").await;
    let cb = e.callbacks();
    e.settings.write().unwrap().allowed_user_ids = vec![5555];
    assert_eq!(cb.prompt_pending(USER).await.unwrap_err(), PromptError::Gateway(GatewayError::Unauthorized));
    assert!(e.transport.sent.lock().unwrap().is_empty());
}

struct ListPort { refs: Mutex<Vec<PendingSuggestionRef>> }
impl MemoryTelegramPort for ListPort {
    fn capture_memory(&self, _: TelegramCaller, _: TelegramCaptureRequest) -> MemFuture<'_, Result<ultron_core::memory::MemoryItemView, MemoryError>> { panic!() }
    fn search_memory(&self, _: TelegramCaller, _: String, _: Option<u32>) -> MemFuture<'_, Result<Vec<MemorySearchHit>, MemoryError>> { panic!() }
    fn resolve_memory_suggestion(&self, _: TelegramCaller, _: String, _: MemoryId, _: bool, _: Sha256Hash) -> MemFuture<'_, Result<MemorySuggestion, MemoryError>> { panic!() }
    fn confirm_pending(&self, _: TelegramCaller, ids: Vec<MemoryId>) -> MemFuture<'_, Result<Vec<MemoryId>, MemoryError>> {
        let current = self.refs.lock().unwrap().clone();
        Box::pin(async move { Ok(ids.into_iter().filter(|id| current.iter().any(|r| &r.id == id)).collect()) })
    }
    fn pending_suggestions(&self, _: TelegramCaller, _: Vec<MemoryId>) -> MemFuture<'_, Result<Vec<PendingSuggestionRef>, MemoryError>> {
        let refs = self.refs.lock().unwrap().clone();
        Box::pin(async move { Ok(refs) })
    }
}
fn refs(n: usize) -> Vec<PendingSuggestionRef> {
    (0..n).map(|i| PendingSuggestionRef { id: MemoryId::new(), candidate_hash: Sha256Hash::of(format!("s{i}").as_bytes()) }).collect()
}
async fn fill(cb: &MemoryCallbacks, user: i64) -> usize {
    let mut total = 0;
    loop {
        let n = cb.prompt_pending(user).await.unwrap();
        if n == 0 { return total; }
        total += n;
    }
}

/// S3: dolu nonce tablosu, artık bekleyen olmayan öneri ve allowlist dışı kullanıcı nonce'larını atar.
#[tokio::test]
async fn full_nonce_table_evicts_stale_and_removed_user_entries() {
    let e = env();
    let list = Arc::new(ListPort { refs: Mutex::new(refs(40)) });
    let cb = MemoryCallbacks::new(list.clone(), e.transport.clone(), e.settings.clone(), e.clock.clone());
    assert_eq!(fill(&cb, USER).await, 32, "64 nonce = 32 istem; tablo dolu");
    // Öneriler artık bekleyen değil; yenisi gelir -> eskiler atılır, yeni istem gider.
    *list.refs.lock().unwrap() = refs(1);
    assert_eq!(cb.prompt_pending(USER).await.unwrap(), 1);
    // İkinci senaryo: kullanıcı allowlist'ten çıkar, başka kullanıcı için yer açılır.
    let e2 = env();
    let shared = refs(40);
    let list2 = Arc::new(ListPort { refs: Mutex::new(shared) });
    let cb2 = MemoryCallbacks::new(list2, e2.transport.clone(), e2.settings.clone(), e2.clock.clone());
    assert_eq!(fill(&cb2, USER).await, 32);
    assert_eq!(cb2.prompt_pending(5555).await.unwrap(), 0, "tablo dolu ve herkes hâlâ izinli/bekleyen: yer yok");
    e2.settings.write().unwrap().allowed_user_ids = vec![5555];
    assert_eq!(cb2.prompt_pending(5555).await.unwrap(), 3, "kaldırılan kullanıcının nonce'ları atıldı");
}

// ---------------------------------------------------------------------------------------------
// Düzeltme turu 2
// ---------------------------------------------------------------------------------------------

fn insert_candidate(e: &Env, target: SuggestionTarget, title: &str, offset_ms: i64, base: chrono::DateTime<Utc>) -> MemorySuggestion {
    let receipt = turn_receipt_from_db(&e.db, "chat-1", 2).unwrap().hash().unwrap();
    let candidate = SuggestionCandidate {
        target, memory_type: MemoryType::Rule, title: title.into(), summary: "özet".into(),
        body: format!("gövde {title}"), tags: vec![], project: None,
    };
    let s = MemorySuggestion {
        id: MemoryId::new(), chat_id: "chat-1".into(), logical_turn_id: format!("turn-{title}"), end_seq: 2,
        candidate_hash: candidate.candidate_hash(std::slice::from_ref(&receipt)).unwrap(),
        candidate, receipts: vec![receipt], status: SuggestionStatus::Pending,
        created_at: base + chrono::Duration::milliseconds(offset_ms), decided_at: None, decided_by: None,
    };
    assert!(matches!(e.db.memory_insert_suggestion(&s).unwrap(), SuggestionInsert::Inserted(_)));
    s
}

/// R1: tarama tavanı yok; 520 uygun olmayan daha yeni aday arkasındaki uygun öneri görülür.
#[tokio::test]
async fn eligible_suggestion_behind_hundreds_of_ineligible_ones_is_found() {
    let e = env();
    let eligible = seed_suggestion(&e, "Çok eski uygun").await;
    let target = share(&e.svc, "r1-target", "hedef r1", true, true).await;
    let rev = e.svc.get(target.clone()).await.unwrap().item.revision;
    let base = Utc::now() + chrono::Duration::seconds(5);
    for index in 0..520 {
        insert_candidate(&e, SuggestionTarget::Update { id: target.clone(), expected_revision: rev }, &format!("u{index}"), index, base);
    }
    let pending = e.svc.pending_suggestions(TelegramCaller::private(USER), vec![]).await.unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].id, eligible.id);
    // Dışlama kümesi SQL'de uygulanır: uygun öneri dışlanınca boş döner.
    assert!(e.svc.pending_suggestions(TelegramCaller::private(USER), vec![eligible.id.clone()]).await.unwrap().is_empty());
}

/// R2: sürekli bekleyen ilk 10 istemli öneri, 11. öneriyi aç bırakmaz.
#[tokio::test]
async fn eleventh_pending_suggestion_is_prompted_after_ten_prompted_ones() {
    let e = env();
    seed_suggestion(&e, "Birinci").await;
    let base = Utc::now() + chrono::Duration::seconds(5);
    for index in 0..10 { insert_candidate(&e, SuggestionTarget::New, &format!("yeni{index}"), index, base); }
    assert_eq!(e.svc.suggestions(Some(SuggestionStatus::Pending), None, None).await.unwrap().items.len(), 10, "sayfa sınırı: ilk 10");
    let cb = e.callbacks();
    assert_eq!(fill(&cb, USER).await, 11, "11 bekleyen önerinin hepsi istemlendi");
    assert_eq!(e.transport.sent.lock().unwrap().len(), 11);
    assert_eq!(cb.prompt_pending(USER).await.unwrap(), 0, "yineleme yok");
}

/// R3: yeniden deneme sayaçları başarıda ve tükenmede temizlenir.
#[tokio::test]
async fn attempt_counters_are_cleared_on_success_and_exhaustion() {
    let e = env();
    seed_suggestion(&e, "Sayaç").await;
    let cb = e.callbacks();
    e.transport.mode.store(1, Ordering::SeqCst);
    assert!(cb.prompt_pending(USER).await.is_err());
    assert_eq!(cb.tracked_attempts(), 1);
    e.transport.mode.store(0, Ordering::SeqCst);
    assert_eq!(cb.prompt_pending(USER).await.unwrap(), 1);
    assert_eq!(cb.tracked_attempts(), 0, "başarıda temizlendi");
    let e2 = env();
    seed_suggestion(&e2, "Sayaç iki").await;
    let cb2 = e2.callbacks();
    e2.transport.mode.store(1, Ordering::SeqCst);
    for _ in 0..MAX_PROMPT_ATTEMPTS { let _ = cb2.prompt_pending(USER).await; }
    assert_eq!(cb2.tracked_attempts(), 0, "tükenmede temizlendi");
}

// ---------------------------------------------------------------------------------------------
// Düzeltme turu 3
// ---------------------------------------------------------------------------------------------

/// Tablo doluyken istemli ama hâlâ bekleyen önerilerin düğmeleri atılmaz; slot açılınca 33. istemlenir.
#[tokio::test]
async fn full_table_keeps_live_buttons_and_prompts_the_33rd_when_a_slot_frees() {
    let e = env();
    seed_suggestion(&e, "Birinci").await;
    let base = Utc::now() + chrono::Duration::seconds(5);
    for index in 0..32 { insert_candidate(&e, SuggestionTarget::New, &format!("n{index}"), index, base); }
    let cb = e.callbacks();
    assert_eq!(fill(&cb, USER).await, 32, "tablo (64 nonce) doldu; 33. henüz istemlenmedi");
    // Temizlik tetiklenir: hâlâ bekleyen canlı düğmeler atılmamalı, yeni istem de gitmemeli.
    assert_eq!(cb.prompt_pending(USER).await.unwrap(), 0);
    assert_eq!(cb.prompt_pending(USER).await.unwrap(), 0);
    let prompts: Vec<(Vec<String>, i64)> = e.transport.sent.lock().unwrap().iter().enumerate().map(|(i, s)| (s.buttons.clone(), 10 + i as i64)).collect();
    assert_eq!(prompts.len(), 32);
    // İlk istem reddedilir (slot açar); 33. artık istemlenir.
    let (keys, mid) = &prompts[0];
    assert_eq!(cb.handle_callback(&callback_query(USER, USER, *mid, &keys[1], false, "private")).await.unwrap(), "Öneri reddedildi.");
    assert_eq!(cb.prompt_pending(USER).await.unwrap(), 1, "slot açılınca 33. öneri istemlendi");
    assert_eq!(e.transport.sent.lock().unwrap().len(), 33);
    // Kalan 31 ilk düğme ve 33. düğme hâlâ çözülür (hiçbiri bayatlamadı).
    let all: Vec<(Vec<String>, i64)> = e.transport.sent.lock().unwrap().iter().enumerate().map(|(i, s)| (s.buttons.clone(), 10 + i as i64)).collect();
    for (keys, mid) in all.iter().skip(1) {
        let answer = cb.handle_callback(&callback_query(USER, USER, *mid, &keys[1], false, "private")).await.unwrap();
        assert_eq!(answer, "Öneri reddedildi.", "canlı düğme bayatlamamalı");
    }
}

/// confirm_pending beklenirken eklenen yeni nonce, sorgulanmadığı için temizlikte silinmez.
struct HookPort {
    refs: Mutex<Vec<PendingSuggestionRef>>,
    cb: Mutex<Option<Arc<MemoryCallbacks>>>,
    first_buttons: Mutex<Option<(Vec<String>, i64)>>,
    armed: std::sync::atomic::AtomicBool,
}
impl MemoryTelegramPort for HookPort {
    fn capture_memory(&self, _: TelegramCaller, _: TelegramCaptureRequest) -> MemFuture<'_, Result<ultron_core::memory::MemoryItemView, MemoryError>> { panic!() }
    fn search_memory(&self, _: TelegramCaller, _: String, _: Option<u32>) -> MemFuture<'_, Result<Vec<MemorySearchHit>, MemoryError>> { panic!() }
    fn resolve_memory_suggestion(&self, _: TelegramCaller, _: String, _: MemoryId, _: bool, _: Sha256Hash) -> MemFuture<'_, Result<MemorySuggestion, MemoryError>> {
        Box::pin(async { Err(MemoryError::NotFound) })
    }
    fn pending_suggestions(&self, _: TelegramCaller, _: Vec<MemoryId>) -> MemFuture<'_, Result<Vec<PendingSuggestionRef>, MemoryError>> {
        let refs = self.refs.lock().unwrap().clone();
        Box::pin(async move { Ok(refs) })
    }
    fn confirm_pending(&self, _: TelegramCaller, ids: Vec<MemoryId>) -> MemFuture<'_, Result<Vec<MemoryId>, MemoryError>> {
        Box::pin(async move {
            if self.armed.swap(false, Ordering::SeqCst) {
                let cb = self.cb.lock().unwrap().clone().unwrap();
                // Eşzamanlı callback bir slot açar ve eşzamanlı istem yeni bir öneri için nonce ekler.
                let (keys, mid) = self.first_buttons.lock().unwrap().clone().unwrap();
                cb.handle_callback(&callback_query(USER, USER, mid, &keys[1], false, "private")).await.unwrap();
                self.refs.lock().unwrap().push(refs(1).remove(0));
                assert_eq!(cb.prompt_pending(USER).await.unwrap(), 1);
            }
            let current = self.refs.lock().unwrap().clone();
            Ok(ids.into_iter().filter(|id| current.iter().any(|r| &r.id == id)).collect())
        })
    }
}

#[tokio::test]
async fn nonce_added_during_confirmation_is_not_evicted() {
    let e = env();
    let port = Arc::new(HookPort { refs: Mutex::new(refs(32)), cb: Mutex::new(None), first_buttons: Mutex::new(None), armed: false.into() });
    let cb = Arc::new(MemoryCallbacks::new(port.clone(), e.transport.clone(), e.settings.clone(), e.clock.clone()));
    *port.cb.lock().unwrap() = Some(cb.clone());
    assert_eq!(fill(&cb, USER).await, 32);
    let first = { let sent = e.transport.sent.lock().unwrap(); (sent[0].buttons.clone(), 10) };
    *port.first_buttons.lock().unwrap() = Some(first);
    port.armed.store(true, Ordering::SeqCst);
    assert_eq!(cb.prompt_pending(USER).await.unwrap(), 0);
    let sent = e.transport.sent.lock().unwrap().clone();
    assert_eq!(sent.len(), 33, "eşzamanlı istem gitti");
    drop(sent);
    // Sorgulanmamış yeni nonce temizlikten sağ çıktı: düğmesi bayatlamadı.
    let (keys, mid) = { let sent = e.transport.sent.lock().unwrap(); (sent[32].buttons.clone(), 10 + 32) };
    assert_eq!(cb.handle_callback(&callback_query(USER, USER, mid, &keys[1], false, "private")).await.unwrap(), "Öneri artık yok.");
}
