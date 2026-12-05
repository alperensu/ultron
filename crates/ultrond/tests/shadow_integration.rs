//! Aşama 5a Task 8: gölge onay ölçümü gerçek `server::start` ile. Sahte Ollaya sürücüsü
//! (`test-hooks`); gerçek Ollaya çağrılmaz. Puan yalnız gözlemdir.
#![cfg(feature = "test-hooks")]

mod common;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use common::{config_without_agy, fake_engines, paths_in, unique_pipe};
use serde_json::Value;
use ultron_core::ipc::{Client, Request, Response};
use ultron_core::policy::Action;
use ultron_core::{EngineId, Paths};
use ultrond::approval_shadow::{RunFuture, ScoreError, ShadowRunner};
use ultrond::server::{self, SHADOW_RUNNER, ServerConfig, ServerHandle};

struct Fake(Result<&'static str, ScoreError>);

impl ShadowRunner for Fake {
    fn run<'a>(&'a self, _exe: &'a Path, _args: &'a [String], _stdin: &'a str) -> RunFuture<'a> {
        let result = self.0.map(|s| s.as_bytes().to_vec());
        Box::pin(async move { result })
    }
}

const HIGH: &str = r#"{"answers":{"q1":{"noul":0.99}},"total_duration":2000000}"#;

async fn start(paths: &Paths, tmp: &Path, runner: Fake) -> ServerHandle {
    let exe = tmp.join("sahte-ollaya.exe");
    std::fs::write(&exe, b"sentetik").unwrap();
    SHADOW_RUNNER.lock().unwrap().push((paths.root.clone(), Arc::new(runner)));
    let mut cfg = config_without_agy();
    cfg.approvals.shadow_ollaya_path = Some(exe.to_string_lossy().into_owned());
    server::start(ServerConfig {
        paths: paths.clone(),
        pipe_name: unique_pipe(),
        cfg,
        engines: fake_engines(&paths.root, &[common::STARTED, common::REPLY, common::DONE]),
    })
    .await
    .unwrap()
}

async fn call(c: &mut Client, req: Request) -> Value {
    c.send(&req).await.unwrap();
    match tokio::time::timeout(Duration::from_secs(20), c.next()).await.unwrap().unwrap() {
        Some(Response::Ok { data }) => data,
        other => panic!("beklenmeyen yanıt: {other:?}"),
    }
}

async fn pending(admin: &mut Client) -> Option<Value> {
    let data = call(admin, Request::ListApprovals { status: Some(ultron_core::db::approvals::ApprovalStatus::Pending), limit: None, cursor: None }).await;
    data["approvals"].as_array().and_then(|a| a.first().cloned())
}

async fn ask(h: &ServerHandle, cwd: &Path, command: &str) -> tokio::task::JoinHandle<Value> {
    let (pipe, token) = (h.pipe_name().to_string(), h.token().to_string());
    let cwd = cwd.to_path_buf();
    let command = command.to_string();
    tokio::spawn(async move {
        let mut c = Client::connect(&pipe, &token).await.unwrap();
        call(
            &mut c,
            Request::PolicyCheck {
                action: if command.is_empty() { Action::FileWrite { path: cwd.join("..").join("ultron").join("run").join("x.txt") } } else { Action::Shell { command, cwd } },
                chat_id: None,
                engine: EngineId::Claude,
                wait_secs: 30,
            },
        )
        .await
    })
}

#[tokio::test]
async fn high_shadow_score_never_resolves_the_approval_and_is_reported() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = paths_in(tmp.path());
    let h = start(&paths, tmp.path(), Fake(Ok(HIGH))).await;
    let mut admin = Client::connect(h.pipe_name(), h.approver_token()).await.unwrap();
    let waiting = ask(&h, &common::abs_dir(tmp.path()), "rm synthetic.txt").await;
    // Puan yazılana kadar bekle (arka plan).
    let mut row = None;
    for _ in 0..100 {
        if let Some(r) = pending(&mut admin).await && !r["shadow"].is_null() {
            row = Some(r);
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let row = match row { Some(r) => r, None => panic!("gölge puan yazılmalı; bitti={} {:?}", waiting.is_finished(), if waiting.is_finished() { Some(waiting.await) } else { None }) };
    assert_eq!(row["status"], "pending", "yüksek puan onayı çözmez");
    assert!(row["shadow"]["p_safe"].as_f64().unwrap() > 0.9);
    assert!(!waiting.is_finished(), "tool insan çözene kadar çalışmaz");
    let id = row["id"].as_str().unwrap().to_string();
    call(&mut admin, Request::ResolveApproval { id: id.clone(), approve: false, by: "desktop".into() }).await;
    let decision = waiting.await.unwrap();
    assert!(decision["decision"].get("Deny").is_some(), "{decision}");

    // Rapor gerçek daemon verisinden: bir Ask, ölçülmüş, uyumsuz (model güvenli, insan reddetti).
    let report = call(&mut admin, Request::ApprovalsShadowReport { since_days: Some(1), from: None, to: None }).await;
    assert_eq!(report["total_asks"], 1);
    assert_eq!(report["scored"], 1);
    assert_eq!(report["false_safe"], 1);
    drop(admin);
    h.shutdown().await;
}

#[tokio::test]
async fn unavailable_measurement_does_not_change_approval_outcome() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = paths_in(tmp.path());
    let h = start(&paths, tmp.path(), Fake(Err(ScoreError::Spawn))).await;
    let mut admin = Client::connect(h.pipe_name(), h.approver_token()).await.unwrap();
    let waiting = ask(&h, &common::abs_dir(tmp.path()), "").await;
    let mut row = None;
    for _ in 0..100 {
        if let Some(r) = pending(&mut admin).await {
            row = Some(r);
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let row = match row { Some(r) => r, None => panic!("onay yok: {:?}", if waiting.is_finished() { Some(waiting.await) } else { None }) };
    assert!(row["shadow"].is_null(), "ölçüm yok: null");
    call(&mut admin, Request::ResolveApproval { id: row["id"].as_str().unwrap().into(), approve: true, by: "desktop".into() }).await;
    let decision = waiting.await.unwrap();
    assert_eq!(decision["decision"], "Allow");
    drop(admin);
    h.shutdown().await;
}
