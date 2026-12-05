//! Aşama 5a Task 8: gerçek `server::start` + sentetik kasa ile hafıza IPC'si. Yalnız sentetik
//! veri, geçici dizinler; gerçek kullanıcı kasası/yapılandırması kullanılmaz.

mod common;

use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::Utc;
use common::{config_without_agy, fake_engines, paths_in, unique_pipe};
use serde_json::Value;
use ultron_core::db::{Db, StoredEvent};
use ultron_core::events::EngineEvent;
use ultron_core::ipc::{Client, Request, Response};
use ultron_core::memory::suggestions::store_candidates;
use ultron_core::memory::{
    MemoryCaptureRequest, MemoryId, MemoryItemDetail, MemoryItemView, MemoryPage, MemoryPatch, MemorySearchHit,
    MemorySuggestion, MemoryUpdateRequest, SuggestionStatus, Visibility,
};
use ultron_core::policy::{Action, Decision, PolicyConfig, PolicyContext, evaluate};
use ultron_core::summarizer::RawCandidate;
use ultron_core::{Config, Paths, turn_grant};
use ultrond::server::{self, ServerConfig, ServerHandle};

fn cfg_with_vault(vault: &Path) -> Config {
    let mut cfg = config_without_agy();
    cfg.memory.vault_path = Some(vault.to_string_lossy().into_owned());
    cfg
}

async fn start(paths: &Paths, cfg: Config) -> ServerHandle {
    server::start(ServerConfig {
        paths: paths.clone(),
        pipe_name: unique_pipe(),
        cfg,
        engines: fake_engines(&paths.root, &[common::STARTED, common::REPLY, common::DONE]),
    })
    .await
    .unwrap()
}

async fn approver(h: &ServerHandle) -> Client {
    Client::connect(h.pipe_name(), h.approver_token()).await.unwrap()
}

async fn call(c: &mut Client, req: Request) -> Result<Value, String> {
    c.send(&req).await.unwrap();
    match tokio::time::timeout(Duration::from_secs(20), c.next()).await.expect("zaman aşımı").unwrap() {
        Some(Response::Ok { data }) => Ok(data),
        Some(Response::Error { message }) => Err(message),
        other => panic!("beklenmeyen yanıt: {other:?}"),
    }
}

fn setup() -> (tempfile::TempDir, Paths, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().to_path_buf();
    let paths = paths_in(&base);
    let vault = base.join("brain");
    (tmp, paths, vault)
}

fn capture_req(id: &str, text: &str) -> MemoryCaptureRequest {
    MemoryCaptureRequest {
        request_id: id.into(),
        text: text.into(),
        title: Some("Sentetik kahve tercihi".into()),
        project: None,
        tags: vec![],
        chat_ref: None,
    }
}

fn stored(seq: i64, ev: EngineEvent) -> StoredEvent {
    let payload = serde_json::to_value(&ev).unwrap();
    let kind = payload["type"].as_str().unwrap().to_string();
    StoredEvent { id: format!("e{seq}"), chat_id: "chat-api".into(), session_id: None, seq, ts: Utc::now(), kind, payload }
}

#[tokio::test]
async fn capture_search_get_pending_suggestion_accept_and_restart() {
    let (_tmp, paths, vault) = setup();
    // Bekleyen öneri, daemon başlamadan sentetik olarak kalıcı kuyruğa konur.
    {
        let db = Db::open(&paths.db).unwrap();
        db.insert_chat("chat-api", None, "test", Utc::now()).unwrap();
        let events = vec![
            stored(1, EngineEvent::UserText { text: "Bundan sonra sentetik kural geçerli".into() }),
            stored(2, EngineEvent::AssistantText { text: "Tamam".into() }),
        ];
        for ev in &events {
            db.insert_event(ev).unwrap();
        }
        let raw = RawCandidate {
            memory_type: Some("rule".into()),
            title: Some("Sentetik kural".into()),
            summary: Some("kural özeti".into()),
            body: Some("kural gövdesi".into()),
            tags: Some(vec!["test".into()]),
            source_seq: Some(vec![1]),
        };
        assert_eq!(store_candidates(&db, "chat-api", "turn-1", 2, &events, &[raw]).unwrap().stored, 1);
    }
    let h = start(&paths, cfg_with_vault(&vault)).await;
    let mut c = approver(&h).await;

    // capture -> search -> get
    let detail: MemoryItemDetail =
        serde_json::from_value(call(&mut c, Request::MemoryCapture(capture_req("cap-1", "Sentetik kahve notu: sade kahve"))).await.unwrap())
            .unwrap();
    let page: MemoryPage<MemorySearchHit> = serde_json::from_value(
        call(&mut c, Request::MemorySearch { query: "kahve".into(), project: None, limit: None }).await.unwrap(),
    )
    .unwrap();
    assert!(page.items.iter().any(|hit| hit.item.id == detail.item.id));
    let got: MemoryItemDetail =
        serde_json::from_value(call(&mut c, Request::MemoryGet { id: detail.item.id.clone() }).await.unwrap()).unwrap();
    assert!(got.body.contains("sade kahve"));
    let list: MemoryPage<MemoryItemView> = serde_json::from_value(
        call(&mut c, Request::MemoryList { cursor: None, limit: None, project: None, memory_type: None }).await.unwrap(),
    )
    .unwrap();
    assert!(list.items.iter().any(|item| item.id == detail.item.id));

    // bekleyen öneri -> onay
    let pending: MemoryPage<MemorySuggestion> = serde_json::from_value(
        call(&mut c, Request::MemorySuggestions { status: Some(SuggestionStatus::Pending), cursor: None, limit: None })
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(pending.items.len(), 1);
    let suggestion = pending.items[0].clone();
    let before_files = std::fs::read_dir(vault.join("rules")).map(|d| d.count()).unwrap_or(0);
    let resolved: MemorySuggestion = serde_json::from_value(
        call(
            &mut c,
            Request::MemoryResolveSuggestion {
                request_id: "res-1".into(),
                id: suggestion.id.clone(),
                accept: true,
                expected_candidate_hash: suggestion.candidate_hash.clone(),
            },
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(resolved.status, SuggestionStatus::Accepted);
    let _ = before_files;

    // refresh dış değişiklik taramasını (Degraded-tolerant) çalıştırır
    assert!(call(&mut c, Request::MemoryRefresh { request_id: "refresh-1".into() }).await.is_ok());
    // gölge rapor: gerçek (boş) rapor, NotImplemented değil
    let report = call(&mut c, Request::ApprovalsShadowReport { since_days: None, from: None, to: None }).await.unwrap();
    assert_eq!(report["total_asks"], 0);

    drop(c);
    h.shutdown().await;

    // restart: kalıcı durum ve kasa dosyaları korunur; öneri kararı ilk karar olarak kalır
    let h = start(&paths, cfg_with_vault(&vault)).await;
    let mut c = approver(&h).await;
    let page: MemoryPage<MemorySearchHit> = serde_json::from_value(
        call(&mut c, Request::MemorySearch { query: "kahve".into(), project: None, limit: None }).await.unwrap(),
    )
    .unwrap();
    assert!(page.items.iter().any(|hit| hit.item.id == detail.item.id));
    let accepted: MemoryPage<MemorySuggestion> = serde_json::from_value(
        call(&mut c, Request::MemorySuggestions { status: Some(SuggestionStatus::Accepted), cursor: None, limit: None })
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(accepted.items.len(), 1);
    drop(c);
    h.shutdown().await;
}

#[tokio::test]
async fn auth_matrix_requester_approver_and_engine_token() {
    let (_tmp, paths, vault) = setup();
    let h = start(&paths, cfg_with_vault(&vault)).await;
    let mut admin = approver(&h).await;
    let shared: MemoryItemDetail =
        serde_json::from_value(call(&mut admin, Request::MemoryCapture(capture_req("cap-a", "Sentetik paylaşılan zeytin notu"))).await.unwrap())
            .unwrap();
    let shared: MemoryItemDetail = serde_json::from_value(
        call(
            &mut admin,
            Request::MemoryUpdate(MemoryUpdateRequest {
                request_id: "upd-a".into(),
                id: shared.item.id.clone(),
                expected_revision: shared.item.revision,
                patch: MemoryPatch { visibility: Some(Visibility::Shared), remote_allowed: Some(true), ..MemoryPatch::default() },
            }),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    let private: MemoryItemDetail = serde_json::from_value(
        call(&mut admin, Request::MemoryCapture(capture_req("cap-b", "Sentetik gizli zeytin notu"))).await.unwrap(),
    )
    .unwrap();

    // Requester rolü masaüstü işlemlerinin hiçbirini yapamaz.
    let mut requester = Client::connect(h.pipe_name(), h.token()).await.unwrap();
    let id = MemoryId::new();
    let denied = [
        Request::MemoryList { cursor: None, limit: None, project: None, memory_type: None },
        Request::MemoryGet { id: id.clone() },
        Request::MemorySearch { query: "zeytin".into(), project: None, limit: None },
        Request::MemoryCapture(capture_req("cap-r", "x")),
        Request::MemoryRefresh { request_id: "ref-r".into() },
        Request::MemoryProblems,
        Request::MemorySuggestions { status: None, cursor: None, limit: None },
        Request::ApprovalsShadowReport { since_days: None, from: None, to: None },
    ];
    for req in denied {
        assert_eq!(call(&mut requester, req).await.unwrap_err(), "yetkisiz: onaylayıcı rolü gerekli");
    }

    // Tur belirteci yok/eski/uydurma: ayrıntı sızmadan hata.
    for token in ["", "uydurma-belirteç", "0123456789abcdef"] {
        let err = call(&mut requester, Request::MemoryToolSearch { token: token.into(), query: "zeytin".into(), limit: None })
            .await
            .unwrap_err();
        assert!(!err.contains("zeytin") && !err.contains("onaylayıcı"), "{err}");
    }

    // Canlı tur belirteci: requester yalnız paylaşılan (remote_allowed) notu görür.
    let cwd = tempfile::tempdir().unwrap();
    let grant = turn_grant::issue("memory-api-chat-1", cwd.path());
    let ctx = call(
        &mut requester,
        Request::MemoryToolSearch { token: grant.token().into(), query: "zeytin".into(), limit: Some(5) },
    )
    .await
    .unwrap();
    let ids: Vec<String> = ctx["items"].as_array().unwrap().iter().map(|i| i["item_id"].to_string()).collect();
    assert!(ids.iter().any(|i| i.contains(&shared.item.id.to_string())), "{ids:?}");
    assert!(!ids.iter().any(|i| i.contains(&private.item.id.to_string())), "{ids:?}");
    // memory_get: görünmeyen not "bulunamadı" (CLI köprüsü boş sonuç sayar), var olan döner.
    let missing = call(&mut requester, Request::MemoryToolGet { token: grant.token().into(), id: private.item.id.clone() })
        .await
        .unwrap_err();
    assert_eq!(missing, "hafıza kaydı bulunamadı");
    assert!(call(&mut requester, Request::MemoryToolGet { token: grant.token().into(), id: shared.item.id.clone() }).await.is_ok());
    // Tur biter, belirteç geçersiz olur.
    let token = grant.token().to_string();
    drop(grant);
    assert!(call(&mut requester, Request::MemoryToolSearch { token, query: "zeytin".into(), limit: None }).await.is_err());
    drop(admin);
    h.shutdown().await;
}

#[tokio::test]
async fn memory_requests_are_validated_before_the_service_runs() {
    let (_tmp, paths, vault) = setup();
    let h = start(&paths, cfg_with_vault(&vault)).await;
    let mut c = approver(&h).await;
    let long = "x".repeat(5000);
    assert!(call(&mut c, Request::MemorySearch { query: long.clone(), project: None, limit: None }).await.is_err());
    assert!(call(&mut c, Request::MemorySearch { query: "a".into(), project: None, limit: Some(100_000) }).await.is_err());
    assert!(call(&mut c, Request::MemoryRefresh { request_id: "../kotu".into() }).await.is_err());
    assert!(call(&mut c, Request::MemoryChangesSince { cursor: Some(-1), limit: None }).await.is_err());
    assert!(call(&mut c, Request::MemoryChangesSince { cursor: Some(0), limit: Some(100_000) }).await.is_err());
    let base = call(&mut c, Request::MemoryChangesSince { cursor: None, limit: None }).await.unwrap();
    assert_eq!(base["changes"].as_array().unwrap().len(), 0);
    assert!(base["next_cursor"].is_i64());
    assert!(call(&mut c, Request::ApprovalsShadowReport { since_days: Some(0), from: None, to: None }).await.is_err());
    assert!(call(&mut c, Request::ApprovalsShadowReport { since_days: None, from: Some("2026/01/01".into()), to: None })
        .await
        .is_err());
    let err = call(&mut c, Request::MemoryToolSearch { token: "t".repeat(300), query: "a".into(), limit: None }).await.unwrap_err();
    assert!(!err.contains(&"t".repeat(300)));
    // Debug çıktıları belirteci ve sorguyu maskeler.
    let dbg = format!(
        "{:?} {:?}",
        Request::MemoryToolSearch { token: "gizli-belirtec".into(), query: "gizli-sorgu".into(), limit: None },
        Request::MemoryToolGet { token: "gizli-belirtec".into(), id: MemoryId::new() }
    );
    assert!(!dbg.contains("gizli-belirtec") && !dbg.contains("gizli-sorgu"), "{dbg}");
    drop(c);
    h.shutdown().await;
}

#[tokio::test]
async fn unavailable_vault_keeps_daemon_up_and_memory_requests_fail_closed() {
    let (_tmp, paths, _vault) = setup();
    // Durum dizinini kapsayan kasa yolu geçersizdir.
    let mut cfg = config_without_agy();
    cfg.memory.vault_path = Some(paths.root.to_string_lossy().into_owned());
    let h = start(&paths, cfg).await;
    let mut c = approver(&h).await;
    assert_eq!(
        call(&mut c, Request::MemorySearch { query: "a".into(), project: None, limit: None }).await.unwrap_err(),
        "hafıza servisi kullanılamıyor"
    );
    assert!(call(&mut c, Request::Status).await.is_ok(), "daemon başka işlere hizmet etmeli");
    drop(c);
    h.shutdown().await;
}

fn full_ctx(root: &Path) -> PolicyContext {
    PolicyContext { project_root: None, workspace_root: root.join("workspaces").join("policy") }
}

#[tokio::test]
async fn vault_and_receipts_are_protected_runtime_paths_even_for_full_policy() {
    let (tmp, paths, vault) = setup();
    let h = start(&paths, cfg_with_vault(&vault)).await;
    let ctx = full_ctx(&paths.root);
    let cfg = PolicyConfig::default();
    let note = vault.join("inbox").join("not.md");
    let receipt = vault.join("receipts").join("abc.json");
    let upper = PathBuf::from(note.to_string_lossy().to_uppercase().replace('\\', "/"));
    for path in [&note, &receipt, &upper, &vault] {
        let write = evaluate(&Action::FileWrite { path: path.clone() }, &cfg, &ctx);
        assert!(!matches!(write, Decision::Allow), "yazma izinli olmamalı: {}", path.display());
        let del = evaluate(&Action::FileDelete { path: path.clone() }, &cfg, &ctx);
        assert!(!matches!(del, Decision::Allow));
    }
    let cwd = tmp.path().to_path_buf();
    let shells = [
        format!("type {}", note.display()),
        format!("cat \"{}\"", note.to_string_lossy().replace('\\', "/")),
        format!("Remove-Item -Recurse {}", vault.display()),
        format!("copy NUL {}", note.display()),
        format!("cmd /c del {}", receipt.display()),
        // ata dizin taraması
        format!("Get-ChildItem -Recurse {}", vault.parent().unwrap().display()),
        format!("tree /f {}", vault.parent().unwrap().display()),
        format!("cat {}\\..\\brain\\inbox\\not.md", vault.display()),
    ];
    for command in shells {
        let d = evaluate(&Action::Shell { command: command.clone(), cwd: cwd.clone() }, &cfg, &ctx);
        assert!(!matches!(d, Decision::Allow), "kabuk komutu izinli olmamalı: {command}");
    }
    // allow_list sert sınırı açamaz.
    let mut allow = PolicyConfig::default();
    allow.allow_list.push(format!("type {}", note.display()));
    let d = evaluate(&Action::Shell { command: format!("type {}", note.display()), cwd }, &allow, &ctx);
    assert!(!matches!(d, Decision::Allow));
    h.shutdown().await;
}

#[tokio::test]
async fn update_chat_project_binding_is_approver_only_and_trash_and_cwd_reject_the_vault() {
    let (tmp, paths, vault) = setup();
    let h = start(&paths, cfg_with_vault(&vault)).await;
    let mut requester = Client::connect(h.pipe_name(), h.token()).await.unwrap();
    // Proje bağı değişimi requester için yasak (hafıza kapsamı belirler).
    let denied = call(
        &mut requester,
        serde_json::from_value(serde_json::json!({"type": "update_chat", "chat_id": "c1", "project_id": "alpha"})).unwrap(),
    )
    .await
    .unwrap_err();
    assert_eq!(denied, "yetkisiz: onaylayıcı rolü gerekli");

    // Kasa (ve içi) Send cwd'si olamaz.
    let mut send = common::send_req(&vault, None, "merhaba");
    if let Request::Send { cwd, .. } = &mut send {
        *cwd = vault.to_string_lossy().into_owned();
    }
    let err = call(&mut requester, send).await.unwrap_err();
    assert!(!err.is_empty());
    assert!(!vault.join("workspaces").exists());

    // Canlı belirteçle TrashPut kasa içindeki dosyayı taşıyamaz (ve ata/kasa köküyle).
    let mut admin = approver(&h).await;
    let detail: MemoryItemDetail =
        serde_json::from_value(call(&mut admin, Request::MemoryCapture(capture_req("cap-t", "çöp denemesi"))).await.unwrap()).unwrap();
    let grant = turn_grant::issue("memory-api-trash-chat", &vault);
    let note = std::fs::read_dir(vault.join("inbox")).unwrap().next().unwrap().unwrap().path();
    for target in [note.clone(), vault.clone(), vault.parent().unwrap().to_path_buf()] {
        let r = call(
            &mut requester,
            Request::TrashPut { paths: vec![target.to_string_lossy().into_owned()], token: grant.token().into() },
        )
        .await;
        assert!(r.is_err(), "{}", target.display());
        assert!(target.exists());
    }
    let _ = (detail, tmp);
    drop(admin);
    h.shutdown().await;
}

/// Kasaya bakan bir dizin bağlantısı kurar (önce junction, olmazsa symlink). Kurulamazsa `None`;
/// `ULTRON_REQUIRE_LINK_TESTS` ayarlıysa atlama yerine test başarısız olur.
fn make_link(link: &Path, target: &Path) -> Option<()> {
    let junction = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if junction || std::os::windows::fs::symlink_dir(target, link).is_ok() {
        return Some(());
    }
    assert!(
        std::env::var_os("ULTRON_REQUIRE_LINK_TESTS").is_none(),
        "dizin bağlantısı kurulamadı ama ULTRON_REQUIRE_LINK_TESTS ayarlı"
    );
    eprintln!("ATLANDI: dizin bağlantısı kurulamadı (junction ve symlink); kanonik hedef testi koşmadı");
    None
}

#[tokio::test]
async fn approval_flow_denies_vault_targets_through_links_for_every_action_kind() {
    let (tmp, paths, vault) = setup();
    let h = start(&paths, cfg_with_vault(&vault)).await;
    let mut requester = Client::connect(h.pipe_name(), h.token()).await.unwrap();
    let link = tmp.path().join("proje-link");
    if make_link(&link, &vault).is_none() {
        h.shutdown().await;
        return;
    }
    let cwd = tmp.path().to_path_buf();
    let actions = vec![
        Action::FileWrite { path: link.join("inbox").join("n.md") },
        // olmayan ara dizin + `..`: Win32 sözcüksel sadeleştirir
        Action::FileWrite { path: link.join("yok").join("..").join("inbox").join("n.md") },
        Action::FileDelete { path: link.clone() },
        Action::ToolCall { tool: "Read".into(), input: serde_json::json!({"file_path": link.join("me").join("x.md")}) },
        Action::ToolCall { tool: "Grep".into(), input: serde_json::json!({"pattern": "x", "path": link}) },
        Action::ToolCall { tool: "LS".into(), input: serde_json::json!({"path": link}) },
        Action::Shell { command: format!("cat \"{}/me/x.md\"", link.to_string_lossy().replace('\\', "/")), cwd: cwd.clone() },
        Action::Shell { command: "cat proje-link/me/x.md".into(), cwd: cwd.clone() },
        Action::Shell { command: "cd proje-link; Set-Content inbox/n.md x".into(), cwd: cwd.clone() },
        Action::Shell { command: "ls".into(), cwd: link.clone() },
        // Araç girdisindeki kabuk alanları ve bitişik bayrak değerleri
        Action::ToolCall { tool: "Custom".into(), input: serde_json::json!({"command": format!("cat {}/secret.md", link.to_string_lossy().replace('\\', "/"))}) },
        Action::ToolCall { tool: "Custom".into(), input: serde_json::json!({"cmd": ["cat".to_string(), format!("{}/me/x.md", link.to_string_lossy().replace('\\', "/"))]}) },
        Action::Shell { command: "git -Cproje-link status".into(), cwd: cwd.clone() },
        Action::Shell { command: "Set-Location -Path:proje-link; cat inbox/n.md".into(), cwd: cwd.clone() },
    ];
    for action in actions {
        let label = format!("{action:?}");
        let data = call(
            &mut requester,
            Request::PolicyCheck { action, chat_id: None, engine: ultron_core::EngineId::Claude, wait_secs: 0 },
        )
        .await
        .unwrap();
        assert!(data["decision"].get("Deny").is_some(), "{label} -> {data}");
    }
    h.shutdown().await;
}

#[tokio::test]
async fn requester_send_cannot_bind_a_project_but_approver_can() {
    let (tmp, paths, vault) = setup();
    {
        let db = Db::open(&paths.db).unwrap();
        let dir = common::abs_dir(tmp.path());
        db.upsert_project(&ultron_core::ipc::ProjectInfo {
            id: "p1".into(),
            name: "alpha".into(),
            path: dir.to_string_lossy().into_owned(),
            aliases: vec![],
            description: None,
            last_active_at: None,
        })
        .unwrap();
    }
    let h = start(&paths, cfg_with_vault(&vault)).await;
    let mut requester = Client::connect(h.pipe_name(), h.token()).await.unwrap();
    let mut req = common::send_req(&common::abs_dir(tmp.path()), None, "merhaba");
    if let Request::Send { project_id, .. } = &mut req {
        *project_id = Some("p1".into());
    }
    assert_eq!(call(&mut requester, req).await.unwrap_err(), "yetkisiz: onaylayıcı rolü gerekli");
    h.shutdown().await;
}

#[tokio::test]
async fn approvals_shutdown_rejects_new_asks() {
    let (_tmp, paths, _vault) = setup();
    let db = std::sync::Arc::new(Db::open(&paths.db).unwrap());
    let log = std::sync::Arc::new(ultron_core::EventLog::new(db.clone(), paths.clone()));
    let approvals = ultrond::server::approvals::Approvals::new(db, log, paths.clone());
    approvals.shutdown().await;
    let decision = approvals
        .check_owned(
            Action::Shell { command: "git status".into(), cwd: paths.root.clone() },
            None,
            ultron_core::EngineId::Claude,
            0,
            None,
        )
        .await
        .unwrap();
    assert!(matches!(decision, Decision::Deny { .. }), "{decision:?}");
}

#[tokio::test]
async fn ancestor_links_deny_recursive_reads_but_not_plain_listing() {
    let (tmp, paths, vault) = setup();
    let h = start(&paths, cfg_with_vault(&vault)).await;
    let mut requester = Client::connect(h.pipe_name(), h.token()).await.unwrap();
    let link = tmp.path().join("ata-link");
    // Kasanın ATASINA (geçici kök) bakan bağlantı.
    if make_link(&link, tmp.path()).is_none() {
        h.shutdown().await;
        return;
    }
    let cwd = tmp.path().to_path_buf();
    let deny = vec![
        Action::Shell { command: "rg secret ata-link".into(), cwd: cwd.clone() },
        Action::Shell { command: "tree ata-link".into(), cwd: cwd.clone() },
        Action::ToolCall { tool: "Grep".into(), input: serde_json::json!({"pattern": "x", "path": link}) },
        Action::ToolCall { tool: "Glob".into(), input: serde_json::json!({"pattern": "**/*.md", "path": link}) },
    ];
    for action in deny {
        let label = format!("{action:?}");
        let data = call(
            &mut requester,
            Request::PolicyCheck { action, chat_id: None, engine: ultron_core::EngineId::Claude, wait_secs: 0 },
        )
        .await
        .unwrap();
        assert!(data["decision"].get("Deny").is_some(), "{label} -> {data}");
    }
    // Yalın (özyinelemesiz) listeleme serbest kalır.
    let data = call(
        &mut requester,
        Request::PolicyCheck {
            action: Action::ToolCall { tool: "LS".into(), input: serde_json::json!({"path": link}) },
            chat_id: None,
            engine: ultron_core::EngineId::Claude,
            wait_secs: 0,
        },
    )
    .await
    .unwrap();
    assert!(data["decision"] == "Allow", "{data}");
    h.shutdown().await;
}

#[tokio::test]
async fn problems_list_quarantined_files_for_the_desktop_only_and_never_index_them() {
    let (_tmp, paths, vault) = setup();
    let h = start(&paths, cfg_with_vault(&vault)).await;
    let mut admin = approver(&h).await;
    let ok: MemoryItemDetail =
        serde_json::from_value(call(&mut admin, Request::MemoryCapture(capture_req("cap-p", "Sentetik zeytin notu"))).await.unwrap()).unwrap();
    // Bozuk ön bilgili (sentetik) bir dış dosya: karantina/çakışma olarak raporlanmalı, indekslenmemeli.
    std::fs::create_dir_all(vault.join("inbox")).unwrap();
    std::fs::write(vault.join("inbox").join("bozuk.md"), "---
id: [unterminated
---
sentetik karantina-gövdesi
").unwrap();
    let report: Value = call(&mut admin, Request::MemoryRefresh { request_id: "ref-p".into() }).await.unwrap();
    assert!(report["conflicts"].as_u64().unwrap() + report["quarantined"].as_u64().unwrap() >= 1, "{report}");
    let list: ultron_core::memory::MemoryProblemList =
        serde_json::from_value(call(&mut admin, Request::MemoryProblems).await.unwrap()).unwrap();
    assert!(list.scanned_at.is_some());
    assert!(!list.truncated);
    let found = list.items.iter().find(|p| p.locator.ends_with("bozuk.md")).expect("bozuk dosya listede olmalı");
    assert!(!found.message.is_empty());
    assert!(list.scan_complete);
    // Mutlak yol, ham içerik ve model/dosya hata metni yok.
    let wire = serde_json::to_string(&list).unwrap();
    assert!(!wire.contains(&*vault.to_string_lossy()), "mutlak kasa yolu sızdı");
    assert!(!wire.contains("karantina-gövdesi"), "ham içerik sızdı");
    assert!(!wire.contains("content_hash"), "içerik özeti sızdı");
    assert!(!found.locator.starts_with('/') && !found.locator.contains(':'));
    // Dizinli listede/aramada görünmez; yalnız temiz not vardır.
    let page: MemoryPage<MemoryItemView> = serde_json::from_value(
        call(&mut admin, Request::MemoryList { cursor: None, limit: None, project: None, memory_type: None }).await.unwrap(),
    )
    .unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].id, ok.item.id);
    let search: MemoryPage<MemorySearchHit> = serde_json::from_value(
        call(&mut admin, Request::MemorySearch { query: "karantina-gövdesi".into(), project: None, limit: None }).await.unwrap(),
    )
    .unwrap();
    assert!(search.items.is_empty());
    // Engine/Telegram kitleleri yalnız indeksli ve kitleye açık kayıtları görür (sorun listesi onlara kapalı).
    let db = Db::open(&paths.db).unwrap();
    for audience in [ultron_core::memory::Audience::Telegram, ultron_core::memory::Audience::Engine] {
        let page = db.memory_list(audience, None).unwrap();
        assert!(page.items.iter().all(|item| item.index_state == ultron_core::memory::IndexState::Indexed));
        assert!(page.items.iter().all(|item| item.id != ok.item.id), "özel not kitleye sızdı");
    }
    let mut requester = Client::connect(h.pipe_name(), h.token()).await.unwrap();
    assert_eq!(call(&mut requester, Request::MemoryProblems).await.unwrap_err(), "yetkisiz: onaylayıcı rolü gerekli");
}
