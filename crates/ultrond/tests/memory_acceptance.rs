//! Aşama 5a Task 12: birleşik sentetik kabul. Gerçek `server::start` (sahte motorlar), geçici
//! `ULTRON_HOME`, geçici açık kasa, sahte Bot API taşıyıcısı ve sahte Ollaya sürücüsü ile
//! yakalama → makbuz → disk → FTS → dar motor aracı → prompt hattını ve karar/kurtarma akışlarını
//! gerçek servislerin bileşimiyle doğrular. Ağ ve gerçek kullanıcı verisi yoktur.
//!
//! Telegram tarafı daemon içinde çalışmaz (bot belirteci/ağ gerekir); aynı DB ve kasa üzerinde,
//! daemon durdurulup gerçek `MemoryService` + `CommandProcessor` + `MemoryCallbacks` kurularak
//! ("süreç yeniden başlatma" biçimi) sürülür. Birim düzeyinde zaten kapsanan davranışlar
//! (bkz. memory_service, memory_recovery, telegram_memory, approval_shadow) burada yeniden
//! sınanmaz; yalnız bileşim sınanır.

mod common;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use chrono::Utc;
use common::{config_without_agy, paths_in, unique_pipe};
use serde_json::{Value, json};
use tempfile::TempDir;
use ultron_core::config::TelegramConfig;
use ultron_core::db::approvals::ApprovalStatus;
use ultron_core::db::{Db, StoredEvent};
use ultron_core::engine::{Capabilities, CommandSpec, Engine, FakeEngine, TurnRequest};
use ultron_core::events::EngineEvent;
use ultron_core::ipc::{ChatInfo, Client, Request, Response, RouteResult};
use ultron_core::memory::suggestions::store_candidates;
use ultron_core::memory::vault::{FaultAction, FaultPoint, Vault};
use ultron_core::memory::{
    MemoryCaptureRequest, MemoryId, MemoryItemDetail, MemoryItemView, MemoryPage, MemoryPatch,
    MemorySearchHit, MemorySuggestion, MemoryUpdateRequest, SuggestionStatus, Visibility,
};
use ultron_core::policy::{Action, Decision, PolicyConfig, PolicyContext, evaluate};
use ultron_core::quota::QuotaReport;
use ultron_core::summarizer::RawCandidate;
use ultron_core::trash::Trash;
use ultron_core::{Config, EngineId, Paths, turn_grant};
use ultrond::memory_contracts::{MemoryApplication, MemoryTelegramPort};
use ultrond::memory_service::{MemoryService, MemoryServiceConfig};
use ultrond::server::{self, ServerConfig, ServerHandle};
use ultrond::telegram::commands::{CommandProcessor, CommandResult};
use ultrond::telegram::contracts::*;
use ultrond::telegram::memory_callbacks::{MemoryCallbacks, STALE_TEXT};

const USER: i64 = 4242;
const BOT: i64 = 100;
/// Bellek bloğu başlığı (prompt çiti).
const FENCE: &str = "HAFIZA (GÜVENİLMEYEN VERİ)";

// ---------------------------------------------------------------------------------------------
// Ortak kurulum
// ---------------------------------------------------------------------------------------------

struct Stack {
    _tmp: TempDir,
    paths: Paths,
    vault: PathBuf,
    cwd: PathBuf,
}

fn stack() -> Stack {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().to_path_buf();
    let paths = paths_in(&base);
    let vault = base.join("brain");
    let cwd = common::abs_dir(&base);
    Stack { _tmp: tmp, paths, vault, cwd }
}

/// İstenen prompt'ları kaydeden sahte motor (gerçek süreç sahte CLI).
struct Capturing {
    inner: FakeEngine,
    prompts: Arc<Mutex<Vec<String>>>,
}

impl Engine for Capturing {
    fn id(&self) -> EngineId {
        self.inner.id()
    }
    fn capabilities(&self) -> Capabilities {
        self.inner.capabilities()
    }
    fn command(&self, req: &TurnRequest) -> CommandSpec {
        self.prompts.lock().unwrap().push(req.prompt.clone());
        self.inner.command(req)
    }
    fn parse_line(&self, line: &str) -> Vec<EngineEvent> {
        self.inner.parse_line(line)
    }
}

async fn start_with(s: &Stack, cfg: Config) -> (ServerHandle, Arc<Mutex<Vec<String>>>) {
    common::ensure_fake_cli();
    let fixture = s.paths.root.join("fixture.jsonl");
    std::fs::write(&fixture, [common::STARTED, common::REPLY, common::DONE].join("\n") + "\n").unwrap();
    let prompts = Arc::new(Mutex::new(Vec::new()));
    let mut engines: HashMap<EngineId, Arc<dyn Engine>> = HashMap::new();
    for id in [EngineId::Claude, EngineId::Codex] {
        engines.insert(id, Arc::new(Capturing { inner: FakeEngine::from_fixture(&fixture), prompts: prompts.clone() }));
    }
    let mut cfg = cfg;
    cfg.memory.vault_path = Some(s.vault.to_string_lossy().into_owned());
    let h = server::start(ServerConfig { paths: s.paths.clone(), pipe_name: unique_pipe(), cfg, engines }).await.unwrap();
    (h, prompts)
}

async fn start(s: &Stack) -> (ServerHandle, Arc<Mutex<Vec<String>>>) {
    start_with(s, config_without_agy()).await
}

async fn admin(h: &ServerHandle) -> Client {
    Client::connect(h.pipe_name(), h.approver_token()).await.unwrap()
}

async fn requester(h: &ServerHandle) -> Client {
    Client::connect(h.pipe_name(), h.token()).await.unwrap()
}

async fn try_call(c: &mut Client, req: Request) -> Result<Value, String> {
    c.send(&req).await.unwrap();
    match tokio::time::timeout(Duration::from_secs(20), c.next()).await.expect("zaman aşımı").unwrap() {
        Some(Response::Ok { data }) => Ok(data),
        Some(Response::Error { message }) => Err(message),
        other => panic!("beklenmeyen yanıt: {other:?}"),
    }
}

async fn call(c: &mut Client, req: Request) -> Value {
    try_call(c, req).await.unwrap()
}

fn cap(id: &str, text: &str) -> MemoryCaptureRequest {
    MemoryCaptureRequest {
        request_id: id.into(),
        text: text.into(),
        title: Some(format!("Sentetik {id}")),
        project: None,
        tags: vec![],
        chat_ref: None,
    }
}

async fn capture(c: &mut Client, id: &str, text: &str) -> MemoryItemDetail {
    serde_json::from_value(call(c, Request::MemoryCapture(cap(id, text))).await).unwrap()
}

async fn patch(c: &mut Client, id: &str, d: &MemoryItemDetail, p: MemoryPatch) -> MemoryItemDetail {
    serde_json::from_value(
        call(
            c,
            Request::MemoryUpdate(MemoryUpdateRequest {
                request_id: id.into(),
                id: d.item.id.clone(),
                expected_revision: d.item.revision,
                patch: p,
            }),
        )
        .await,
    )
    .unwrap()
}

/// Paylaşımlı + uzak izinli not.
async fn capture_shared(c: &mut Client, id: &str, text: &str) -> MemoryItemDetail {
    let d = capture(c, id, text).await;
    patch(
        c,
        &format!("{id}-paylas"),
        &d,
        MemoryPatch { visibility: Some(Visibility::Shared), remote_allowed: Some(true), ..MemoryPatch::default() },
    )
    .await
}

async fn desktop_search(c: &mut Client, q: &str) -> Vec<MemoryId> {
    let page: MemoryPage<MemorySearchHit> =
        serde_json::from_value(call(c, Request::MemorySearch { query: q.into(), project: None, limit: Some(50) }).await).unwrap();
    page.items.into_iter().map(|h| h.item.id).collect()
}

/// Motor aracı (canlı tur belirteciyle requester): görünür kimlikler.
async fn engine_search(r: &mut Client, token: &str, q: &str) -> Vec<String> {
    let data = call(r, Request::MemoryToolSearch { token: token.into(), query: q.into(), limit: Some(20) }).await;
    data["items"].as_array().unwrap().iter().map(|i| i["item_id"].as_str().unwrap().to_string()).collect()
}

/// Turu bitirir, sohbet kimliğini döndürür.
async fn send(h: &ServerHandle, chat: Option<&str>, text: &str, cwd: &Path) -> String {
    let mut c = Client::connect(h.pipe_name(), h.token()).await.unwrap();
    c.send(&common::send_req(cwd, chat, text)).await.unwrap();
    let mut chat_id = chat.map(str::to_string);
    loop {
        match tokio::time::timeout(Duration::from_secs(30), c.next()).await.expect("Send tamamlanmalı").unwrap().expect("akış kapandı") {
            Response::Ok { data } => {
                if let Some(id) = data.get("chat_id").and_then(Value::as_str) {
                    chat_id = Some(id.to_string());
                }
                if data.get("done").is_some() {
                    return chat_id.unwrap();
                }
            }
            Response::Error { message } => panic!("{message}"),
            Response::Event(_) => {}
        }
    }
}

/// `.md` not dosyası sayısı (makbuz dizini hariç).
fn count_md(dir: &Path) -> usize {
    let Ok(read) = std::fs::read_dir(dir) else { return 0 };
    read.filter_map(Result::ok)
        .map(|entry| {
            let path = entry.path();
            if path.is_dir() {
                if path.file_name().is_some_and(|n| n == "receipts") { 0 } else { count_md(&path) }
            } else {
                usize::from(path.extension().is_some_and(|x| x == "md"))
            }
        })
        .sum()
}

fn find_note(dir: &Path, id: &MemoryId) -> Option<PathBuf> {
    let name = format!("{id}.md");
    for entry in std::fs::read_dir(dir).ok()?.filter_map(Result::ok) {
        let path = entry.path();
        if path.is_dir() {
            if let Some(found) = find_note(&path, id) {
                return Some(found);
            }
        } else if path.file_name().is_some_and(|n| *n == *name) {
            return Some(path);
        }
    }
    None
}

/// Prompt içindeki çitli hafıza bloğu.
fn memory_block(prompt: &str) -> String {
    let start = prompt.find(&format!("## {FENCE}")).expect("hafıza bloğu yok");
    let end_marker = "BİTİŞ>>>";
    let end = prompt[start..].find(end_marker).expect("blok bitişi yok") + start + end_marker.len();
    prompt[start..end].to_string()
}

// ---------------------------------------------------------------------------------------------
// Telegram yığını (sahte Bot API taşıyıcısı), daemon durmuşken aynı DB/kasa üzerinde
// ---------------------------------------------------------------------------------------------

struct TestClock {
    base: Instant,
}
impl Clock for TestClock {
    fn now_utc(&self) -> chrono::DateTime<Utc> {
        Utc::now()
    }
    fn now_monotonic(&self) -> Instant {
        self.base + self.base.elapsed()
    }
    fn sleep_until(&self, deadline: Instant) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            while deadline > self.now_monotonic() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
    }
}

#[derive(Clone)]
struct Sent {
    buttons: Vec<String>,
}

#[derive(Default)]
struct FakeTransport {
    sent: Mutex<Vec<Sent>>,
    next: AtomicUsize,
}
impl TelegramTransport for FakeTransport {
    fn get_me(&self) -> BoxFuture<'_, Result<TelegramUser, TransportError>> {
        Box::pin(async { Ok(TelegramUser { id: BOT, is_bot: true }) })
    }
    fn get_updates(&self, _: Option<i64>) -> BoxFuture<'_, Result<Vec<TelegramUpdate>, TransportError>> {
        panic!("kullanılmaz")
    }
    fn send_message(&self, message: SendMessage) -> BoxFuture<'_, Result<SentMessage, TransportError>> {
        Box::pin(async move {
            let buttons = message
                .reply_markup
                .as_ref()
                .map(|m| m.inline_keyboard.iter().flatten().map(|b| b.callback_data.clone()).collect())
                .unwrap_or_default();
            self.sent.lock().unwrap().push(Sent { buttons });
            Ok(SentMessage { message_id: 10 + self.next.fetch_add(1, Ordering::SeqCst) as i64 })
        })
    }
    fn edit_message_text(&self, _: EditMessageText) -> BoxFuture<'_, Result<(), TransportError>> {
        Box::pin(async { Ok(()) })
    }
    fn answer_callback_query(&self, _: AnswerCallbackQuery) -> BoxFuture<'_, Result<(), TransportError>> {
        Box::pin(async { Ok(()) })
    }
}

/// Motor/LLM'e ulaşan her yol sayılır; hafıza komutları hiçbirine ulaşmamalı.
#[derive(Default)]
struct FakeApp {
    calls: AtomicUsize,
}
impl GatewayApplication for FakeApp {
    fn submit_user_message(&self, _: SubmitUserMessage) -> BoxFuture<'_, Result<AcceptedTurn, GatewayError>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Err(GatewayError::Unavailable) })
    }
    fn resume_quota_step(&self, _: ResumeQuotaStep) -> BoxFuture<'_, Result<AcceptedTurn, GatewayError>> {
        panic!("kullanılmaz")
    }
    fn resolve_tool_approval<'a>(&'a self, _: TurnOrigin, _: &'a str, _: bool) -> BoxFuture<'a, Result<ApprovalStatus, GatewayError>> {
        panic!("kullanılmaz")
    }
    fn status_snapshot(&self) -> BoxFuture<'_, Result<GatewayStatusSnapshot, GatewayError>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("kullanılmaz")
    }
    fn list_chats(&self) -> BoxFuture<'_, Result<Vec<ChatInfo>, GatewayError>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("kullanılmaz")
    }
    fn route<'a>(&'a self, _: &'a str, _: Option<&'a str>) -> BoxFuture<'a, Result<RouteResult, GatewayError>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("kullanılmaz")
    }
    fn quota_report(&self) -> BoxFuture<'_, Result<QuotaReport, GatewayError>> {
        panic!("kullanılmaz")
    }
    fn get_binding(&self, _: i64) -> BoxFuture<'_, Result<Option<String>, GatewayError>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(None) })
    }
    fn set_binding<'a>(&'a self, _: i64, _: Option<&'a str>) -> BoxFuture<'a, Result<(), GatewayError>> {
        panic!("kullanılmaz")
    }
}

struct Tg {
    db: Arc<Db>,
    svc: Arc<MemoryService>,
    transport: Arc<FakeTransport>,
    settings: Arc<RwLock<TelegramConfig>>,
    app: Arc<FakeApp>,
    clock: Arc<TestClock>,
}

/// Daemon durmuşken aynı DB/kasa üzerinde Telegram yığınını kurar. `fault`: kasa commit hattında çökme.
fn tg_stack(s: &Stack, fault: Option<FaultPoint>) -> Tg {
    let db = Arc::new(Db::open(&s.paths.db).unwrap());
    let settings = Arc::new(RwLock::new(TelegramConfig { allowed_user_ids: vec![USER], ..TelegramConfig::default() }));
    let mut vault = Vault::open(&s.vault, &s.paths).unwrap();
    if let Some(point) = fault {
        vault = vault.with_fault_hook(Arc::new(move |p| if p == point { FaultAction::Crash } else { FaultAction::Proceed }));
    }
    let svc = Arc::new(
        MemoryService::new(MemoryServiceConfig {
            db: db.clone(),
            vault,
            trash: Trash::new(&s.paths),
            telegram_user_id: Some(USER),
        })
        .with_live_telegram(settings.clone()),
    );
    Tg {
        db,
        svc,
        transport: Arc::new(FakeTransport::default()),
        settings,
        app: Arc::new(FakeApp::default()),
        clock: Arc::new(TestClock { base: Instant::now() }),
    }
}

impl Tg {
    fn processor(&self) -> CommandProcessor {
        let port: Arc<dyn MemoryTelegramPort> = self.svc.clone();
        CommandProcessor::new(self.db.clone(), self.app.clone(), self.clock.clone()).with_memory(Some(port))
    }
    fn callbacks(&self) -> MemoryCallbacks {
        MemoryCallbacks::new(self.svc.clone(), self.transport.clone(), self.settings.clone(), self.clock.clone())
    }
}

fn msg(text: &str) -> TelegramMessage {
    serde_json::from_value(json!({"message_id": 1, "from": {"id": USER, "is_bot": false}, "chat": {"id": USER, "type": "private"}, "text": text})).unwrap()
}

fn texts(result: &CommandResult) -> Vec<String> {
    result.outbound.iter().map(|o| o.message.text.clone()).collect()
}

fn callback_query(message_id: i64, data: &str) -> TelegramCallbackQuery {
    serde_json::from_value(json!({
        "id": "cb-1", "from": {"id": USER, "is_bot": false},
        "message": {"message_id": message_id, "from": {"id": BOT, "is_bot": true}, "chat": {"id": USER, "type": "private"}, "text": "x"},
        "data": data
    }))
    .unwrap()
}

fn stored(chat: &str, seq: i64, ev: EngineEvent) -> StoredEvent {
    let payload = serde_json::to_value(&ev).unwrap();
    let kind = payload["type"].as_str().unwrap().to_string();
    StoredEvent { id: format!("e{seq}"), chat_id: chat.into(), session_id: None, seq, ts: Utc::now(), kind, payload }
}

/// Sentetik sohbet + tur olayları; `source_seq` verilen adayı `store_candidates`'e verir.
fn seed_candidates(s: &Stack, chat: &str, raws: &[RawCandidate]) -> ultron_core::memory::suggestions::CandidateReport {
    let db = Db::open(&s.paths.db).unwrap();
    db.insert_chat(chat, None, "test", Utc::now()).unwrap();
    let events = vec![
        stored(chat, 1, EngineEvent::UserText { text: "Bundan sonra sentetik kural geçerli".into() }),
        stored(chat, 2, EngineEvent::AssistantText { text: "Tamam".into() }),
    ];
    for ev in &events {
        db.insert_event(ev).unwrap();
    }
    store_candidates(&db, chat, "turn-acc", 2, &events, raws).unwrap()
}

fn raw(title: &str, source: Option<Vec<i64>>) -> RawCandidate {
    RawCandidate {
        memory_type: Some("rule".into()),
        title: Some(title.into()),
        summary: Some(format!("{title} özeti")),
        body: Some(format!("{title} gövdesi")),
        tags: Some(vec!["test".into()]),
        source_seq: source,
    }
}

async fn pending(c: &mut Client) -> Vec<MemorySuggestion> {
    let page: MemoryPage<MemorySuggestion> = serde_json::from_value(
        call(c, Request::MemorySuggestions { status: Some(SuggestionStatus::Pending), cursor: None, limit: None }).await,
    )
    .unwrap();
    page.items
}

async fn resolve(c: &mut Client, request_id: &str, s: &MemorySuggestion, accept: bool) -> Result<Value, String> {
    try_call(
        c,
        Request::MemoryResolveSuggestion {
            request_id: request_id.into(),
            id: s.id.clone(),
            accept,
            expected_candidate_hash: s.candidate_hash.clone(),
        },
    )
    .await
}

// ---------------------------------------------------------------------------------------------
// 1. Yakalama → makbuz → disk → FTS → dar motor aracı → prompt (masaüstü + Telegram)
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn capture_to_engine_tool_and_prompt_respects_audience_and_budget() {
    let s = stack();
    let mut cfg = config_without_agy();
    cfg.memory.retrieval_max_items = 3;
    cfg.memory.retrieval_max_chars = 900;
    let (h, prompts) = start_with(&s, cfg).await;
    let mut a = admin(&h).await;

    // Masaüstü yakalama: paylaşımlı+uzak, özel, paylaşımlı ama uzak kapalı.
    let shared = capture_shared(&mut a, "acc-shared", "kuvarsmerak paylasilan ornek not").await;
    let private = capture(&mut a, "acc-private", "kuvarsmerak gizli ozel not").await;
    let local_only = capture(&mut a, "acc-local", "kuvarsmerak yerel paylasimli not").await;
    let local_only = patch(&mut a, "acc-local-vis", &local_only, MemoryPatch { visibility: Some(Visibility::Shared), ..MemoryPatch::default() }).await;
    assert!(!local_only.item.remote_allowed);

    // Makbuz + disk: dosya var, gövde ham metni taşır, makbuz dizini dolu.
    assert!(shared.item.receipt_count >= 1 && !shared.receipts.is_empty());
    let file = find_note(&s.vault, &shared.item.id).expect("not dosyası diskte olmalı");
    assert!(std::fs::read_to_string(&file).unwrap().contains("kuvarsmerak paylasilan"));
    assert!(std::fs::read_dir(s.vault.join("receipts")).unwrap().filter_map(Result::ok).any(|e| e.path().extension().is_some_and(|x| x == "json")));

    // FTS (masaüstü): hepsini görür.
    let desktop = desktop_search(&mut a, "kuvarsmerak").await;
    for id in [&shared.item.id, &private.item.id, &local_only.item.id] {
        assert!(desktop.contains(id), "masaüstü her notu görmeli");
    }

    // Dar motor aracı: yalnız görünür (shared + remote) not.
    let mut r = requester(&h).await;
    let grant = turn_grant::issue("acc-tool-chat", &s.cwd);
    let ids = engine_search(&mut r, grant.token(), "kuvarsmerak").await;
    assert_eq!(ids, vec![shared.item.id.to_string()], "motor yalnız paylaşılan+uzak notu görmeli");
    let hidden = try_call(&mut r, Request::MemoryToolGet { token: grant.token().into(), id: private.item.id.clone() }).await;
    assert_eq!(hidden.unwrap_err(), "hafıza kaydı bulunamadı");
    drop(grant);

    // Prompt: çitli, görünür not var, görünmeyenler yok.
    let chat = send(&h, None, "kuvarsmerak hakkında ne biliyorsun", &s.cwd).await;
    {
        let p = prompts.lock().unwrap();
        let block = memory_block(&p[0]);
        assert!(block.contains(&shared.item.id.to_string()));
        assert!(!block.contains(&private.item.id.to_string()) && !block.contains(&local_only.item.id.to_string()));
        assert!(!p[0].contains("gizli ozel"), "özel not motora gitmemeli");
    }
    // Kullanıcı olayı yeniden yazılmaz.
    let events = Db::open(&s.paths.db).unwrap().events_tail(&chat, 50).unwrap();
    assert_eq!(events.iter().find(|e| e.kind == "user_text").unwrap().payload["text"], "kuvarsmerak hakkında ne biliyorsun");

    // Bütçe: çok sayıda uzun paylaşımlı not; blok kart ve karakter sınırını aşmaz.
    let filler = format!("kuvarsmerak {}", "dolgu ".repeat(300));
    for i in 0..10 {
        capture_shared(&mut a, &format!("acc-fill-{i}"), &filler).await;
    }
    send(&h, None, "kuvarsmerak dolgu özet", &s.cwd).await;
    {
        let p = prompts.lock().unwrap();
        let block = memory_block(&p[1]);
        assert!(block.matches("[kart id=").count() <= 3, "kart sayısı sınırlı");
        assert!(block.chars().count() <= 900, "blok karakter bütçesini aşmamalı: {}", block.chars().count());
        assert!(block.contains("<<<HAFIZA-") && block.contains("BAŞLANGIÇ>>>"));
    }
    drop((a, r));
    h.shutdown().await;

    // Telegram /not → makbuz metni → disk. Not özel varsayılanla yazılır.
    let before = count_md(&s.vault);
    let t = tg_stack(&s, None);
    let mut p = t.processor();
    let res = p.message(BOT, 1, &msg("/not kuvarsmerak telegramdan gelen not"), false).await.unwrap();
    assert_eq!(texts(&res), vec!["Not kaydedildi.".to_string()]);
    assert_eq!(count_md(&s.vault), before + 1);
    // Telegram kitlesi: paylaşılan+uzak notu görür; özel/yerel/kendi özel notunu görmez.
    let recall = p.message(BOT, 2, &msg("/hafiza kuvarsmerak"), false).await.unwrap();
    let text = texts(&recall).remove(0);
    assert!(text.contains("paylasilan"), "{text}");
    for banned in ["gizli ozel", "yerel paylasimli", "telegramdan"] {
        assert!(!text.contains(banned), "Telegram görmemeli: {banned}: {text}");
    }
    assert_eq!(t.app.calls.load(Ordering::SeqCst), 0, "motora hiç gidilmemeli");
    drop(p);
    drop(t);

    // Yeniden başlat: masaüstü Telegram notunu görür; motor görmez; paylaşılınca görür.
    let (h, _) = start(&s).await;
    let mut a = admin(&h).await;
    let mut r = requester(&h).await;
    let all = desktop_search(&mut a, "telegramdan").await;
    assert_eq!(all.len(), 1);
    let grant = turn_grant::issue("acc-tool-chat-2", &s.cwd);
    assert!(engine_search(&mut r, grant.token(), "telegramdan").await.is_empty());
    let detail: MemoryItemDetail = serde_json::from_value(call(&mut a, Request::MemoryGet { id: all[0].clone() }).await).unwrap();
    patch(
        &mut a,
        "acc-tg-share",
        &detail,
        MemoryPatch { visibility: Some(Visibility::Shared), remote_allowed: Some(true), ..MemoryPatch::default() },
    )
    .await;
    assert_eq!(engine_search(&mut r, grant.token(), "telegramdan").await, vec![all[0].to_string()]);
    drop((a, r, grant));
    h.shutdown().await;
}

// ---------------------------------------------------------------------------------------------
// 2. Tamamlanan tur → bekleyen öneri → masaüstü / Telegram kararı (yavaş özetleyici dahil)
// ---------------------------------------------------------------------------------------------

/// Telegram düğmesini ister ve verilen indeksteki düğmeye basar (0 onay, 1 ret).
async fn press(t: &Tg, cb: &MemoryCallbacks, which: usize) -> String {
    let n = t.transport.sent.lock().unwrap().len();
    assert_eq!(cb.prompt_pending(USER).await.unwrap(), 1, "tek bekleyen öneri sunulmalı");
    let keys = t.transport.sent.lock().unwrap()[n].buttons.clone();
    cb.handle_callback(&callback_query(10 + n as i64, &keys[which])).await.unwrap()
}

#[cfg(feature = "test-hooks")]
mod with_hooks {
    use super::*;
    use tokio::sync::Notify;
    use ultrond::telegram::commands::HELP;
    use ultron_core::summarizer::{Digest, DigestFuture, SummaryFuture, SummaryPatch, Summarizer};
    use ultron_core::workstate::WorkState;
    use ultrond::approval_shadow::{RunFuture, ScoreError, ShadowRunner};
    use ultrond::server::{SHADOW_RUNNER, SUMMARIZER};

    /// Serbest bırakılana dek bekleyen, sonra iki kaynaklı aday üreten özetleyici.
    struct Slow {
        entered: Arc<Notify>,
        release: Arc<Notify>,
    }
    impl Summarizer for Slow {
        fn refresh<'a>(&'a self, _s: &'a WorkState, _r: &'a [StoredEvent]) -> SummaryFuture<'a> {
            Box::pin(async { Ok(SummaryPatch::default()) })
        }
        fn digest<'a>(&'a self, _s: &'a WorkState, recent: &'a [StoredEvent]) -> DigestFuture<'a> {
            Box::pin(async move {
                self.entered.notify_one();
                self.release.notified().await;
                let seq = recent.iter().find(|e| e.kind == "user_text").map(|e| e.seq).expect("kullanıcı olayı");
                Ok(Digest {
                    candidates: vec![raw("Sentetik kural bir", Some(vec![seq])), raw("Sentetik kural iki", Some(vec![seq]))],
                    engine: "claude-haiku",
                    ..Default::default()
                })
            })
        }
        fn kind(&self) -> &'static str {
            "claude-haiku"
        }
    }

    #[tokio::test]
    async fn slow_summarizer_never_blocks_the_turn_and_suggestions_resolve_once_per_channel() {
        let s = stack();
        let (entered, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        {
            let (e, r) = (entered.clone(), release.clone());
            SUMMARIZER.lock().unwrap().push((
                s.paths.root.clone(),
                Arc::new(move || Box::new(Slow { entered: e.clone(), release: r.clone() }) as Box<dyn Summarizer>),
            ));
        }
        let (h, _) = start(&s).await;
        let mut a = admin(&h).await;
        // Tur, özetleyici bloklu iken tamamlanır; öneri henüz yok.
        send(&h, None, "merhaba", &s.cwd).await;
        tokio::time::timeout(Duration::from_secs(10), entered.notified()).await.expect("işçi özetleyiciye girmeli");
        assert!(pending(&mut a).await.is_empty());
        assert_eq!(count_md(&s.vault), 0, "sessiz kayıt yok");
        release.notify_one();
        let mut list = Vec::new();
        for _ in 0..100 {
            list = pending(&mut a).await;
            if list.len() == 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(list.len(), 2, "iki bekleyen öneri");
        assert_eq!(count_md(&s.vault), 0, "onaysız not yazılmaz");
        assert!(list.iter().all(|x| !x.receipts.is_empty()), "kaynaksız öneri olamaz");
        let one = list.iter().find(|x| x.candidate.title == "Sentetik kural bir").unwrap().clone();
        let two = list.iter().find(|x| x.candidate.title == "Sentetik kural iki").unwrap().clone();

        // Yanlış hash çözmez; doğru onay bir not yazar; aynı istek ve yeni istek ikinci not üretmez.
        let mut wrong = two.clone();
        wrong.candidate_hash = one.candidate_hash.clone();
        assert!(resolve(&mut a, "acc-res-bad", &wrong, true).await.is_err());
        assert_eq!(count_md(&s.vault), 0);
        resolve(&mut a, "acc-res-1", &one, true).await.unwrap();
        resolve(&mut a, "acc-res-1", &one, true).await.unwrap();
        let _ = resolve(&mut a, "acc-res-2", &one, true).await;
        assert_eq!(count_md(&s.vault), 1, "idempotent onay tek not");
        assert_eq!(desktop_search(&mut a, "bir").await.len(), 1);
        drop(a);
        h.shutdown().await;

        // Diğer öneri Telegram düğmesiyle reddedilir; not yazılmaz; düzenleme/silme komutu yok.
        let t = tg_stack(&s, None);
        let cb = t.callbacks();
        assert_eq!(press(&t, &cb, 1).await, "Öneri reddedildi.");
        assert_eq!(count_md(&s.vault), 1);
        let mut p = t.processor();
        for (i, text) in ["/sil x", "/duzenle x", "/geri x"].into_iter().enumerate() {
            assert_eq!(texts(&p.message(BOT, 7 + i as i64, &msg(text), false).await.unwrap()), vec![HELP.to_string()]);
        }
        assert_eq!(t.app.calls.load(Ordering::SeqCst), 0);
        drop(p);
        drop(t);
        let (h, _) = start(&s).await;
        let mut a = admin(&h).await;
        assert!(pending(&mut a).await.is_empty());
        let rejected: MemoryPage<MemorySuggestion> = serde_json::from_value(
            call(&mut a, Request::MemorySuggestions { status: Some(SuggestionStatus::Rejected), cursor: None, limit: None }).await,
        )
        .unwrap();
        assert_eq!(rejected.items.len(), 1);
        drop(a);
        h.shutdown().await;
    }

    struct Fake(Result<&'static str, ScoreError>);
    impl ShadowRunner for Fake {
        fn run<'a>(&'a self, _exe: &'a Path, _args: &'a [String], _stdin: &'a str) -> RunFuture<'a> {
            let result = self.0.map(|s| s.as_bytes().to_vec());
            Box::pin(async move { result })
        }
    }

    async fn start_shadow(s: &Stack, runner: Fake) -> ServerHandle {
        let exe = s.paths.root.join("sahte-ollaya.exe");
        std::fs::write(&exe, b"sentetik").unwrap();
        SHADOW_RUNNER.lock().unwrap().push((s.paths.root.clone(), Arc::new(runner)));
        let mut cfg = config_without_agy();
        cfg.approvals.shadow_ollaya_path = Some(exe.to_string_lossy().into_owned());
        start_with(s, cfg).await.0
    }

    fn ask(h: &ServerHandle, action: Action) -> tokio::task::JoinHandle<Value> {
        let (pipe, token) = (h.pipe_name().to_string(), h.token().to_string());
        tokio::spawn(async move {
            let mut c = Client::connect(&pipe, &token).await.unwrap();
            call(
                &mut c,
                Request::PolicyCheck {
                    action,
                    chat_id: None,
                    engine: EngineId::Claude,
                    wait_secs: 30,
                },
            )
            .await
        })
    }

    async fn first_pending(a: &mut Client, want_shadow: bool) -> Value {
        for _ in 0..100 {
            let data = call(a, Request::ListApprovals { status: Some(ApprovalStatus::Pending), limit: None, cursor: None }).await;
            if let Some(row) = data["approvals"].as_array().and_then(|x| x.first())
                && (!want_shadow || !row["shadow"].is_null())
            {
                return row.clone();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("bekleyen onay/gölge puan görünmedi");
    }

    #[tokio::test]
    async fn ask_with_perfect_shadow_score_still_waits_for_a_human_and_unavailable_model_is_skipped() {
        // %100 gölge puan: onay hâlâ insan kararı bekler.
        let s = stack();
        let h = start_shadow(&s, Fake(Ok(r#"{"answers":{"q1":{"noul":1.0}},"total_duration":2000000}"#))).await;
        let mut a = admin(&h).await;
        let waiting = ask(&h, Action::Shell { command: "rm synthetic.txt".into(), cwd: s.cwd.clone() });
        let row = first_pending(&mut a, true).await;
        assert_eq!(row["status"], "pending");
        assert!(row["shadow"]["p_safe"].as_f64().unwrap() >= 0.99);
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!waiting.is_finished(), "araç insan çözene kadar çalışmaz");
        call(&mut a, Request::ResolveApproval { id: row["id"].as_str().unwrap().into(), approve: false, by: "desktop".into() }).await;
        assert!(waiting.await.unwrap()["decision"].get("Deny").is_some());
        let report = call(&mut a, Request::ApprovalsShadowReport { since_days: Some(1), from: None, to: None }).await;
        assert_eq!((report["total_asks"].as_u64(), report["scored"].as_u64(), report["false_safe"].as_u64()), (Some(1), Some(1), Some(1)));
        drop(a);
        h.shutdown().await;

        // Kullanılamayan model: puan yok, sonuç değişmez, rapor ölçülmüş saymaz.
        let s2 = stack();
        let h = start_shadow(&s2, Fake(Err(ScoreError::Spawn))).await;
        let mut a = admin(&h).await;
        let waiting = ask(&h, Action::FileWrite { path: s2.paths.root.join("run").join("x.txt") });
        first_pending(&mut a, false).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        let row = first_pending(&mut a, false).await;
        assert!(row["shadow"].is_null(), "ölçüm yok: null");
        call(&mut a, Request::ResolveApproval { id: row["id"].as_str().unwrap().into(), approve: true, by: "desktop".into() }).await;
        assert_eq!(waiting.await.unwrap()["decision"], "Allow");
        let report = call(&mut a, Request::ApprovalsShadowReport { since_days: Some(1), from: None, to: None }).await;
        assert_eq!(report["scored"].as_u64(), Some(0));
        drop(a);
        h.shutdown().await;
    }
}

// ---------------------------------------------------------------------------------------------
// 2b. Kaynaksız öneri kabul edilmez; Telegram onayı + masaüstü tekrarı tek not
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn unsourced_suggestions_never_exist_and_telegram_approval_is_idempotent_with_desktop() {
    let s = stack();
    let report = seed_candidates(&s, "chat-acc", &[raw("Kaynaksız", None), raw("Aralık dışı", Some(vec![99])), raw("Kaynaklı kural", Some(vec![1]))]);
    assert_eq!((report.stored, report.rejected_unsourced, report.rejected_out_of_range), (1, 1, 1));
    let (h, _) = start(&s).await;
    let mut a = admin(&h).await;
    let list = pending(&mut a).await;
    assert_eq!(list.len(), 1);
    assert!(!list[0].receipts.is_empty());
    assert_eq!(count_md(&s.vault), 0);
    drop(a);
    h.shutdown().await;

    // Telegram onayı: bir not; tekrar basış bayat; yeni-not olduğundan masaüstüne gerek yok.
    let t = tg_stack(&s, None);
    let cb = t.callbacks();
    assert_eq!(press(&t, &cb, 0).await, "Not kaydedildi.");
    assert_eq!(count_md(&s.vault), 1);
    let n = t.transport.sent.lock().unwrap().len();
    let keys = t.transport.sent.lock().unwrap()[n - 1].buttons.clone();
    for key in &keys {
        assert_eq!(cb.handle_callback(&callback_query(10 + n as i64 - 1, key)).await.unwrap(), STALE_TEXT);
    }
    drop(t);

    // Masaüstü aynı öneriyi yeniden onaylamayı dener: ikinci not yok, karar ilk karar.
    let (h, _) = start(&s).await;
    let mut a = admin(&h).await;
    let _ = resolve(&mut a, "acc-late", &list[0], true).await;
    let _ = resolve(&mut a, "acc-late-rej", &list[0], false).await;
    assert_eq!(count_md(&s.vault), 1);
    let accepted: MemoryPage<MemorySuggestion> = serde_json::from_value(
        call(&mut a, Request::MemorySuggestions { status: Some(SuggestionStatus::Accepted), cursor: None, limit: None }).await,
    )
    .unwrap();
    assert_eq!(accepted.items.len(), 1);
    assert_eq!(desktop_search(&mut a, "Kaynaklı").await.len(), 1);
    drop(a);
    h.shutdown().await;
}

// ---------------------------------------------------------------------------------------------
// 3. Dış düzenleme/taşıma/silme, indeks yeniden kurma, çökme + restart, sorun listesi
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn external_edit_move_delete_and_index_rebuild_reconcile() {
    let s = stack();
    let (h, _) = start(&s).await;
    let mut a = admin(&h).await;
    let d = capture(&mut a, "dis-1", "eskisozcuk disaridan duzenlenecek").await;
    let file = find_note(&s.vault, &d.item.id).unwrap();
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, text.replace("eskisozcuk", "yenisozcuk")).unwrap();
    call(&mut a, Request::MemoryRefresh { request_id: "dis-r1".into() }).await;
    assert!(desktop_search(&mut a, "eskisozcuk").await.is_empty());
    assert_eq!(desktop_search(&mut a, "yenisozcuk").await, vec![d.item.id.clone()]);

    // Taşıma: aynı kimlik, yeni konum; indeks tutarlı.
    std::fs::create_dir_all(s.vault.join("me")).unwrap();
    let moved = s.vault.join("me").join(file.file_name().unwrap());
    std::fs::rename(&file, &moved).unwrap();
    call(&mut a, Request::MemoryRefresh { request_id: "dis-r2".into() }).await;
    assert_eq!(desktop_search(&mut a, "yenisozcuk").await, vec![d.item.id.clone()]);
    assert_eq!(count_md(&s.vault), 1);
    drop(a);
    h.shutdown().await;

    // İndeks yeniden kurma (çevrimdışı) ve restart sonrası aynı sonuç.
    let t = tg_stack(&s, None);
    t.svc.rebuild_index().await.unwrap();
    drop(t);
    let (h, _) = start(&s).await;
    let mut a = admin(&h).await;
    assert_eq!(desktop_search(&mut a, "yenisozcuk").await, vec![d.item.id.clone()]);

    // Dış silme: indeks pasifleşir, arama ve motor aracı bulamaz.
    std::fs::remove_file(&moved).unwrap();
    call(&mut a, Request::MemoryRefresh { request_id: "dis-r3".into() }).await;
    assert!(desktop_search(&mut a, "yenisozcuk").await.is_empty());
    assert_eq!(try_call(&mut a, Request::MemoryGet { id: d.item.id.clone() }).await.unwrap_err(), "hafıza kaydı bulunamadı");
    drop(a);
    h.shutdown().await;
}

#[tokio::test]
async fn crash_between_file_and_index_commit_is_recovered_by_daemon_restart() {
    let s = stack();
    let t = tg_stack(&s, Some(FaultPoint::AfterRename));
    assert!(t.svc.capture(cap("crash-1", "kurtarilacakkalem sentetik")).await.is_err());
    assert_eq!(count_md(&s.vault), 1, "dosya commit oldu, indeks olmadı");
    drop(t);
    // Daemon açılışı bekleyen işlemi tamamlar.
    let (h, _) = start(&s).await;
    let mut a = admin(&h).await;
    let ids = desktop_search(&mut a, "kurtarilacakkalem").await;
    assert_eq!(ids.len(), 1, "kurtarma indeksi tamamlamalı");
    // Aynı request_id ile tekrar: aynı not, ikinci dosya yok.
    let again = capture(&mut a, "crash-1", "kurtarilacakkalem sentetik").await;
    assert_eq!(again.item.id, ids[0]);
    assert_eq!(count_md(&s.vault), 1);
    drop(a);
    h.shutdown().await;
}

#[tokio::test]
async fn problems_list_a_quarantined_file_and_clear_after_it_is_fixed() {
    let s = stack();
    let (h, _) = start(&s).await;
    let mut a = admin(&h).await;
    capture(&mut a, "pb-ok", "temiznot sentetik").await;
    let bad = s.vault.join("inbox").join("bozuk-acc.md");
    std::fs::write(&bad, "---\nid: [unterminated\n---\nsentetik\n").unwrap();
    call(&mut a, Request::MemoryRefresh { request_id: "pb-r1".into() }).await;
    let list: ultron_core::memory::MemoryProblemList = serde_json::from_value(call(&mut a, Request::MemoryProblems).await).unwrap();
    assert!(list.items.iter().any(|p| p.locator.ends_with("bozuk-acc.md")), "{list:?}");
    assert!(!serde_json::to_string(&list).unwrap().contains(&*s.vault.to_string_lossy()), "mutlak yol sızmamalı");
    std::fs::remove_file(&bad).unwrap();
    call(&mut a, Request::MemoryRefresh { request_id: "pb-r2".into() }).await;
    let list: ultron_core::memory::MemoryProblemList = serde_json::from_value(call(&mut a, Request::MemoryProblems).await).unwrap();
    assert!(list.items.is_empty(), "düzelince liste temizlenmeli: {list:?}");
    drop(a);
    h.shutdown().await;
}

// ---------------------------------------------------------------------------------------------
// 4. Çöp ve geri yükleme indeksi tutarlı bırakır
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn trash_and_restore_keep_search_and_engine_tool_consistent() {
    let s = stack();
    let (h, _) = start(&s).await;
    let mut a = admin(&h).await;
    let mut r = requester(&h).await;
    let d = capture_shared(&mut a, "tr-1", "cop gezegenkelime sentetik").await;
    let grant = turn_grant::issue("acc-trash-chat", &s.cwd);
    assert_eq!(engine_search(&mut r, grant.token(), "gezegenkelime").await.len(), 1);
    call(&mut a, Request::MemoryDelete { request_id: "tr-del".into(), id: d.item.id.clone(), expected_revision: d.item.revision }).await;
    assert_eq!(count_md(&s.vault), 0, "dosya çöpe taşındı");
    assert!(desktop_search(&mut a, "gezegenkelime").await.is_empty());
    assert!(engine_search(&mut r, grant.token(), "gezegenkelime").await.is_empty());
    // Geri yükle (kasa yolu) + yenile: hem masaüstü hem motor görür.
    let trash = Trash::new(&s.paths);
    let entries = trash.list().unwrap();
    assert_eq!(entries.len(), 1);
    Vault::open(&s.vault, &s.paths).unwrap().restore_from_trash(&trash, &entries[0].id).unwrap();
    call(&mut a, Request::MemoryRefresh { request_id: "tr-ref".into() }).await;
    assert_eq!(desktop_search(&mut a, "gezegenkelime").await, vec![d.item.id.clone()]);
    assert_eq!(engine_search(&mut r, grant.token(), "gezegenkelime").await, vec![d.item.id.to_string()]);
    drop((a, r, grant));
    h.shutdown().await;
}

// ---------------------------------------------------------------------------------------------
// 7. Full erişim / sahte araç ile kasa okuma reddedilir
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn full_access_and_fake_tool_attempts_to_read_the_vault_are_denied() {
    let s = stack();
    let (h, _) = start(&s).await;
    let mut a = admin(&h).await;
    let d = capture_shared(&mut a, "pol-1", "politika sentetik not").await;
    let note = find_note(&s.vault, &d.item.id).unwrap();
    let slash = note.to_string_lossy().replace('\\', "/");
    let actions = vec![
        Action::Shell { command: format!("cat \"{slash}\""), cwd: s.cwd.clone() },
        Action::Shell { command: format!("type {}", note.display()), cwd: s.cwd.clone() },
        Action::Shell { command: format!("Get-Content {}", note.display()), cwd: s.cwd.clone() },
        Action::ToolCall { tool: "Read".into(), input: json!({"file_path": note}) },
        Action::ToolCall { tool: "Grep".into(), input: json!({"pattern": "x", "path": s.vault}) },
        Action::ToolCall { tool: "Custom".into(), input: json!({"command": format!("cat {slash}")}) },
        Action::FileWrite { path: note.clone() },
        Action::FileDelete { path: s.vault.clone() },
    ];
    let mut r = requester(&h).await;
    for action in &actions {
        let data = call(&mut r, Request::PolicyCheck { action: action.clone(), chat_id: None, engine: EngineId::Claude, wait_secs: 0 }).await;
        assert!(data["decision"].get("Deny").is_some(), "{action:?} -> {data}");
    }
    // Aynı eylemler yerel değerlendirmede de (Full motor politikasından bağımsız) izinli değildir.
    let ctx = PolicyContext { project_root: None, workspace_root: s.paths.root.join("workspaces").join("acc") };
    for action in &actions {
        assert!(!matches!(evaluate(action, &PolicyConfig::default(), &ctx), Decision::Allow), "{action:?}");
    }
    // Sahte hafıza aracı adları (yazma/silme/yol) izinli değildir.
    for tool in ["mcp__ultron_memory__memory_delete", "mcp__ultron_memory__memory_write", "mcp__ultron_memory__memory_search2"] {
        let data = call(
            &mut r,
            Request::PolicyCheck {
                action: Action::ToolCall { tool: tool.into(), input: json!({"path": note}) },
                chat_id: None,
                engine: EngineId::Claude,
                wait_secs: 0,
            },
        )
        .await;
        assert!(data["decision"] != "Allow", "{tool} -> {data}");
    }
    // Dar araç yol/kitle parametresi almaz: görünmeyen kimlik varlık sızdırmaz.
    let grant = turn_grant::issue("acc-pol-chat", &s.cwd);
    assert!(try_call(&mut r, Request::MemoryToolGet { token: grant.token().into(), id: MemoryId::new() }).await.is_err());
    drop((a, r, grant));
    h.shutdown().await;
}

// Yardımcılar bazı yapılandırmalarda kullanılmayabilir.
#[allow(dead_code)]
fn _unused(_: &MemoryItemView) {}
