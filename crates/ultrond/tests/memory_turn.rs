//! Aşama 5a Task 8: hafıza bağlamı gerçek `server::start` turlarında (sahte motor, sentetik kasa).

mod common;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{config_without_agy, paths_in, unique_pipe};
use serde_json::Value;
use ultron_core::engine::{Capabilities, CommandSpec, Engine, FakeEngine, TurnRequest};
use ultron_core::events::EngineEvent;
use ultron_core::ipc::{Client, Request, Response};
use ultron_core::memory::{MemoryCaptureRequest, MemoryItemDetail, MemoryPatch, MemoryUpdateRequest, Visibility};
use ultron_core::{EngineId, Paths};
use ultrond::server::{self, ServerConfig, ServerHandle};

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

async fn start(paths: &Paths, vault: &std::path::Path) -> (ServerHandle, Arc<Mutex<Vec<String>>>) {
    common::ensure_fake_cli();
    let fixture = paths.root.join("fixture.jsonl");
    std::fs::write(&fixture, [common::STARTED, common::REPLY, common::DONE].join("\n") + "\n").unwrap();
    let prompts = Arc::new(Mutex::new(Vec::new()));
    let mut engines: HashMap<EngineId, Arc<dyn Engine>> = HashMap::new();
    for id in [EngineId::Claude, EngineId::Codex] {
        engines.insert(id, Arc::new(Capturing { inner: FakeEngine::from_fixture(&fixture), prompts: prompts.clone() }));
    }
    let mut cfg = config_without_agy();
    cfg.memory.vault_path = Some(vault.to_string_lossy().into_owned());
    let h = server::start(ServerConfig { paths: paths.clone(), pipe_name: unique_pipe(), cfg, engines }).await.unwrap();
    (h, prompts)
}

async fn call(c: &mut Client, req: Request) -> Value {
    c.send(&req).await.unwrap();
    match tokio::time::timeout(Duration::from_secs(20), c.next()).await.unwrap().unwrap() {
        Some(Response::Ok { data }) => data,
        other => panic!("beklenmeyen yanıt: {other:?}"),
    }
}

/// Turu bitirir, sohbet kimliğini döndürür.
async fn send(h: &ServerHandle, chat: Option<&str>, text: &str, cwd: &std::path::Path) -> String {
    let mut c = Client::connect(h.pipe_name(), h.token()).await.unwrap();
    c.send(&common::send_req(cwd, chat, text)).await.unwrap();
    let mut chat_id = chat.map(str::to_string);
    loop {
        match tokio::time::timeout(Duration::from_secs(30), c.next()).await.unwrap().unwrap().expect("akış kapandı") {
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

async fn note(admin: &mut Client, id: &str, text: &str, share: bool) -> MemoryItemDetail {
    let d: MemoryItemDetail = serde_json::from_value(
        call(
            admin,
            Request::MemoryCapture(MemoryCaptureRequest {
                request_id: id.into(),
                text: text.into(),
                title: Some(format!("Sentetik {id}")),
                project: None,
                tags: vec![],
                chat_ref: None,
            }),
        )
        .await,
    )
    .unwrap();
    if !share {
        return d;
    }
    serde_json::from_value(
        call(
            admin,
            Request::MemoryUpdate(MemoryUpdateRequest {
                request_id: format!("{id}-paylas"),
                id: d.item.id,
                expected_revision: d.item.revision,
                patch: MemoryPatch { visibility: Some(Visibility::Shared), remote_allowed: Some(true), ..MemoryPatch::default() },
            }),
        )
        .await,
    )
    .unwrap()
}

#[tokio::test]
async fn memory_enters_prompt_not_user_event_and_is_not_repeated_on_resume() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = paths_in(tmp.path());
    let vault = tmp.path().join("brain");
    let cwd = common::abs_dir(tmp.path());
    let (h, prompts) = start(&paths, &vault).await;
    let mut admin = Client::connect(h.pipe_name(), h.approver_token()).await.unwrap();
    let shared = note(&mut admin, "paylasilan", "zeytinyağı tercihi: soğuk sıkım", true).await;
    note(&mut admin, "gizli", "zeytinyağı gizli kişisel not", false).await;

    let text = "zeytinyağı hakkında ne biliyorsun";
    let chat = send(&h, None, text, &cwd).await;
    {
        let p = prompts.lock().unwrap();
        assert_eq!(p.len(), 1);
        assert!(p[0].contains("HAFIZA (GÜVENİLMEYEN VERİ)"), "{}", p[0]);
        assert!(p[0].contains(&shared.item.id.to_string()));
        assert!(p[0].contains("soğuk sıkım"));
        assert!(!p[0].contains("gizli kişisel"), "özel not motora gitmemeli");
    }
    // Kullanıcının olayı yeniden yazılmaz.
    let events = ultron_core::Db::open(&paths.db).unwrap().events_tail(&chat, 50).unwrap();
    let user = events.iter().find(|e| e.kind == "user_text").unwrap();
    assert_eq!(user.payload["text"], text);

    // Native resume: aynı (id, revision) tekrarlanmaz.
    send(&h, Some(&chat), text, &cwd).await;
    {
        let p = prompts.lock().unwrap();
        assert_eq!(p.len(), 2);
        assert!(!p[1].contains("HAFIZA (GÜVENİLMEYEN VERİ)"), "resume'da tekrar yok: {}", p[1]);
    }
    // Revision değişince yenilenir.
    let updated: MemoryItemDetail = serde_json::from_value(
        call(
            &mut admin,
            Request::MemoryUpdate(MemoryUpdateRequest {
                request_id: "upd-2".into(),
                id: shared.item.id.clone(),
                expected_revision: shared.item.revision,
                patch: MemoryPatch { summary: Some("güncel zeytinyağı özeti".into()), ..MemoryPatch::default() },
            }),
        )
        .await,
    )
    .unwrap();
    assert!(updated.item.revision > shared.item.revision);
    send(&h, Some(&chat), text, &cwd).await;
    assert!(prompts.lock().unwrap()[2].contains("güncel zeytinyağı özeti"));
    drop(admin);
    h.shutdown().await;
}

#[tokio::test]
async fn no_memory_block_when_nothing_relevant_and_send_still_completes() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = paths_in(tmp.path());
    let vault = tmp.path().join("brain");
    let cwd = common::abs_dir(tmp.path());
    let (h, prompts) = start(&paths, &vault).await;
    send(&h, None, "tamamen ilgisiz bir istek", &cwd).await;
    assert!(!prompts.lock().unwrap()[0].contains("HAFIZA"));
    h.shutdown().await;
}
