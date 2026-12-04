//! `ultron memory-mcp`: yalnız iki aracı (`memory_search`, `memory_get`) sunan dar stdio MCP
//! sunucusu (Aşama 5a, Görev 9). stdout yalnız protokol satırlarıdır; günlük stderr'e, maskeli yazılır.
//!
//! Yetki: canlı tur belirteci motor ortamından (`ULTRON_TURN_TOKEN`, policy kancasıyla aynı kanal)
//! okunur, argv'ye girmez. Daemon bağlantısı mevcut IPC istemcisiyle kurulur (pipe sunucusunun
//! SID doğrulaması istemcide). Sunucu hiçbir dosya yazmaz, onay çözmez; kitle/proje/sohbeti
//! daemon belirteçten çözer.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;
use tokio::task::AbortHandle;
use ultron_core::import::mask_secrets;
use ultron_core::ipc::{Client, Response};
use ultron_core::memory::tools::{
    MAX_FRAME_BYTES, TURN_TOKEN_ENV, ToolArgError, ToolInvocation, ToolOutcome, UNAVAILABLE_TEXT,
    interpret_response, parse_tool_call, tool_definitions,
};
use ultron_core::Paths;

const LATEST_PROTOCOL: &str = "2025-06-18";
const SUPPORTED_PROTOCOLS: [&str; 3] = ["2024-11-05", "2025-03-26", "2025-06-18"];
/// Aynı anda en çok bu kadar uçuşta `tools/call`.
const MAX_INFLIGHT: usize = 4;
/// Tek daemon çağrısının üst süresi.
const CALL_TIMEOUT: Duration = Duration::from_secs(20);

pub type BoxFut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Araç çağrısını yürüten arka uç (üretimde daemon IPC'si, testlerde sahte).
pub trait ToolBackend: Send + Sync + 'static {
    fn call(&self, invocation: ToolInvocation) -> BoxFut<'_, ToolOutcome>;
}

/// Üretim arka ucu: mevcut kimlikli IPC üzerinden daemon'a motor requester'ı olarak gider.
pub struct IpcBackend;

impl ToolBackend for IpcBackend {
    fn call(&self, invocation: ToolInvocation) -> BoxFut<'_, ToolOutcome> {
        Box::pin(async move {
            // Belirteç her çağrıda ortamdan okunur; yok/boşsa daemon'a hiç gidilmez.
            let Some(token) = std::env::var(TURN_TOKEN_ENV).ok().filter(|t| !t.trim().is_empty()) else {
                return ToolOutcome::Error;
            };
            let wire = invocation.to_wire(token.trim());
            let attempt = async {
                let paths = Paths::resolve().ok()?;
                let pipe = ultron_core::ipc::pipe_name().ok()?;
                let daemon_token = std::fs::read_to_string(ultron_core::ipc::token_path(&paths)).ok()?;
                let mut client = Client::connect(&pipe, daemon_token.trim()).await.ok()?;
                let mut line = serde_json::to_vec(&wire).ok()?;
                line.push(b'\n');
                client.send_raw(&line).await.ok()?;
                client.next().await.ok().flatten()
            };
            match tokio::time::timeout(CALL_TIMEOUT, attempt).await {
                Ok(Some(Response::Ok { data })) => interpret_response(&invocation, Some(&data), None),
                Ok(Some(Response::Error { message })) => interpret_response(&invocation, None, Some(&message)),
                _ => ToolOutcome::Error,
            }
        })
    }
}

fn log(message: &str) {
    // stdout'a asla yazılmaz; sırlar maskelenir, sorgu/not içeriği zaten buraya verilmez.
    eprintln!("ultron memory-mcp: {}", mask_secrets(message).0);
}

fn rpc_error(id: &Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn rpc_result(id: &Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn tool_result(outcome: &ToolOutcome) -> Value {
    match outcome {
        ToolOutcome::Text(text) => json!({"content": [{"type": "text", "text": text}], "isError": false}),
        ToolOutcome::Error => json!({"content": [{"type": "text", "text": UNAVAILABLE_TEXT}], "isError": true}),
    }
}

/// Çıkış kuyruğuna bir yanıt koyar; kodlanmış boyut sınırı aşarsa `id: null` genel `-32603`
/// hatası yazılır (hiçbir yanıt sınırı aşan satır olamaz). Yazıcı kapandıysa `false` döner.
async fn emit(out: &mpsc::Sender<String>, value: Value) -> bool {
    let mut line = value.to_string();
    if line.len() > MAX_FRAME_BYTES {
        line = rpc_error(&Value::Null, -32603, "iç hata").to_string();
    }
    out.send(line).await.is_ok()
}

/// Bir giriş satırı okuma sonucu.
enum Frame {
    Line(String),
    TooLong,
    InvalidUtf8,
    Eof,
}

/// Satırı en fazla `MAX_FRAME_BYTES` tamponlayarak okur. Sonu `\n`siz biten son satır da
/// (EOF'ta) işlenir. Sınır aşılırsa `TooLong` döner (kalan `drain_line` ile atılır).
async fn read_line_bounded<R: AsyncBufRead + Unpin>(reader: &mut R, acc: &mut Vec<u8>) -> Frame {
    loop {
        let Ok(buf) = reader.fill_buf().await else { return Frame::Eof };
        if buf.is_empty() {
            if acc.is_empty() {
                return Frame::Eof;
            }
            break;
        }
        let (take, found) = match buf.iter().position(|b| *b == b'\n') {
            Some(i) => (i, true),
            None => (buf.len(), false),
        };
        if acc.len() + take > MAX_FRAME_BYTES {
            acc.clear();
            return Frame::TooLong;
        }
        acc.extend_from_slice(&buf[..take]);
        reader.consume(take + usize::from(found));
        if found {
            break;
        }
    }
    if acc.last() == Some(&b'\n') {
        acc.pop();
    }
    match String::from_utf8(std::mem::take(acc)) {
        Ok(line) => Frame::Line(line),
        Err(_) => Frame::InvalidUtf8,
    }
}

/// Sınırı aşan satırın kalanını tamponlamadan satır sonuna kadar atar.
async fn drain_line<R: AsyncBufRead + Unpin>(reader: &mut R) {
    loop {
        let Ok(buf) = reader.fill_buf().await else { return };
        if buf.is_empty() {
            return;
        }
        match buf.iter().position(|b| *b == b'\n') {
            Some(i) => {
                reader.consume(i + 1);
                return;
            }
            None => {
                let n = buf.len();
                reader.consume(n);
            }
        }
    }
}

type Inflight = Arc<Mutex<HashMap<String, AbortHandle>>>;

fn id_key(id: &Value) -> String {
    id.to_string()
}

/// Kimlik: tamsayı ya da en çok 256 baytlık, kontrol karaktersiz metin (yankı/anahtar boyutu sınırlı).
fn valid_id(id: &Value) -> bool {
    match id {
        Value::String(text) => text.len() <= 256 && !text.chars().any(char::is_control),
        _ => id.is_i64() || id.is_u64(),
    }
}

/// Uçuştaki çağrı yuvasını (iptal, bitiş, panik, abort dahil) bırakır; panikte istemci
/// beklemesin diye genel hata sonucu da kuyruğa konur.
struct SlotGuard {
    registry: Inflight,
    key: String,
    out: mpsc::Sender<String>,
    reply_id: Value,
}

impl Drop for SlotGuard {
    fn drop(&mut self) {
        let was_live = self.registry.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.key).is_some();
        if was_live && std::thread::panicking() {
            let _ = self.out.try_send(rpc_result(&self.reply_id, tool_result(&ToolOutcome::Error)).to_string());
        }
    }
}

/// MCP döngüsü. `reader` EOF olunca ya da yazıcı (stdout) kapanınca biter. İstemci stdin'i
/// kapatınca oturum bitmiş sayılır: uçuştaki araç çağrıları iptal edilir ve yanıtlanmaz.
pub async fn serve<R, W, B>(reader: R, writer: W, backend: Arc<B>) -> Result<()>
where
    R: tokio::io::AsyncRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
    B: ToolBackend,
{
    let mut reader = BufReader::new(reader);
    let (tx, mut rx) = mpsc::channel::<String>(32);
    let writer_task = tokio::spawn(async move {
        let mut writer = writer;
        while let Some(mut line) = rx.recv().await {
            line.push('\n');
            if writer.write_all(line.as_bytes()).await.is_err() || writer.flush().await.is_err() {
                break;
            }
        }
    });
    let inflight: Inflight = Arc::new(Mutex::new(HashMap::new()));
    let mut partial: Vec<u8> = Vec::new();

    loop {
        if tx.is_closed() {
            break;
        }
        let next = tokio::select! {
            frame = read_line_bounded(&mut reader, &mut partial) => frame,
            () = tx.closed() => break,
        };
        let frame = match next {
            Frame::Line(frame) => frame,
            Frame::Eof => break,
            Frame::TooLong => {
                drain_line(&mut reader).await;
                emit(&tx, rpc_error(&Value::Null, -32600, "mesaj çok büyük")).await;
                continue;
            }
            Frame::InvalidUtf8 => {
                emit(&tx, rpc_error(&Value::Null, -32700, "geçersiz UTF-8")).await;
                continue;
            }
        };
        if frame.trim().is_empty() {
            continue;
        }
        let Ok(message) = serde_json::from_str::<Value>(&frame) else {
            emit(&tx, rpc_error(&Value::Null, -32700, "bozuk JSON")).await;
            continue;
        };
        let Some(object) = message.as_object() else {
            // Toplu (batch) istek ve skaler değerler desteklenmez.
            emit(&tx, rpc_error(&Value::Null, -32600, "geçersiz istek")).await;
            continue;
        };
        let Some(method) = object.get("method").and_then(Value::as_str) else {
            // İstemciden gelen yanıt/yanlış biçim: yanıtlanacak istek yok.
            if object.contains_key("id") && !object.contains_key("result") && !object.contains_key("error") {
                emit(&tx, rpc_error(&Value::Null, -32600, "geçersiz istek")).await;
            }
            continue;
        };
        let params = object.get("params");
        let Some(id) = object.get("id") else {
            // Bildirim: yanıt yok.
            if method == "notifications/cancelled"
                && let Some(request_id) = params.and_then(|p| p.get("requestId"))
            {
                let handle = inflight.lock().unwrap_or_else(|e| e.into_inner()).remove(&id_key(request_id));
                if let Some(handle) = handle {
                    handle.abort();
                }
            }
            continue;
        };
        if !valid_id(id) {
            emit(&tx, rpc_error(&Value::Null, -32600, "geçersiz istek kimliği")).await;
            continue;
        }
        match method {
            "initialize" => {
                let requested = params.and_then(|p| p.get("protocolVersion")).and_then(Value::as_str);
                let version = requested.filter(|v| SUPPORTED_PROTOCOLS.contains(v)).unwrap_or(LATEST_PROTOCOL);
                emit(
                    &tx,
                    rpc_result(
                        id,
                        json!({
                            "protocolVersion": version,
                            "capabilities": {"tools": {"listChanged": false}},
                            "serverInfo": {"name": "ultron-memory", "version": env!("CARGO_PKG_VERSION")}
                        }),
                    ),
                )
                .await;
            }
            "ping" => {
                emit(&tx, rpc_result(id, json!({}))).await;
            }
            "tools/list" => {
                emit(&tx, rpc_result(id, json!({"tools": tool_definitions()}))).await;
            }
            "tools/call" => {
                let name = params.and_then(|p| p.get("name")).and_then(Value::as_str).unwrap_or_default();
                let invocation = match parse_tool_call(name, params.and_then(|p| p.get("arguments"))) {
                    Ok(invocation) => invocation,
                    Err(ToolArgError::UnknownTool) => {
                        emit(&tx, rpc_error(id, -32602, "bilinmeyen araç")).await;
                        continue;
                    }
                    Err(ToolArgError::InvalidArguments) => {
                        emit(&tx, rpc_error(id, -32602, "geçersiz araç argümanları")).await;
                        continue;
                    }
                };
                let key = id_key(id);
                let busy = {
                    // Kayıt kilidi spawn boyunca tutulur: görev, kaydı eklenmeden bitip yanıtı
                    // "iptal" sanamaz.
                    let mut map = inflight.lock().unwrap_or_else(|e| e.into_inner());
                    if map.len() >= MAX_INFLIGHT || map.contains_key(&key) {
                        true
                    } else {
                        let backend = Arc::clone(&backend);
                        let guard = SlotGuard {
                            registry: Arc::clone(&inflight),
                            key: key.clone(),
                            out: tx.clone(),
                            reply_id: id.clone(),
                        };
                        let task = tokio::spawn(async move {
                            let outcome = backend.call(invocation).await;
                            // İptal edilmişse (kayıt silinmiş) yanıt gönderilmez.
                            let live = guard.registry.lock().unwrap_or_else(|e| e.into_inner()).remove(&guard.key).is_some();
                            if live {
                                let mut reply = rpc_result(&guard.reply_id, tool_result(&outcome));
                                if reply.to_string().len() > MAX_FRAME_BYTES {
                                    // Aşırı büyük sonuç: genel hata sonucu (yalnız tools/call yanıtlarında).
                                    reply = rpc_result(&guard.reply_id, tool_result(&ToolOutcome::Error));
                                }
                                emit(&guard.out, reply).await;
                            }
                        });
                        map.insert(key, task.abort_handle());
                        false
                    }
                };
                if busy {
                    emit(&tx, rpc_error(id, -32000, "çok fazla eşzamanlı çağrı")).await;
                }
            }
            _ => {
                emit(&tx, rpc_error(id, -32601, "yöntem bulunamadı")).await;
            }
        }
    }

    for (_, handle) in inflight.lock().unwrap_or_else(|e| e.into_inner()).drain() {
        handle.abort();
    }
    drop(tx);
    let _ = writer_task.await;
    Ok(())
}

/// Üretim girişi: gerçek stdin/stdout ve IPC arka ucu.
pub async fn run_stdio() -> Result<()> {
    log("başladı");
    serve(tokio::io::stdin(), tokio::io::stdout(), Arc::new(IpcBackend)).await
}
