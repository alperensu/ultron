//! IPC sunucusu: named pipe üzerinde token doğrulamalı, satır tabanlı JSON protokolü.

use std::collections::HashMap;
use std::fs::File;
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, BufReader, ReadHalf, WriteHalf};
use tokio::net::windows::named_pipe::NamedPipeServer;
use tokio::sync::{broadcast, oneshot, watch};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;
use ultron_core::engine::{Engine, ToolPolicy, TurnOutcome};
use ultron_core::events::{EngineEvent, SwitchReason};
use ultron_core::ipc::{
    self, ChatDetail, MAX_LINE_BYTES, Request, Response, ct_eq, read_frame, sys, write_msg,
};
use ultron_core::summarizer::{AgySummarizer, AutoSummarizer, ClaudeSummarizer, NullSummarizer, Summarizer};
use ultron_core::config::SummarizerMode;
use ultron_core::{Config, Db, EngineId, EventLog, Paths, SessionManager, SessionStatus};

use crate::keepawake::{KeepAwake, KeepAwakeReason};
use crate::memory_contracts::{MemoryApplication, MemoryError, MemoryToolPort};
use crate::memory_service::{MemoryService, MemoryServiceConfig};
use crate::auto_continue::{AutoContinue, AutoContinueDeps, QuotaExhaustedAttempt, QuotaServiceProbe, ResetProbe, reset_from_quota_event};
use crate::telegram::contracts::*;
use crate::telegram::control::{CONFIG_LOCK, ControlRole, DesktopPresence, GatewayHealth, GatewayLifecycle, SystemClock, TelegramControl};
use crate::telegram::credentials::{SecretToken, WindowsCredentialStore};
use crate::telegram::bridge::{self, GatewayCallbacks, GatewayDependencies, PollSource};
use crate::telegram::approval_callbacks::ApprovalCallbacks;
use crate::turn_service::{ExecutionSource, ReservedExecution, TurnExecutor, TurnService, TurnServiceDependencies, valid_chat_id};

#[path = "approvals.rs"]
pub mod approvals;

/// Kimlik doğrulaması (Hello) için tanınan süre.
const HELLO_TIMEOUT: Duration = Duration::from_secs(10);

/// Arama sonucu üst sınırı.
const MAX_SEARCH_LIMIT: usize = 100;

/// Olay replay'inde tek sorguda okunan en fazla olay sayısı (bellek sınırı).
const REPLAY_PAGE: usize = 500;

type Reader = BufReader<ReadHalf<NamedPipeServer>>;
type Writer = WriteHalf<NamedPipeServer>;

/// Sunucu başlatma ayarları.
pub struct ServerConfig {
    pub paths: Paths,
    /// Pipe adı (üretimde `ipc::pipe_name()`; testlerde benzersiz ad).
    pub pipe_name: String,
    pub cfg: Config,
    pub engines: HashMap<EngineId, Arc<dyn Engine>>,
}

type TransportPair = (Arc<dyn TelegramTransport>, Arc<dyn PollSource>);
type TransportFactory = Arc<dyn Fn(SecretToken, CancellationToken) -> Result<TransportPair, ipc::TelegramErrorCode> + Send + Sync>;

#[cfg(test)]
pub(crate) fn isolate_test_runtime() {
    static HOME: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
    HOME.get_or_init(|| {
        let temp = tempfile::tempdir().expect("sentetik runtime dizini");
        let paths = Paths::from_root(temp.path().join("runtime"));
        paths.ensure().expect("sentetik runtime yolları");
        // SAFETY: tüm lib test motorları aynı, tek seferlik sentetik override'ı kullanır.
        unsafe {
            std::env::set_var("ULTRON_HOME", &paths.root);
            std::env::set_var("ULTRON_QUOTA_HOME", temp.path().join("quota"));
        }
        temp
    });
}

struct ServerDependencies {
    credentials: Arc<dyn CredentialStore>,
    clock: Arc<dyn Clock>,
    transport: TransportFactory,
    quota: Arc<ultron_core::quota::QuotaService>,
    reset_probe: Option<Arc<dyn ResetProbe>>,
    user_home: std::path::PathBuf,
}

impl ServerDependencies {
    fn production() -> Self {
        Self {
            credentials: Arc::new(WindowsCredentialStore),
            clock: Arc::new(SystemClock),
            transport: Arc::new(|token, cancel| {
                let client = Arc::new(crate::telegram::client::BotApiClient::new(token, cancel).map_err(|e| e.code)?);
                Ok((client.clone(), client))
            }),
            quota: Arc::new(ultron_core::quota::QuotaService::from_env()),
            reset_probe: None,
            user_home: std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(std::path::PathBuf::from).unwrap_or_default(),
        }
    }
}

/// Üretim/env/IPC yüzeyinde alternatif taşıma veya credential seçeneği yoktur.
#[cfg(test)]
pub(crate) async fn start_with_test_dependencies(
    config: ServerConfig,
    credentials: Arc<dyn CredentialStore>,
    clock: Arc<dyn Clock>,
    transport: TransportFactory,
    quota: Arc<ultron_core::quota::QuotaService>,
    reset_probe: Option<Arc<dyn ResetProbe>>,
) -> Result<ServerHandle> {
    isolate_test_runtime();
    let user_home = config.paths.root.join("synthetic-user-home");
    start_inner(config, ServerDependencies { credentials, clock, transport, quota, reset_probe, user_home }).await
}

type PendingAttempts = Arc<Mutex<HashMap<String, QuotaExhaustedAttempt>>>;
type Registrations = Arc<tokio::sync::Mutex<HashMap<String, String>>>;

pub(crate) struct SessionExecutor {
    pub(crate) manager: Arc<SessionManager>,
    pub(crate) pending: PendingAttempts,
}

impl TurnExecutor for SessionExecutor {
    fn execute(&self, turn: ReservedExecution) -> BoxFuture<'_, Result<TurnOutcome>> {
        Box::pin(async move {
            let result = match turn.source {
                ExecutionSource::AcceptedUser(event) => {
                    let result = self.manager.send_reserved_with_accepted_user(
                        turn.reservation, &turn.cwd, turn.engine, turn.policy, &turn.logical_turn_id, &event,
                    ).await?;
                    if matches!(result.outcome, TurnOutcome::QuotaExhausted) {
                        let attempt = QuotaExhaustedAttempt {
                            logical_turn_id: turn.logical_turn_id.clone(), chat_id: turn.chat_id,
                            source_session_id: result.session_id.clone().context("kota oturumu yok")?,
                            engine: turn.engine, user_event_seq: event.seq, checkpoint_seq: result.end_seq,
                            cwd: turn.cwd,
                            policy: match turn.policy {
                                ToolPolicy::ReadOnly => ultron_core::db::quota_wait::ResumePolicy::ReadOnly,
                                ToolPolicy::Workspace => ultron_core::db::quota_wait::ResumePolicy::Workspace,
                                ToolPolicy::Full => ultron_core::db::quota_wait::ResumePolicy::RequiresLocalApproval,
                            },
                            reset_at: result.quota_event.as_ref().and_then(reset_from_quota_event),
                        };
                        self.pending.lock().map_err(|_| anyhow!("kota kabul kilidi zehirlendi"))?
                            .insert(turn.logical_turn_id, attempt);
                    }
                    result
                }
                ExecutionSource::QuotaResume(context) => {
                    // Claim/running geçişi çekirdeğe aittir; burada ikinci CAS veya kayıt yoktur.
                    self.manager.resume_quota_step(turn.reservation, &context.wait.id, context.wait.generation, turn.engine).await?
                }
            };
            Ok(result.outcome)
        })
    }
}

/// Completion adaptörü: scheduler, aktif tur lease'i bırakıldıktan sonra kaydeder.
struct DaemonApplication {
    service: Arc<TurnService>,
    manager: Arc<SessionManager>,
    db: Arc<Db>,
    auto: AutoContinue,
    pending: PendingAttempts,
    // Mantıksal tur kimliği, yalnız tamamlanmayı bekleyen sohbetin neslidir.
    registrations: Registrations,
    tasks: Mutex<Option<JoinSet<()>>>,
}

impl DaemonApplication {
    fn accepted(&self, mut accepted: AcceptedTurn, generations: &mut HashMap<String, String>) -> Result<AcceptedTurn, GatewayError> {
        let mut tasks = self.tasks.lock().map_err(|_| GatewayError::Unavailable)?;
        let tasks = tasks.as_mut().ok_or(GatewayError::Unavailable)?;
        while tasks.try_join_next().is_some() {}
        let pending = self.pending.clone();
        let auto = self.auto.clone();
        let db = self.db.clone();
        let registrations = self.registrations.clone();
        let logical = accepted.logical_turn_id.clone();
        let chat = accepted.chat_id.clone();
        generations.insert(chat.clone(), logical.clone());
        self.auto.on_chat_superseded(&chat);
        let (tx, rx) = oneshot::channel();
        let completion = std::mem::replace(&mut accepted.completion, rx);
        tasks.spawn(async move {
            let mut result = completion.await.unwrap_or(Err(GatewayError::Unavailable));
            // Canlı probe global kilit dışında çözülür; kilit yalnız nesil kontrolü ve kayıt içindir.
            let resolved = match (&result, pending.lock().ok().and_then(|mut pending| pending.remove(&logical))) {
                (Ok(done), Some(attempt)) if done.outcome == CompletionOutcome::QuotaExhausted => {
                    let reset_at = auto.resolve_reset(&attempt).await;
                    Some((attempt, reset_at))
                }
                _ => None,
            };
            // Kayıt, kabul/iptal ile aynı kapıdan geçer. Nesil kapıyı daha önce alan yeni
            // mesajın veya iptalin eski kaydı açmasını engeller.
            let mut generations = registrations.lock().await;
            let current = generations.get(&chat) == Some(&logical);
            if let (Some((attempt, reset_at)), Ok(done)) = (resolved, &result) {
                if current {
                    if auto.register_resolved(attempt, reset_at).await.is_err() {
                        let _ = db.interrupt_telegram_turn(&logical, done.end_seq);
                        result = Err(GatewayError::NeedsAttention);
                    }
                } else if db.interrupt_telegram_turn(&logical, done.end_seq).is_err() {
                    result = Err(GatewayError::NeedsAttention);
                }
            }
            if current { generations.remove(&chat); }
            let _ = tx.send(result);
        });
        Ok(accepted)
    }

    async fn submit_local(&self, request: SubmitUserMessage, allow_project_scope: bool) -> Result<(AcceptedTurn, i64), GatewayError> {
        let mut generations = self.registrations.lock().await;
        let (accepted, cursor) = self.service.submit_local_scoped(request, allow_project_scope)?;
        Ok((self.accepted(accepted, &mut generations)?, cursor))
    }

    fn check_existing_chat(&self, chat: &str) -> Result<()> {
        anyhow::ensure!(valid_chat_id(chat), "geçersiz sohbet kimliği");
        anyhow::ensure!(self.db.get_chat(chat)?.is_some(), "sohbet bulunamadı");
        Ok(())
    }

    async fn cancel_chat(&self, chat: &str) -> Result<()> {
        self.check_existing_chat(chat)?;
        let mut generations = self.registrations.lock().await;
        let cancelled = self.auto.cancel_chat(chat)?;
        let pending = generations.remove(chat).is_some();
        match self.manager.cancel(chat).await {
            Err(error) if cancelled == 0 && !pending => Err(error),
            _ => Ok(()),
        }
    }

    async fn switch_chat(&self, chat: &str, to: EngineId) -> Result<()> {
        self.check_existing_chat(chat)?;
        let mut generations = self.registrations.lock().await;
        self.manager.switch(chat, to, SwitchReason::User).await?;
        self.auto.cancel_chat(chat)?;
        generations.remove(chat);
        Ok(())
    }

    async fn shutdown(&self) {
        let _ = self.service.shutdown().await;
        let tasks = self.tasks.lock().ok().and_then(|mut tasks| tasks.take());
        if let Some(mut tasks) = tasks { tasks.shutdown().await; }
        if let Ok(mut pending) = self.pending.lock() { pending.clear(); }
        self.registrations.lock().await.clear();
    }
}

impl GatewayApplication for DaemonApplication {
    fn submit_user_message(&self, request: SubmitUserMessage) -> BoxFuture<'_, Result<AcceptedTurn, GatewayError>> {
        Box::pin(async move {
            let mut generations = self.registrations.lock().await;
            self.accepted(self.service.submit_user_message(request).await?, &mut generations)
        })
    }
    fn resume_quota_step(&self, request: ResumeQuotaStep) -> BoxFuture<'_, Result<AcceptedTurn, GatewayError>> { self.service.resume_quota_step(request) }
    fn resolve_tool_approval<'a>(&'a self, origin: TurnOrigin, id: &'a str, approve: bool) -> BoxFuture<'a, Result<ultron_core::db::approvals::ApprovalStatus, GatewayError>> { self.service.resolve_tool_approval(origin, id, approve) }
    fn status_snapshot(&self) -> BoxFuture<'_, Result<GatewayStatusSnapshot, GatewayError>> { self.service.status_snapshot() }
    fn list_chats(&self) -> BoxFuture<'_, Result<Vec<ipc::ChatInfo>, GatewayError>> { self.service.list_chats() }
    fn route<'a>(&'a self, text: &'a str, last: Option<&'a str>) -> BoxFuture<'a, Result<ipc::RouteResult, GatewayError>> { self.service.route(text, last) }
    fn quota_report(&self) -> BoxFuture<'_, Result<ultron_core::quota::QuotaReport, GatewayError>> { self.service.quota_report() }
    fn get_binding(&self, user: i64) -> BoxFuture<'_, Result<Option<String>, GatewayError>> { self.service.get_binding(user) }
    fn set_binding<'a>(&'a self, user: i64, chat: Option<&'a str>) -> BoxFuture<'a, Result<(), GatewayError>> { self.service.set_binding(user, chat) }
}

pub(crate) struct DbOrigins { pub(crate) db: Arc<Db>, pub(crate) paths: Paths }
impl crate::telegram::notifications::OriginReader for DbOrigins {
    fn origins_for_chat<'a>(&'a self, chat: &'a str) -> BoxFuture<'a, Result<Vec<ultron_core::db::telegram::TelegramTurnOrigin>, GatewayError>> {
        Box::pin(async move {
            // Core tekil canonical okuyucusunu kullanır; salt okunur bağlantı yalnız kimlikleri listeler.
            let connection = rusqlite::Connection::open_with_flags(&self.paths.db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                .map_err(|_| GatewayError::Unavailable)?;
            let mut query = connection.prepare("SELECT logical_turn_id FROM telegram_turn_origins WHERE chat_id = ?1 ORDER BY start_seq")
                .map_err(|_| GatewayError::Unavailable)?;
            let ids = query.query_map([chat], |row| row.get::<_, String>(0)).map_err(|_| GatewayError::Unavailable)?;
            let mut origins = Vec::new();
            for id in ids {
                if let Some(origin) = self.db.telegram_turn_origin(&id.map_err(|_| GatewayError::Unavailable)?)
                    .map_err(|_| GatewayError::Unavailable)? { origins.push(origin); }
            }
            Ok(origins)
        })
    }
}

struct CallbackAdapter {
    callbacks: ApprovalCallbacks,
    approvals: Arc<approvals::Approvals>,
    notified: Mutex<std::collections::HashSet<String>>,
}
impl GatewayCallbacks for CallbackAdapter {
    fn handle<'a>(&'a self, query: &'a TelegramCallbackQuery, origin: TurnOrigin) -> BoxFuture<'a, Result<(), GatewayError>> {
        Box::pin(async move {
            let TurnOrigin::Telegram { user_id, private_chat_id, update_id } = origin else { return Err(GatewayError::Unauthorized); };
            if query.from.id != user_id || private_chat_id != user_id { return Err(GatewayError::Unauthorized); }
            self.callbacks.handle_callback(update_id, query).await.map(|_| ())
        })
    }
    fn notify<'a>(&'a self, id: &'a str, recipient: i64) -> BoxFuture<'a, Result<(), crate::telegram::approval_callbacks::CallbackError>> {
        Box::pin(async move {
            self.callbacks.notify(id, recipient, recipient).await?;
            self.notified.lock().map_err(|_| GatewayError::Unavailable)?.insert(id.into());
            Ok(())
        })
    }
}
impl CallbackAdapter {
    async fn maintain(&self, cancel: CancellationToken) {
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        loop {
            tokio::select! { biased; () = cancel.cancelled() => break, _ = tick.tick() => {} }
            let _ = self.callbacks.prune_expired();
            let ids = self.notified.lock().map(|ids| ids.iter().cloned().collect::<Vec<_>>()).unwrap_or_default();
            for id in ids {
                if self.approvals.get(&id).ok().flatten().is_some_and(|a| a.status != ultron_core::db::approvals::ApprovalStatus::Pending) {
                    let refreshed = tokio::select! { biased; () = cancel.cancelled() => return, result = self.callbacks.refresh_resolved(&id) => result };
                    if matches!(refreshed, Ok(None)) && let Ok(mut ids) = self.notified.lock() { ids.remove(&id); }
                }
            }
        }
    }
}

struct GatewayRun { cancel: CancellationToken, task: tokio::task::JoinHandle<()> }
struct DaemonGateway {
    db: Arc<Db>, log: Arc<EventLog>, paths: Paths,
    approvals: Arc<approvals::Approvals>, app: Arc<DaemonApplication>,
    settings: Arc<RwLock<ultron_core::config::TelegramConfig>>,
    clock: Arc<dyn Clock>, presence: Arc<DesktopPresence>, factory: TransportFactory,
    health: watch::Sender<GatewayHealth>,
    /// Telegram `/not`, `/hafiza` ve öneri düğmeleri için dar hafıza girişi (kasa yoksa `None`).
    memory: Option<Arc<dyn crate::memory_contracts::MemoryTelegramPort>>,
    transport: RwLock<Option<Arc<dyn TelegramTransport>>>,
    run: tokio::sync::Mutex<Option<GatewayRun>>,
}
impl DaemonGateway {
    async fn stop_locked(&self, run: &mut Option<GatewayRun>) {
        // Bekleyen restart future'ı iptal edilse bile JoinHandle slotta kalır;
        // sonraki restart eski görevi join etmeden poller oluşturamaz.
        if let Some(old) = run.as_mut() { old.cancel.cancel(); let _ = (&mut old.task).await; }
        *run = None;
        if let Ok(mut transport) = self.transport.write() { *transport = None; }
        let _ = self.app.service.set_bot_identity(None);
    }
    async fn shutdown(&self) {
        self.stop_locked(&mut *self.run.lock().await).await;
    }
}
impl GatewayLifecycle for DaemonGateway {
    fn health(&self) -> GatewayHealth { *self.health.borrow() }
    fn transport(&self) -> Option<Arc<dyn TelegramTransport>> {
        if !self.health.borrow().verified { return None; }
        self.transport.read().ok().and_then(|transport| transport.clone())
    }
    fn restart(&self, token: Option<SecretToken>) -> BoxFuture<'_, Result<(), ipc::TelegramErrorCode>> {
        Box::pin(async move {
            let mut run = self.run.lock().await;
            self.stop_locked(&mut run).await;
            self.health.send_replace(GatewayHealth::default());
            if self.settings.read().map_err(|_| ipc::TelegramErrorCode::NotVerified)?.allowed_user_ids.is_empty() { return Ok(()); }
            let Some(token) = token else { return Ok(()); };
            let cancel = CancellationToken::new();
            let (transport, poller) = (self.factory)(token, cancel.clone())?;
            *self.transport.write().map_err(|_| ipc::TelegramErrorCode::NotVerified)? = Some(transport.clone());
            self.health.send_replace(GatewayHealth { token_present: true, verified: false, error: None });
            let callbacks = Arc::new(CallbackAdapter {
                callbacks: ApprovalCallbacks::new(self.approvals.clone(), self.app.clone(), transport.clone(), self.settings.clone(), self.clock.clone()),
                approvals: self.approvals.clone(), notified: Mutex::new(Default::default()),
            });
            let db = self.db.clone(); let log = self.log.clone(); let app = self.app.clone();
            let approvals = self.approvals.clone(); let clock = self.clock.clone();
            let presence = self.presence.clone(); let settings = self.settings.clone(); let health = self.health.clone();
            let origins = Arc::new(DbOrigins { db: db.clone(), paths: self.paths.clone() });
            let memory = self.memory.clone();
            let child = cancel.clone();
            let task = tokio::spawn(async move {
                let maintenance = callbacks.maintain(child.clone());
                let polling = async {
                    let mut failures = 0u32;
                    loop {
                        let service = app.service.clone();
                        let deps = GatewayDependencies {
                            db: db.clone(), log: log.clone(), approvals: approvals.clone(), app: app.clone(),
                            transport: transport.clone(), poller: poller.clone(), callbacks: callbacks.clone(), origins: origins.clone(),
                            clock: clock.clone(), presence: presence.clone(), config: settings.clone(), memory: memory.clone(), health: health.clone(),
                            on_verified: Arc::new(move |id| service.set_bot_identity(Some(id))),
                        };
                        let error = match bridge::run_gateway(deps, child.clone()).await {
                            Ok(_) => break,
                            Err(bridge::GatewayRunError::Transport(code)) => code,
                            Err(_) => ipc::TelegramErrorCode::InvalidResponse,
                        };
                        health.send_modify(|h| { h.verified = false; h.error = Some(error); });
                        if matches!(error, ipc::TelegramErrorCode::InvalidToken | ipc::TelegramErrorCode::Unauthorized) { break; }
                        failures = failures.saturating_add(1);
                        tokio::select! { biased; () = child.cancelled() => break,
                            () = clock.sleep_until(clock.now_monotonic() + Duration::from_secs(1u64 << failures.min(6))) => {} }
                    }
                };
                tokio::pin!(polling, maintenance);
                tokio::select! {
                    () = &mut polling => { child.cancel(); maintenance.await; },
                    () = &mut maintenance => { child.cancel(); polling.await; },
                }
                let _ = callbacks.callbacks.clear();
            });
            *run = Some(GatewayRun { cancel, task });
            Ok(())
        })
    }
}

struct State {
    db: Arc<Db>,
    log: Arc<EventLog>,
    token: String,
    approver_token: String,
    keep: KeepAwake,
    default_engine: EngineId,
    app: Arc<DaemonApplication>,
    telegram: Arc<TelegramControl>,
    presence: Arc<DesktopPresence>,
    paths: Paths,
    quota: Arc<ultron_core::quota::QuotaService>,
    approvals: Arc<approvals::Approvals>,
    /// Hafıza servisi; kasa açılamadıysa `None` (hafıza istekleri `Unavailable` döner).
    memory: Option<Arc<MemoryService>>,
    /// İçe aktarma/silme işlemleri tek seferde bir tane çalışır.
    import_lock: tokio::sync::Mutex<()>,
    /// Kullanıcı ev dizini: `Send` cwd'si buysa motor çalışma alanında çalışır (kasa denetimi atlanır).
    user_home: std::path::PathBuf,
}

/// Yalnız testlerde `home` geçersiz kılmasını açar (üretimde her zaman USERPROFILE).
const HOME_OVERRIDE_ENV: &str = "ULTRON_TEST_ALLOW_HOME_OVERRIDE";

fn require_approver(auth: &ConnectionAuth) -> Result<()> {
    if auth.role != ConnectionRole::Approver {
        return Err(anyhow!("yetkisiz: onaylayıcı rolü gerekli"));
    }
    Ok(())
}

fn gateway_error(error: GatewayError) -> anyhow::Error {
    anyhow!(match error {
        GatewayError::Busy => "bu sohbette çalışan bir tur var",
        GatewayError::Unauthorized => "yetkisiz: onaylayıcı rolü gerekli",
        GatewayError::InvalidInput => "geçersiz tur veya Telegram ayarı",
        GatewayError::NotFound => "kayıt bulunamadı",
        GatewayError::StaleGeneration => "istek artık güncel değil",
        GatewayError::NeedsAttention => "işlem için masaüstünde kontrol gerekli",
        GatewayError::Unavailable => "tur veya Telegram servisi kullanılamıyor",
    })
}

fn telegram_error(error: ipc::TelegramErrorCode) -> anyhow::Error {
    anyhow!("Telegram: {error:?}")
}

// Aynı masaüstünün iki penceresi birbirinin dosya işlemiyle yarışmaz.
use crate::trash_ops::TRASH_LOCK;
static POLICY_LOCK: Mutex<()> = Mutex::new(());

fn read_policy_table(paths: &Paths) -> Result<toml::Table> {
    use std::io::Read;
    use std::os::windows::fs::MetadataExt;
    let path = paths.root.join("policy.toml");
    let meta = match std::fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(toml::Table::new()),
        Err(error) => return Err(error.into()),
    };
    anyhow::ensure!(meta.is_file() && meta.file_attributes() & 0x400 == 0, "policy.toml düzenli bir dosya olmalı");
    const MAX_POLICY_BYTES: u64 = 64 * 1024;
    let mut text = String::new();
    File::open(path)?.take(MAX_POLICY_BYTES + 1).read_to_string(&mut text)?;
    anyhow::ensure!(text.len() as u64 <= MAX_POLICY_BYTES, "policy.toml çok büyük (en çok 64 KiB)");
    text.parse().map_err(|_| anyhow!("policy.toml çözümlenemedi"))
}

fn policy_settings(table: &toml::Table) -> Result<ipc::PolicySettings> {
    let config = toml::Value::Table(table.clone()).try_into()?;
    let retention = match table.get("trash_retention_days") {
        None => 30,
        Some(value) => value.as_integer().and_then(|n| u32::try_from(n).ok())
            .ok_or_else(|| anyhow!("geçersiz çöp saklama süresi"))?,
    };
    Ok(ipc::PolicySettings { config, trash_retention_days: retention })
}

fn get_policy_settings(paths: &Paths) -> Result<ipc::PolicySettings> {
    let _guard = POLICY_LOCK.lock().map_err(|_| anyhow!("politika kilidi zehirlendi"))?;
    policy_settings(&read_policy_table(paths)?)
}

fn set_policy_settings(paths: &Paths, settings: ipc::PolicySettings) -> Result<ipc::PolicySettings> {
    use std::io::Write;
    let _guard = POLICY_LOCK.lock().map_err(|_| anyhow!("politika kilidi zehirlendi"))?;
    anyhow::ensure!((1..=3650).contains(&settings.trash_retention_days), "saklama süresi 1–3650 gün olmalı");
    for list in [&settings.config.finance_paths, &settings.config.protected_paths] {
        anyhow::ensure!(list.len() <= 128, "en çok 128 yol girilebilir");
        for path in list {
            let text = path.to_string_lossy();
            reject_remote_path(&text)?;
            anyhow::ensure!(path.is_absolute() && text.len() <= 4096 && !text.chars().any(char::is_control), "geçersiz mutlak politika yolu");
        }
    }
    let mut table = read_policy_table(paths)?;
    let current = policy_settings(&table)?;
    anyhow::ensure!(settings.config.deploy_patterns == current.config.deploy_patterns && settings.config.allow_list == current.config.allow_list,
        "salt okunur kurallar değişmiş; ayarları yeniden yükle");
    let mut config = toml::Value::try_from(&settings.config)?.try_into::<toml::Table>()?;
    // Bilinmeyen alanlar ve arayüzün düzenleyemediği kurallar korunur.
    for name in ["finance_paths", "protected_paths"] {
        table.insert(name.into(), config.remove(name).context("politika alanı eksik")?);
    }
    table.insert("trash_retention_days".into(), i64::from(settings.trash_retention_days).into());
    let text = toml::to_string(&table)?;
    anyhow::ensure!(text.len() <= 64 * 1024, "politika ayarları çok büyük");
    let tmp = paths.root.join(format!("policy.toml.{}.tmp", uuid::Uuid::new_v4().simple()));
    let result = (|| -> Result<()> {
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp, paths.root.join("policy.toml"))?;
        Ok(())
    })();
    if result.is_err() { let _ = std::fs::remove_file(&tmp); }
    result?;
    policy_settings(&table)
}

const TRASH_PURGE_INTERVAL: std::time::Duration = std::time::Duration::from_secs(6 * 60 * 60);

/// Ayarlı saklama süresini aşan çöp kayıtlarını siler. Süre 1–3650 dışındaysa (0, bozuk ayar)
/// temizlik kapalı sayılır ve `None` döner; hiçbir şey silinmez.
fn purge_expired_trash(paths: &Paths, now: chrono::DateTime<chrono::Utc>) -> Result<Option<usize>> {
    let days = get_policy_settings(paths)?.trash_retention_days;
    if !(1..=3650).contains(&days) {
        return Ok(None);
    }
    ultron_core::trash::Trash::new(paths).purge_expired(days, now).map(Some)
}

/// Başlangıçta bir kez, sonra her 6 saatte bir süresi dolmuş çöp kayıtlarını temizler.
async fn trash_retention_loop(paths: Paths, cancel: CancellationToken) {
    loop {
        let p = paths.clone();
        match tokio::task::spawn_blocking(move || purge_expired_trash(&p, chrono::Utc::now())).await {
            Ok(Ok(Some(count))) => tracing::info!(count, "süresi dolan çöp kayıtları silindi"),
            Ok(Ok(None)) => tracing::info!("çöp saklama süresi geçersiz veya kapalı; temizlik atlandı"),
            Ok(Err(error)) => tracing::warn!(error = %error, "çöp temizliği başarısız"),
            Err(error) => tracing::warn!(error = %error, "çöp temizliği görevi çöktü"),
        }
        tokio::select! {
            () = cancel.cancelled() => break,
            () = tokio::time::sleep(TRASH_PURGE_INTERVAL) => {}
        }
    }
}

fn purge_trash_entry(paths: &Paths, id: &str) -> Result<()> {
    // `list` UUID, kök/ata, meta, tüm alt yolların reparse durumu ve boyutunu doğrular.
    let trash = ultron_core::trash::Trash::new(paths);
    anyhow::ensure!(trash.list()?.iter().any(|entry| entry.id == id), "çöp kaydı bulunamadı");
    let root = std::fs::canonicalize(paths.root.join("trash"))?;
    let slot = root.join(id);
    anyhow::ensure!(std::fs::canonicalize(&slot)?.parent() == Some(root.as_path()), "çöp kökü dışı silme reddedildi");
    // Original_path hiçbir zaman silme hedefi değildir.
    std::fs::remove_dir_all(slot)?;
    Ok(())
}

#[cfg(test)]
mod desktop_management_tests {
    use super::*;

    #[test]
    fn policy_settings_roundtrip_preserves_other_rules_and_unknown_fields() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths::from_root(tmp.path().join("ultron"));
        paths.ensure().unwrap();
        std::fs::write(paths.root.join("policy.toml"),
            "deploy_patterns = ['example-deploy']\nallow_list = ['git status']\nfuture_setting = 'keep'\n").unwrap();
        let mut settings = get_policy_settings(&paths).unwrap();
        assert_eq!(settings.trash_retention_days, 30);
        settings.config.finance_paths = vec![tmp.path().join("finance")];
        settings.config.protected_paths = vec![tmp.path().join("protected")];
        settings.trash_retention_days = 45;
        assert_eq!(set_policy_settings(&paths, settings.clone()).unwrap(), settings);
        assert_eq!(get_policy_settings(&paths).unwrap(), settings);
        assert_eq!(read_policy_table(&paths).unwrap()["future_setting"].as_str(), Some("keep"));
        settings.config.allow_list.push("example forbidden edit".into());
        assert!(set_policy_settings(&paths, settings).is_err());
    }

    #[test]
    fn policy_settings_reject_invalid_paths_retention_and_corrupt_file_without_writing() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths::from_root(tmp.path().join("ultron"));
        paths.ensure().unwrap();
        let mut settings = get_policy_settings(&paths).unwrap();
        settings.trash_retention_days = 0;
        assert!(set_policy_settings(&paths, settings.clone()).is_err());
        settings.trash_retention_days = 30;
        settings.config.protected_paths.push("relative".into());
        assert!(set_policy_settings(&paths, settings.clone()).is_err());
        assert!(!paths.root.join("policy.toml").exists());
        std::fs::write(paths.root.join("policy.toml"), "[invalid").unwrap();
        settings.config.protected_paths.clear();
        assert!(get_policy_settings(&paths).is_err());
        assert!(set_policy_settings(&paths, settings).is_err());
        assert_eq!(std::fs::read_to_string(paths.root.join("policy.toml")).unwrap(), "[invalid");
    }

    #[test]
    fn expired_trash_is_purged_with_configured_retention_and_disabled_when_invalid() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::from_root(home.path().join("ultron"));
        paths.ensure().unwrap();
        let file = home.path().join("old.txt");
        std::fs::write(&file, "x").unwrap();
        let trash = ultron_core::trash::Trash::new(&paths);
        trash.put(&file, None).unwrap();
        let future = chrono::Utc::now() + chrono::Duration::days(40);
        // 60 gün saklama: 40 gün sonra kayıt henüz dolmamış (sahte saat).
        let mut settings = get_policy_settings(&paths).unwrap();
        settings.trash_retention_days = 60;
        set_policy_settings(&paths, settings).unwrap();
        assert_eq!(purge_expired_trash(&paths, future).unwrap(), Some(0));
        assert_eq!(trash.list().unwrap().len(), 1);
        std::fs::write(paths.root.join("policy.toml"), "trash_retention_days = 0
").unwrap();
        assert_eq!(purge_expired_trash(&paths, future).unwrap(), None);
        assert_eq!(trash.list().unwrap().len(), 1);
        std::fs::write(paths.root.join("policy.toml"), "trash_retention_days = 30
").unwrap();
        assert_eq!(purge_expired_trash(&paths, future).unwrap(), Some(1));
        assert!(trash.list().unwrap().is_empty());
    }

    #[test]
    fn trash_purge_validates_id_and_deletes_only_selected_slot() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths::from_root(tmp.path().join("ultron"));
        paths.ensure().unwrap();
        let first = tmp.path().join("first.txt");
        let second = tmp.path().join("second.txt");
        std::fs::write(&first, "synthetic first").unwrap();
        std::fs::write(&second, "synthetic second").unwrap();
        let trash = ultron_core::trash::Trash::new(&paths);
        let a = trash.put(&first, None).unwrap();
        let b = trash.put(&second, None).unwrap();
        assert!(purge_trash_entry(&paths, "..").is_err());
        purge_trash_entry(&paths, &a.id).unwrap();
        assert!(!paths.root.join("trash").join(a.id).exists());
        assert_eq!(trash.list().unwrap(), vec![b.clone()]);
        let restored = trash.restore(&b.id, None).unwrap();
        assert_eq!(std::fs::read_to_string(restored).unwrap(), "synthetic second");
    }
}

/// Hafıza kasası içindeki bir dosya katalog olarak okunamaz (ham ve kanonik biçim).
fn reject_vault_file(path: &Path) -> Result<()> {
    if ultron_core::policy::path_is_inside_vault(path)
        || std::fs::canonicalize(path).is_ok_and(|c| ultron_core::policy::path_is_inside_vault(&c))
    {
        return Err(anyhow!("hafıza kasası içindeki dosya katalog olarak okunamaz"));
    }
    Ok(())
}

/// Çalışma dizini kasanın kendisi, içi ya da atası olamaz (motor yazma alanına kasa girer).
fn reject_vault_cwd(cwd: &Path) -> Result<()> {
    if ultron_core::policy::workspace_path_forbidden(cwd) {
        return Err(anyhow!("çalışma dizini geçersiz: düz yerel sürücü yolu olmalı; hafıza kasasının kendisi, içi ya da üst dizini seçilemez"));
    }
    Ok(())
}

fn reject_remote_path(path: &str) -> Result<()> {
    if ultron_core::import::discovery::is_remote_or_verbatim(path) {
        return Err(anyhow!("UNC ve verbatim biçimli yollar kabul edilmez"));
    }
    Ok(())
}
pub struct ServerHandle {
    cancel: CancellationToken,
    task: tokio::task::JoinHandle<()>,
    pipe_name: String,
    token: String,
    approver_token: String,
    keep: KeepAwake,
    #[cfg(test)]
    registrations: Registrations,
}

impl ServerHandle {
    #[cfg(test)]
    pub(crate) async fn tracked_turns(&self) -> usize {
        self.registrations.lock().await.len()
    }

    pub fn pipe_name(&self) -> &str {
        &self.pipe_name
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    pub fn approver_token(&self) -> &str {
        &self.approver_token
    }

    /// Kota zamanlayıcıları çalışan tur sayısına dahil değildir.
    pub fn running_turns(&self) -> usize {
        self.keep.holders_for(KeepAwakeReason::Turn)
    }

    /// Dinlemeyi durdurur, bağlantıları ve çalışan turları sonlandırır, tek örnek kilidini bırakır.
    pub async fn shutdown(self) {
        self.cancel.cancel();
        let _ = self.task.await;
    }
}

/// Tek örnek kilidini alır; ikinci örnek paylaşım ihlaliyle reddedilir.
fn acquire_lock(path: &Path) -> Result<File> {
    std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .share_mode(0)
        .open(path)
        .map_err(|e| {
            anyhow!(
                "başka bir ultrond örneği çalışıyor ({}): {e}",
                path.display()
            )
        })
}

/// Açık `Running` oturumlarından, son olayı `turn_completed` olmayanları (yani tur ortasında
/// kalanları) `Interrupted` yapar ve `Error` olayı yazar. Döndürülen sayı etkilenen oturumdur.
pub fn recover_interrupted(db: &Db, log: &EventLog) -> Result<usize> {
    let mut count = 0;
    for mut session in db.open_sessions()? {
        if session.status != SessionStatus::Running {
            continue;
        }
        let last = db.last_event(&session.chat_id)?;
        if last.as_ref().is_some_and(|e| e.kind == "turn_completed") {
            continue;
        }
        log.append(
            &session.chat_id,
            Some(&session.id),
            EngineEvent::Error {
                message: "servis yeniden başladı".to_string(),
            },
        )?;
        session.status = SessionStatus::Interrupted;
        session.ended_at = Some(chrono::Utc::now());
        db.upsert_session(&session)?;
        count += 1;
    }
    Ok(count)
}

/// Çalışma durumu özetleyicisini `summarizer` yapılandırmasına göre seçer.
/// - `auto`: agy etkinse agy; agy kotaya takılırsa aynı çalıştırmanın kalanında claude-haiku
///   (Claude etkinse). agy etkin değilse ve Claude etkinse doğrudan claude-haiku; ikisi de
///   kapalıysa özetleyici yok.
/// - `agy` / `claude-haiku`: yalnız o motor (etkin değilse özetleyici yok).
/// - `none`: özetleyici yok.
///
/// Özetleyiciler kullanıcı projelerinden ve `run` (belirteçler) dizininden ayrı, boş `summarizer-work` dizininde (salt okunur kipte) çalışır.
pub fn select_summarizer(paths: &Paths, cfg: &Config) -> Result<Box<dyn Summarizer>> {
    let enabled = |id: EngineId| cfg.engines.iter().find(|e| e.id == id && e.enabled);
    let (agy, claude) = (enabled(EngineId::Agy), enabled(EngineId::Claude));
    let dir = || -> Result<std::path::PathBuf> {
        let dir = paths.root.join("summarizer-work");
        std::fs::create_dir_all(&dir)
            .with_context(|| format!("özetleyici dizini oluşturulamadı: {}", dir.display()))?;
        Ok(dir)
    };
    let boxed: Box<dyn Summarizer> = match (cfg.summarizer, agy, claude) {
        (SummarizerMode::Off, _, _) => Box::new(NullSummarizer),
        (SummarizerMode::Agy | SummarizerMode::Auto, Some(agy), claude) => {
            let primary = AgySummarizer::agy(agy.clone(), dir()?);
            match claude {
                Some(claude) if cfg.summarizer == SummarizerMode::Auto => Box::new(AutoSummarizer::new(
                    Box::new(primary),
                    Box::new(ClaudeSummarizer::haiku(claude, dir()?)),
                )),
                _ => Box::new(primary),
            }
        }
        // Auto + agy yok/kapalı + Claude etkin: resmi Claude-Haiku CLI (izinli motor; yeni API açılmaz).
        (SummarizerMode::ClaudeHaiku | SummarizerMode::Auto, _, Some(claude)) => {
            Box::new(ClaudeSummarizer::haiku(claude, dir()?))
        }
        _ => Box::new(NullSummarizer),
    };
    Ok(boxed)
}

/// Kuru çalıştırma için özetleyici türü adı (motor çağırmadan, dizin oluşturmadan).
pub fn summarizer_kind(cfg: &Config) -> &'static str {
    let enabled = |id: EngineId| cfg.engines.iter().any(|e| e.id == id && e.enabled);
    match cfg.summarizer {
        SummarizerMode::Off => "null",
        SummarizerMode::Agy | SummarizerMode::Auto if enabled(EngineId::Agy) => "agy",
        SummarizerMode::ClaudeHaiku | SummarizerMode::Auto if enabled(EngineId::Claude) => "claude-haiku",
        _ => "null",
    }
}

/// Sunucuyu başlatır: kilit, token, kurtarma, pipe. Çağıranın tokio çalışma zamanında olması gerekir.
pub async fn start(config: ServerConfig) -> Result<ServerHandle> {
    start_inner(config, ServerDependencies::production()).await
}

async fn start_inner(config: ServerConfig, deps: ServerDependencies) -> Result<ServerHandle> {
    let ServerConfig {
        paths,
        pipe_name,
        cfg,
        engines,
    } = config;
    paths.ensure()?;
    let lock = acquire_lock(&paths.run.join("ultrond.lock"))?;
    // Kilit alındı: çalışan tur yoktur; önceki çalışmadan kalan hook ayar dosyalarını sil.
    ultron_core::engine::claude::cleanup_policy_settings(&paths);

    let db = Arc::new(Db::open(&paths.db)?);
    let log = Arc::new(EventLog::new(db.clone(), paths.clone()));
    let approvals = {
        let base = approvals::Approvals::new(db.clone(), log.clone(), paths.clone());
        // Gölge ölçüm yalnız yapılandırılmış/varsayılan Ollaya yolu güvenliyse açılır; yoksa kapalı.
        let exe = crate::approval_shadow::resolve_exe(cfg.approvals.shadow_ollaya_path.as_deref().map(Path::new));
        Arc::new(match exe {
            Some(exe) => base.with_shadow(Arc::new(crate::approval_shadow::ShadowScorer::new(
                Some(exe),
                shadow_runner(&paths),
                db.clone(),
            ))),
            None => base,
        })
    };
    approvals.recover_pending()?;
    let recovered = recover_interrupted(&db, &log)?;
    if recovered > 0 {
        tracing::warn!(recovered, "yarım kalan oturumlar Interrupted yapıldı");
    }
    db.recover_telegram_inbox()?;

    // İki token da pipe'tan önce yazılır; eksik rol dosyasıyla servis hazır sayılmaz.
    let token = sys::random_token()?;
    sys::write_private_file(&ipc::token_path(&paths), token.as_bytes())?;
    let approver_token = sys::random_token()?;
    sys::write_private_file(&ipc::approver_token_path(&paths), approver_token.as_bytes())?;
    // Günlük/yayın maskesi: bu iki sır hiçbir olay metninde açıkta kalmaz.
    ultron_core::turn_grant::protect_static_secret(&token);
    ultron_core::turn_grant::protect_static_secret(&approver_token);

    let sid = sys::current_user_sid()?;
    let sd = sys::SecurityDescriptor::owner_only(&sid, "GA")?;
    let mut server = sys::create_server(&pipe_name, true, &sd)
        .with_context(|| format!("pipe oluşturulamadı: {pipe_name}"))?;

    let keep = KeepAwake::new();
    let summarizer = summarizer_for(&paths, &cfg)?;
    let manager = Arc::new(SessionManager::new(db.clone(), log.clone(), cfg.clone(), engines)
        .with_summarizer(summarizer));
    let settings = Arc::new(RwLock::new(cfg.telegram.clone()));
    let memory = build_memory(&paths, &cfg, &db, &settings).await;
    // Kasa açılamadıysa önceki dizinden prompt'a not enjekte edilmez.
    manager.set_memory_prompt_enabled(memory.is_some());
    let presence = Arc::new(DesktopPresence::new(deps.clock.clone()));
    let pending = Arc::new(Mutex::new(HashMap::new()));
    let registrations = Arc::new(tokio::sync::Mutex::new(HashMap::new()));
    let service = Arc::new(TurnService::new(TurnServiceDependencies {
        manager: manager.clone(), db: db.clone(), log: log.clone(), paths: paths.clone(), config: cfg.clone(),
        telegram: settings.clone(), bot_id: None,
        user_home: deps.user_home.clone(),
        executor: Arc::new(SessionExecutor { manager: manager.clone(), pending: pending.clone() }),
        resolver: Arc::new(approvals::SharedToolApprovalResolver::new(approvals.clone(), settings.clone())),
        approvals: approvals.clone(), quota: deps.quota.clone(), presence: presence.clone(), keep: keep.clone(),
    }).map_err(|_| anyhow!("tur servisi başlatılamadı"))?);
    // Settings watch, Control kurulduktan sonra bağlanır; aynı Arc tüm katmanlarda paylaşılır.
    let (updates_tx, updates_rx) = watch::channel(ipc::TelegramSettings::from(&cfg.telegram));
    let auto = AutoContinue::new(AutoContinueDeps {
        db: db.clone(), log: log.clone(), resumer: service.clone(), settings: settings.clone(),
        settings_updates: Some(updates_rx),
        eligible_engines: cfg.engines.iter().filter(|e| e.enabled).map(|e| e.id).collect(),
        clock: deps.clock.clone(), keep: keep.clone(),
        probe: deps.reset_probe.unwrap_or_else(|| Arc::new(QuotaServiceProbe::new(deps.quota.clone(), paths.clone()))),
    });
    let app = Arc::new(DaemonApplication { service, manager, db: db.clone(), auto, pending, registrations: registrations.clone(), tasks: Mutex::new(Some(JoinSet::new())) });
    let (health, _) = watch::channel(GatewayHealth::default());
    let gateway = Arc::new(DaemonGateway {
        db: db.clone(), log: log.clone(), paths: paths.clone(), approvals: approvals.clone(), app: app.clone(),
        settings: settings.clone(), clock: deps.clock, presence: presence.clone(), factory: deps.transport,
        health, memory: memory.clone().map(|m| m as Arc<dyn crate::memory_contracts::MemoryTelegramPort>),
        transport: RwLock::new(None), run: tokio::sync::Mutex::new(None),
    });
    let telegram = Arc::new(TelegramControl::new(paths.clone(), settings, deps.credentials, gateway.clone())
        .map_err(|_| anyhow!("Telegram yönetimi başlatılamadı"))?);
    let mut settings_updates = telegram.subscribe_settings();
    app.auto.start()?;
    // Eksik credential/ağ bağlantısı IPC daemon'ının başlamasını engellemez; status gerçek hatayı gösterir.
    let _ = telegram.initialize().await;
    // Tüm başarısız olabilecek başlatma adımları geçti: tek işçi seti şimdi başlar.
    let memory_worker = app.manager.start_memory_worker();
    let state = Arc::new(State {
        db,
        log,
        token: token.clone(),
        approver_token: approver_token.clone(),
        keep: keep.clone(),
        default_engine: cfg.default_engine,
        app, telegram, presence,
        paths: paths.clone(),
        quota: deps.quota,
        approvals,
        memory: memory.clone(),
        import_lock: tokio::sync::Mutex::new(()),
        user_home: deps.user_home.clone(),
    });

    let cancel = CancellationToken::new();
    let trash_task = tokio::spawn(trash_retention_loop(paths.clone(), cancel.clone()));
    let maintenance_task = tokio::spawn(memory_maintenance_loop(
        memory.clone(),
        state.db.clone(),
        Duration::from_secs(u64::from(cfg.memory.scan_interval_secs)),
        cancel.clone(),
    ));
    let loop_cancel = cancel.clone();
    let loop_name = pipe_name.clone();
    let task = tokio::spawn(async move {
        let _lock = lock; // süreç boyunca tutulur
        let mut conns: JoinSet<()> = JoinSet::new();
        loop {
            tokio::select! {
                () = loop_cancel.cancelled() => break,
                Some(_) = conns.join_next(), if !conns.is_empty() => {}
                result = settings_updates.changed() => {
                    if result.is_ok() { updates_tx.send_replace(settings_updates.borrow_and_update().clone()); }
                }
                connected = server.connect() => {
                    if let Err(e) = connected {
                        tracing::warn!(error = %e, "pipe bağlantısı başarısız");
                    }
                    let next = match sys::create_server(&loop_name, false, &sd) {
                        Ok(next) => next,
                        Err(e) => {
                            tracing::error!(error = %e, "yeni pipe örneği oluşturulamadı");
                            break;
                        }
                    };
                    let conn = std::mem::replace(&mut server, next);
                    conns.spawn(handle_conn(conn, state.clone(), loop_cancel.clone()));
                }
            }
        }
        loop_cancel.cancel();
        conns.shutdown().await;
        gateway.shutdown().await;
        state.app.auto.shutdown().await;
        state.app.shutdown().await;
        state.approvals.shutdown().await;
        let _ = trash_task.await;
        // Tek işçi seti: bakım döngüsü ve arka plan işçisi DB kapanmadan önce iptal+join edilir.
        let _ = maintenance_task.await;
        memory_worker.shutdown().await;
    });

    Ok(ServerHandle {
        cancel,
        task,
        pipe_name,
        token,
        approver_token,
        keep,
        #[cfg(test)]
        registrations,
    })
}

/// Özetleyici seçimi; `test-hooks` ile (kök dizine göre) sahte özetleyici enjekte edilebilir.
fn summarizer_for(paths: &Paths, cfg: &Config) -> Result<Box<dyn Summarizer>> {
    #[cfg(feature = "test-hooks")]
    if let Ok(list) = SUMMARIZER.lock()
        && let Some((_, make)) = list.iter().find(|(root, _)| *root == paths.root)
    {
        return Ok(make());
    }
    select_summarizer(paths, cfg)
}

/// Yalnız entegrasyon testleri için sahte özetleyici üreticileri.
#[cfg(feature = "test-hooks")]
#[doc(hidden)]
pub type SummarizerFactory = Arc<dyn Fn() -> Box<dyn Summarizer> + Send + Sync>;

#[cfg(feature = "test-hooks")]
#[doc(hidden)]
pub static SUMMARIZER: Mutex<Vec<(std::path::PathBuf, SummarizerFactory)>> = Mutex::new(Vec::new());

/// Gölge ölçüm süreç sınırı. Üretimde gerçek Ollaya CLI; `test-hooks` ile sahte sürücü enjekte edilir.
fn shadow_runner(paths: &Paths) -> Arc<dyn crate::approval_shadow::ShadowRunner> {
    #[cfg(feature = "test-hooks")]
    if let Ok(list) = SHADOW_RUNNER.lock()
        && let Some((_, runner)) = list.iter().find(|(root, _)| *root == paths.root)
    {
        return runner.clone();
    }
    let _ = paths;
    Arc::new(crate::approval_shadow::OllayaCliRunner)
}

/// Yalnız entegrasyon testleri için (kök dizine göre) sahte gölge sürücüsü.
#[cfg(feature = "test-hooks")]
#[doc(hidden)]
pub static SHADOW_RUNNER: Mutex<Vec<(std::path::PathBuf, Arc<dyn crate::approval_shadow::ShadowRunner>)>> =
    Mutex::new(Vec::new());

/// Kasayı açar, korumalı çalışma zamanı yollarını kaydeder, açılış uzlaştırmasını ve tazelemeyi
/// Degraded-tolerant çalıştırır. Kasa açılamazsa `None`: daemon başlar, hafıza kapalı kalır.
async fn build_memory(
    paths: &Paths,
    cfg: &Config,
    db: &Arc<Db>,
    settings: &Arc<RwLock<ultron_core::config::TelegramConfig>>,
) -> Option<Arc<MemoryService>> {
    // Hata yollarında bile varsayılan ve yapılandırılmış ham yol motorlara kapalı kalır.
    ultron_core::policy::protect_vault_root(&paths.default_vault);
    if let Some(raw) = &cfg.memory.vault_path {
        ultron_core::policy::protect_vault_root(Path::new(raw));
    }
    let root = match cfg.memory.resolve_vault(paths) {
        Ok(root) => root,
        Err(_) => {
            tracing::warn!("hafıza kasası yolu geçersiz; hafıza kapalı");
            return None;
        }
    };
    // Açılış başarısız olsa bile yapılandırılmış yol motorlara kapalı kalır.
    ultron_core::policy::protect_vault_root(&root);
    let vault = match ultron_core::memory::vault::Vault::open(&root, paths) {
        Ok(vault) => vault,
        Err(_) => {
            tracing::warn!("hafıza kasası açılamadı; hafıza kapalı");
            return None;
        }
    };
    // Kanonik/alias biçimi ve makbuz dizini (kasa içinde) aynı korumaya girer.
    ultron_core::policy::protect_vault_root(vault.root());
    ultron_core::policy::protect_vault_root(&vault.root().join("receipts"));
    let service = MemoryService::new(MemoryServiceConfig {
        db: db.clone(),
        vault,
        trash: ultron_core::trash::Trash::new(paths),
        telegram_user_id: cfg.telegram.allowed_user_ids.first().copied(),
    })
    .with_live_telegram(settings.clone());
    match service.recover_on_startup().await {
        Ok(report) => tracing::info!(completed = report.completed, failed = report.failed, deferred = report.deferred, "hafıza kurtarma tamam"),
        Err(error) => tracing::warn!(%error, "hafıza kurtarma tamamlanamadı"),
    }
    // Tam kasa taraması pipe kabulünü geciktirmez: bakım döngüsü ilk turunda (hizmet başladıktan
    // sonra) çalışır; o zamana dek arama indeksi bir önceki durumdadır (Degraded).
    Some(Arc::new(service))
}

/// Periyodik dış değişiklik taraması ve günlük (30 gün tutmalı) iş temizliği.
async fn memory_maintenance_loop(
    memory: Option<Arc<MemoryService>>,
    db: Arc<Db>,
    scan_every: Duration,
    cancel: CancellationToken,
) {
    let mut last_prune: Option<tokio::time::Instant> = None;
    let mut first = true;
    loop {
        if !first {
            tokio::select! {
                () = cancel.cancelled() => return,
                () = tokio::time::sleep(scan_every) => {}
            }
        }
        first = false;
        let due = last_prune.is_none_or(|t| t.elapsed() >= Duration::from_secs(24 * 3600));
        if due {
            last_prune = Some(tokio::time::Instant::now());
            let db = db.clone();
            let cutoff = chrono::Utc::now() - chrono::Duration::days(30);
            let _ = tokio::task::spawn_blocking(move || db.memory_prune_jobs(cutoff)).await;
        }
        if let Some(memory) = &memory {
            let id = format!("auto-{}", uuid::Uuid::new_v4().simple());
            // Tarama kapanışı geciktirmez: iptalde bırakılır (spawn_blocking işi kendiliğinden biter).
            tokio::select! {
                () = cancel.cancelled() => return,
                result = memory.refresh(id) => {
                    if result.is_err() {
                        tracing::debug!("periyodik hafıza taraması tamamlanamadı");
                    }
                }
            }
        }
    }
}

/// Hafıza isteğini servise yönlendirir; yetki çağıranda (`dispatch`) denetlenmiştir.
async fn memory_dispatch(st: &State, request: Request) -> Result<Value, MemoryError> {
    let json = |v: serde_json::Result<Value>| v.map_err(|_| MemoryError::Unavailable);
    // Onay gölge raporu yalnız DB okur; hafıza servisi (kasa) kapalı olsa da çalışır.
    if let Request::ApprovalsShadowReport { since_days, from, to } = &request {
        let db = st.db.clone();
        let (since_days, from, to) = (*since_days, from.clone(), to.clone());
        let report = tokio::task::spawn_blocking(move || {
            ultron_core::shadow_report::report_from_db(&db, since_days, from.as_deref(), to.as_deref(), chrono::Utc::now())
        })
        .await
        .map_err(|_| MemoryError::Unavailable)?
        .map_err(|_| MemoryError::InvalidRequest)?;
        return json(serde_json::to_value(report));
    }
    let svc = st.memory.as_ref().ok_or(MemoryError::Unavailable)?;
    match request {
        Request::MemoryList { cursor, limit, project, memory_type } => {
            json(serde_json::to_value(svc.list(cursor, limit, project, memory_type).await?))
        }
        Request::MemoryGet { id } => json(serde_json::to_value(svc.get(id).await?)),
        Request::MemorySearch { query, project, limit } => {
            json(serde_json::to_value(svc.search(query, project, limit).await?))
        }
        Request::MemoryCapture(req) => json(serde_json::to_value(svc.capture(req).await?)),
        Request::MemoryUpdate(req) => json(serde_json::to_value(svc.update(req).await?)),
        Request::MemoryDelete { request_id, id, expected_revision } => {
            svc.delete(request_id, id, expected_revision).await?;
            Ok(Value::Null)
        }
        Request::MemorySuggestions { status, cursor, limit } => {
            json(serde_json::to_value(svc.suggestions(status, cursor, limit).await?))
        }
        Request::MemoryResolveSuggestion { request_id, id, accept, expected_candidate_hash } => json(
            serde_json::to_value(svc.resolve_suggestion(request_id, id, accept, expected_candidate_hash).await?),
        ),
        Request::MemoryRefresh { request_id } => json(serde_json::to_value(svc.refresh(request_id).await?)),
        Request::MemoryProblems => json(serde_json::to_value(svc.problems().await?)),
        Request::MemoryChangesSince { cursor, limit } => json(serde_json::to_value(svc.changes_since(cursor, limit).await?)),
        Request::MemoryToolSearch { token, query, limit } => {
            json(serde_json::to_value(svc.memory_search(&token, query, limit).await?))
        }
        Request::MemoryToolGet { token, id } => json(serde_json::to_value(svc.memory_get(&token, id).await?)),
        _ => Err(MemoryError::InvalidRequest),
    }
}

enum Flow {
    Continue,
    Close,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ConnectionRole {
    Requester,
    Approver,
}

struct ConnectionAuth {
    role: ConnectionRole,
    requester_id: String,
}

async fn send_error(writer: &mut Writer, message: impl Into<String>) {
    let _ = write_msg(
        writer,
        &Response::Error {
            message: message.into(),
        },
    )
    .await;
}

async fn handle_conn(stream: NamedPipeServer, st: Arc<State>, cancel: CancellationToken) {
    let (r, mut writer) = tokio::io::split(stream);
    let mut reader = BufReader::new(r);

    // Kimlik doğrulama: ilk satır Hello olmalı.
    let first = tokio::time::timeout(HELLO_TIMEOUT, read_frame(&mut reader, MAX_LINE_BYTES)).await;
    let line = match first {
        Ok(Ok(Some(line))) => line,
        Ok(Ok(None)) => return,
        Ok(Err(e)) => {
            send_error(&mut writer, e.to_string()).await;
            return;
        }
        Err(_) => {
            send_error(&mut writer, "kimlik doğrulama zaman aşımı").await;
            return;
        }
    };
    let role = match serde_json::from_str::<Request>(&line) {
        Ok(Request::Hello { token }) => {
            // İki sır da sabit zamanlı karşılaştırılır; rolü istemci etiketi belirlemez.
            let requester = ct_eq(token.as_bytes(), st.token.as_bytes());
            let approver = ct_eq(token.as_bytes(), st.approver_token.as_bytes());
            if approver {
                ConnectionRole::Approver
            } else if requester {
                ConnectionRole::Requester
            } else {
                send_error(&mut writer, "kimlik doğrulaması başarısız").await;
                return;
            }
        }
        _ => {
            send_error(&mut writer, "kimlik doğrulaması başarısız").await;
            return;
        }
    };
    let auth = ConnectionAuth {
        role,
        requester_id: uuid::Uuid::new_v4().to_string(),
    };
    {
        if write_msg(
                &mut writer,
                &Response::Ok {
                    data: json!({"hello": true, "version": ultron_core::VERSION,
                        "role": if role == ConnectionRole::Approver { "approver" } else { "requester" }}),
                },
            )
            .await
            .is_err()
            {
                return;
            }
    }

    loop {
        let line = tokio::select! {
            () = cancel.cancelled() => return,
            frame = read_frame(&mut reader, MAX_LINE_BYTES) => match frame {
                Ok(Some(line)) => line,
                Ok(None) => return,
                Err(ipc::FrameError::Io(_)) => return,
                Err(e) => {
                    send_error(&mut writer, e.to_string()).await;
                    return;
                }
            },
        };
        let request = match serde_json::from_str::<Request>(&line) {
            Ok(r) => r,
            Err(e) => {
                send_error(&mut writer, format!("geçersiz istek: {e}")).await;
                continue;
            }
        };
        match dispatch(&st, &auth, request, &mut reader, &mut writer, &cancel).await {
            Ok(Flow::Continue) => {}
            Ok(Flow::Close) => return,
            Err(e) => {
                if write_msg(
                    &mut writer,
                    &Response::Error {
                        message: format!("{e:#}"),
                    },
                )
                .await
                .is_err()
                {
                    return;
                }
            }
        }
    }
}

async fn ok(writer: &mut Writer, data: Value) -> Result<()> {
    write_msg(writer, &Response::Ok { data }).await
}

/// `config.toml` içindeki `[reset_rights]` tablosunu günceller (diğer anahtarlar korunur,
/// yorumlar korunmaz); geçici dosya + yeniden adlandırma ile yazılır.
fn set_reset_rights(paths: &Paths, pool: &str, count: u32) -> Result<()> {
    if !matches!(pool, "claude" | "codex") {
        return Err(anyhow!("geçersiz havuz: {pool} (claude|codex)"));
    }
    // Daemon düzeyinde seri hale getirme; okuma yazmadan hemen önce yapılır ki dışarıdan
    // yapılan düzenlemeler (ör. `claude_live_quota`) ezilmesin.
    let _guard = CONFIG_LOCK
        .lock()
        .map_err(|_| anyhow!("config kilidi zehirlendi"))?;
    let file = paths.root.join("config.toml");
    let mut table: toml::Table = match std::fs::read_to_string(&file) {
        Ok(text) => text.parse().map_err(|_| anyhow!("config.toml çözümlenemedi"))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => toml::Table::new(),
        Err(e) => return Err(e.into()),
    };
    let rights = table
        .entry("reset_rights")
        .or_insert_with(|| toml::Value::Table(toml::Table::new()))
        .as_table_mut()
        .ok_or_else(|| anyhow!("config.toml: reset_rights tablo olmalı"))?;
    rights.insert(pool.to_string(), toml::Value::Integer(i64::from(count)));
    let tmp = paths
        .root
        .join(format!("config.toml.{}.tmp", uuid::Uuid::new_v4().simple()));
    std::fs::write(&tmp, toml::to_string(&table)?)?;
    if let Err(e) = std::fs::rename(&tmp, &file) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    Ok(())
}

#[cfg(test)]
mod config_error_tests {
    use super::*;

    #[test]
    fn malformed_config_errors_do_not_expose_source_or_ids() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths::from_root(tmp.path().join("ultron"));
        paths.ensure().unwrap();
        let source = "[telegram]\nallowed_user_ids = [101,,202]\n";
        for (name, result) in [
            ("config.toml", true),
            ("policy.toml", false),
        ] {
            let file = paths.root.join(name);
            std::fs::write(&file, source).unwrap();
            let error = if result {
                set_reset_rights(&paths, "claude", 1).unwrap_err()
            } else {
                get_policy_settings(&paths).unwrap_err()
            };
            let message = format!("{error:#}");
            assert_eq!(message, format!("{name} çözümlenemedi"));
            for private in ["101", "202", "allowed_user_ids", "[telegram]"] {
                assert!(!message.contains(private), "{message}");
            }
            assert_eq!(error.chain().count(), 1);
            assert_eq!(std::fs::read_to_string(&file).unwrap(), source);
        }
    }
}


const MAX_CATALOG_BYTES: u64 = 1024 * 1024;

/// Full tur için yalnız onaylayıcı bağlantısının verdiği, hâlâ geçerli karar kabul edilir.
#[cfg(test)]
async fn wait_elevation(db: &Db, approvals: &approvals::Approvals, id: &str, cancel: &CancellationToken) -> Result<()> {
    use ultron_core::db::approvals::{ApprovalStatus, ResolvedBy};
    let deadline = tokio::time::sleep(Duration::from_secs(u64::from(approvals::MAX_APPROVAL_WAIT_SECS)));
    tokio::pin!(deadline);
    let mut tick = tokio::time::interval(Duration::from_millis(25));
    loop {
        tokio::select! {
            biased;
            () = cancel.cancelled() => {
                let _ = approvals.resolve(id, false, ResolvedBy::Timeout);
                return Err(anyhow!("yükseltme bekleyen tur iptal edildi"));
            }
            () = &mut deadline => {
                let _ = approvals.resolve(id, false, ResolvedBy::Timeout);
                return Err(anyhow!("yükseltme onay süresi doldu"));
            }
            _ = tick.tick() => {
                let row = db.get_approval(id)?.ok_or_else(|| anyhow!("yükseltme onayı bulunamadı"))?;
                match row.status {
                    ApprovalStatus::Pending => {}
                    ApprovalStatus::Approved if row.resolved_by == Some(ResolvedBy::Approver) => {
                        // Karar DB'ye yazılıp döküm/yayın başarısız olmuşsa tur başlamaz.
                        if db.approval_outbox()?.is_empty() {
                            return Ok(());
                        }
                    }
                    _ => return Err(anyhow!("Full tur için onaylayıcı onayı verilmedi")),
                }
            }
        }
    }
}

#[cfg(test)]
use crate::turn_service::persist_audit;

/// IPC'den gelen katalog yolunu sınırlı okur: düzenli dosya, `.md`/`.txt`, en çok 1 MiB.
async fn read_catalog_file(path: &Path) -> Result<String> {
    use tokio::io::AsyncReadExt;
    let ext_ok = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("md") || e.eq_ignore_ascii_case("txt"));
    if !ext_ok {
        return Err(anyhow!("proje kataloğu .md veya .txt olmalı"));
    }
    let file = tokio::fs::File::open(path)
        .await
        .context("proje kataloğu okunamadı")?;
    let meta = file.metadata().await.context("proje kataloğu okunamadı")?;
    if !meta.is_file() {
        return Err(anyhow!("proje kataloğu düzenli bir dosya olmalı"));
    }
    if meta.len() > MAX_CATALOG_BYTES {
        return Err(anyhow!("proje kataloğu çok büyük (en çok 1 MiB)"));
    }
    // Dosya okuma sırasında büyüyebilir: okuma da sınırlanır.
    let mut buf = Vec::new();
    file.take(MAX_CATALOG_BYTES + 1)
        .read_to_end(&mut buf)
        .await
        .context("proje kataloğu okunamadı")?;
    if buf.len() as u64 > MAX_CATALOG_BYTES {
        return Err(anyhow!("proje kataloğu çok büyük (en çok 1 MiB)"));
    }
    String::from_utf8(buf).map_err(|_| anyhow!("proje kataloğu UTF-8 olmalı"))
}

async fn dispatch(
    st: &Arc<State>,
    auth: &ConnectionAuth,
    request: Request,
    reader: &mut Reader,
    writer: &mut Writer,
    cancel: &CancellationToken,
) -> Result<Flow> {
    match request {
        // Aşama 5a: hafıza istekleri. Masaüstü işlemleri onaylayıcı ister; motor araçları canlı
        // tur belirteciyle requester rolünde çalışır. Sınırlar her istekte `validate_memory` ile.
        request @ (Request::MemoryList { .. }
        | Request::MemoryGet { .. }
        | Request::MemorySearch { .. }
        | Request::MemoryCapture(_)
        | Request::MemoryUpdate(_)
        | Request::MemoryDelete { .. }
        | Request::MemorySuggestions { .. }
        | Request::MemoryResolveSuggestion { .. }
        | Request::MemoryRefresh { .. }
        | Request::MemoryProblems
        | Request::MemoryChangesSince { .. }
        | Request::ApprovalsShadowReport { .. }
        | Request::MemoryToolSearch { .. }
        | Request::MemoryToolGet { .. }) => {
            if !matches!(request, Request::MemoryToolSearch { .. } | Request::MemoryToolGet { .. }) {
                require_approver(auth)?;
            }
            request.validate_memory().map_err(|e| anyhow!(e.to_string()))?;
            let data = memory_dispatch(st, request).await.map_err(|e| anyhow!(e.to_string()))?;
            ok(writer, data).await?;
            Ok(Flow::Continue)
        }
        Request::TelegramStatus => {
            ok(writer, serde_json::to_value(st.telegram.status().map_err(gateway_error)?)?).await?;
            Ok(Flow::Continue)
        }
        Request::GetTelegramSettings => {
            ok(writer, serde_json::to_value(st.telegram.settings().map_err(gateway_error)?)?).await?;
            Ok(Flow::Continue)
        }
        Request::TelegramSetToken { token } => {
            require_approver(auth)?;
            st.telegram.set_token(ControlRole::Approver, token).await.map_err(telegram_error)?;
            ok(writer, json!({"saved": true})).await?;
            Ok(Flow::Continue)
        }
        Request::TelegramTest => {
            require_approver(auth)?;
            ok(writer, serde_json::to_value(st.telegram.test(ControlRole::Approver).await.map_err(telegram_error)?)?).await?;
            Ok(Flow::Continue)
        }
        Request::SetTelegramSettings { notify, auto_continue_enabled, auto_continue_wait_minutes, fallback_order } => {
            require_approver(auth)?;
            st.telegram.set_settings(ControlRole::Approver, ipc::TelegramSettings { notify, auto_continue_enabled, auto_continue_wait_minutes, fallback_order })
                .await.map_err(gateway_error)?;
            ok(writer, serde_json::to_value(st.telegram.settings().map_err(gateway_error)?)?).await?;
            Ok(Flow::Continue)
        }
        Request::DesktopHeartbeat { instance_id } => {
            require_approver(auth)?;
            st.presence.heartbeat(ControlRole::Approver, &instance_id).map_err(gateway_error)?;
            ok(writer, json!({"away": st.presence.is_away()})).await?;
            Ok(Flow::Continue)
        }
        Request::TrashList => {
            require_approver(auth)?;
            let entries = {
                let _guard = TRASH_LOCK.lock().map_err(|_| anyhow!("çöp kilidi zehirlendi"))?;
                ultron_core::trash::Trash::new(&st.paths).list()?
            };
            ok(writer, json!({"entries": entries})).await?;
            Ok(Flow::Continue)
        }
        Request::TrashPut { paths, token } => {
            // Sohbet ve oturum dizini istemciden değil, tur belirtecinden çözülür.
            let grant = ultron_core::turn_grant::resolve(&token)
                .ok_or_else(|| anyhow!("geçersiz veya süresi dolmuş tur yetkisi"))?;
            let targets: Vec<std::path::PathBuf> = paths.iter().map(std::path::PathBuf::from).collect();
            let entries =
                crate::trash_ops::put_inside(&st.paths, &grant.chat_id, &grant.cwd, &targets)?;
            ok(writer, json!({"entries": entries})).await?;
            Ok(Flow::Continue)
        }
        Request::TrashRestore { id } => {
            require_approver(auth)?;
            let path = {
                let _guard = TRASH_LOCK.lock().map_err(|_| anyhow!("çöp kilidi zehirlendi"))?;
                ultron_core::trash::Trash::new(&st.paths).restore(&id, None)?
            };
            ok(writer, json!({"path": path})).await?;
            Ok(Flow::Continue)
        }
        Request::TrashPurge { id } => {
            require_approver(auth)?;
            {
                let _guard = TRASH_LOCK.lock().map_err(|_| anyhow!("çöp kilidi zehirlendi"))?;
                purge_trash_entry(&st.paths, &id)?;
            }
            ok(writer, json!({"id": id})).await?;
            Ok(Flow::Continue)
        }
        Request::GetPolicyConfig => {
            require_approver(auth)?;
            ok(writer, serde_json::to_value(get_policy_settings(&st.paths)?)?).await?;
            Ok(Flow::Continue)
        }
        Request::SetPolicyConfig { settings } => {
            require_approver(auth)?;
            ok(writer, serde_json::to_value(set_policy_settings(&st.paths, settings)?)?).await?;
            Ok(Flow::Continue)
        }
        Request::PolicyCheck {
            action,
            chat_id,
            engine,
            wait_secs,
        } => {
            let decision = st
                .approvals
                .check_owned(action, chat_id, engine, wait_secs, Some(&auth.requester_id))
                .await?;
            ok(writer, json!({"decision": decision})).await?;
            Ok(Flow::Continue)
        }
        Request::ListApprovals {
            status,
            limit,
            cursor,
        } => {
            let owner =
                (auth.role == ConnectionRole::Requester).then_some(auth.requester_id.as_str());
            ok(
                writer,
                serde_json::to_value(st.db.list_approvals_page(
                    status,
                    owner,
                    limit,
                    cursor.as_deref(),
                )?)?,
            )
            .await?;
            Ok(Flow::Continue)
        }
        Request::ResolveApproval { id, approve, by } => {
            require_approver(auth)?;
            if !matches!(by.as_str(), "desktop" | "telegram") {
                return Err(anyhow!("geçersiz onay etiketi (desktop|telegram)"));
            }
            // Eski `by` yalnız uyumlu bir etikettir; kalıcı kimlik onaylayıcı bağlantısıdır.
            if let Err(error) = st.app.service.resolve_local_approval(ControlRole::Approver, &id, approve).await {
                // Ortak resolver güvenli hata sınıfı döndürür; eski IPC'nin tekrar
                // karar hata sözleşmesi kalıcı durumdan korunur (yarış dahil).
                if st.approvals.get(&id)?.is_some_and(|a| a.status != ultron_core::db::approvals::ApprovalStatus::Pending)
                    && st.db.approval_outbox()?.is_empty() {
                    return Err(anyhow!("onay zaten çözüldü"));
                }
                return Err(gateway_error(error));
            }
            let approval = st.approvals.get(&id)?.context("onay bulunamadı")?;
            ok(writer, json!({"approval": approval})).await?;
            Ok(Flow::Continue)
        }
        Request::Hello { .. } => {
            send_error(writer, "Hello yalnız bağlantının ilk mesajı olabilir").await;
            Ok(Flow::Close)
        }
        Request::Status => {
            ok(
                writer,
                json!({
                    "version": ultron_core::VERSION,
                    "pid": std::process::id(),
                    "running_turns": st.keep.holders_for(KeepAwakeReason::Turn),
                    "quota_wait_tasks": st.app.auto.timer_count(),
                    "away": st.presence.is_away(),
                    "default_engine": st.default_engine,
                }),
            )
            .await?;
            Ok(Flow::Continue)
        }
        Request::ListProjects => {
            ok(writer, json!({"projects": st.db.list_projects()?})).await?;
            Ok(Flow::Continue)
        }
        Request::ListChats {
            project_id,
            include_archived,
        } => {
            let chats = st.db.list_chats(project_id.as_deref(), include_archived)?;
            ok(writer, json!({"chats": chats})).await?;
            Ok(Flow::Continue)
        }
        Request::GetChat { chat_id } => {
            let chat = st
                .db
                .get_chat(&chat_id)?
                .ok_or_else(|| anyhow!("sohbet bulunamadı: {chat_id}"))?;
            let detail = ChatDetail {
                work_state: st.db.get_work_state(&chat_id)?,
                last_engine: st.db.latest_session(&chat_id)?.map(|s| s.engine),
                chat,
            };
            ok(writer, json!({"chat": detail})).await?;
            Ok(Flow::Continue)
        }
        Request::UpdateChat {
            chat_id,
            title,
            pinned,
            archived,
            project_id,
        } => {
            // Proje bağı değişimi hafıza kapsamını belirler: onaylayıcı ister ve çalışan tur varken reddedilir.
            if project_id.is_some() {
                require_approver(auth)?;
                if st.app.manager.turn_active(&chat_id) {
                    return Err(anyhow!("bu sohbette çalışan bir tur var; proje değiştirilemez"));
                }
            }
            let title = match title.as_deref().map(str::trim) {
                Some("") => return Err(anyhow!("başlık boş olamaz")),
                Some(t) => Some(t),
                None => None,
            };
            if let Some(Some(pid)) = &project_id
                && st.db.get_project(pid)?.is_none()
            {
                return Err(anyhow!("proje bulunamadı: {pid}"));
            }
            let project_arg = project_id.as_ref().map(Option::as_deref);
            if !st
                .db
                .update_chat(&chat_id, title, pinned, archived, project_arg)?
            {
                return Err(anyhow!("sohbet bulunamadı: {chat_id}"));
            }
            let chat = st.db.get_chat(&chat_id)?;
            ok(writer, json!({"chat": chat})).await?;
            Ok(Flow::Continue)
        }
        Request::GetQuota => {
            // Her istekte taze okunur: [reset_rights] ve claude_live_quota elle/arayüzden değişebilir.
            let cfg = ultron_core::Config::load(&st.paths)?;
            let report = st.quota.report(&cfg, chrono::Utc::now()).await;
            ok(writer, json!({"quota": report})).await?;
            Ok(Flow::Continue)
        }
        Request::SetResetRights { pool, count } => {
            set_reset_rights(&st.paths, &pool, count)?;
            ok(writer, json!({"pool": pool, "count": count})).await?;
            Ok(Flow::Continue)
        }
        Request::ImportCatalog { path } => {
            // Katalog proje adlarını değiştirebilir; ad hafıza kapsamını belirler: requester yapamaz.
            require_approver(auth)?;
            reject_remote_path(&path)?;
            reject_vault_file(Path::new(&path))?;
            let md = read_catalog_file(Path::new(&path)).await?;
            let report = ultron_core::projects::import_catalog(&st.db, &md)?;
            ok(writer, serde_json::to_value(report)?).await?;
            Ok(Flow::Continue)
        }
        Request::ImportClaudeHistory { root } => {
            require_approver(auth)?;
            let _guard = st
                .import_lock
                .try_lock()
                .map_err(|_| anyhow!("başka bir içe aktarma/silme işlemi çalışıyor"))?;
            let root = match root {
                Some(r) => {
                    reject_remote_path(&r)?;
                    std::path::PathBuf::from(r)
                }
                None => std::env::var_os("USERPROFILE")
                    .map(|h| std::path::PathBuf::from(h).join(".claude").join("projects"))
                    .ok_or_else(|| anyhow!("USERPROFILE tanımlı değil"))?,
            };
            let db = st.db.clone();
            let report = tokio::task::spawn_blocking(move || {
                let mut state = ultron_core::import::ImportState::load(&db)?;
                ultron_core::import::import_claude_history(&db, &root, &mut state)
            })
            .await??;
            ok(writer, json!({"report": report})).await?;
            Ok(Flow::Continue)
        }
        Request::ImportProjects { dry_run, home } => {
            require_approver(auth)?;
            let _guard = st
                .import_lock
                .try_lock()
                .map_err(|_| anyhow!("başka bir içe aktarma/silme işlemi çalışıyor"))?;
            // `home` yalnız test ortamında dikkate alınır; üretimde daima USERPROFILE.
            let override_ok = std::env::var_os(HOME_OVERRIDE_ENV).is_some_and(|v| v == "1");
            let home = match home.filter(|_| override_ok) {
                Some(h) => {
                    reject_remote_path(&h)?;
                    std::path::PathBuf::from(h)
                }
                None => std::env::var_os("USERPROFILE")
                    .map(std::path::PathBuf::from)
                    .ok_or_else(|| anyhow!("USERPROFILE tanımlı değil"))?,
            };
            reject_remote_path(&home.to_string_lossy())?;
            let cfg = ultron_core::Config::load(&st.paths)?;
            let filters = ultron_core::import::discovery::Filters::system(&home);
            // Dry-run motor çağırmaz ve dizin oluşturmaz.
            let summarizer: Box<dyn Summarizer> = if dry_run {
                Box::new(NullSummarizer)
            } else {
                select_summarizer(&st.paths, &cfg)?
            };
            let mut report = ultron_core::import::import_projects(
                &st.db,
                summarizer.as_ref(),
                &home,
                &filters,
                dry_run,
            )
            .await?;
            // Gerçek çalıştırmada tür, yedek geçiş olduysa içe aktarma sonundaki özetleyiciden gelir.
            report.summarizer = if dry_run {
                summarizer_kind(&cfg).to_string()
            } else {
                report.summarizer.clone()
            };
            ok(writer, json!({"report": report})).await?;
            Ok(Flow::Continue)
        }
        Request::RemoveImportedChats { dry_run } => {
            require_approver(auth)?;
            let _guard = st
                .import_lock
                .try_lock()
                .map_err(|_| anyhow!("başka bir içe aktarma/silme işlemi çalışıyor"))?;
            let db = st.db.clone();
            let db_path = st.paths.db.clone();
            let report = tokio::task::spawn_blocking(move || {
                ultron_core::import::remove_imported_chats(&db, &db_path, dry_run)
            })
            .await??;
            ok(writer, json!({"report": report})).await?;
            Ok(Flow::Continue)
        }
        Request::Route { text } => {
            let active = st.db.last_active_project()?;
            let result = ultron_core::routing::route(&st.db, &text, active.as_deref())?;
            ok(writer, serde_json::to_value(result)?).await?;
            Ok(Flow::Continue)
        }
        Request::Switch { chat_id, to } => {
            st.app.switch_chat(&chat_id, to).await?;
            ok(writer, json!({"chat_id": chat_id})).await?;
            Ok(Flow::Continue)
        }
        Request::Cancel { chat_id } => {
            st.app.cancel_chat(&chat_id).await?;
            ok(writer, json!({"chat_id": chat_id})).await?;
            Ok(Flow::Continue)
        }
        Request::HistorySearch {
            chat_id,
            query,
            limit,
        } => {
            let hits = st.db.search_messages(
                chat_id.as_deref(),
                &query,
                limit.clamp(1, MAX_SEARCH_LIMIT),
            )?;
            ok(writer, json!({"hits": hits})).await?;
            Ok(Flow::Continue)
        }
        Request::Send { chat_id, cwd, engine, text, policy, elevated, project_id } => {
            // Proje bağı hafıza kapsamını belirler: requester bağlayamaz (UpdateChat ile aynı kural).
            if project_id.is_some() {
                require_approver(auth)?;
            }
            if let Some(id) = &project_id {
                anyhow::ensure!(st.db.get_project(id)?.is_some(), "proje bulunamadı: {id}");
            }
            // Projeye bağlı mevcut sohbete örtük proje mirası da kapsamı belirler: onaylayıcı gerekir.
            if project_id.is_none()
                && let Some(existing) = chat_id.as_deref()
                && st.db.get_chat(existing)?.is_some_and(|chat| chat.project_id.is_some())
            {
                anyhow::ensure!(
                    auth.role == ConnectionRole::Approver,
                    "bu sohbet bir projeye bağlı: mesajı yalnız masaüstü uygulaması (onaylayıcı) gönderebilir"
                );
            }
            // Biçim denetimi dosya sistemi çağrısından ÖNCE (UNC/aygıt yolu ağ erişimi tetiklemesin).
            if !cwd.is_empty() && !ultron_core::policy::is_plain_local_path(Path::new(&cwd)) {
                return Err(anyhow!("çalışma dizini geçersiz: düz yerel sürücü yolu olmalı (UNC ve aygıt yolları kabul edilmez)"));
            }
            let home_like = !cwd.is_empty()
                && std::fs::canonicalize(&cwd).ok().zip(std::fs::canonicalize(&st.user_home).ok()).is_some_and(|(a, b)| a == b);
            if !cwd.is_empty() && !home_like {
                reject_vault_cwd(Path::new(&cwd))?;
            }
            let bound = match (&project_id, chat_id.as_deref()) {
                (Some(id), _) => Some(id.clone()),
                (None, Some(existing)) => st.db.get_chat(existing)?.and_then(|chat| chat.project_id),
                _ => None,
            };
            if let Some(id) = bound
                && let Some(project) = st.db.get_project(&id)?
            {
                reject_vault_cwd(Path::new(&project.path))?;
            }
            let mut wake = st.log.subscribe();
            let mut approval_wake = st.approvals.subscribe_global();
            let (accepted, mut last_seq) = st.app.submit_local(SubmitUserMessage {
                chat_id, cwd: cwd.into(), engine, text, policy, elevated, project_id, origin: TurnOrigin::Local,
            }, auth.role == ConnectionRole::Approver).await.map_err(gateway_error)?;
            let chat_id = accepted.chat_id;
            let mut done_rx = accepted.completion;
            ok(writer, json!({"chat_id": chat_id})).await?;
            loop {
                flush_events(st, &chat_id, &mut last_seq, writer).await?;
                tokio::select! {
                    () = cancel.cancelled() => return Ok(Flow::Close),
                    result = &mut done_rx => {
                        flush_events(st, &chat_id, &mut last_seq, writer).await?;
                        match result {
                            Ok(Ok(outcome)) => {
                                let application_failure = outcome.outcome == CompletionOutcome::Failed
                                    && st.db.events_for_chat_page(&chat_id, Some(outcome.end_seq - 1), 1)?
                                        .first().is_some_and(|event| event.seq == outcome.end_seq && event.session_id.is_none() && event.kind == "error");
                                if application_failure {
                                    // Full reddi/uygulama hatası eski Send sözleşmesinde Error'dır.
                                    send_error(writer, "Tur uygulama katmanında tamamlanamadı").await;
                                } else {
                                    ok(writer, json!({"done": true, "outcome": completion_outcome_name(outcome.outcome)})).await?;
                                }
                            }
                            Ok(Err(e)) => {
                                send_error(writer, gateway_error(e).to_string()).await;
                            }
                            Err(_) => {
                                send_error(writer, "tur sonlandırıldı").await;
                            }
                        }
                        return Ok(Flow::Continue);
                    }
                    _ = approval_wake.recv() => {}
                    woke = wake.recv() => {
                        if matches!(woke, Err(broadcast::error::RecvError::Closed)) {
                            return Ok(Flow::Close);
                        }
                    }
                    extra = reader.fill_buf() => {
                        // İstemci gitti ya da akış sırasında istek gönderdi: bağlantı kapanır,
                        // tur arka planda sürer.
                        if extra.is_ok_and(|b| !b.is_empty()) {
                            send_error(writer, "akış sırasında yeni istek beklenmiyor").await;
                        }
                        return Ok(Flow::Close);
                    }
                }
            }
        }
        Request::Events {
            chat_id,
            follow,
            after_seq,
            limit,
        } => match chat_id {
            Some(chat) => {
                let mut approval_wake = st.approvals.subscribe_global();
                let mut last_seq = after_seq.unwrap_or(0);
                if let (false, Some(limit)) = (follow, limit) {
                    let page = st
                        .db
                        .events_for_chat_page(&chat, Some(last_seq), limit as usize)?;
                    for ev in page {
                        write_msg(writer, &Response::Event(ev)).await?;
                    }
                    ok(writer, json!({"done": true})).await?;
                    return Ok(Flow::Continue);
                }
                let mut wake = if follow {
                    subscribe_and_ack(st, writer, Some(&chat)).await?.0
                } else {
                    st.log.subscribe()
                };
                loop {
                    flush_events(st, &chat, &mut last_seq, writer).await?;
                    if !follow {
                        ok(writer, json!({"done": true})).await?;
                        return Ok(Flow::Continue);
                    }
                    tokio::select! {
                        () = cancel.cancelled() => return Ok(Flow::Close),
                        _ = approval_wake.recv() => {}
                        woke = wake.recv() => {
                            if matches!(woke, Err(broadcast::error::RecvError::Closed)) {
                                return Ok(Flow::Close);
                            }
                        }
                        extra = reader.fill_buf() => {
                            if extra.is_ok_and(|b| !b.is_empty()) {
                                send_error(writer, "akış sırasında yeni istek beklenmiyor").await;
                            }
                            return Ok(Flow::Close);
                        }
                    }
                }
            }
            None if follow => {
                let mut approval_wake = st.approvals.subscribe_global();
                let (mut wake, heads) = subscribe_and_ack(st, writer, None).await?;
                // Sohbet başına son iletilen sıra. Yayın kanalı taşarsa (Lagged) kaçan olaylar
                // bu imleçlerden itibaren veritabanından tamamlanır.
                let mut cursors: HashMap<String, i64> = serde_json::from_value(heads)?;
                let mut reconcile = tokio::time::interval(Duration::from_millis(100));
                loop {
                    tokio::select! {
                        () = cancel.cancelled() => return Ok(Flow::Close),
                        event = approval_wake.recv() => match event {
                            Ok(ev) if ev.chat_id.is_empty() => write_msg(writer, &Response::Event(ev)).await?,
                            Ok(ev) => flush_events(st, &ev.chat_id, cursors.entry(ev.chat_id.clone()).or_insert(0), writer).await?,
                            Err(broadcast::error::RecvError::Lagged(_)) => {
                                // İstemci ListApprovals ile kalıcı durumdan yeniden eşitlenir.
                                return Err(anyhow!("onay akışı geride kaldı; onay listesini yeniden okuyun"));
                            }
                            Err(broadcast::error::RecvError::Closed) => return Ok(Flow::Close),
                        },
                        woke = wake.recv() => match woke {
                            Ok(ev) => {
                                // Kabul edilmiş UserText yalnız DB'de olabilir: aradaki seq'leri de ilet.
                                flush_events(st, &ev.chat_id, cursors.entry(ev.chat_id.clone()).or_insert(0), writer).await?;
                            }
                            Err(broadcast::error::RecvError::Lagged(_)) => {
                                for (chat, cursor) in cursors.iter_mut() {
                                    flush_events(st, chat, cursor, writer).await?;
                                }
                            }
                            Err(broadcast::error::RecvError::Closed) => return Ok(Flow::Close),
                        },
                        _ = reconcile.tick() => {
                            for chat in st.db.list_chats(None, true)? {
                                flush_events(st, &chat.id, cursors.entry(chat.id.clone()).or_insert(0), writer).await?;
                            }
                        },
                        extra = reader.fill_buf() => {
                            if extra.is_ok_and(|b| !b.is_empty()) {
                                send_error(writer, "akış sırasında yeni istek beklenmiyor").await;
                            }
                            return Ok(Flow::Close);
                        }
                    }
                }
            }
            None => Err(anyhow!("follow olmadan chat_id gerekli")),
        },
    }
}

/// Entegrasyon testlerinde aboneliği ve onayı ayrı ayrı bekleten bariyer.
#[cfg(feature = "test-hooks")]
#[doc(hidden)]
pub struct SubscribeGate {
    pub root: std::path::PathBuf,
    /// Sunucu kapıya ulaşınca bildirilir.
    pub reached: tokio::sync::Notify,
    /// Abonelik, bir izin verilene dek başlamaz.
    pub release: tokio::sync::Semaphore,
    pub subscribed: tokio::sync::Notify,
    /// Abonelik kurulduktan sonra onayı ayrıca bekletir.
    pub acknowledge: tokio::sync::Semaphore,
}

#[cfg(feature = "test-hooks")]
#[doc(hidden)]
pub static SUBSCRIBE_GATE: Mutex<Option<Arc<SubscribeGate>>> = Mutex::new(None);

/// `follow` akışları için tek abonelik noktası: (varsa test kapısını bekler,) abone olur ve
/// aboneliğin kurulduğunu bildiren ilk kareyi (`{"subscribed":true,...}`) yazar.
async fn subscribe_and_ack(
    st: &State,
    writer: &mut Writer,
    chat_id: Option<&str>,
) -> Result<(broadcast::Receiver<ultron_core::db::StoredEvent>, Value)> {
    #[cfg(feature = "test-hooks")]
    let gate = SUBSCRIBE_GATE
        .lock()
        .ok()
        .and_then(|g| g.clone())
        .filter(|g| g.root == st.paths.root);
    #[cfg(feature = "test-hooks")]
    if let Some(gate) = &gate {
        gate.reached.notify_one();
        gate.release.acquire().await?.forget();
    }
    // Günlük yalnız eklenir: aboneliğin iki yanında aynı başlar okunursa bu başlar
    // subscribe() anında da geçerlidir. Ayrı Db sorgularının arasına yazım girebilir;
    // bu durumda alıcıyı bırakıp yeniden dene. Sürekli yazımda yanlış bir onay verme.
    let mut snapshot = None;
    for _ in 0..8 {
        let before = subscription_heads(st, chat_id)?;
        let wake = st.log.subscribe();
        let after = subscription_heads(st, chat_id)?;
        if before == after {
            snapshot = Some((wake, after));
            break;
        }
        drop(wake);
        tokio::task::yield_now().await;
    }
    let (wake, head_seq) = snapshot.context("abonelik başları sabitlenemedi; yeniden bağlanın")?;
    #[cfg(feature = "test-hooks")]
    if let Some(gate) = &gate {
        gate.subscribed.notify_one();
        gate.acknowledge.acquire().await?.forget();
    }
    ok(writer, json!({"subscribed": true, "head_seq": head_seq})).await?;
    Ok((wake, head_seq))
}

/// Kalıcı max(seq); genel akışta {chat_id: seq}, tek sohbette sayı. Onay beklenirken
/// yazılan olaylar bu görüntüyü değiştirmez, yalnız canlı kuyruğa girer.
fn subscription_heads(st: &State, chat_id: Option<&str>) -> Result<Value> {
    if let Some(chat) = chat_id {
        Ok(json!(st.db.last_event(chat)?.map_or(0, |ev| ev.seq)))
    } else {
        let mut heads = serde_json::Map::new();
        for chat in st.db.list_chats(None, true)? {
            let seq = st.db.last_event(&chat.id)?.map_or(0, |ev| ev.seq);
            heads.insert(chat.id, json!(seq));
        }
        Ok(Value::Object(heads))
    }
}

/// `last_seq`'ten sonraki olayları veritabanından okuyup yazar (kaçırma yok, tekrar yok).
async fn flush_events(
    st: &State,
    chat_id: &str,
    last_seq: &mut i64,
    writer: &mut Writer,
) -> Result<()> {
    loop {
        let page = st
            .db
            .events_for_chat_page(chat_id, Some(*last_seq), REPLAY_PAGE)?;
        let full = page.len() == REPLAY_PAGE;
        for ev in page {
            *last_seq = ev.seq;
            write_msg(writer, &Response::Event(ev)).await?;
        }
        if !full {
            return Ok(());
        }
    }
}

fn completion_outcome_name(outcome: CompletionOutcome) -> &'static str {
    match outcome {
        CompletionOutcome::Completed => "completed",
        CompletionOutcome::Cancelled => "cancelled",
        CompletionOutcome::QuotaExhausted => "quota_exhausted",
        CompletionOutcome::Failed => "failed",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ultron_core::engine::FakeEngine;
    use ultron_core::ipc::{PolicyArg, ProjectInfo, RouteResult};

    const STARTED: &str = r#"{"type":"session_started","native_session_id":"nat-1"}"#;
    const REPLY: &str = r#"{"type":"assistant_text","text":"sentetik yanıt"}"#;
    const DONE: &str = r#"{"type":"turn_completed"}"#;

    #[tokio::test]
    async fn elevation_wait_accepts_only_delivered_approver_decisions() {
        use ultron_core::db::approvals::ResolvedBy;
        use ultron_core::policy::{Action, RiskCategory};
        let tmp = tempfile::tempdir().unwrap();
        let paths = paths_in(tmp.path());
        let db = Arc::new(Db::open(&paths.db).unwrap());
        let log = Arc::new(EventLog::new(db.clone(), paths.clone()));
        db.insert_chat("elevation", None, "sentetik", chrono::Utc::now()).unwrap();
        let approvals = approvals::Approvals::new(db.clone(), log, paths.clone());
        let create = || db.create_approval(Some("elevation"), EngineId::Codex,
            RiskCategory::SystemConfig, "sentetik", &Action::ToolCall {
                tool: "ultron.turn.elevate".into(), input: json!({"policy": "full"}),
            }).unwrap();
        let row = create();
        approvals.resolve(&row.id, true, ResolvedBy::Desktop).unwrap();
        assert!(wait_elevation(&db, &approvals, &row.id, &CancellationToken::new()).await.is_err());
        let row = create();
        approvals.resolve(&row.id, true, ResolvedBy::Approver).unwrap();
        wait_elevation(&db, &approvals, &row.id, &CancellationToken::new()).await.unwrap();
        let row = create();
        let cancel = CancellationToken::new();
        cancel.cancel();
        assert!(wait_elevation(&db, &approvals, &row.id, &cancel).await.is_err());
        assert_eq!(db.get_approval(&row.id).unwrap().unwrap().status,
            ultron_core::db::approvals::ApprovalStatus::Denied);
        let row = create();
        let transcript = paths.transcripts.join("elevation.jsonl");
        std::fs::remove_file(&transcript).unwrap();
        std::fs::create_dir(&transcript).unwrap();
        assert!(approvals.resolve(&row.id, true, ResolvedBy::Approver).is_err());
        // DB'de approved olsa da teslim hatası Full çalıştırma iznine dönüşmez.
        assert!(tokio::time::timeout(Duration::from_millis(80),
            wait_elevation(&db, &approvals, &row.id, &CancellationToken::new())).await.is_err());
    }

    #[tokio::test]
    async fn policy_violation_is_persisted_and_broadcast() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = paths_in(tmp.path());
        let db = Arc::new(Db::open(&paths.db).unwrap());
        db.insert_chat("audit", None, "sentetik", chrono::Utc::now()).unwrap();
        db.upsert_session(&ultron_core::db::SessionRow {
            id: "s1".into(), chat_id: "audit".into(), engine: EngineId::Codex,
            native_session_id: None, status: SessionStatus::Closed,
            started_at: chrono::Utc::now(), ended_at: None,
        }).unwrap();
        let log = EventLog::new(db.clone(), paths.clone());
        let mut live = log.subscribe();
        let secret = ["sentetik", "sifre"].join("_");
        persist_audit(&log, ultron_core::session::audit::AuditReport {
            chat_id: "audit".into(), session_id: "s1".into(),
            violations: vec![ultron_core::session::audit::PolicyViolation {
                command: format!("rm x; example --password {secret}; {}", "ğ".repeat(5000)),
                category: ultron_core::policy::RiskCategory::Delete,
            }], changes: Vec::new(), errors: Vec::new(),
        }).unwrap();
        let stored = db.events_for_chat("audit", None).unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].kind, "policy_violation");
        assert_eq!(stored[0].session_id.as_deref(), Some("s1"));
        assert_eq!(live.try_recv().unwrap(), stored[0]);
        assert!(!serde_json::to_string(&stored).unwrap().contains(&secret));
        assert!(stored[0].payload["command"].as_str().unwrap().chars().count() <= 4000);
        let transcript = std::fs::read_to_string(paths.transcripts.join("audit.jsonl")).unwrap();
        assert!(transcript.contains("policy_violation"));
        assert!(!transcript.contains(&secret));
        assert!(matches!(live.try_recv(), Err(broadcast::error::TryRecvError::Empty)));
    }

    fn paths_in(dir: &Path) -> Paths {
        let paths = Paths::from_root(dir.join("ultron"));
        paths.ensure().unwrap();
        paths
    }

    fn abs_dir(dir: &Path) -> std::path::PathBuf {
        let path = dir.join("proje");
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    fn unique_pipe() -> String {
        format!(r"\\.\pipe\ultron-test-{}", uuid::Uuid::new_v4())
    }

    async fn start_with(paths: &Paths, pipe: &str, lines: &[&str]) -> ServerHandle {
        start_with_cfg(paths, pipe, lines, config_with_agy(false)).await
    }

    async fn start_with_cfg(paths: &Paths, pipe: &str, lines: &[&str], cfg: Config) -> ServerHandle {
        isolate_test_runtime();
        // Birim testlerinde yalnız sahte CLI çalıştırılır.
        static FAKE: std::sync::Once = std::sync::Once::new();
        FAKE.call_once(|| {
            let name = format!("ultron-fake-cli{}", std::env::consts::EXE_SUFFIX);
            let exe = std::env::current_exe().unwrap();
            let fake = exe
                .ancestors()
                .skip(1)
                .take(6)
                .map(|dir| dir.join(&name))
                .find(|path| path.is_file())
                .expect("önce ultron-fake-cli derlenmeli");
            // SAFETY: tüm testler yalnız aynı sahte CLI yolunu bir kez yazar.
            unsafe { std::env::set_var("ULTRON_FAKE_CLI", fake) };
        });
        let fixture = paths.root.join("routing-fixture.jsonl");
        std::fs::write(&fixture, lines.join("\n") + "\n").unwrap();
        let mut engines: HashMap<EngineId, Arc<dyn Engine>> = HashMap::new();
        engines.insert(
            EngineId::Claude,
            Arc::new(FakeEngine::from_fixture(&fixture)),
        );
        start(ServerConfig {
            paths: paths.clone(),
            pipe_name: pipe.into(),
            // Gerçek agy özetleyicisi testlere sızmasın (ağ çağrısı, 2-10 sn dalgalanma).
            cfg,
            engines,
        })
        .await
        .unwrap()
    }

    async fn connect(h: &ServerHandle) -> ipc::Client {
        ipc::Client::connect(h.pipe_name(), h.token())
            .await
            .unwrap()
    }

    async fn next(client: &mut ipc::Client) -> Option<Response> {
        tokio::time::timeout(Duration::from_secs(20), client.next())
            .await
            .unwrap()
            .unwrap()
    }

    async fn response(h: &ServerHandle, request: Request) -> Response {
        let mut client = connect(h).await;
        client.send(&request).await.unwrap();
        next(&mut client).await.unwrap()
    }

    async fn approver_response(h: &ServerHandle, request: Request) -> Response {
        let mut client = ipc::Client::connect(h.pipe_name(), h.approver_token()).await.unwrap();
        client.send(&request).await.unwrap();
        next(&mut client).await.unwrap()
    }

    async fn approver_data(h: &ServerHandle, request: Request) -> Value {
        match approver_response(h, request).await {
            Response::Ok { data } => data,
            other => panic!("başarı yanıtı bekleniyordu: {other:?}"),
        }
    }

    async fn data(h: &ServerHandle, request: Request) -> Value {
        match response(h, request).await {
            Response::Ok { data } => data,
            other => panic!("başarı yanıtı bekleniyordu: {other:?}"),
        }
    }

    fn seed(db: &Db, id: &str, name: &str, path: &Path, active: Option<&str>) {
        db.upsert_project(&ProjectInfo {
            id: id.into(),
            name: name.into(),
            path: path.to_string_lossy().into_owned(),
            aliases: Vec::new(),
            description: None,
            last_active_at: active.map(str::to_string),
        })
        .unwrap();
    }

    #[tokio::test]
    async fn route_uses_projects_activity_without_any_chats() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = paths_in(tmp.path());
        let db = Db::open(&paths.db).unwrap();
        let h = start_with(&paths, &unique_pipe(), &[STARTED, REPLY, DONE]).await;
        let empty: RouteResult = serde_json::from_value(
            data(
                &h,
                Request::Route {
                    text: "devam".into(),
                },
            )
            .await,
        )
        .unwrap();
        assert_eq!(empty.project_id, None);
        seed(
            &db,
            "eski",
            "Ödeme",
            &tmp.path().join("eski"),
            Some("2026-11-16T10:00:00+03:00"),
        );
        seed(
            &db,
            "yeni",
            "Atölye",
            &tmp.path().join("yeni"),
            Some("2026-11-16T08:00:00Z"),
        );
        seed(
            &db,
            "etkin-degil",
            "İletişim",
            &tmp.path().join("diger"),
            None,
        );
        assert!(db.list_chats(None, true).unwrap().is_empty());
        let fallback: RouteResult = serde_json::from_value(
            data(
                &h,
                Request::Route {
                    text: "devam".into(),
                },
            )
            .await,
        )
        .unwrap();
        assert_eq!(fallback.project_id.as_deref(), Some("yeni"));
        assert_eq!(fallback.confidence, 0.5);
        let explicit: RouteResult = serde_json::from_value(
            data(
                &h,
                Request::Route {
                    text: "ÖDEME".into(),
                },
            )
            .await,
        )
        .unwrap();
        assert_eq!(explicit.project_id.as_deref(), Some("eski"));
        assert_eq!(explicit.confidence, 0.9);
        h.shutdown().await;
    }

    #[tokio::test]
    async fn import_catalog_reads_file_upserts_and_reports_errors() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = paths_in(tmp.path());
        let h = start_with(&paths, &unique_pipe(), &[STARTED, REPLY, DONE]).await;
        let file = tmp.path().join("catalog.md");
        std::fs::write(
            &file,
            include_str!("../../ultron-core/tests/fixtures/catalog/projects.md"),
        )
        .unwrap();
        let request = Request::ImportCatalog {
            path: file.to_string_lossy().into_owned(),
        };
        let first = approver_data(&h, request.clone()).await;
        assert_eq!(first, json!({"imported": 3, "updated": 0}));
        let before = data(&h, Request::ListProjects).await;
        let second = approver_data(&h, request).await;
        assert_eq!(second, json!({"imported": 0, "updated": 3}));
        assert_eq!(data(&h, Request::ListProjects).await, before);
        let missing = Request::ImportCatalog {
            path: tmp.path().join("missing.md").to_string_lossy().into_owned(),
        };
        assert!(matches!(
            response(&h, missing).await,
            Response::Error { .. }
        ));
        std::fs::write(&file, [0xff, 0xfe]).unwrap();
        assert!(matches!(
            approver_response(
                &h,
                Request::ImportCatalog {
                    path: file.to_string_lossy().into_owned()
                }
            )
            .await,
            Response::Error { .. }
        ));
        assert_eq!(data(&h, Request::ListProjects).await, before);
        h.shutdown().await;
    }

    #[tokio::test]
    async fn import_catalog_requires_approver_and_rejects_vault_files() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = paths_in(tmp.path());
        let h = start_with(&paths, &unique_pipe(), &[STARTED, REPLY, DONE]).await;
        let file = tmp.path().join("catalog.md");
        std::fs::write(&file, include_str!("../../ultron-core/tests/fixtures/catalog/projects.md")).unwrap();
        let request = Request::ImportCatalog { path: file.to_string_lossy().into_owned() };
        // Requester proje adlarını (hafıza kapsamı) değiştiremez.
        match response(&h, request.clone()).await {
            Response::Error { message } => assert!(message.contains("onaylayıcı"), "{message}"),
            other => panic!("requester reddedilmeliydi: {other:?}"),
        }
        assert_eq!(data(&h, Request::ListProjects).await, json!({"projects": []}));
        // Kasa içindeki dosya katalog olamaz (onaylayıcı bile).
        let note = paths.default_vault.join("katalog.md");
        std::fs::write(&note, "# x\n").unwrap();
        assert!(matches!(
            approver_response(&h, Request::ImportCatalog { path: note.to_string_lossy().into_owned() }).await,
            Response::Error { .. }
        ));
        // NTFS akımı biçimi (kasa:katalog.md) de kasa dosyası sayılır.
        let ads = format!("{}:katalog.md", paths.default_vault.display());
        assert!(matches!(
            approver_response(&h, Request::ImportCatalog { path: ads }).await,
            Response::Error { .. }
        ));
        assert!(matches!(approver_response(&h, request).await, Response::Ok { .. }));
        h.shutdown().await;
    }

    async fn send_error(client: &mut ipc::Client, request: &Request) -> Option<String> {
        client.send(request).await.unwrap();
        loop {
            match next(client).await.unwrap() {
                Response::Error { message } => return Some(message),
                Response::Ok { data } if data.get("done").is_some() => return None,
                _ => {}
            }
        }
    }

    fn send_request(chat: &str, cwd: &Path, project: Option<&str>) -> Request {
        Request::Send {
            chat_id: Some(chat.into()),
            cwd: cwd.to_string_lossy().into_owned(),
            engine: Some(EngineId::Claude),
            text: "merhaba".into(),
            policy: PolicyArg::ReadOnly,
            elevated: false,
            project_id: project.map(str::to_string),
        }
    }

    #[tokio::test]
    async fn send_rejects_cwd_that_is_vault_inside_or_ancestor() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = paths_in(tmp.path());
        let h = start_with(&paths, &unique_pipe(), &[STARTED, REPLY, DONE]).await;
        let inside = paths.default_vault.join("alt");
        std::fs::create_dir_all(&inside).unwrap();
        // Kasa, içi, doğrudan üst dizini (ultron kökü) ve onun da üstü (tmp): hepsi reddedilir.
        for (n, cwd) in [&paths.default_vault, &inside, &paths.root, &tmp.path().to_path_buf()].into_iter().enumerate() {
            let mut client = connect(&h).await;
            let message = send_error(&mut client, &send_request(&format!("vault-cwd-{n}"), cwd, None)).await
                .unwrap_or_else(|| panic!("{} kabul edilmemeliydi", cwd.display()));
            assert!(message.contains("hafıza kasası"), "{message}");
        }
        // Proje yolu kasanın atasıysa (kayıt bu yoldan geçmeden DB'ye yazılmış olsa bile) Send reddedilir.
        rusqlite::Connection::open(&paths.db).unwrap().execute(
            "INSERT INTO projects(id, name, path, path_key) VALUES ('ata', 'Ata', ?1, ?2)",
            rusqlite::params![tmp.path().to_string_lossy(), tmp.path().to_string_lossy().to_lowercase()],
        ).unwrap();
        let mut client = ipc::Client::connect(h.pipe_name(), h.approver_token()).await.unwrap();
        let message = send_error(&mut client, &send_request("vault-proje", Path::new(""), Some("ata"))).await
            .expect("kasa atası proje reddedilmeli");
        assert!(message.contains("hafıza kasası"), "{message}");
        h.shutdown().await;
    }

    #[tokio::test]
    async fn send_rejects_unc_and_device_cwd_with_clear_error() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = paths_in(tmp.path());
        let h = start_with(&paths, &unique_pipe(), &[STARTED, REPLY, DONE]).await;
        for (n, cwd) in [r"\\localhost\C$\x", r"\\127.0.0.1\share", r"\\?\UNC\host\share", r"\\.\pipe\x"].into_iter().enumerate() {
            let mut client = connect(&h).await;
            let message = send_error(&mut client, &send_request(&format!("unc-{n}"), Path::new(cwd), None)).await
                .unwrap_or_else(|| panic!("{cwd} kabul edilmemeliydi"));
            assert!(message.contains("düz yerel sürücü yolu"), "{message}");
        }
        h.shutdown().await;
    }

    #[tokio::test]
    async fn requester_cannot_inherit_project_through_existing_project_chat() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = paths_in(tmp.path());
        let h = start_with(&paths, &unique_pipe(), &[STARTED, REPLY, DONE]).await;
        let project = abs_dir(tmp.path());
        let db = Db::open(&paths.db).unwrap();
        seed(&db, "p1", "Sentetik", &project, None);
        db.insert_chat("bagli", None, "", chrono::Utc::now()).unwrap();
        db.bind_chat_project("bagli", "p1").unwrap();
        // Requester proje bağlı sohbete project_id vermeden yazamaz (örtük miras kapsamı belirler).
        let mut client = connect(&h).await;
        let message = send_error(&mut client, &send_request("bagli", &project, None)).await
            .expect("requester reddedilmeli");
        assert!(message.contains("projeye bağlı"), "{message}");
        // Aynı istek onaylayıcıyla kabul edilir; projesiz sohbet requester için serbest kalır.
        let mut approver = ipc::Client::connect(h.pipe_name(), h.approver_token()).await.unwrap();
        assert_eq!(send_error(&mut approver, &send_request("bagli", &project, None)).await, None);
        let mut client = connect(&h).await;
        assert_eq!(send_error(&mut client, &send_request("serbest", &project, None)).await, None);
        h.shutdown().await;
    }

    #[tokio::test]
    async fn shadow_report_works_without_memory_service_and_bad_vault_is_disabled() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = paths_in(tmp.path());
        let mut cfg = config_with_agy(false);
        // Durum dizini altındaki kasa reddedilir; hafıza servisi kurulmaz.
        cfg.memory.vault_path = Some(paths.root.join("icerideki-kasa").to_string_lossy().into_owned());
        let h = start_with_cfg(&paths, &unique_pipe(), &[STARTED, REPLY, DONE], cfg).await;
        match approver_response(&h, Request::MemoryProblems).await {
            Response::Error { .. } => {}
            other => panic!("hafıza servisi kapalı olmalı: {other:?}"),
        }
        let report = approver_response(&h, Request::ApprovalsShadowReport { since_days: Some(7), from: None, to: None }).await;
        assert!(matches!(report, Response::Ok { .. }), "{report:?}");
        h.shutdown().await;
    }

    #[tokio::test]
    async fn projectless_send_uses_scratch_workspace() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = paths_in(tmp.path());
        let h = start_with(&paths, &unique_pipe(), &[STARTED, REPLY, DONE]).await;
        let home = std::env::var("USERPROFILE").expect("USERPROFILE tanımlı olmalı");
        for (chat, cwd) in [("kapsam-1", home), ("kapsam-2", String::new())] {
            let mut client = connect(&h).await;
            client
                .send(&Request::Send {
                    chat_id: Some(chat.into()),
                    cwd,
                    engine: Some(EngineId::Claude),
                    text: "merhaba".into(),
                    policy: PolicyArg::ReadOnly,
                    elevated: false,
                    project_id: None,
                })
                .await
                .unwrap();
            loop {
                match next(&mut client).await.unwrap() {
                    Response::Ok { data } if data.get("done").is_some() => break,
                    Response::Error { message } => panic!("{message}"),
                    _ => {}
                }
            }
            assert!(
                paths.root.join("workspaces").join(chat).is_dir(),
                "{chat} için çalışma alanı oluşmalı"
            );
        }
        // Ev dizini dışındaki açık bir cwd olduğu gibi kullanılır (çalışma alanı açılmaz).
        let own = abs_dir(tmp.path());
        let mut client = connect(&h).await;
        client
            .send(&Request::Send {
                chat_id: Some("kapsam-3".into()),
                cwd: own.to_string_lossy().into_owned(),
                engine: Some(EngineId::Claude),
                text: "merhaba".into(),
                policy: PolicyArg::ReadOnly,
                elevated: false,
                project_id: None,
            })
            .await
            .unwrap();
        loop {
            match next(&mut client).await.unwrap() {
                Response::Ok { data } if data.get("done").is_some() => break,
                Response::Error { message } => panic!("{message}"),
                _ => {}
            }
        }
        assert!(!paths.root.join("workspaces").join("kapsam-3").exists());
        h.shutdown().await;
    }

    #[tokio::test]
    async fn import_catalog_rejects_large_or_non_regular_file() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = paths_in(tmp.path());
        let h = start_with(&paths, &unique_pipe(), &[STARTED, REPLY, DONE]).await;
        let path_req = |p: &Path| Request::ImportCatalog {
            path: p.to_string_lossy().into_owned(),
        };
        // Çok büyük dosya.
        let big = tmp.path().join("big.md");
        std::fs::write(&big, vec![b'a'; MAX_CATALOG_BYTES as usize + 1]).unwrap();
        let Response::Error { message } = approver_response(&h, path_req(&big)).await else {
            panic!("büyük dosya reddedilmeliydi");
        };
        assert!(message.contains("büyük"), "{message}");
        // Düzenli dosya değil (dizin, .md uzantılı).
        let dir = tmp.path().join("dizin.md");
        std::fs::create_dir_all(&dir).unwrap();
        assert!(matches!(
            approver_response(&h, path_req(&dir)).await,
            Response::Error { .. }
        ));
        // Yanlış uzantı.
        let wrong = tmp.path().join("katalog.json");
        std::fs::write(&wrong, "x").unwrap();
        let Response::Error { message } = approver_response(&h, path_req(&wrong)).await else {
            panic!("uzantı reddedilmeliydi");
        };
        assert!(message.contains(".md"), "{message}");
        h.shutdown().await;
    }

    #[tokio::test]
    async fn send_binding_updates_project_activity_used_by_route() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = paths_in(tmp.path());
        let cwd = abs_dir(tmp.path());
        let db = Db::open(&paths.db).unwrap();
        seed(&db, "p1", "Ödeme", &cwd, None);
        let h = start_with(&paths, &unique_pipe(), &[STARTED, REPLY, DONE]).await;
        // Proje bağlayan Send onaylayıcı rolü ister.
        let mut client = ipc::Client::connect(h.pipe_name(), h.approver_token()).await.unwrap();
        client
            .send(&Request::Send {
                chat_id: Some("bound".into()),
                cwd: cwd.to_string_lossy().into_owned(),
                engine: Some(EngineId::Claude),
                text: "merhaba".into(),
                policy: PolicyArg::ReadOnly,
                elevated: false,
                project_id: Some("p1".into()),
            })
            .await
            .unwrap();
        loop {
            match next(&mut client).await.expect("akış erken kapandı") {
                Response::Ok { data } if data.get("done").is_some() => break,
                Response::Error { message } => panic!("{message}"),
                _ => {}
            }
        }
        assert!(
            db.get_project("p1")
                .unwrap()
                .unwrap()
                .last_active_at
                .is_some()
        );
        let routed: RouteResult = serde_json::from_value(
            data(
                &h,
                Request::Route {
                    text: "devam".into(),
                },
            )
            .await,
        )
        .unwrap();
        assert_eq!(routed.project_id.as_deref(), Some("p1"));
        assert_eq!(routed.confidence, 0.5);
        h.shutdown().await;
    }

    fn config_with_agy(enabled: bool) -> Config {
        let mut cfg = Config::default();
        for engine in cfg.engines.iter_mut().filter(|e| e.id == EngineId::Agy) {
            engine.enabled = enabled;
        }
        cfg
    }

    #[test]
    fn agy_summarizer_is_selected_only_when_agy_is_enabled() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths::from_root(tmp.path().join("ultron"));
        paths.ensure().unwrap();

        let enabled = select_summarizer(&paths, &config_with_agy(true)).unwrap();
        assert_eq!(enabled.kind(), "agy");
        let work = paths.root.join("summarizer-work");
        assert!(work.is_dir() && !work.starts_with(&paths.run), "özetleyici cwd'si run dışında olmalı");
        assert_eq!(std::fs::read_dir(&work).unwrap().count(), 0, "boş olmalı");

        // agy kapalı: Auto, Claude etkinse Claude-Haiku'ya düşer; Claude da kapalıysa özetleyici yok.
        let disabled = select_summarizer(&paths, &config_with_agy(false)).unwrap();
        assert_eq!(disabled.kind(), "claude-haiku");
        let mut none = config_with_agy(false);
        for engine in none.engines.iter_mut().filter(|e| e.id == EngineId::Claude) {
            engine.enabled = false;
        }
        assert_eq!(select_summarizer(&paths, &none).unwrap().kind(), "null");
    }

    #[test]
    fn summarizer_mode_selects_engine_and_reports_kind() {
        use ultron_core::config::SummarizerMode;
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths::from_root(tmp.path().join("ultron"));
        paths.ensure().unwrap();
        let with_mode = |mode: SummarizerMode, agy: bool| {
            let mut cfg = config_with_agy(agy);
            cfg.summarizer = mode;
            cfg
        };
        // auto: agy birincil; yedek (claude-haiku) iç içe kurulur, tür agy'dir.
        let auto = with_mode(SummarizerMode::Auto, true);
        assert_eq!(select_summarizer(&paths, &auto).unwrap().kind(), "agy");
        assert_eq!(summarizer_kind(&auto), "agy");
        // auto + agy kapalı: özetleyici yok (Claude'a sessizce geçilmez).
        // agy yok + Claude etkin: Auto doğrudan Claude-Haiku seçer.
        let auto_off = with_mode(SummarizerMode::Auto, false);
        assert_eq!(select_summarizer(&paths, &auto_off).unwrap().kind(), "claude-haiku");
        assert_eq!(summarizer_kind(&auto_off), "claude-haiku");
        let mut neither = with_mode(SummarizerMode::Auto, false);
        for engine in neither.engines.iter_mut().filter(|e| e.id == EngineId::Claude) {
            engine.enabled = false;
        }
        assert_eq!(select_summarizer(&paths, &neither).unwrap().kind(), "null");
        assert_eq!(summarizer_kind(&neither), "null");
        let haiku = with_mode(SummarizerMode::ClaudeHaiku, false);
        assert_eq!(select_summarizer(&paths, &haiku).unwrap().kind(), "claude-haiku");
        assert_eq!(summarizer_kind(&haiku), "claude-haiku");
        let agy_only = with_mode(SummarizerMode::Agy, true);
        assert_eq!(select_summarizer(&paths, &agy_only).unwrap().kind(), "agy");
        let off = with_mode(SummarizerMode::Off, true);
        assert_eq!(select_summarizer(&paths, &off).unwrap().kind(), "null");
        assert_eq!(summarizer_kind(&off), "null");
    }
}
