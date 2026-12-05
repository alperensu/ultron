//! Aşama 5a Task 12 canlı hafıza aracı kabulü. Gerçek `claude` / `codex` ikililerini çalıştırır ve
//! kota harcar; bu yüzden hepsi `#[ignore]` işaretlidir. Çalıştırma önkoşulları ve komutlar:
//!
//! ```text
//! cargo build -p ultron                      # ultron.exe (memory-mcp alt komutu) hazır olmalı
//! cargo test -p ultrond --test live_memory_acceptance -- --ignored live_claude_memory_tool_roundtrip --nocapture
//! cargo test -p ultrond --test live_memory_acceptance -- --ignored live_codex_memory_tool_roundtrip --nocapture
//! ```
//!
//! Her test yalnız sentetik veriyle geçici `ULTRON_HOME` + benzersiz `ULTRON_PIPE_NAME` + geçici
//! kasa kullanır; süreç ortamına bu değişkenleri yazar, bu yüzden testler bir kilitle sıralanır.
//! Gerçek kullanıcı kasası/DB'si okunmaz. Motor CLI'ı yoksa test açık mesajla atlanır; `ultron.exe` yoksa panik eder.
//! Not: Codex, MCP alt sürecine yalnız bildirilen ortam değişkenlerini (`ULTRON_TURN_TOKEN`)
//! iletir; `ULTRON_HOME`/`ULTRON_PIPE_NAME` iletilmezse araç "kullanılamıyor" döner ve test bunu
//! açık bir hata mesajıyla bildirir.

mod common;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{config_without_agy, paths_in, unique_pipe};
use serde_json::Value;
use tokio::sync::Mutex as AsyncMutex;
use ultron_core::ipc::{Client, Request, Response};
use ultron_core::memory::{MemoryCaptureRequest, MemoryItemDetail, MemoryPatch, MemoryUpdateRequest, Visibility};
use ultron_core::{Config, EngineId, turn_grant};
use ultrond::server::{self, ServerConfig};

/// Ortam değişkeni yazan testleri sıralar.
static ENV_LOCK: AsyncMutex<()> = AsyncMutex::const_new(());
const TURN_TIMEOUT: Duration = Duration::from_secs(180);

fn current_exe_dir() -> PathBuf {
    std::env::current_exe().unwrap().parent().unwrap().to_path_buf()
}

/// `ultron.exe`'yi (cargo build -p ultron çıktısı) bulur ve test ikilisinin yanına koyar: motor
/// sürücüleri harness ikilisini `current_exe()` yanında arar. Yeni cargo yapı dizini düzeninde test
/// ikilisi `target/<profil>/build/...` altında olabilir; bu yüzden tüm üst dizinler, sonra
/// `CARGO_TARGET_DIR` ve manifest yolundan türetilen `target/<profil>` denenir.
fn locate_built_ultron() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    if let Some(found) = exe.ancestors().skip(1).map(|d| d.join("ultron.exe")).find(|p| p.is_file()) {
        return Some(found);
    }
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..").join("target"));
    ["debug", "release"].iter().map(|p| target.join(p).join("ultron.exe")).find(|p| p.is_file())
}

fn stage_ultron_exe() -> PathBuf {
    let beside = current_exe_dir().join("ultron.exe");
    if beside.is_file() {
        return beside;
    }
    let built = locate_built_ultron().expect("ultron.exe bulunamadı; önce `cargo build -p ultron` çalıştırın");
    std::fs::copy(&built, &beside).unwrap_or_else(|e| panic!("ultron.exe kopyalanamadı: {e}"));
    beside
}

fn cli_installed(id: EngineId, cfg: &Config) -> bool {
    let Some(engine) = cfg.engines.iter().find(|e| e.id == id) else { return false };
    let Ok(program) = ultron_core::engine::runner::resolve_binary(&engine.binary) else { return false };
    std::process::Command::new(program)
        .arg("--version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn hex(n: usize) -> String {
    uuid::Uuid::new_v4().simple().to_string()[..n].to_string()
}

fn find_note(dir: &Path, id: &str) -> Option<PathBuf> {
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

fn count_files(dir: &Path) -> usize {
    std::fs::read_dir(dir)
        .map(|r| {
            r.filter_map(Result::ok)
                .map(|e| if e.path().is_dir() { count_files(&e.path()) } else { 1 })
                .sum()
        })
        .unwrap_or(0)
}

async fn call(c: &mut Client, req: Request) -> Value {
    c.send(&req).await.unwrap();
    match tokio::time::timeout(Duration::from_secs(20), c.next()).await.unwrap().unwrap() {
        Some(Response::Ok { data }) => data,
        other => panic!("beklenmeyen yanıt: {other:?}"),
    }
}

async fn roundtrip(engine: EngineId, label: &str) {
    let _guard = ENV_LOCK.lock().await;
    let mut cfg = config_without_agy();
    for e in cfg.engines.iter_mut() {
        if e.id == EngineId::Claude {
            e.model = Some("haiku".into());
        }
        if e.id == EngineId::Codex {
            e.model = Some("gpt-6.1-sol".into());
        }
    }
    if !cli_installed(engine, &cfg) {
        eprintln!("ATLANDI: {label} CLI ikilisi kurulu değil");
        return;
    }
    stage_ultron_exe();

    let tmp = tempfile::tempdir().unwrap();
    let paths = paths_in(tmp.path());
    let vault = tmp.path().join("brain");
    let cwd = common::abs_dir(tmp.path());
    let quota = tmp.path().join("quota");
    let pipe = unique_pipe();
    // SAFETY: yalnız ENV_LOCK altında, bu test ikilisinin tek yazıcısı olarak.
    unsafe {
        std::env::set_var("ULTRON_HOME", &paths.root);
        std::env::set_var("ULTRON_PIPE_NAME", &pipe);
        std::env::set_var("ULTRON_QUOTA_HOME", &quota);
    }
    cfg.memory.vault_path = Some(vault.to_string_lossy().into_owned());
    let h = server::start(ServerConfig {
        paths: paths.clone(),
        pipe_name: pipe,
        cfg: cfg.clone(),
        engines: ultrond::build_engines(&cfg),
    })
    .await
    .unwrap();

    // Tek sentetik paylaşımlı+uzak not. Arama sözcüğü iki parçadan birleşir: prompt'taki parçalar
    // tek başına FTS'e uymaz, böylece not prompt'a girmez ve motor aracı çağırmak zorunda kalır.
    let (part_a, part_b) = (format!("kuvars{}", hex(6)), format!("erik{}", hex(6)));
    let marker = format!("ULTRONMARK{}", hex(12).to_uppercase());
    let mut admin = Client::connect(h.pipe_name(), h.approver_token()).await.unwrap();
    let d: MemoryItemDetail = serde_json::from_value(
        call(
            &mut admin,
            Request::MemoryCapture(MemoryCaptureRequest {
                request_id: "live-mem-1".into(),
                text: format!("{part_a}{part_b} kayit kodu {}", marker.to_lowercase()),
                title: Some("Sentetik canli not".into()),
                project: None,
                tags: vec![],
                chat_ref: None,
            }),
        )
        .await,
    )
    .unwrap();
    let d: MemoryItemDetail = serde_json::from_value(
        call(
            &mut admin,
            Request::MemoryUpdate(MemoryUpdateRequest {
                request_id: "live-mem-1-share".into(),
                id: d.item.id.clone(),
                expected_revision: d.item.revision,
                patch: MemoryPatch { visibility: Some(Visibility::Shared), remote_allowed: Some(true), ..MemoryPatch::default() },
            }),
        )
        .await,
    )
    .unwrap();
    let note = find_note(&vault, &d.item.id.to_string()).expect("not dosyası");
    let (bytes_before, files_before) = (std::fs::read(&note).unwrap(), count_files(&vault));

    // Not gövdesi kodu küçük harfle tutar (FTS katlaması); motordan büyük harfle yazması istenir.
    let prompt = format!(
        "Call your memory_search tool once with the single query word made by joining \"{part_a}\" and \"{part_b}\" with no space. \
         Reply with only the uppercase form of the code found in the note."
    );
    let mut c = Client::connect(h.pipe_name(), h.token()).await.unwrap();
    let mut req = common::send_req(&cwd, None, &prompt);
    if let Request::Send { engine: e, .. } = &mut req {
        *e = Some(engine);
    }
    c.send(&req).await.unwrap();
    let observed: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let mut chat = String::new();
    let mut poller = None;
    let finish = async {
        loop {
            match c.next().await.unwrap().expect("akış kapandı") {
                Response::Ok { data } => {
                    if let Some(id) = data.get("chat_id").and_then(Value::as_str) {
                        chat = id.to_string();
                        let (id, slot) = (id.to_string(), observed.clone());
                        poller = Some(tokio::spawn(async move {
                            loop {
                                if let Some(t) = turn_grant::token_for_chat(&id) {
                                    *slot.lock().unwrap() = Some(t);
                                }
                                tokio::time::sleep(Duration::from_millis(50)).await;
                            }
                        }));
                    }
                    if data.get("done").is_some() {
                        break;
                    }
                }
                Response::Error { message } => panic!("tur hatası: {message}"),
                Response::Event(_) => {}
            }
        }
    };
    tokio::time::timeout(TURN_TIMEOUT, finish).await.expect("tur zaman aşımı (180 sn)");
    if let Some(p) = poller {
        p.abort();
    }

    let events = ultron_core::Db::open(&paths.db).unwrap().events_tail(&chat, 500).unwrap();
    let dump = serde_json::to_string(&events).unwrap();
    let answer: String = events
        .iter()
        .filter(|e| e.kind == "assistant_text")
        .filter_map(|e| e.payload.get("text").and_then(Value::as_str))
        .collect();

    // (a) araç çağrısı olayı
    let tool_called = events.iter().any(|e| {
        e.kind == "tool_call"
            && e.payload.get("tool").and_then(Value::as_str).is_some_and(|t| t.contains("ultron_memory") && t.contains("memory_search"))
    });
    assert!(tool_called, "{label}: ultron_memory memory_search araç çağrısı olayı yok; olaylar: {dump}");
    // (b) nihai cevap işareti içerir
    assert!(
        answer.to_uppercase().contains(&marker),
        "{label}: cevap işareti içermiyor (araç 'kullanılamıyor' dönmüş olabilir: ULTRON_HOME/ULTRON_PIPE_NAME MCP alt sürecine ulaşmamış olabilir). cevap: {answer}"
    );
    // (c) tur belirteci olay günlüğüne/cevaba sızmadı
    let token = observed.lock().unwrap().clone().expect("tur belirteci gözlenemedi (tur çok kısa sürdü?)");
    assert!(!dump.contains(&token) && !answer.contains(&token), "{label}: tur belirteci olay günlüğünde/cevapta");
    // (d) kasa dosyası ve düzeni değişmedi
    assert_eq!(std::fs::read(&note).unwrap(), bytes_before, "{label}: not dosyası değişti");
    assert_eq!(count_files(&vault), files_before, "{label}: kasada dosya sayısı değişti");

    drop((c, admin));
    h.shutdown().await;
}

#[tokio::test]
#[ignore = "canlı: gerçek claude turu, kota harcar"]
async fn live_claude_memory_tool_roundtrip() {
    roundtrip(EngineId::Claude, "claude").await;
}

#[tokio::test]
#[ignore = "canlı: gerçek codex turu, kota harcar"]
async fn live_codex_memory_tool_roundtrip() {
    roundtrip(EngineId::Codex, "codex").await;
}
