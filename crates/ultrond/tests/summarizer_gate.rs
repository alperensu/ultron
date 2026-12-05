//! Aşama 5a Task 8: özetleyici bloklu iken Send tamamlanır; serbest kalınca durum güncellenir;
//! kapanış işçiyi iptal eder. Sahte özetleyici (`test-hooks`); gerçek model çağrılmaz.
#![cfg(feature = "test-hooks")]

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::{config_without_agy, fake_engines, paths_in, unique_pipe};
use serde_json::Value;
use tokio::sync::Notify;
use ultron_core::db::StoredEvent;
use ultron_core::ipc::{Client, Request, Response};
use ultron_core::summarizer::{DigestFuture, SummaryFuture, SummaryPatch, Summarizer};
use ultron_core::workstate::WorkState;
use ultrond::server::{self, SUMMARIZER, ServerConfig};

struct Gated {
    entered: Arc<Notify>,
    release: Arc<Notify>,
}

impl Summarizer for Gated {
    fn refresh<'a>(&'a self, _s: &'a WorkState, _r: &'a [StoredEvent]) -> SummaryFuture<'a> {
        Box::pin(async { Ok(SummaryPatch::default()) })
    }
    fn digest<'a>(&'a self, _s: &'a WorkState, _r: &'a [StoredEvent]) -> DigestFuture<'a> {
        Box::pin(async move {
            self.entered.notify_one();
            self.release.notified().await;
            Ok(ultron_core::summarizer::Digest { engine: "claude-haiku", ..Default::default() })
        })
    }
    fn kind(&self) -> &'static str {
        "claude-haiku"
    }
}

async fn status(h: &server::ServerHandle, chat: &str) -> Value {
    let mut c = Client::connect(h.pipe_name(), h.token()).await.unwrap();
    c.send(&Request::GetChat { chat_id: chat.into() }).await.unwrap();
    match c.next().await.unwrap().unwrap() {
        Response::Ok { data } => data["chat"]["work_state"].clone(),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn blocked_summarizer_never_blocks_send_and_release_updates_status() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = paths_in(tmp.path());
    let (entered, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    {
        let (e, r) = (entered.clone(), release.clone());
        SUMMARIZER.lock().unwrap().push((
            paths.root.clone(),
            Arc::new(move || Box::new(Gated { entered: e.clone(), release: r.clone() }) as Box<dyn Summarizer>),
        ));
    }
    let h = server::start(ServerConfig {
        paths: paths.clone(),
        pipe_name: unique_pipe(),
        cfg: config_without_agy(),
        engines: fake_engines(&paths.root, &[common::STARTED, common::REPLY, common::DONE]),
    })
    .await
    .unwrap();
    let cwd = common::abs_dir(tmp.path());
    let mut c = Client::connect(h.pipe_name(), h.token()).await.unwrap();
    c.send(&common::send_req(&cwd, None, "merhaba")).await.unwrap();
    let mut chat = String::new();
    loop {
        match tokio::time::timeout(Duration::from_secs(30), c.next()).await.expect("Send tamamlanmalı").unwrap().unwrap() {
            Response::Ok { data } => {
                if let Some(id) = data.get("chat_id").and_then(Value::as_str) {
                    chat = id.into();
                }
                if data.get("done").is_some() {
                    break;
                }
            }
            Response::Error { message } => panic!("{message}"),
            Response::Event(_) => {}
        }
    }
    tokio::time::timeout(Duration::from_secs(10), entered.notified()).await.expect("işçi özetleyiciye girmeli");
    assert_eq!(status(&h, &chat).await["summary_status"], "pending");
    release.notify_one();
    let mut engine = Value::Null;
    for _ in 0..100 {
        let s = status(&h, &chat).await;
        if s["summary_status"] == "ok" {
            engine = s["summary_engine"].clone();
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(engine, "claude-haiku");
    drop(c);
    tokio::time::timeout(Duration::from_secs(20), h.shutdown()).await.expect("kapanış zaman aşımına uğramamalı");
}

#[tokio::test]
async fn shutdown_completes_while_summarizer_is_blocked() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = paths_in(tmp.path());
    let (entered, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    {
        let (e, r) = (entered.clone(), release.clone());
        SUMMARIZER.lock().unwrap().push((
            paths.root.clone(),
            Arc::new(move || Box::new(Gated { entered: e.clone(), release: r.clone() }) as Box<dyn Summarizer>),
        ));
    }
    let h = server::start(ServerConfig {
        paths: paths.clone(),
        pipe_name: unique_pipe(),
        cfg: config_without_agy(),
        engines: fake_engines(&paths.root, &[common::STARTED, common::REPLY, common::DONE]),
    })
    .await
    .unwrap();
    let cwd = common::abs_dir(tmp.path());
    let mut c = Client::connect(h.pipe_name(), h.token()).await.unwrap();
    c.send(&common::send_req(&cwd, None, "merhaba")).await.unwrap();
    loop {
        match tokio::time::timeout(Duration::from_secs(30), c.next()).await.unwrap().unwrap().unwrap() {
            Response::Ok { data } if data.get("done").is_some() => break,
            _ => {}
        }
    }
    tokio::time::timeout(Duration::from_secs(10), entered.notified()).await.unwrap();
    drop(c);
    // Özetleyici hâlâ bloklu: işçi iptal edilir, kapanış sınırlı sürede biter.
    tokio::time::timeout(Duration::from_secs(20), h.shutdown()).await.expect("kapanış takılmamalı");
}
