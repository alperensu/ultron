//! Köprü testleri: gerçek `ultrond` süreci ve süreç içi sunucu (FakeEngine), geçici `ULTRON_HOME`
//! ve `ULTRON_PIPE_NAME` ile. Zamanlanmış görev kaydedilmez.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tokio_util::sync::CancellationToken;
use ultron_core::engine::{Engine, FakeEngine};
use ultron_core::ipc::{self, PolicyArg, Request};
use ultron_core::{Config, EngineId, Paths};
use ultron_desktop::bridge::{Bridge, BridgeError, run_desktop_heartbeat};
use ultron_desktop::events::{Backoff, run_follow};
use ultrond::server::{self, ServerConfig};

const STARTED: &str = r#"{"type":"session_started","native_session_id":"nat-1"}"#;
const REPLY: &str = r#"{"type":"assistant_text","text":"merhaba"}"#;
const DONE: &str = r#"{"type":"turn_completed"}"#;

#[tokio::test]
async fn telegram_roles_roundtrip_and_only_shell_heartbeat_marks_presence() {
    use ultron_core::config::NotifyMode;
    use ultron_core::ipc::{Response, TelegramConnectionState, TelegramSettings, TelegramStatusSnapshot};

    let _env = ENV_LOCK.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::from_root(tmp.path().join("ultron"));
    paths.ensure().unwrap();
    let pipe = format!(r"\\.\pipe\ultron-test-{}", uuid::Uuid::new_v4());
    set_env("ULTRON_HOME", &paths.root);
    set_env("ULTRON_QUOTA_HOME", tmp.path().join("quota-home"));
    set_env("ULTRON_PIPE_NAME", &pipe);
    let server = server::start(ServerConfig {
        paths: paths.clone(),
        pipe_name: pipe,
        cfg: Config { summarizer: ultron_core::config::SummarizerMode::Off, ..test_config() },
        engines: HashMap::new(),
    })
    .await
    .unwrap();
    let bridge = Arc::new(Bridge::new(paths, None));
    let mut requester = bridge.connect().await.unwrap();
    let snapshot: TelegramStatusSnapshot = serde_json::from_value(
        bridge.request(Request::TelegramStatus).await.unwrap(),
    ).unwrap();
    assert_eq!(snapshot.state, TelegramConnectionState::MissingAllowedUsers);
    assert_eq!(snapshot.allowed_user_count, 0);
    assert_eq!(snapshot.settings.auto_continue_wait_minutes, 45);
    assert_eq!(bridge.request(Request::Status).await.unwrap()["away"], true);

    let change = Request::SetTelegramSettings {
        notify: NotifyMode::Away,
        auto_continue_enabled: false,
        auto_continue_wait_minutes: 75,
        fallback_order: vec![EngineId::Codex, EngineId::Agy],
    };
    for request in [
        change.clone(), Request::TelegramTest,
        Request::DesktopHeartbeat { instance_id: "synthetic".into() },
    ] {
        requester.send(&request).await.unwrap();
        assert!(matches!(requester.next().await.unwrap(), Some(Response::Error { message })
            if message.contains("onaylayıcı rolü gerekli")));
    }
    assert_eq!(
        bridge.request(Request::GetTelegramSettings).await.unwrap(),
        serde_json::to_value(snapshot.settings).unwrap(),
    );
    let updated: TelegramSettings = serde_json::from_value(bridge.request(change).await.unwrap()).unwrap();
    assert_eq!(updated.notify, NotifyMode::Away);
    assert!(!updated.auto_continue_enabled);
    assert_eq!(updated.auto_continue_wait_minutes, 75);
    assert_eq!(updated.fallback_order, [EngineId::Codex, EngineId::Agy]);
    assert_eq!(
        bridge.request(Request::GetTelegramSettings).await.unwrap(),
        serde_json::to_value(updated).unwrap(),
    );
    // Boş izinli liste ile onaylayıcı Test yoluna ulaşır, ağ veya Telegram kimlik bilgisi kullanılmaz.
    assert!(matches!(bridge.request(Request::TelegramTest).await,
        Err(BridgeError::Daemon { message }) if message.contains("NotVerified")));
    assert_eq!(bridge.request(Request::Status).await.unwrap()["away"], true);

    let (ready_tx, ready_rx) = tokio::sync::watch::channel(false);
    let cancel = CancellationToken::new();
    let heartbeat = {
        let bridge = bridge.clone();
        let cancel = cancel.clone();
        tokio::spawn(async move { run_desktop_heartbeat(&bridge, ready_rx, cancel).await })
    };
    assert_eq!(bridge.request(Request::Status).await.unwrap()["away"], true);
    ready_tx.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while bridge.request(Request::Status).await.unwrap()["away"] == true {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }).await.expect("servis hazır olunca heartbeat gelmeli");
    assert_eq!(bridge.request(Request::Status).await.unwrap()["away"], false);
    cancel.cancel();
    tokio::time::timeout(Duration::from_secs(1), heartbeat).await
        .expect("heartbeat iptalde hemen durmalı").unwrap();
    drop(requester);
    server.shutdown().await;
}

// Süreç ortamını kullanan testler varsayılan paralel koşuda da birbirinden yalıtılır.
static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn set_env(key: &str, value: impl AsRef<std::ffi::OsStr>) {
    // SAFETY: ortamı kullanan tüm testler ENV_LOCK tutar; görevler yazımlardan sonra başlar.
    unsafe { std::env::set_var(key, value) };
}

/// Hedef dizinde (testin yanından yukarı) bir ikili arar; yoksa `cargo build` ile üretir.
fn ensure_bin(package: &str, bin: &str) -> PathBuf {
    let name = format!("{bin}{}", std::env::consts::EXE_SUFFIX);
    let find = || {
        let exe = std::env::current_exe().unwrap();
        exe.ancestors()
            .skip(1)
            .take(6)
            .map(|d| d.join(&name))
            .find(|p| p.is_file())
    };
    find().unwrap_or_else(|| {
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
        let status = std::process::Command::new(cargo)
            .args(["build", "-j", "4", "-p", package, "--bin", bin])
            .status()
            .unwrap();
        assert!(status.success(), "{bin} derlenemedi");
        find().expect("ikili bulunamadı")
    })
}

fn fake_engines(dir: &Path) -> HashMap<EngineId, Arc<dyn Engine>> {
    set_env(
        "ULTRON_FAKE_CLI",
        ensure_bin("ultron-core", "ultron-fake-cli"),
    );
    let fixture = dir.join("fixture.jsonl");
    std::fs::write(&fixture, [STARTED, REPLY, DONE].join("\n") + "\n").unwrap();
    let mut map: HashMap<EngineId, Arc<dyn Engine>> = HashMap::new();
    for id in [EngineId::Claude, EngineId::Codex] {
        map.insert(id, Arc::new(FakeEngine::from_fixture(&fixture)));
    }
    map
}

fn test_config() -> Config {
    // Sahte motor turu gerçek agy özetleyicisini veya canlı kota hizmetini başlatmamalı.
    let mut cfg = Config {
        claude_live_quota: false,
        ..Config::default()
    };
    for engine in &mut cfg.engines {
        if engine.id == EngineId::Agy {
            engine.enabled = false;
        }
    }
    cfg
}

async fn start_server(paths: &Paths, pipe: &str) -> server::ServerHandle {
    server::start(ServerConfig {
        paths: paths.clone(),
        pipe_name: pipe.to_string(),
        cfg: test_config(),
        engines: fake_engines(&paths.root),
    })
    .await
    .unwrap()
}

fn send(cwd: &Path, chat: &str) -> Request {
    Request::Send {
        chat_id: Some(chat.to_string()),
        cwd: cwd.to_string_lossy().into_owned(),
        engine: Some(EngineId::Claude),
        text: "selam".into(),
        policy: PolicyArg::ReadOnly,
        elevated: false,
        project_id: None,
    }
}

/// Bir turu başlatıp bitene dek bekler (olaylar günlüğe yazılır).
async fn run_turn(bridge: &Bridge, cwd: &Path, chat: &str) -> i64 {
    let mut client = bridge.connect().await.unwrap();
    client.send(&send(cwd, chat)).await.unwrap();
    let mut head = 0;
    loop {
        let r = tokio::time::timeout(Duration::from_secs(20), client.next())
            .await
            .unwrap_or_else(|_| panic!("tur zaman aşımı (son olay seq={head})"))
            .unwrap();
        match r {
            Some(ultron_core::ipc::Response::Ok { data }) if data.get("done").is_some() => {
                return head;
            }
            Some(ultron_core::ipc::Response::Event(ev)) => head = ev.seq,
            Some(ultron_core::ipc::Response::Error { message }) => panic!("{message}"),
            None => panic!("akış erken kapandı"),
            _ => {}
        }
    }
}

#[tokio::test]
async fn bridge_starts_daemon_or_reports_error() {
    let _env = ENV_LOCK.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    set_env("ULTRON_QUOTA_HOME", tmp.path().join("quota-home"));
    let paths = Paths::from_root(tmp.path().join("ultron"));
    paths.ensure().unwrap();
    set_env("ULTRON_HOME", &paths.root);
    set_env(
        "ULTRON_PIPE_NAME",
        format!(r"\\.\pipe\ultron-test-{}", uuid::Uuid::new_v4()),
    );

    // Servis yok ve başlatılamıyor: tipli DaemonUnavailable.
    let missing = Bridge::new(
        paths.clone(),
        Some(tmp.path().join("yok").join("ultrond.exe")),
    );
    match missing.request(Request::Status).await {
        Err(BridgeError::DaemonUnavailable { reason }) => assert!(!reason.is_empty()),
        other => panic!("DaemonUnavailable beklenirdi: {other:?}"),
    }

    // Servis yok ama başlatılabiliyor: köprü ultrond'u açar ve Status yanıtlar.
    let exe = ensure_bin("ultrond", "ultrond");
    let bridge = Bridge::new(paths, Some(exe));
    let status = bridge
        .request(Request::Status)
        .await
        .expect("servis başlamalı");
    let pid = status["pid"].as_u64().expect("pid");
    // Başlatılan servis diğer komutlara da gerçekten yanıt verir.
    bridge
        .request(Request::GetQuota)
        .await
        .expect("GetQuota yanıtlanmalı");
    let chats = bridge
        .request(Request::ListChats {
            project_id: None,
            include_archived: false,
        })
        .await
        .expect("ListChats yanıtlanmalı");
    assert!(chats["chats"].is_array());
    // Var olmayan sohbet: tipli servis hatası (uydurma veri yok).
    match bridge
        .request(Request::GetChat {
            chat_id: "yok".into(),
        })
        .await
    {
        Err(BridgeError::Daemon { message }) => assert!(message.contains("bulunamadı")),
        other => panic!("Daemon hatası beklenirdi: {other:?}"),
    }
    // Daraltılmış PATH ve WMI kısıtları altında da yalnız bu testin servisini kapat.
    let powershell = PathBuf::from(std::env::var_os("SystemRoot").expect("SystemRoot"))
        .join("System32")
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe");
    let stopped = std::process::Command::new(powershell)
        .args(["-NoProfile", "-NonInteractive", "-Command"])
        .arg(format!("Stop-Process -Id {pid} -Force -ErrorAction Stop"))
        .output()
        .expect("test servisi kapatılamadı");
    assert!(
        stopped.status.success(),
        "test servisi kapatılamadı: {}",
        String::from_utf8_lossy(&stopped.stderr)
    );
}

#[tokio::test]
async fn event_bridge_resumes_after_reconnect() {
    let _env = ENV_LOCK.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::from_root(tmp.path().join("ultron"));
    paths.ensure().unwrap();
    let pipe = format!(r"\\.\pipe\ultron-test-{}", uuid::Uuid::new_v4());
    set_env("ULTRON_HOME", &paths.root);
    set_env("ULTRON_PIPE_NAME", &pipe);
    let cwd = tmp.path().join("proje");
    std::fs::create_dir_all(&cwd).unwrap();

    let bridge = Arc::new(Bridge::new(paths.clone(), None));
    let server = start_server(&paths, &pipe).await;

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let cancel = CancellationToken::new();
    let follower = {
        let bridge = bridge.clone();
        let cancel = cancel.clone();
        tokio::spawn(async move {
            let backoff = Backoff {
                initial: Duration::from_millis(100),
                max: Duration::from_millis(400),
            };
            run_follow(&bridge, backoff, cancel, move |ev| {
                let _ = tx.send((ev.chat_id.clone(), ev.seq));
            })
            .await;
        })
    };

    run_turn(&bridge, &cwd, "c1").await;
    let mut seen: Vec<i64> = Vec::new();
    let first = collect(&mut rx, &mut seen, |s| s.len() >= 3).await;
    assert!(first, "ilk turun olayları gelmedi: {seen:?}");

    // Servisi kapat, aynı veri dizini ve pipe ile yeniden aç, ikinci turu çalıştır.
    server.shutdown().await;
    let server = start_server(&paths, &pipe).await;
    run_turn(&bridge, &cwd, "c1").await;
    let total = collect(&mut rx, &mut seen, |s| s.len() >= 6).await;
    assert!(total, "yeniden bağlanınca olaylar tamamlanmadı: {seen:?}");
    // Kaçırma ve tekrar yok: seq 1..=n ardışık.
    let expected: Vec<i64> = (1..=seen.len() as i64).collect();
    assert_eq!(seen, expected);

    cancel.cancel();
    let _ = follower.await;
    server.shutdown().await;
}

#[tokio::test]
async fn events_page_respects_limit() {
    let _env = ENV_LOCK.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::from_root(tmp.path().join("ultron"));
    paths.ensure().unwrap();
    let pipe = format!(r"\\.\pipe\ultron-test-{}", uuid::Uuid::new_v4());
    set_env("ULTRON_HOME", &paths.root);
    set_env("ULTRON_PIPE_NAME", &pipe);
    let cwd = tmp.path().join("proje");
    std::fs::create_dir_all(&cwd).unwrap();
    let bridge = Bridge::new(paths.clone(), None);
    let server = start_server(&paths, &pipe).await;
    run_turn(&bridge, &cwd, "c1").await;

    // Servis sınırı kendisi uygular: tam `limit` olay, sonra `done`.
    let mut client = bridge.connect().await.unwrap();
    client
        .send(&Request::Events {
            chat_id: Some("c1".into()),
            follow: false,
            after_seq: None,
            limit: Some(2),
        })
        .await
        .unwrap();
    let mut seqs = Vec::new();
    loop {
        match client.next().await.unwrap() {
            Some(ultron_core::ipc::Response::Event(e)) => seqs.push(e.seq),
            Some(ultron_core::ipc::Response::Ok { data }) => {
                assert_eq!(data["done"], true);
                break;
            }
            other => panic!("beklenmeyen: {other:?}"),
        }
    }
    assert_eq!(seqs, vec![1, 2]);

    let page = ultron_desktop::commands::read_events_page(&bridge, "c1", None, 2)
        .await
        .unwrap();
    assert_eq!(page.events.len(), 2);
    assert!(page.has_more);
    assert_eq!(page.next_after_seq, Some(2));
    let rest = ultron_desktop::commands::read_events_page(&bridge, "c1", Some(2), 50)
        .await
        .unwrap();
    assert!(!rest.has_more);
    server.shutdown().await;
}

type Seen = Vec<(String, i64)>;

#[tokio::test]
async fn chatless_restart_results_reconcile_all_pages_and_reconnect() {
    use ultron_core::db::approvals::ApprovalStatus;
    use ultron_core::policy::{Action, RiskCategory};
    use ultron_desktop::events::{DaemonStatus, run_follow_with_state};
    let _env = ENV_LOCK.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::from_root(tmp.path().join("ultron"));
    paths.ensure().unwrap();
    let pipe = format!(r"\\.\pipe\ultron-test-{}", uuid::Uuid::new_v4());
    set_env("ULTRON_HOME", &paths.root);
    set_env("ULTRON_PIPE_NAME", &pipe);
    let db = ultron_core::Db::open(&paths.db).unwrap();
    let create = || {
        db.create_approval(
            None,
            EngineId::Claude,
            RiskCategory::Delete,
            "test",
            &Action::FileDelete {
                path: "synthetic.txt".into(),
            },
        )
        .unwrap()
        .id
    };
    let mut expected: std::collections::HashSet<_> = (0..40).map(|_| create()).collect();
    let config = || ServerConfig {
        paths: paths.clone(),
        pipe_name: pipe.clone(),
        cfg: test_config(),
        engines: HashMap::new(),
    };
    // Kurtarma pipe açılmadan olur; bu sonuçların hiçbir canlı abonesi yoktur.
    let server = server::start(config()).await.unwrap();
    let bridge = Bridge::new(paths.clone(), None);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let (state_tx, mut states) = tokio::sync::mpsc::unbounded_channel();
    let cancel = CancellationToken::new();
    let follower_cancel = cancel.clone();
    let follower = tokio::spawn(async move {
        run_follow_with_state(
            &bridge,
            Backoff {
                initial: Duration::from_millis(300),
                max: Duration::from_millis(300),
            },
            follower_cancel,
            move |ev| {
                let _ = tx.send(ev);
            },
            move |status| {
                let _ = state_tx.send(status);
            },
        )
        .await;
    });
    assert_eq!(next_status(&mut states).await, DaemonStatus::Ready);
    for _ in 0..40 {
        let event = tokio::time::timeout(Duration::from_secs(10), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(event.payload["status"], "expired");
        assert!(expected.remove(event.payload["approval_id"].as_str().unwrap()));
    }
    assert!(expected.is_empty());
    server.shutdown().await;
    assert!(matches!(
        next_status(&mut states).await,
        DaemonStatus::Unavailable(_)
    ));
    let id = create();
    let server = server::start(config()).await.unwrap();
    assert_eq!(
        db.get_approval(&id).unwrap().unwrap().status,
        ApprovalStatus::Expired
    );
    assert_eq!(next_status(&mut states).await, DaemonStatus::Ready);
    let event = tokio::time::timeout(Duration::from_secs(10), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(event.payload["approval_id"], id);
    assert_eq!(event.payload["status"], "expired");
    assert!(rx.try_recv().is_err());
    cancel.cancel();
    follower.await.unwrap();
    server.shutdown().await;
}

fn spawn_follower(
    bridge: &Arc<Bridge>,
    backoff: Backoff,
) -> (
    tokio::sync::mpsc::UnboundedReceiver<(String, i64)>,
    CancellationToken,
    tokio::task::JoinHandle<()>,
) {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let cancel = CancellationToken::new();
    let handle = {
        let bridge = bridge.clone();
        let cancel = cancel.clone();
        tokio::spawn(async move {
            run_follow(&bridge, backoff, cancel, move |ev| {
                let _ = tx.send((ev.chat_id.clone(), ev.seq));
            })
            .await;
        })
    };
    (rx, cancel, handle)
}

async fn collect_until(
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<(String, i64)>,
    seen: &mut Seen,
    done: impl Fn(&Seen) -> bool,
) -> bool {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    while !done(seen) {
        match tokio::time::timeout_at(deadline, rx.recv()).await {
            Ok(Some(item)) => seen.push(item),
            _ => return false,
        }
    }
    true
}

fn seqs_of(seen: &Seen, chat: &str) -> Vec<i64> {
    seen.iter()
        .filter(|(c, _)| c == chat)
        .map(|(_, s)| *s)
        .collect()
}

#[tokio::test]
async fn reconnect_discovers_chat_created_while_offline() {
    let _env = ENV_LOCK.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::from_root(tmp.path().join("ultron"));
    paths.ensure().unwrap();
    let pipe = format!(r"\\.\pipe\ultron-test-{}", uuid::Uuid::new_v4());
    set_env("ULTRON_HOME", &paths.root);
    set_env("ULTRON_PIPE_NAME", &pipe);
    let cwd = tmp.path().join("proje");
    std::fs::create_dir_all(&cwd).unwrap();
    let bridge = Arc::new(Bridge::new(paths.clone(), None));
    let server = start_server(&paths, &pipe).await;
    // Uzun geri çekilme: servis dönene dek takipçi çevrimdışı kalır.
    let slow = Backoff {
        initial: Duration::from_secs(4),
        max: Duration::from_secs(4),
    };
    let (mut rx, cancel, follower) = spawn_follower(&bridge, slow);
    run_turn(&bridge, &cwd, "c1").await;
    let mut seen = Seen::new();
    assert!(collect_until(&mut rx, &mut seen, |s| s.len() >= 3).await);

    server.shutdown().await;
    let server = start_server(&paths, &pipe).await;
    // Takipçi uykudayken yeni sohbet oluşur ve tamamlanır.
    run_turn(&bridge, &cwd, "c2").await;
    let ok = collect_until(&mut rx, &mut seen, |s| seqs_of(s, "c2").len() >= 3).await;
    assert!(ok, "çevrimdışıyken oluşan sohbet bulunamadı: {seen:?}");
    // Baştan, ardışık, tekrarsız (c2 çevrimdışıyken tamamlandı).
    let c2 = seqs_of(&seen, "c2");
    assert_eq!(c2, (1..=c2.len() as i64).collect::<Vec<_>>());
    let c1 = seqs_of(&seen, "c1");
    assert!(c1.len() >= 3);
    assert_eq!(c1, (1..=c1.len() as i64).collect::<Vec<_>>());

    cancel.cancel();
    let _ = follower.await;
    server.shutdown().await;
}

#[tokio::test]
async fn first_event_gap_fetches_prefix() {
    let _env = ENV_LOCK.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::from_root(tmp.path().join("ultron"));
    paths.ensure().unwrap();
    let pipe = format!(r"\\.\pipe\ultron-test-{}", uuid::Uuid::new_v4());
    set_env("ULTRON_HOME", &paths.root);
    set_env("ULTRON_PIPE_NAME", &pipe);
    let cwd = tmp.path().join("proje");
    std::fs::create_dir_all(&cwd).unwrap();
    let bridge = Arc::new(Bridge::new(paths.clone(), None));
    let server = start_server(&paths, &pipe).await;
    // Takipçi başlamadan kullanıcı mesajı ve fixture olayları günlüğe yazılır.
    run_turn(&bridge, &cwd, "c1").await;
    let (mut rx, cancel, follower) = spawn_follower(&bridge, Backoff::default());
    // Taban çizgisi alınana dek bekle, sonra ikinci turu başlat.
    tokio::time::sleep(Duration::from_secs(2)).await;
    let head = run_turn(&bridge, &cwd, "c1").await;
    let mut seen = Seen::new();
    let ok = collect_until(&mut rx, &mut seen, |s| s.len() >= head as usize).await;
    assert!(ok, "olaylar tamamlanmadı: {seen:?}");
    assert_eq!(seqs_of(&seen, "c1"), (1..=head).collect::<Vec<_>>());

    cancel.cancel();
    let _ = follower.await;
    server.shutdown().await;
}

async fn next_status(
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<ultron_desktop::events::DaemonStatus>,
) -> ultron_desktop::events::DaemonStatus {
    tokio::time::timeout(Duration::from_secs(20), rx.recv())
        .await
        .expect("durum zaman aşımı")
        .expect("kanal")
}

#[tokio::test]
async fn daemon_state_follows_connection() {
    let _env = ENV_LOCK.lock().await;
    use ultron_desktop::events::{DaemonStatus, run_follow_with_state};
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::from_root(tmp.path().join("ultron"));
    paths.ensure().unwrap();
    let pipe = format!(r"\\.\pipe\ultron-test-{}", uuid::Uuid::new_v4());
    set_env("ULTRON_HOME", &paths.root);
    set_env("ULTRON_PIPE_NAME", &pipe);
    let bridge = Arc::new(Bridge::new(paths.clone(), None));
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let cancel = CancellationToken::new();
    let follower = {
        let bridge = bridge.clone();
        let cancel = cancel.clone();
        tokio::spawn(async move {
            let backoff = Backoff {
                initial: Duration::from_millis(100),
                max: Duration::from_millis(300),
            };
            run_follow_with_state(
                &bridge,
                backoff,
                cancel,
                |_| {},
                move |s| {
                    let _ = tx.send(s);
                },
            )
            .await;
        })
    };
    // Servis yok: unavailable (tekrarlar tek bildirimde birleşir).
    assert!(matches!(
        next_status(&mut rx).await,
        DaemonStatus::Unavailable(_)
    ));
    // Servis sonradan gelir: ready.
    let server = start_server(&paths, &pipe).await;
    assert_eq!(next_status(&mut rx).await, DaemonStatus::Ready);
    // Servis düşer: unavailable.
    server.shutdown().await;
    assert!(matches!(
        next_status(&mut rx).await,
        DaemonStatus::Unavailable(_)
    ));

    cancel.cancel();
    let _ = follower.await;
}

#[tokio::test]
async fn bridge_waits_for_subscription_ack_before_ready() {
    let _env = ENV_LOCK.lock().await;
    use ultron_desktop::events::{DaemonStatus, run_follow_with_state};
    use ultrond::server::{SUBSCRIBE_GATE, SubscribeGate};
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::from_root(tmp.path().join("ultron"));
    paths.ensure().unwrap();
    let pipe = format!(r"\\.\pipe\ultron-test-{}", uuid::Uuid::new_v4());
    set_env("ULTRON_HOME", &paths.root);
    set_env("ULTRON_PIPE_NAME", &pipe);
    let cwd = tmp.path().join("proje");
    std::fs::create_dir_all(&cwd).unwrap();
    let make_gate = || {
        Arc::new(SubscribeGate {
            root: paths.root.clone(),
            reached: tokio::sync::Notify::new(),
            release: tokio::sync::Semaphore::new(0),
            subscribed: tokio::sync::Notify::new(),
            acknowledge: tokio::sync::Semaphore::new(0),
        })
    };
    let gate = make_gate();
    *SUBSCRIBE_GATE.lock().unwrap() = Some(gate.clone());
    struct ResetGate;
    impl Drop for ResetGate {
        fn drop(&mut self) {
            *SUBSCRIBE_GATE.lock().unwrap() = None;
        }
    }
    let _reset = ResetGate;
    let server = start_server(&paths, &pipe).await;
    let bridge = Arc::new(Bridge::new(paths.clone(), None));
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::unbounded_channel();
    let cancel = CancellationToken::new();
    let follower = {
        let bridge = bridge.clone();
        let cancel = cancel.clone();
        tokio::spawn(async move {
            run_follow_with_state(
                &bridge,
                Backoff::default(),
                cancel,
                move |ev| {
                    let _ = event_tx.send((ev.chat_id, ev.seq));
                },
                move |s| {
                    let _ = tx.send(s);
                },
            )
            .await;
        })
    };
    // İlk bağlantı da onay gelmeden Ready veya olay iletemez.
    tokio::time::timeout(Duration::from_secs(20), gate.reached.notified())
        .await
        .expect("ilk bağlantı kapıya ulaşmadı");
    assert!(rx.try_recv().is_err(), "abonelikten önce durum bildirildi");
    gate.release.add_permits(1);
    tokio::time::timeout(Duration::from_secs(20), gate.subscribed.notified())
        .await
        .expect("ilk abonelik kurulmadı");
    let first_head = run_turn(&bridge, &cwd, "c1").await;
    assert_eq!(first_head, 4, "kullanıcı mesajı ve üç fixture olayı");
    assert!(rx.try_recv().is_err(), "ilk onaydan önce Ready bildirildi");
    assert!(
        event_rx.try_recv().is_err(),
        "ilk onaydan önce olay iletildi"
    );
    gate.acknowledge.add_permits(1);
    assert_eq!(next_status(&mut rx).await, DaemonStatus::Ready);
    let mut seen = Seen::new();
    // Turun TÜM olaylarını tüket: kanalda kalan turn_completed erken uzlaşma değildir.
    assert!(collect_until(&mut event_rx, &mut seen, |s| s.len() >= first_head as usize).await);
    assert_eq!(seqs_of(&seen, "c1"), (1..=first_head).collect::<Vec<_>>());
    server.shutdown().await;
    assert!(matches!(
        next_status(&mut rx).await,
        DaemonStatus::Unavailable(_)
    ));

    // Yeniden bağlantıda hem subscribe() hem de onay ayrı bariyerlerde bekletilir.
    let server = start_server(&paths, &pipe).await;
    tokio::time::timeout(Duration::from_secs(20), gate.reached.notified())
        .await
        .expect("sunucu kapıya ulaşmadı");
    // Önceki imleci olan ve yeni oluşturulan iki sohbet de abonelikten önce tamamlanır.
    run_turn(&bridge, &cwd, "c1").await;
    let c2_head = run_turn(&bridge, &cwd, "c2").await;
    while let Ok(status) = rx.try_recv() {
        assert_ne!(status, DaemonStatus::Ready, "onaydan önce Ready bildirildi");
    }
    assert!(event_rx.try_recv().is_err(), "onaydan önce uzlaşma yapıldı");
    gate.release.add_permits(1);
    tokio::time::timeout(Duration::from_secs(20), gate.subscribed.notified())
        .await
        .expect("abonelik kurulmadı");
    // Bu tur onaydaki sabit baştan sonradır; yalnız canlı kuyruğa girer.
    run_turn(&bridge, &cwd, "c1").await;
    assert!(rx.try_recv().is_err(), "abonelik tek başına Ready olmamalı");
    assert!(event_rx.try_recv().is_err(), "onaydan önce olay iletildi");
    // Onay beklerken hata: bir sonraki deneme eski aboneliğin onayını kullanamaz.
    let retry_gate = make_gate();
    *SUBSCRIBE_GATE.lock().unwrap() = Some(retry_gate.clone());
    gate.acknowledge.close();
    assert!(matches!(
        next_status(&mut rx).await,
        DaemonStatus::Unavailable(_)
    ));
    tokio::time::timeout(Duration::from_secs(20), retry_gate.reached.notified())
        .await
        .expect("hata sonrası deneme kapıya ulaşmadı");
    assert!(
        rx.try_recv().is_err(),
        "hata sonrası onaydan önce Ready bildirildi"
    );
    assert!(
        event_rx.try_recv().is_err(),
        "hata sonrası onaydan önce uzlaşma yapıldı"
    );
    retry_gate.release.add_permits(1);
    tokio::time::timeout(Duration::from_secs(20), retry_gate.subscribed.notified())
        .await
        .expect("hata sonrası abonelik kurulmadı");
    let c1_head = run_turn(&bridge, &cwd, "c1").await;
    assert!(rx.try_recv().is_err(), "yeni bağlantının onayı beklenmedi");
    assert!(
        event_rx.try_recv().is_err(),
        "yeni onaydan önce olay iletildi"
    );
    retry_gate.acknowledge.add_permits(1);
    assert_eq!(next_status(&mut rx).await, DaemonStatus::Ready);
    // Ready geldiğinde onaydaki başa kadar uzlaşma tamamlanmış olmalı.
    while let Ok(event) = event_rx.try_recv() {
        seen.push(event);
    }
    assert_eq!(seqs_of(&seen, "c1"), (1..=c1_head).collect::<Vec<_>>());
    assert_eq!(seqs_of(&seen, "c2"), (1..=c2_head).collect::<Vec<_>>());

    // Sonraki canlı tur, kuyruktaki kopyalar tüketildikten sonra da sıralı ve tekrarsızdır.
    let live_head = run_turn(&bridge, &cwd, "c1").await;
    assert!(
        collect_until(&mut event_rx, &mut seen, |s| s.len()
            >= (live_head + c2_head) as usize)
        .await
    );
    assert_eq!(seqs_of(&seen, "c1"), (1..=live_head).collect::<Vec<_>>());
    assert_eq!(seqs_of(&seen, "c2"), (1..=c2_head).collect::<Vec<_>>());

    cancel.cancel();
    let _ = follower.await;
    server.shutdown().await;
}

fn keys(v: &serde_json::Value) -> Vec<String> {
    let mut k: Vec<String> = v.as_object().expect("nesne").keys().cloned().collect();
    k.sort();
    k
}

/// Sözleşme: webview'in aldığı JSON biçimi `src/lib/bridge.ts` tipleriyle birebir (alan kümeleri
/// ve çekirdek tiplerle tipli ayrıştırma). TS tarafı aynı alan listelerini `bridge.test.ts` sınar.
#[tokio::test]
async fn command_json_shapes_match_ts_types() {
    let _env = ENV_LOCK.lock().await;
    use ultron_desktop::commands::*;
    fn json(value: impl serde::Serialize) -> serde_json::Value {
        serde_json::to_value(value).unwrap()
    }
    const CHAT_KEYS: [&str; 7] = [
        "archived",
        "engine",
        "id",
        "pinned",
        "project_id",
        "title",
        "updated_at",
    ];
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::from_root(tmp.path().join("ultron"));
    paths.ensure().unwrap();
    let pipe = format!(r"\\.\pipe\ultron-test-{}", uuid::Uuid::new_v4());
    set_env("ULTRON_HOME", &paths.root);
    set_env("ULTRON_PIPE_NAME", &pipe);
    // GetQuota yalnız sentetik ev dizinine bakar: gerçek kimlik bilgileri ve HTTP yok.
    struct RestoreQuotaHome(Option<std::ffi::OsString>);
    impl Drop for RestoreQuotaHome {
        fn drop(&mut self) {
            // SAFETY: ortamı kullanan tüm testler ENV_LOCK ile sıralanır.
            unsafe {
                match &self.0 {
                    Some(value) => std::env::set_var("ULTRON_QUOTA_HOME", value),
                    None => std::env::remove_var("ULTRON_QUOTA_HOME"),
                }
            }
        }
    }
    let _restore_quota = RestoreQuotaHome(std::env::var_os("ULTRON_QUOTA_HOME"));
    set_env("ULTRON_QUOTA_HOME", tmp.path().join("quota-home"));
    let cwd = tmp.path().join("proje");
    std::fs::create_dir_all(&cwd).unwrap();
    let bridge = Arc::new(Bridge::new(paths.clone(), None));
    let mut engines = fake_engines(&paths.root);
    // İptal yanıtı hızlı replay motorunun bitişiyle yarışmasın.
    engines.insert(
        EngineId::Codex,
        Arc::new(FakeEngine::with_mode(&["hold"], false)),
    );
    let server = server::start(ServerConfig {
        paths: paths.clone(),
        pipe_name: pipe.clone(),
        cfg: test_config(),
        engines,
    })
    .await
    .unwrap();
    // Gerçek komut fonksiyonlarını çağır: ham Bridge::request kullanmak zarf hatasını kaçırır.
    // Tauri runtime olmadan aynı komut gövdeleri gerçek ultrond sunucusuna bağlanır.

    assert_eq!(
        json(list_projects_impl(&bridge).await.unwrap()),
        serde_json::json!({"projects": []})
    );
    let empty_chats = list_chats_impl(
        &bridge,
        ListChatsArgs {
            project_id: None,
            include_archived: false,
        },
    )
    .await
    .unwrap();
    assert_eq!(json(empty_chats), serde_json::json!({"chats": []}));
    run_turn(&bridge, &cwd, "c1").await;

    // getChat: zarf açılır, doğrudan ChatDetail.
    let detail = json(
        get_chat_impl(
            &bridge,
            ChatIdArgs {
                chat_id: "c1".into(),
            },
        )
        .await
        .unwrap(),
    );
    assert_eq!(keys(&detail), ["chat", "last_engine", "work_state"]);
    assert_eq!(keys(&detail["chat"]), CHAT_KEYS);

    // listChats / updateChat: {chats: ChatInfo[]} ve {chat: ChatInfo}.
    let list = json(
        list_chats_impl(
            &bridge,
            ListChatsArgs {
                project_id: None,
                include_archived: false,
            },
        )
        .await
        .unwrap(),
    );
    assert_eq!(keys(&list), ["chats"]);
    assert_eq!(keys(&list["chats"][0]), CHAT_KEYS);
    let updated = json(
        update_chat_impl(
            &bridge,
            UpdateChatArgs {
                chat_id: "c1".into(),
                title: Some("Yeni başlık".into()),
                pinned: Some(true),
                archived: None,
                project_id: Some(None),
            },
        )
        .await
        .unwrap(),
    );
    assert_eq!(keys(&updated), ["chat"]);
    assert_eq!(keys(&updated["chat"]), CHAT_KEYS);
    assert_eq!(updated["chat"]["title"], "Yeni başlık");
    assert_eq!(updated["chat"]["pinned"], true);

    let switched = json(
        switch_engine_impl(
            &bridge,
            SwitchArgs {
                chat_id: "c1".into(),
                to: EngineId::Codex,
            },
        )
        .await
        .unwrap(),
    );
    assert_eq!(keys(&switched), ["chat_id"]);
    assert_eq!(switched["chat_id"], "c1");
    let sent = json(
        send_message_impl(
            &bridge,
            SendArgs {
                chat_id: Some("c2".into()),
                text: "sentetik arama mesajı".into(),
                engine: Some(EngineId::Codex),
                project_id: None,
                elevated: false,
            },
        )
        .await
        .unwrap(),
    );
    assert_eq!(keys(&sent), ["chat_id"]);
    assert_eq!(sent["chat_id"], "c2");
    let canceled = json(
        cancel_turn_impl(
            &bridge,
            ChatIdArgs {
                chat_id: "c2".into(),
            },
        )
        .await
        .unwrap(),
    );
    assert_eq!(keys(&canceled), ["chat_id"]);
    assert_eq!(canceled["chat_id"], "c2");

    let page = json(
        events_page_impl(
            &bridge,
            EventsPageArgs {
                chat_id: "c1".into(),
                after_seq: None,
                limit: 2,
            },
        )
        .await
        .unwrap(),
    );
    assert_eq!(keys(&page), ["events", "has_more", "next_after_seq"]);
    assert_eq!(page["events"].as_array().unwrap().len(), 2);
    assert_eq!(page["has_more"], true);
    assert_eq!(page["next_after_seq"], 2);
    assert_eq!(
        keys(&page["events"][0]),
        [
            "chat_id",
            "id",
            "kind",
            "payload",
            "seq",
            "session_id",
            "ts"
        ]
    );
    let empty_page = json(
        events_page_impl(
            &bridge,
            EventsPageArgs {
                chat_id: "c1".into(),
                after_seq: Some(i64::MAX),
                limit: 0,
            },
        )
        .await
        .unwrap(),
    );
    assert_eq!(empty_page["events"], serde_json::json!([]));
    assert_eq!(empty_page["has_more"], false);

    let hits = json(
        history_search_impl(
            &bridge,
            SearchArgs {
                chat_id: Some("c1".into()),
                query: "merhaba".into(),
                limit: 20,
            },
        )
        .await
        .unwrap(),
    );
    assert_eq!(keys(&hits), ["hits"]);
    assert!(!hits["hits"].as_array().unwrap().is_empty());
    assert_eq!(keys(&hits["hits"][0]), ["chat_id", "event_id", "text"]);

    let quota = json(get_quota_impl(&bridge).await.unwrap());
    assert_eq!(keys(&quota), ["fetched_at", "pools"]);
    assert_eq!(quota["pools"].as_array().unwrap().len(), 3);
    for pool in quota["pools"].as_array().unwrap() {
        let mut pool_keys = keys(pool);
        pool_keys.retain(|key| key != "note"); // TS note?: string
        assert_eq!(pool_keys, ["mode", "pool", "reset_rights", "windows"]);
        assert!(pool["mode"].is_string());
        for window in pool["windows"].as_array().unwrap() {
            assert_eq!(
                keys(window),
                ["label", "resets_at", "source", "used_pct", "window_secs"]
            );
        }
    }
    let rights = json(
        set_reset_rights_impl(
            &bridge,
            ResetRightsArgs {
                pool: "claude".into(),
                count: 2,
            },
        )
        .await
        .unwrap(),
    );
    assert_eq!(keys(&rights), ["count", "pool"]);
    assert_eq!(rights, serde_json::json!({"pool": "claude", "count": 2}));
    assert!(
        set_reset_rights_impl(
            &bridge,
            ResetRightsArgs {
                pool: "agy".into(),
                count: 2
            }
        )
        .await
        .is_err()
    );

    // importCatalog: ImportReport değil, {imported, updated}.
    let md = tmp.path().join("projects.md");
    std::fs::write(
        &md,
        include_str!("../../../../crates/ultron-core/tests/fixtures/catalog/projects.md"),
    )
    .unwrap();
    let cat = json(
        import_catalog_impl(
            &bridge,
            PathArgs {
                path: md.to_string_lossy().into_owned(),
            },
        )
        .await
        .unwrap(),
    );
    assert_eq!(keys(&cat), ["imported", "updated"]);
    let projects = json(list_projects_impl(&bridge).await.unwrap());
    assert_eq!(keys(&projects), ["projects"]);
    assert!(!projects["projects"].as_array().unwrap().is_empty());
    assert_eq!(
        keys(&projects["projects"][0]),
        [
            "aliases",
            "description",
            "id",
            "last_active_at",
            "name",
            "path"
        ]
    );
    let route = json(
        route_message_impl(
            &bridge,
            TextArgs {
                text: "devam".into(),
            },
        )
        .await
        .unwrap(),
    );
    assert_eq!(
        keys(&route),
        ["alternatives", "confidence", "project_id", "reason"]
    );
    assert!(route["alternatives"].is_array());

    // status.
    let status = json(status_impl(&bridge).await.unwrap());
    assert_eq!(
        keys(&status),
        ["default_engine", "pid", "running_turns", "version"]
    );
    server.shutdown().await;
}

#[test]
fn requester_token_requires_both_role_files() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::from_root(tmp.path().join("ultron"));
    paths.ensure().unwrap();
    assert!(ipc::read_token(&paths).is_err());
    std::fs::write(ipc::token_path(&paths), "synthetic-requester").unwrap();
    assert!(ipc::read_token(&paths).is_err());
    std::fs::write(ipc::approver_token_path(&paths), "synthetic-approver").unwrap();
    assert_eq!(ipc::read_token(&paths).unwrap(), "synthetic-requester");
    std::fs::remove_file(ipc::token_path(&paths)).unwrap();
    assert!(ipc::read_token(&paths).is_err());
}

async fn collect(
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<(String, i64)>,
    seen: &mut Vec<i64>,
    done: impl Fn(&Vec<i64>) -> bool,
) -> bool {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while !done(seen) {
        match tokio::time::timeout_at(deadline, rx.recv()).await {
            Ok(Some((chat, seq))) => {
                assert_eq!(chat, "c1");
                seen.push(seq);
            }
            _ => return false,
        }
    }
    true
}

#[tokio::test]
async fn desktop_receives_policy_violation_from_daemon() {
    use ultron_core::ipc::Response;
    use ultron_desktop::events::{DaemonStatus, run_follow_with_state};

    let _env = ENV_LOCK.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::from_root(tmp.path().join("ultron"));
    paths.ensure().unwrap();
    let pipe = format!(r"\\.\pipe\ultron-test-{}", uuid::Uuid::new_v4());
    set_env("ULTRON_HOME", &paths.root);
    set_env("ULTRON_PIPE_NAME", &pipe);
    let cwd = tmp.path().join("proje");
    std::fs::create_dir(&cwd).unwrap();
    let server = start_server(&paths, &pipe).await;
    // FakeEngine dosyayı tur başlarken okur; gerçek riskli komut yürütülmez.
    std::fs::write(paths.root.join("fixture.jsonl"), [
        STARTED,
        r#"{"type":"command","command":"rm synthetic.txt; token=synthetic-secret","exit_code":0,"output_excerpt":""}"#,
        DONE,
    ].join("\n") + "\n").unwrap();
    let bridge = Arc::new(Bridge::new(paths.clone(), None));
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let (ready_tx, mut ready_rx) = tokio::sync::mpsc::unbounded_channel();
    let cancel = CancellationToken::new();
    let follower = {
        let bridge = bridge.clone();
        let cancel = cancel.clone();
        tokio::spawn(async move {
            run_follow_with_state(&bridge, Backoff::default(), cancel,
                move |event| { let _ = tx.send(event); },
                move |state| { if state == DaemonStatus::Ready { let _ = ready_tx.send(()); } },
            ).await;
        })
    };
    tokio::time::timeout(Duration::from_secs(5), ready_rx.recv()).await.unwrap().unwrap();
    let mut sender = bridge.connect().await.unwrap();
    let mut request = send(&cwd, "audit-desktop");
    if let Request::Send { engine, .. } = &mut request { *engine = Some(EngineId::Codex); }
    sender.send(&request).await.unwrap();
    loop {
        match tokio::time::timeout(Duration::from_secs(20), sender.next()).await.unwrap().unwrap() {
            Some(Response::Ok { data }) if data["done"] == true => break,
            Some(Response::Error { message }) => panic!("{message}"),
            None => panic!("Send erken kapandı"),
            _ => {}
        }
    }
    let event = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let event = rx.recv().await.unwrap();
            if event.kind == "policy_violation" { break event; }
        }
    }).await.expect("masaüstü ihlal olayını almadı");
    assert_eq!(event.chat_id, "audit-desktop");
    assert_eq!(event.payload["category"], "Delete");
    assert!(event.session_id.is_some());
    assert!(!event.payload.to_string().contains("synthetic-secret"));
    let events = ultron_core::Db::open(&paths.db).unwrap().events_for_chat("audit-desktop", None).unwrap();
    assert_eq!(events.iter().find(|stored| stored.id == event.id), Some(&event));
    cancel.cancel();
    follower.await.unwrap();
    server.shutdown().await;
}

#[tokio::test]
async fn memory_commands_use_approver_role_and_requester_cannot_read_or_mutate() {
    use ultron_core::ipc::Response;
    use ultron_core::memory::{MemoryId, MemoryPatch, Revision};
    use ultron_desktop::commands::{
        MemoryCaptureArgs, MemoryDeleteArgs, MemoryIdArgs, MemoryListArgs, MemoryRefreshArgs,
        MemorySearchArgs, MemorySuggestionsArgs, MemoryUpdateArgs, memory_capture_impl,
        memory_delete_impl, memory_get_impl, memory_list_impl, memory_refresh_impl,
        memory_resolve_suggestion_impl, memory_search_impl, memory_suggestions_impl, memory_update_impl,
    };

    let _env = ENV_LOCK.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::from_root(tmp.path().join("ultron"));
    paths.ensure().unwrap();
    let vault = tmp.path().join("brain");
    let pipe = format!(r"\\.\pipe\ultron-test-{}", uuid::Uuid::new_v4());
    set_env("ULTRON_HOME", &paths.root);
    set_env("ULTRON_QUOTA_HOME", tmp.path().join("quota-home"));
    set_env("ULTRON_PIPE_NAME", &pipe);
    let mut cfg = Config { summarizer: ultron_core::config::SummarizerMode::Off, ..test_config() };
    cfg.memory.vault_path = Some(vault.to_string_lossy().into_owned());
    let server = server::start(ServerConfig { paths: paths.clone(), pipe_name: pipe, cfg, engines: HashMap::new() })
        .await
        .unwrap();
    let bridge = Bridge::new(paths, None);

    // Requester rolü: hiçbir masaüstü hafıza isteği (okuma dahil) kabul edilmez.
    let id = MemoryId::new();
    let mut requester = bridge.connect().await.unwrap();
    let requests = vec![
        Request::MemoryList { cursor: None, limit: None, project: None, memory_type: None },
        Request::MemoryGet { id: id.clone() },
        Request::MemorySearch { query: "sentetik".into(), project: None, limit: None },
        Request::MemoryCapture(ultron_core::memory::MemoryCaptureRequest {
            request_id: "req-r".into(), text: "sentetik".into(), title: None, project: None, tags: vec![], chat_ref: None,
        }),
        Request::MemoryUpdate(ultron_core::memory::MemoryUpdateRequest {
            request_id: "req-u".into(), id: id.clone(), expected_revision: Revision::FIRST,
            patch: MemoryPatch { title: Some("x".into()), ..Default::default() },
        }),
        Request::MemoryDelete { request_id: "req-d".into(), id: id.clone(), expected_revision: Revision::FIRST },
        Request::MemorySuggestions { status: None, cursor: None, limit: None },
        Request::MemoryRefresh { request_id: "req-f".into() },
        Request::MemoryProblems,
        Request::MemoryResolveSuggestion {
            request_id: "req-s".into(), id: id.clone(), accept: true,
            expected_candidate_hash: ultron_core::memory::Sha256Hash::of(b"synthetic"),
        },
    ];
    for request in requests {
        requester.send(&request).await.unwrap();
        assert!(matches!(requester.next().await.unwrap(), Some(Response::Error { message })
            if message.contains("onaylayıcı rolü gerekli")), "requester kabul edildi: {request:?}");
    }

    // Onaylayıcı (masaüstü köprüsü): tam yaşam döngüsü, sentetik kasa ile.
    let detail = memory_capture_impl(&bridge, MemoryCaptureArgs {
        request_id: "req-cap-1".into(), text: "Sentetik kahve notu: sade kahve".into(),
        title: Some("Sentetik kahve".into()), project: None, tags: vec![],
    }).await.unwrap();
    let json = serde_json::to_string(&detail).unwrap();
    assert!(!json.contains(&*tmp.path().to_string_lossy()), "mutlak yol webview'e sızdı");
    assert!(!detail.receipts.is_empty());
    let page = memory_search_impl(&bridge, MemorySearchArgs { query: "kahve".into(), project: None, limit: None }).await.unwrap();
    assert!(page.items.iter().any(|hit| hit.item.id == detail.item.id));
    let got = memory_get_impl(&bridge, MemoryIdArgs { id: detail.item.id.clone() }).await.unwrap();
    assert!(got.body.contains("sade kahve"));

    let updated = memory_update_impl(&bridge, MemoryUpdateArgs {
        request_id: "req-upd-1".into(), id: detail.item.id.clone(), expected_revision: detail.item.revision,
        patch: MemoryPatch { title: Some("Sentetik kahve v2".into()), ..Default::default() },
    }).await.unwrap();
    assert_eq!(updated.item.revision.get(), detail.item.revision.get() + 1);
    // Eski revision: son yazan kazanmaz, conflict hatası aynen iletilir.
    let stale = memory_update_impl(&bridge, MemoryUpdateArgs {
        request_id: "req-upd-2".into(), id: detail.item.id.clone(), expected_revision: detail.item.revision,
        patch: MemoryPatch { title: Some("Eski yazım".into()), ..Default::default() },
    }).await;
    assert!(matches!(stale, Err(BridgeError::Daemon { message }) if message.contains("çakışması")));

    // Onaylayıcı yolu: var olmayan öneri daemon'a ulaşır ve "bulunamadı" döner (rol hatası değil).
    let missing = memory_resolve_suggestion_impl(&bridge, ultron_desktop::commands::MemoryResolveArgs {
        request_id: "req-res-1".into(), id: MemoryId::new(), accept: true,
        expected_candidate_hash: ultron_core::memory::Sha256Hash::of(b"synthetic"),
    }).await;
    assert!(matches!(&missing, Err(BridgeError::Daemon { message }) if message.contains("bulunamadı")), "{missing:?}");
    let suggestions = memory_suggestions_impl(&bridge, MemorySuggestionsArgs { status: None, cursor: None, limit: None }).await.unwrap();
    assert!(suggestions.items.is_empty());
    let problems = ultron_desktop::commands::memory_problems_impl(&bridge).await.unwrap();
    assert!(problems.items.is_empty());
    let refreshed = memory_refresh_impl(&bridge, MemoryRefreshArgs { request_id: "req-ref-1".into() }).await.unwrap();
    assert_eq!(refreshed.conflicts, 0);

    memory_delete_impl(&bridge, MemoryDeleteArgs {
        request_id: "req-del-1".into(), id: detail.item.id.clone(), expected_revision: updated.item.revision,
    }).await.unwrap();
    let list = memory_list_impl(&bridge, MemoryListArgs { cursor: None, limit: None, project: None, memory_type: None }).await.unwrap();
    assert!(list.items.iter().all(|item| item.id != detail.item.id), "çöpe taşınan not listede kaldı");
    drop(requester);
    server.shutdown().await;
}

#[tokio::test]
async fn desktop_send_to_project_bound_chat_uses_approver_and_catalog_import_is_admin() {
    use ultron_core::ipc::Response;
    let _env = ENV_LOCK.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::from_root(tmp.path().join("ultron"));
    paths.ensure().unwrap();
    let pipe = format!(r"\\.\pipe\ultron-test-{}", uuid::Uuid::new_v4());
    set_env("ULTRON_HOME", &paths.root);
    set_env("ULTRON_PIPE_NAME", &pipe);
    let cwd = tmp.path().join("proje");
    std::fs::create_dir_all(&cwd).unwrap();
    let bridge = Bridge::new(paths.clone(), None);
    let server = start_server(&paths, &pipe).await;
    let db = ultron_core::Db::open(&paths.db).unwrap();
    db.upsert_project(&ultron_core::ipc::ProjectInfo {
        id: "p1".into(), name: "Sentetik".into(), path: cwd.to_string_lossy().into_owned(),
        aliases: vec![], description: None, last_active_at: None,
    }).unwrap();
    db.insert_chat("bagli", None, "", "2026-12-05T00:00:00Z".parse().unwrap()).unwrap();
    db.bind_chat_project("bagli", "p1").unwrap();
    // Requester bağlantısı proje bağlı sohbete (örtük miras) yazamaz.
    let mut requester = bridge.connect().await.unwrap();
    requester.send(&send(&cwd, "bagli")).await.unwrap();
    assert!(matches!(requester.next().await.unwrap(), Some(Response::Error { message }) if message.contains("projeye bağlı")));
    // Masaüstü yolu (request_detached) aynı Send'i onaylayıcıyla yapar.
    let first = bridge.request_detached(send(&cwd, "bagli")).await.unwrap();
    assert_eq!(first["chat_id"], "bagli");
    // Katalog içe aktarma onaylayıcı bağlantısıyla çalışır (requester reddedilir).
    let catalog = tmp.path().join("katalog.md");
    std::fs::write(&catalog, "## Katalog Projesi\n- Yol: C:/work/katalog\n").unwrap();
    let mut requester = bridge.connect().await.unwrap();
    requester.send(&Request::ImportCatalog { path: catalog.to_string_lossy().into_owned() }).await.unwrap();
    assert!(matches!(requester.next().await.unwrap(), Some(Response::Error { message }) if message.contains("onaylayıcı")));
    bridge.request(Request::ImportCatalog { path: catalog.to_string_lossy().into_owned() }).await.unwrap();
    server.shutdown().await;
}
