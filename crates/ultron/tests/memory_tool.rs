//! `ultron memory-mcp` dar stdio MCP sunucusu (Aşama 5a, Görev 9). Yalnız sentetik veri, geçici
//! kasa/DB ve test boruları; gerçek kullanıcı verisi, ağ ve canlı motor yok.
//!
//! Uçtan uca testlerde gerçek `ultron` ikilisi alt süreç olarak çalışır, süreç içi bir test
//! daemon'una (gerçek `MemoryService` + `MemoryToolPort`, gerçek kimlikli named pipe) bağlanır.
//! Test daemon'u `server.rs` kopyası değildir: yalnız Hello + iki araç isteğini sunar.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use chrono::Utc;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use ultron::memory_mcp::{BoxFut, ToolBackend, serve};
use ultron_core::db::Db;
use ultron_core::ipc::{Request, Response, read_frame, sys, write_msg};
use ultron_core::ipc::ProjectInfo;
use ultron_core::memory::tools::{EMPTY_TEXT, MAX_FRAME_BYTES, ToolInvocation, ToolOutcome, UNAVAILABLE_TEXT};
use ultron_core::memory::vault::Vault;
use ultron_core::memory::{MemoryCaptureRequest, MemoryContext, MemoryId, MemoryPatch, MemoryUpdateRequest, Visibility};
use ultron_core::trash::Trash;
use ultron_core::{Paths, turn_grant};
use ultrond::memory_contracts::{MemoryApplication, MemoryToolPort};
use ultrond::memory_service::{MemoryService, MemoryServiceConfig};

// ---------------------------------------------------------------------------------------------
// Sahte arka uçlarla süreç içi protokol testleri
// ---------------------------------------------------------------------------------------------

struct Fake {
    calls: AtomicUsize,
    reply: ToolOutcome,
}

impl ToolBackend for Fake {
    fn call(&self, _invocation: ToolInvocation) -> BoxFut<'_, ToolOutcome> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let reply = self.reply.clone();
        Box::pin(async move { reply })
    }
}

/// Çağrıyı bekleten arka uç; düşürüldüğünde (iptal) sayaç artar.
struct Hanging {
    dropped: Arc<AtomicUsize>,
    started: Arc<AtomicUsize>,
}

/// Sayaç beklenen değere ulaşana kadar (en çok 10 sn) yoklar.
async fn wait_for(counter: &AtomicUsize, want: usize) {
    for _ in 0..1000 {
        if counter.load(Ordering::SeqCst) >= want {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("sayaç {want} değerine ulaşmadı: {}", counter.load(Ordering::SeqCst));
}

struct Panicking;

impl ToolBackend for Panicking {
    fn call(&self, _invocation: ToolInvocation) -> BoxFut<'_, ToolOutcome> {
        Box::pin(async { panic!("sentetik arka uç paniği") })
    }
}

struct DropFlag(Arc<AtomicUsize>);
impl Drop for DropFlag {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

impl ToolBackend for Hanging {
    fn call(&self, _invocation: ToolInvocation) -> BoxFut<'_, ToolOutcome> {
        let flag = DropFlag(self.dropped.clone());
        let started = self.started.clone();
        Box::pin(async move {
            let _flag = flag;
            started.fetch_add(1, Ordering::SeqCst);
            std::future::pending::<ToolOutcome>().await
        })
    }
}

struct Pipe {
    to_server: tokio::io::DuplexStream,
    from_server: BufReader<tokio::io::DuplexStream>,
    task: tokio::task::JoinHandle<()>,
}

fn spawn_server<B: ToolBackend>(backend: B) -> Pipe {
    let (client_w, server_r) = tokio::io::duplex(4 * 1024 * 1024);
    let (server_w, client_r) = tokio::io::duplex(4 * 1024 * 1024);
    let task = tokio::spawn(async move {
        serve(server_r, server_w, Arc::new(backend)).await.unwrap();
    });
    Pipe { to_server: client_w, from_server: BufReader::new(client_r), task }
}

impl Pipe {
    async fn send_raw(&mut self, bytes: &[u8]) {
        self.to_server.write_all(bytes).await.unwrap();
        self.to_server.flush().await.unwrap();
    }
    async fn send(&mut self, value: Value) {
        let mut line = value.to_string().into_bytes();
        line.push(b'\n');
        self.send_raw(&line).await;
    }
    async fn recv(&mut self) -> Value {
        let line = tokio::time::timeout(Duration::from_secs(10), read_frame(&mut self.from_server, 16 * 1024 * 1024))
            .await
            .expect("yanıt zaman aşımı")
            .unwrap()
            .expect("sunucu kapandı");
        serde_json::from_str(&line).expect("stdout yalnız protokol JSON'u olmalı")
    }
    async fn finish(mut self) -> Vec<Value> {
        self.to_server.shutdown().await.unwrap();
        let mut rest = Vec::new();
        while let Ok(Some(line)) = read_frame(&mut self.from_server, 16 * 1024 * 1024).await {
            rest.push(serde_json::from_str(&line).unwrap());
        }
        self.task.await.unwrap();
        rest
    }
}

fn call(id: i64, name: &str, args: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name,"arguments":args}})
}

#[tokio::test]
async fn initialize_list_and_ping_expose_exactly_two_tools() {
    let mut p = spawn_server(Fake { calls: AtomicUsize::new(0), reply: ToolOutcome::Error });
    p.send(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}})).await;
    let init = p.recv().await;
    assert_eq!(init["id"], 1);
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    assert!(init["result"]["capabilities"]["tools"].is_object());
    assert!(init["result"]["capabilities"].get("resources").is_none());
    // Bilinmeyen sürüm istenirse sunucu kendi desteklediğini söyler.
    p.send(json!({"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":"1999-01-01"}})).await;
    assert_eq!(p.recv().await["result"]["protocolVersion"], "2025-06-18");
    p.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"})).await;
    p.send(json!({"jsonrpc":"2.0","id":3,"method":"tools/list"})).await;
    let list = p.recv().await;
    let names: Vec<_> = list["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_owned()).collect();
    assert_eq!(names, ["memory_search", "memory_get"]);
    p.send(json!({"jsonrpc":"2.0","id":4,"method":"ping"})).await;
    assert_eq!(p.recv().await["result"], json!({}));
    assert!(p.finish().await.is_empty(), "bildirimler yanıtsız kalır");
}

#[tokio::test]
async fn invalid_method_tool_arguments_json_batch_and_ids_get_jsonrpc_errors() {
    let backend = Arc::new(Fake { calls: AtomicUsize::new(0), reply: ToolOutcome::Text("x".into()) });
    let (client_w, server_r) = tokio::io::duplex(1 << 20);
    let (server_w, client_r) = tokio::io::duplex(1 << 20);
    let b = backend.clone();
    let task = tokio::spawn(async move { serve(server_r, server_w, b).await.unwrap() });
    let mut p = Pipe { to_server: client_w, from_server: BufReader::new(client_r), task: tokio::spawn(async {}) };

    p.send(json!({"jsonrpc":"2.0","id":1,"method":"resources/list"})).await;
    assert_eq!(p.recv().await["error"]["code"], -32601);
    p.send(call(2, "shell", json!({"command":"dir"}))).await;
    let unknown = p.recv().await;
    assert_eq!((unknown["error"]["code"].as_i64(), unknown["id"].as_i64()), (Some(-32602), Some(2)));
    // Kapsam/yetki parametreleri ve eksik/yanlış tipli argümanlar ret.
    for (i, args) in [
        json!({"query":"a","audience":"desktop"}),
        json!({"query":"a","project":"x"}),
        json!({"query":"a","remote_allowed":false}),
        json!({"query":"a","path":"C:/x"}),
        json!({}),
        json!({"query":7}),
        json!("metin"),
    ]
    .into_iter()
    .enumerate()
    {
        p.send(call(10 + i as i64, "memory_search", args)).await;
        assert_eq!(p.recv().await["error"]["code"], -32602, "{i}");
    }
    p.send(call(30, "memory_get", json!({"id":"../../etc/passwd"}))).await;
    assert_eq!(p.recv().await["error"]["code"], -32602);
    assert_eq!(backend.calls.load(Ordering::SeqCst), 0, "geçersiz çağrı arka uca ulaşmaz");

    p.send_raw(b"{bozuk json\n").await;
    let bad = p.recv().await;
    assert_eq!((bad["error"]["code"].as_i64(), bad["id"].clone()), (Some(-32700), Value::Null));
    p.send(json!([{"jsonrpc":"2.0","id":1,"method":"ping"}])).await;
    assert_eq!(p.recv().await["error"]["code"], -32600);
    p.send(json!({"jsonrpc":"2.0","id":{"a":1},"method":"ping"})).await;
    assert_eq!(p.recv().await["error"]["code"], -32600);
    p.send_raw(&[0xff, 0xfe, b'\n']).await;
    assert_eq!(p.recv().await["error"]["code"], -32700);
    // Sunucu hata sonrası çalışmaya devam eder ve geçerli çağrıyı arka uca iletir.
    p.send(call(40, "memory_search", json!({"query":"merhaba","limit":3}))).await;
    let ok = p.recv().await;
    assert_eq!(ok["result"]["isError"], false);
    assert_eq!(ok["result"]["content"][0]["text"], "x");
    assert_eq!(backend.calls.load(Ordering::SeqCst), 1);
    drop(p);
    task.await.unwrap();
}

#[tokio::test]
async fn oversized_frame_is_rejected_without_buffering_and_stream_recovers() {
    let mut p = spawn_server(Fake { calls: AtomicUsize::new(0), reply: ToolOutcome::Text("tamam".into()) });
    let mut big = vec![b'a'; MAX_FRAME_BYTES + 4096];
    big.push(b'\n');
    p.send_raw(&big).await;
    let err = p.recv().await;
    assert_eq!(err["error"]["code"], -32600);
    p.send(call(1, "memory_search", json!({"query":"merhaba"}))).await;
    let ok = p.recv().await;
    assert_eq!(ok["id"], 1);
    assert_eq!(ok["result"]["content"][0]["text"], "tamam");
    p.finish().await;
}

#[tokio::test]
async fn oversized_result_becomes_generic_error_not_a_giant_frame() {
    let mut p = spawn_server(Fake { calls: AtomicUsize::new(0), reply: ToolOutcome::Text("é".repeat(MAX_FRAME_BYTES)) });
    p.send(call(1, "memory_search", json!({"query":"merhaba"}))).await;
    let reply = p.recv().await;
    assert_eq!(reply["result"]["isError"], true);
    assert_eq!(reply["result"]["content"][0]["text"], UNAVAILABLE_TEXT);
    p.finish().await;
}

#[tokio::test]
async fn cancellation_aborts_the_call_and_suppresses_its_response() {
    let dropped = Arc::new(AtomicUsize::new(0));
    let started = Arc::new(AtomicUsize::new(0));
    let mut p = spawn_server(Hanging { dropped: dropped.clone(), started: started.clone() });
    p.send(call(7, "memory_search", json!({"query":"merhaba"}))).await;
    wait_for(&started, 1).await;
    p.send(json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":7,"reason":"kullanıcı"}})).await;
    // Bilinmeyen/biten kimliğin iptali zararsızdır.
    p.send(json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":999}})).await;
    p.send(json!({"jsonrpc":"2.0","id":8,"method":"ping"})).await;
    let first = p.recv().await;
    assert_eq!(first["id"], 8, "iptal edilen çağrı için yanıt gelmez: {first}");
    wait_for(&dropped, 1).await;
    assert!(p.finish().await.is_empty());
}

#[tokio::test]
async fn concurrency_is_capped_and_eof_aborts_inflight_calls() {
    let dropped = Arc::new(AtomicUsize::new(0));
    let started = Arc::new(AtomicUsize::new(0));
    let mut p = spawn_server(Hanging { dropped: dropped.clone(), started: started.clone() });
    for id in 1..=4 {
        p.send(call(id, "memory_search", json!({"query":"merhaba"}))).await;
    }
    wait_for(&started, 4).await;
    p.send(call(5, "memory_search", json!({"query":"merhaba"}))).await;
    let rejected = p.recv().await;
    assert_eq!((rejected["id"].as_i64(), rejected["error"]["code"].as_i64()), (Some(5), Some(-32000)));
    // Aynı kimlikle çift istek de reddedilir.
    p.send(call(1, "memory_search", json!({"query":"merhaba"}))).await;
    assert_eq!(p.recv().await["error"]["code"], -32000);
    assert!(p.finish().await.is_empty());
    wait_for(&dropped, 4).await;
}

#[tokio::test]
async fn id_is_bounded_and_echoed_only_when_safe() {
    let mut p = spawn_server(Fake { calls: AtomicUsize::new(0), reply: ToolOutcome::Text("x".into()) });
    let long = "i".repeat(257);
    p.send(json!({"jsonrpc":"2.0","id":long,"method":"ping"})).await;
    let rejected = p.recv().await;
    assert_eq!((rejected["error"]["code"].as_i64(), rejected["id"].clone()), (Some(-32600), Value::Null));
    p.send(json!({"jsonrpc":"2.0","id":"ab","method":"ping"})).await;
    assert_eq!(p.recv().await["error"]["code"], -32600);
    // Çerçeveye yakın dev kimlik de kısa hata ile reddedilir (yankılanmaz).
    p.send(json!({"jsonrpc":"2.0","id":"i".repeat(MAX_FRAME_BYTES - 200),"method":"tools/list"})).await;
    let huge = p.recv().await;
    assert_eq!(huge["error"]["code"], -32600);
    assert!(huge.to_string().len() < 1024 && huge.get("result").is_none());
    let ok = "j".repeat(256);
    p.send(json!({"jsonrpc":"2.0","id":ok,"method":"ping"})).await;
    assert_eq!(p.recv().await["id"], ok);
    p.finish().await;
}

#[tokio::test]
async fn backend_panic_returns_generic_error_and_releases_the_slot() {
    let mut p = spawn_server(Panicking);
    // Sınırdan (4) fazla ardışık panik: yuva sızsaydı beşincisi -32000 alırdı.
    for id in 1..=6 {
        p.send(call(id, "memory_search", json!({"query":"merhaba"}))).await;
        let reply = p.recv().await;
        assert_eq!(reply["id"], id);
        assert_eq!(reply["result"]["isError"], true, "{reply}");
        assert_eq!(reply["result"]["content"][0]["text"], UNAVAILABLE_TEXT);
    }
    p.finish().await;
}

#[tokio::test]
async fn final_line_without_newline_is_processed() {
    let mut p = spawn_server(Fake { calls: AtomicUsize::new(0), reply: ToolOutcome::Error });
    p.send_raw(br#"{"jsonrpc":"2.0","id":9,"method":"ping"}"#).await;
    let rest = p.finish().await;
    assert_eq!(rest.len(), 1);
    assert_eq!(rest[0]["id"], 9);
}

#[tokio::test]
async fn loop_ends_when_stdout_writer_closes() {
    let (mut client_w, server_r) = tokio::io::duplex(1 << 16);
    let (server_w, client_r) = tokio::io::duplex(1 << 16);
    let backend = Arc::new(Fake { calls: AtomicUsize::new(0), reply: ToolOutcome::Error });
    let task = tokio::spawn(async move { serve(server_r, server_w, backend).await.unwrap() });
    drop(client_r);
    // stdin açık kalsa da yazıcı kapandığı için sunucu çıkar.
    for id in 1..=3 {
        let line = format!("{}\n", json!({"jsonrpc":"2.0","id":id,"method":"ping"}));
        if client_w.write_all(line.as_bytes()).await.is_err() {
            break;
        }
    }
    tokio::time::timeout(Duration::from_secs(10), task).await.expect("sunucu çıkmadı").unwrap();
}

// ---------------------------------------------------------------------------------------------
// Gerçek alt süreç + gerçek kimlikli pipe + gerçek MemoryService
// ---------------------------------------------------------------------------------------------

struct Env {
    _tmp: TempDir,
    paths: Paths,
    vault_root: PathBuf,
    db: Arc<Db>,
    svc: Arc<MemoryService>,
    pipe: String,
    daemon_token: String,
    requests: Arc<AtomicUsize>,
    /// Tur belirteci kaydı süreç geneli olduğundan her test kendi sohbet kimliğini kullanır.
    chat: String,
}

fn env() -> Env {
    let tmp = TempDir::new().unwrap();
    let base = std::fs::canonicalize(tmp.path()).unwrap();
    let paths = Paths::from_root(base.join("ultron"));
    paths.ensure().unwrap();
    let vault_root = base.join("brain");
    let db = Arc::new(Db::open(&paths.db).unwrap());
    let svc = Arc::new(MemoryService::new(MemoryServiceConfig {
        db: db.clone(),
        vault: Vault::open(&vault_root, &paths).unwrap(),
        trash: Trash::new(&paths),
        telegram_user_id: None,
    }));
    let daemon_token = uuid::Uuid::new_v4().simple().to_string();
    std::fs::write(ultron_core::ipc::token_path(&paths), &daemon_token).unwrap();
    let pipe = format!(r"\\.\pipe\ultron-memtool-test-{}", uuid::Uuid::new_v4().simple());
    let requests = Arc::new(AtomicUsize::new(0));
    start_daemon(svc.clone(), pipe.clone(), daemon_token.clone(), requests.clone());
    Env { _tmp: tmp, paths, vault_root, db, svc, pipe, daemon_token, requests, chat: format!("mcp-chat-{}", uuid::Uuid::new_v4().simple()) }
}

/// Gerçek kimlikli pipe: yalnız mevcut kullanıcı SID'i; Hello token'ı zorunlu. Tel biçimi
/// (`memory_tool_search` / `memory_tool_get`) Task 8'in `Request` değişkenleriyle aynı etiketleri taşır.
fn start_daemon(svc: Arc<MemoryService>, name: String, token: String, requests: Arc<AtomicUsize>) {
    let sid = sys::current_user_sid().unwrap();
    let sd = sys::SecurityDescriptor::owner_only(&sid, "GA").unwrap();
    let mut server = sys::create_server(&name, true, &sd).unwrap();
    tokio::spawn(async move {
        loop {
            if server.connect().await.is_err() {
                return;
            }
            let next = sys::create_server(&name, false, &sd).unwrap();
            let stream = std::mem::replace(&mut server, next);
            let svc = svc.clone();
            let token = token.clone();
            let requests = requests.clone();
            tokio::spawn(async move {
                let (r, mut w) = tokio::io::split(stream);
                let mut r = BufReader::new(r);
                let Ok(Some(hello)) = read_frame(&mut r, 1 << 20).await else { return };
                let ok = matches!(serde_json::from_str::<Request>(&hello), Ok(Request::Hello { token: t }) if t == token);
                if !ok {
                    let _ = write_msg(&mut w, &Response::Error { message: "yetkisiz".into() }).await;
                    return;
                }
                let _ = write_msg(&mut w, &Response::Ok { data: json!({}) }).await;
                let Ok(Some(line)) = read_frame(&mut r, 1 << 20).await else { return };
                requests.fetch_add(1, Ordering::SeqCst);
                let value: Value = serde_json::from_str(&line).unwrap();
                let tok = value["token"].as_str().unwrap_or_default().to_owned();
                let reply = match value["type"].as_str() {
                    Some("memory_tool_search") => svc
                        .memory_search(&tok, value["query"].as_str().unwrap().into(), value["limit"].as_u64().map(|n| n as u32))
                        .await,
                    Some("memory_tool_get") => svc.memory_get(&tok, MemoryId::parse(value["id"].as_str().unwrap()).unwrap()).await,
                    _ => {
                        let _ = write_msg(&mut w, &Response::Error { message: "bilinmeyen istek".into() }).await;
                        return;
                    }
                };
                let response = match reply {
                    Ok(ctx) => Response::Ok { data: serde_json::to_value::<MemoryContext>(ctx).unwrap() },
                    Err(error) => Response::Error { message: error.to_string() },
                };
                let _ = write_msg(&mut w, &response).await;
            });
        }
    });
}

struct Mcp {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: i64,
}

fn spawn_mcp(env: &Env, turn_token: Option<&str>) -> Mcp {
    spawn_mcp_at(&env.paths.root, &env.pipe, turn_token)
}

fn spawn_mcp_at(root: &Path, pipe: &str, turn_token: Option<&str>) -> Mcp {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ultron"));
    cmd.arg("memory-mcp")
        .env("ULTRON_HOME", root)
        .env("ULTRON_PIPE_NAME", pipe)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    match turn_token {
        Some(token) => cmd.env("ULTRON_TURN_TOKEN", token),
        None => cmd.env_remove("ULTRON_TURN_TOKEN"),
    };
    let mut child = cmd.spawn().unwrap();
    let stdin = child.stdin.take().unwrap();
    let stdout = BufReader::new(child.stdout.take().unwrap());
    Mcp { child, stdin, stdout, next_id: 100 }
}

impl Mcp {
    async fn rpc(&mut self, mut message: Value) -> Value {
        self.next_id += 1;
        message["id"] = json!(self.next_id);
        let mut line = message.to_string().into_bytes();
        line.push(b'\n');
        self.stdin.write_all(&line).await.unwrap();
        self.stdin.flush().await.unwrap();
        let mut reply = String::new();
        let n = tokio::time::timeout(Duration::from_secs(30), self.stdout.read_line(&mut reply))
            .await
            .expect("MCP yanıt zaman aşımı")
            .unwrap();
        assert!(n > 0, "MCP süreci kapandı");
        let value: Value = serde_json::from_str(reply.trim()).expect("stdout yalnız protokol olmalı");
        assert_eq!(value["id"], self.next_id);
        value
    }
    async fn tool(&mut self, name: &str, args: Value) -> (bool, String) {
        let reply = self.rpc(json!({"jsonrpc":"2.0","method":"tools/call","params":{"name":name,"arguments":args}})).await;
        let result = &reply["result"];
        (result["isError"].as_bool().unwrap(), result["content"][0]["text"].as_str().unwrap().to_owned())
    }
    async fn close(mut self) -> String {
        drop(self.stdin);
        let mut err = String::new();
        let mut stderr = self.child.stderr.take().unwrap();
        let _ = tokio::time::timeout(Duration::from_secs(10), tokio::io::AsyncReadExt::read_to_string(&mut stderr, &mut err)).await;
        let _ = tokio::time::timeout(Duration::from_secs(10), self.child.wait()).await;
        err
    }
}

async fn note(svc: &MemoryService, id: &str, text: &str, project: Option<&str>, share: bool) -> MemoryId {
    let d = svc
        .capture(MemoryCaptureRequest {
            request_id: id.into(),
            text: text.into(),
            title: None,
            project: project.map(str::to_owned),
            tags: vec![],
            chat_ref: None,
        })
        .await
        .unwrap();
    if !share {
        return d.item.id;
    }
    svc.update(MemoryUpdateRequest {
        request_id: format!("{id}-share"),
        id: d.item.id.clone(),
        expected_revision: d.item.revision,
        patch: MemoryPatch { visibility: Some(Visibility::Shared), remote_allowed: Some(true), ..MemoryPatch::default() },
    })
    .await
    .unwrap()
    .item
    .id
}

fn snapshot(root: &Path) -> Vec<(String, Vec<u8>)> {
    fn walk(dir: &Path, root: &Path, out: &mut Vec<(String, Vec<u8>)>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for entry in rd.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, root, out);
            } else {
                out.push((path.strip_prefix(root).unwrap().to_string_lossy().into_owned(), std::fs::read(&path).unwrap()));
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out.sort();
    out
}

async fn seeded() -> (Env, MemoryId, MemoryId, MemoryId, MemoryId) {
    let e = env();
    e.db.upsert_project(&ProjectInfo {
        id: "p-alpha".into(),
        name: "alpha".into(),
        path: "C:/sentetik/alpha".into(),
        aliases: vec![],
        description: None,
        last_active_at: None,
    })
    .unwrap();
    e.db.insert_chat(&e.chat, Some("p-alpha"), "t", Utc::now()).unwrap();
    let alpha = note(&e.svc, "n-a", "ortaksozcuk alfa notu", Some("alpha"), true).await;
    let beta = note(&e.svc, "n-b", "ortaksozcuk beta notu", Some("beta"), true).await;
    let private = note(&e.svc, "n-c", "ortaksozcuk gizli not", Some("alpha"), false).await;
    let open = note(&e.svc, "n-d", "ortaksozcuk projesiz not", None, true).await;
    (e, alpha, beta, private, open)
}

#[tokio::test(flavor = "multi_thread")]
async fn end_to_end_search_and_get_with_attribution_and_audience_matrix() {
    let (e, alpha, beta, private, open) = seeded().await;
    let before = snapshot(&e.vault_root);
    let grant = turn_grant::issue_scoped(&e.chat, Path::new("C:/sentetik/alpha"), Some("alpha".into()));
    let mut mcp = spawn_mcp(&e, Some(grant.token()));

    let init = mcp.rpc(json!({"jsonrpc":"2.0","method":"initialize","params":{"protocolVersion":"2025-06-18"}})).await;
    assert_eq!(init["result"]["serverInfo"]["name"], "ultron-memory");

    let (is_error, text) = mcp.tool("memory_search", json!({"query":"ortaksozcuk","limit":10})).await;
    assert!(!is_error, "{text}");
    assert!(text.contains(alpha.as_str()) && text.contains(open.as_str()), "{text}");
    assert!(text.contains("rev=2") && text.contains("makbuz="), "atıf (id/revision/makbuz) yok: {text}");
    for hidden in [&beta, &private] {
        assert!(!text.contains(hidden.as_str()), "başka proje/private kayıt döndü");
    }
    assert!(!text.contains("beta notu") && !text.contains("gizli not"));
    assert!(text.contains("GÜVENİLMEYEN VERİ"), "çit/uyarı yok");

    let (is_error, got) = mcp.tool("memory_get", json!({"id": alpha.as_str(), "budget": 4000})).await;
    assert!(!is_error);
    assert!(got.contains(alpha.as_str()) && got.contains("alfa notu"), "{got}");

    // Görünmeyen (başka proje / private / hiç olmayan) get ve eşleşmeyen arama aynı metni verir.
    let (_, none_search) = mcp.tool("memory_search", json!({"query":"hicbirseyyok"})).await;
    assert_eq!(none_search, EMPTY_TEXT);
    for hidden in [beta.clone(), private.clone(), MemoryId::new()] {
        let (is_error, text) = mcp.tool("memory_get", json!({"id": hidden.as_str()})).await;
        assert!(!is_error);
        assert_eq!(text, EMPTY_TEXT, "gizli içerik varlığı sızdı");
    }

    // Bütçe kısar: küçük bütçede metin sınırı aşmaz.
    let (_, tiny) = mcp.tool("memory_get", json!({"id": alpha.as_str(), "budget": 1})).await;
    assert!(tiny.chars().count() <= 200, "{}", tiny.chars().count());

    // tools/call hiçbir kasa dosyası yazmadı/silmedi.
    assert_eq!(snapshot(&e.vault_root), before);
    let stderr = mcp.close().await;
    assert!(!stderr.contains(grant.token()) && !stderr.contains(&e.daemon_token) && !stderr.contains("ortaksozcuk"));
    assert!(e.requests.load(Ordering::SeqCst) >= 6);
}

#[tokio::test(flavor = "multi_thread")]
async fn missing_or_expired_token_yields_generic_error_that_reveals_nothing() {
    let (e, alpha, _beta, _private, _open) = seeded().await;

    // Belirteç yok: daemon'a hiç gidilmez.
    let before = e.requests.load(Ordering::SeqCst);
    let mut mcp = spawn_mcp(&e, None);
    let (is_error, text) = mcp.tool("memory_search", json!({"query":"ortaksozcuk"})).await;
    assert!(is_error);
    assert_eq!(text, UNAVAILABLE_TEXT);
    let (is_error, text) = mcp.tool("memory_get", json!({"id": alpha.as_str()})).await;
    assert!((is_error, text.as_str()) == (true, UNAVAILABLE_TEXT));
    assert_eq!(e.requests.load(Ordering::SeqCst), before);
    mcp.close().await;

    // Uydurma ve süresi dolmuş belirteç: aynı genel hata, not içeriği/adı yok.
    let grant = turn_grant::issue_scoped(&e.chat, Path::new("C:/sentetik/alpha"), Some("alpha".into()));
    let expired = grant.token().to_owned();
    drop(grant);
    for token in [expired.as_str(), "uydurma-belirtec"] {
        let mut mcp = spawn_mcp(&e, Some(token));
        let (is_error, text) = mcp.tool("memory_search", json!({"query":"ortaksozcuk"})).await;
        assert!(is_error);
        assert_eq!(text, UNAVAILABLE_TEXT);
        assert!(!text.contains("belirteç") && !text.contains("alfa"));
        let (is_error, text) = mcp.tool("memory_get", json!({"id": alpha.as_str()})).await;
        assert!(is_error && text == UNAVAILABLE_TEXT);
        mcp.close().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn wrong_daemon_token_or_missing_daemon_is_a_generic_error() {
    let (e, _alpha, _b, _p, _o) = seeded().await;
    let grant = turn_grant::issue_scoped(&e.chat, Path::new("C:/sentetik/alpha"), Some("alpha".into()));
    // Daemon Hello token'ı bozulursa (yanlış kimlik) istek reddedilir, ham ileti sızmaz.
    std::fs::write(ultron_core::ipc::token_path(&e.paths), "yanlis-daemon-tokeni").unwrap();
    let mut mcp = spawn_mcp(&e, Some(grant.token()));
    let (is_error, text) = mcp.tool("memory_search", json!({"query":"ortaksozcuk"})).await;
    assert!(is_error && text == UNAVAILABLE_TEXT);
    mcp.close().await;
    // Pipe adı hiç sunulmuyorsa da aynı sonuç.
    let mut absent = spawn_mcp_at(&e.paths.root, r"\.\pipe\ultron-memtool-yok", Some(grant.token()));
    let (is_error, text) = absent.tool("memory_search", json!({"query":"x"})).await;
    assert!(is_error && text == UNAVAILABLE_TEXT);
    absent.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn real_binary_keeps_stdout_protocol_only_on_bad_input_and_big_frames() {
    let e = env();
    let mut mcp = spawn_mcp(&e, None);
    mcp.stdin.write_all(b"bozuk\n").await.unwrap();
    let mut line = String::new();
    mcp.stdout.read_line(&mut line).await.unwrap();
    assert_eq!(serde_json::from_str::<Value>(line.trim()).unwrap()["error"]["code"], -32700);
    let mut big = vec![b'a'; MAX_FRAME_BYTES + 100];
    big.push(b'\n');
    mcp.stdin.write_all(&big).await.unwrap();
    line.clear();
    mcp.stdout.read_line(&mut line).await.unwrap();
    assert_eq!(serde_json::from_str::<Value>(line.trim()).unwrap()["error"]["code"], -32600);
    let unknown = mcp.rpc(json!({"jsonrpc":"2.0","method":"tools/call","params":{"name":"sql","arguments":{}}})).await;
    assert_eq!(unknown["error"]["code"], -32602);
    let list = mcp.rpc(json!({"jsonrpc":"2.0","method":"tools/list"})).await;
    assert_eq!(list["result"]["tools"].as_array().unwrap().len(), 2);
    mcp.close().await;
}
