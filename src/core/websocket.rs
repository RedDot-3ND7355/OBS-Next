//! obs-websocket v5 compatible remote control server.
//!
//! Stream Deck, Touch Portal, Streamer.bot, Companion, OBS Blade and other
//! tools that speak obs-websocket v5 control OBS Next directly. This is a
//! native Rust server (no Qt, no plugin): RFC 6455 WebSocket over std TCP,
//! JSON (`obswebsocket.json`) messages, and v5 authentication.
//!
//! Threads only parse and frame messages. Each request goes to the UI thread
//! (`ObsNextApp::handle_remote`, which owns the app state) and the answer
//! comes back on a channel; events are broadcast to every identified client.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const DEFAULT_PORT: u16 = 4455;
/// Version reported to clients: the obs-websocket protocol we implement.
pub const PROTOCOL_VERSION: &str = "5.5.0";
const RPC_VERSION: u64 = 1;

// Opcodes.
const OP_HELLO: u64 = 0;
const OP_IDENTIFY: u64 = 1;
const OP_IDENTIFIED: u64 = 2;
const OP_REIDENTIFY: u64 = 3;
const OP_EVENT: u64 = 5;
const OP_REQUEST: u64 = 6;
const OP_REQUEST_RESPONSE: u64 = 7;
const OP_REQUEST_BATCH: u64 = 8;
const OP_REQUEST_BATCH_RESPONSE: u64 = 9;

/// Event subscription bits (`EventSubscription`).
pub mod sub {
    pub const GENERAL: u64 = 1 << 0;
    pub const CONFIG: u64 = 1 << 1;
    pub const SCENES: u64 = 1 << 2;
    pub const INPUTS: u64 = 1 << 3;
    pub const TRANSITIONS: u64 = 1 << 4;
    pub const OUTPUTS: u64 = 1 << 6;
    pub const SCENE_ITEMS: u64 = 1 << 7;
    pub const UI: u64 = 1 << 10;
    /// Everything that isn't high-volume (the obs-websocket default).
    pub const ALL: u64 = (1 << 11) - 1;
}

/// Request status codes (`RequestStatus`).
pub mod status {
    pub const SUCCESS: u16 = 100;
    pub const MISSING_REQUEST_TYPE: u16 = 203;
    pub const UNKNOWN_REQUEST_TYPE: u16 = 204;
    pub const GENERIC_ERROR: u16 = 205;
    pub const MISSING_REQUEST_FIELD: u16 = 300;
    pub const INVALID_REQUEST_FIELD_TYPE: u16 = 400;
    pub const OUTPUT_RUNNING: u16 = 500;
    pub const OUTPUT_NOT_RUNNING: u16 = 501;
    pub const OUTPUT_PAUSED: u16 = 502;
    pub const OUTPUT_NOT_PAUSED: u16 = 503;
    pub const STUDIO_MODE_NOT_ACTIVE: u16 = 506;
    pub const RESOURCE_NOT_FOUND: u16 = 600;
    pub const INVALID_RESOURCE_STATE: u16 = 604;
    pub const REQUEST_PROCESSING_FAILED: u16 = 702;
}

/// Answer to one request.
pub struct Reply {
    pub code: u16,
    pub comment: Option<String>,
    pub data: Option<Value>,
}

impl Reply {
    pub fn ok(data: Value) -> Self {
        Self {
            code: status::SUCCESS,
            comment: None,
            data: Some(data),
        }
    }
    pub fn done() -> Self {
        Self {
            code: status::SUCCESS,
            comment: None,
            data: None,
        }
    }
    pub fn err(code: u16, comment: impl Into<String>) -> Self {
        Self {
            code,
            comment: Some(comment.into()),
            data: None,
        }
    }
}

/// A request waiting for the UI thread.
pub struct Pending {
    pub request_type: String,
    pub data: Value,
    reply: Sender<Reply>,
}

impl Pending {
    pub fn answer(self, reply: Reply) {
        let _ = self.reply.send(reply);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ServerConfig {
    pub port: u16,
    /// Empty = no authentication.
    pub password: String,
}

struct Client {
    stream: Mutex<TcpStream>,
    identified: AtomicBool,
    subscriptions: AtomicU64,
}

impl Client {
    fn send(&self, op: u64, d: Value) -> bool {
        let text = json!({ "op": op, "d": d }).to_string();
        match self.stream.lock() {
            Ok(mut s) => write_frame(&mut s, 0x1, text.as_bytes()).is_ok(),
            Err(_) => false,
        }
    }
}

/// A running server. Dropping it stops it and disconnects everyone.
pub struct Server {
    pub config: ServerConfig,
    requests: Receiver<Pending>,
    clients: Arc<Mutex<HashMap<u64, Arc<Client>>>>,
    stop: Arc<AtomicBool>,
    port: u16,
    accept: Option<std::thread::JoinHandle<()>>,
}

impl Server {
    /// Listen on every interface (other devices, like a phone or a Stream
    /// Deck on another PC, can connect). `wake` runs when a request arrives.
    pub fn start(
        config: ServerConfig,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self, String> {
        let listener = TcpListener::bind(("0.0.0.0", config.port))
            .map_err(|e| format!("port {} is unavailable: {e}", config.port))?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let (tx, rx) = mpsc::channel();
        let clients: Arc<Mutex<HashMap<u64, Arc<Client>>>> = Arc::default();
        let stop = Arc::new(AtomicBool::new(false));
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        let accept = {
            let (clients, stop, password) =
                (clients.clone(), stop.clone(), config.password.clone());
            std::thread::Builder::new()
                .name("websocket-accept".into())
                .spawn(move || {
                    let mut next_id = 1u64;
                    while !stop.load(Ordering::Relaxed) {
                        match listener.accept() {
                            Ok((stream, _)) => {
                                let id = next_id;
                                next_id += 1;
                                let (clients, tx, wake, password, stop) = (
                                    clients.clone(),
                                    tx.clone(),
                                    wake.clone(),
                                    password.clone(),
                                    stop.clone(),
                                );
                                std::thread::spawn(move || {
                                    serve_client(
                                        id, stream, &clients, &tx, &*wake, &password, &stop,
                                    );
                                    if let Ok(mut c) = clients.lock() {
                                        c.remove(&id);
                                    }
                                });
                            }
                            Err(_) => std::thread::sleep(Duration::from_millis(50)),
                        }
                    }
                })
                .map_err(|e| e.to_string())?
        };
        Ok(Self {
            accept: Some(accept),
            port: config.port,
            config,
            requests: rx,
            clients,
            stop,
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// Requests waiting for an answer (answer each with `Pending::answer`).
    pub fn take_requests(&self) -> Vec<Pending> {
        self.requests.try_iter().collect()
    }

    pub fn client_count(&self) -> usize {
        self.clients
            .lock()
            .map(|c| {
                c.values()
                    .filter(|c| c.identified.load(Ordering::Relaxed))
                    .count()
            })
            .unwrap_or(0)
    }

    /// Send an event to every identified client subscribed to `intent`.
    pub fn emit(&self, intent: u64, event_type: &str, data: Value) {
        let Ok(clients) = self.clients.lock() else {
            return;
        };
        for c in clients.values() {
            if c.identified.load(Ordering::Relaxed)
                && c.subscriptions.load(Ordering::Relaxed) & intent != 0
            {
                let mut d = json!({ "eventType": event_type, "eventIntent": intent });
                if !data.is_null() {
                    d["eventData"] = data.clone();
                }
                c.send(OP_EVENT, d);
            }
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // Wait (≤50 ms) for the listener to close, so a restart can rebind the port.
        if let Some(t) = self.accept.take() {
            let _ = t.join();
        }
        if let Ok(clients) = self.clients.lock() {
            for c in clients.values() {
                if let Ok(mut s) = c.stream.lock() {
                    // 1001 "going away".
                    let _ = write_frame(&mut s, 0x8, &1001u16.to_be_bytes());
                    let _ = s.shutdown(Shutdown::Both);
                }
            }
        }
    }
}

// ---- One connection ---------------------------------------------------------

fn serve_client(
    id: u64,
    stream: TcpStream,
    clients: &Mutex<HashMap<u64, Arc<Client>>>,
    requests: &Sender<Pending>,
    wake: &(dyn Fn() + Send + Sync),
    password: &str,
    stop: &AtomicBool,
) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_nodelay(true);
    let Ok(read_half) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(read_half);
    if handshake(&mut reader, &stream).is_err() {
        return;
    }
    let client = Arc::new(Client {
        stream: Mutex::new(stream),
        identified: AtomicBool::new(false),
        subscriptions: AtomicU64::new(sub::ALL),
    });
    if let Ok(mut c) = clients.lock() {
        c.insert(id, client.clone());
    }

    // Hello, with an auth challenge when a password is set.
    let (salt, challenge) = (random_token(), random_token());
    let mut hello = json!({
        "obsWebSocketVersion": PROTOCOL_VERSION,
        "rpcVersion": RPC_VERSION,
    });
    if !password.is_empty() {
        hello["authentication"] = json!({ "challenge": challenge, "salt": salt });
    }
    client.send(OP_HELLO, hello);
    let expected_auth = (!password.is_empty()).then(|| {
        let secret = base64(&sha256(format!("{password}{salt}").as_bytes()));
        base64(&sha256(format!("{secret}{challenge}").as_bytes()))
    });

    let close = |code: u16, reason: &str| {
        if let Ok(mut s) = client.stream.lock() {
            let mut payload = code.to_be_bytes().to_vec();
            payload.extend_from_slice(reason.as_bytes());
            let _ = write_frame(&mut s, 0x8, &payload);
            let _ = s.shutdown(Shutdown::Both);
        }
    };

    while !stop.load(Ordering::Relaxed) {
        let msg = match read_message(&mut reader, &client) {
            Ok(Some(m)) => m,
            Ok(None) => continue, // control frame handled
            Err(_) => break,
        };
        let Ok(v) = serde_json::from_slice::<Value>(&msg) else {
            close(4002, "Unable to parse the message"); // MessageDecodeError
            break;
        };
        let op = v.get("op").and_then(|o| o.as_u64());
        let d = v.get("d").cloned().unwrap_or(Value::Null);
        let identified = client.identified.load(Ordering::Relaxed);
        match op {
            Some(OP_IDENTIFY) if !identified => {
                if let Some(expected) = &expected_auth {
                    if d.get("authentication").and_then(|a| a.as_str()) != Some(expected.as_str()) {
                        close(4009, "Authentication failed.");
                        break;
                    }
                }
                if let Some(s) = d.get("eventSubscriptions").and_then(|s| s.as_u64()) {
                    client.subscriptions.store(s, Ordering::Relaxed);
                }
                client.identified.store(true, Ordering::Relaxed);
                client.send(
                    OP_IDENTIFIED,
                    json!({ "negotiatedRpcVersion": RPC_VERSION }),
                );
            }
            Some(OP_REIDENTIFY) if identified => {
                if let Some(s) = d.get("eventSubscriptions").and_then(|s| s.as_u64()) {
                    client.subscriptions.store(s, Ordering::Relaxed);
                }
                client.send(
                    OP_IDENTIFIED,
                    json!({ "negotiatedRpcVersion": RPC_VERSION }),
                );
            }
            Some(OP_REQUEST) if identified => {
                let response = run_request(&d, requests, wake);
                client.send(OP_REQUEST_RESPONSE, response);
            }
            Some(OP_REQUEST_BATCH) if identified => {
                let halt = d
                    .get("haltOnFailure")
                    .and_then(|h| h.as_bool())
                    .unwrap_or(false);
                let mut results = Vec::new();
                for r in d
                    .get("requests")
                    .and_then(|r| r.as_array())
                    .into_iter()
                    .flatten()
                {
                    // Sleep requests are honoured inline (serial batches).
                    if r.get("requestType").and_then(|t| t.as_str()) == Some("Sleep") {
                        let ms = r
                            .get("requestData")
                            .and_then(|d| d.get("sleepMillis"))
                            .and_then(|m| m.as_u64())
                            .unwrap_or(0)
                            .min(50_000);
                        std::thread::sleep(Duration::from_millis(ms));
                        results.push(json!({
                            "requestType": "Sleep",
                            "requestStatus": { "result": true, "code": status::SUCCESS },
                        }));
                        continue;
                    }
                    let res = run_request(r, requests, wake);
                    let failed = res["requestStatus"]["result"] == json!(false);
                    if let Some(id) = r.get("requestId") {
                        let mut res = res;
                        res["requestId"] = id.clone();
                        results.push(res);
                    } else {
                        results.push(res);
                    }
                    if failed && halt {
                        break;
                    }
                }
                let mut out = json!({ "results": results });
                if let Some(id) = d.get("requestId") {
                    out["requestId"] = id.clone();
                }
                client.send(OP_REQUEST_BATCH_RESPONSE, out);
            }
            _ if !identified => {
                close(4007, "Not identified"); // NotIdentified
                break;
            }
            _ => {
                close(4004, "Unknown op code"); // UnknownOpCode
                break;
            }
        }
    }
    if let Ok(s) = client.stream.lock() {
        let _ = s.shutdown(Shutdown::Both);
    };
}

/// Hand a request to the UI thread and wait for its answer.
fn run_request(d: &Value, requests: &Sender<Pending>, wake: &(dyn Fn() + Send + Sync)) -> Value {
    let request_type = d.get("requestType").and_then(|t| t.as_str()).unwrap_or("");
    let mut out = json!({ "requestType": request_type });
    if let Some(id) = d.get("requestId") {
        out["requestId"] = id.clone();
    }
    let reply = if request_type.is_empty() {
        Reply::err(status::MISSING_REQUEST_TYPE, "Missing requestType")
    } else {
        let (tx, rx) = mpsc::channel();
        let pending = Pending {
            request_type: request_type.to_string(),
            data: d.get("requestData").cloned().unwrap_or_else(|| json!({})),
            reply: tx,
        };
        if requests.send(pending).is_err() {
            Reply::err(status::GENERIC_ERROR, "OBS Next is shutting down")
        } else {
            wake();
            rx.recv_timeout(Duration::from_secs(5)).unwrap_or_else(|_| {
                Reply::err(status::GENERIC_ERROR, "OBS Next didn't answer in time")
            })
        }
    };
    out["requestStatus"] = json!({ "result": reply.code == status::SUCCESS, "code": reply.code });
    if let Some(c) = reply.comment {
        out["requestStatus"]["comment"] = json!(c);
    }
    if let Some(data) = reply.data {
        out["responseData"] = data;
    }
    out
}

// ---- WebSocket protocol (RFC 6455) ------------------------------------------

fn handshake(reader: &mut BufReader<TcpStream>, stream: &TcpStream) -> Result<(), ()> {
    let mut key = None;
    let mut protocols = String::new();
    let mut line = String::new();
    let mut first = true;
    loop {
        line.clear();
        if reader.read_line(&mut line).map_err(|_| ())? == 0 {
            return Err(());
        }
        let l = line.trim_end();
        if first {
            if !l.starts_with("GET ") {
                return Err(());
            }
            first = false;
            continue;
        }
        if l.is_empty() {
            break;
        }
        if let Some((k, v)) = l.split_once(':') {
            match k.trim().to_ascii_lowercase().as_str() {
                "sec-websocket-key" => key = Some(v.trim().to_string()),
                "sec-websocket-protocol" => protocols = v.trim().to_string(),
                _ => {}
            }
        }
    }
    let mut out = stream.try_clone().map_err(|_| ())?;
    let Some(key) = key else {
        let _ = out.write_all(b"HTTP/1.1 426 Upgrade Required\r\nContent-Length: 0\r\n\r\n");
        return Err(());
    };
    // Only JSON is supported; MessagePack-only clients are refused.
    let offered: Vec<&str> = protocols
        .split(',')
        .map(|p| p.trim())
        .filter(|p| !p.is_empty())
        .collect();
    if !offered.is_empty() && !offered.contains(&"obswebsocket.json") {
        let _ = out.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n");
        return Err(());
    }
    let accept = base64(&sha1(
        format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes(),
    ));
    let mut resp = format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n"
    );
    if !offered.is_empty() {
        resp.push_str("Sec-WebSocket-Protocol: obswebsocket.json\r\n");
    }
    resp.push_str("\r\n");
    out.write_all(resp.as_bytes()).map_err(|_| ())
}

fn write_frame(s: &mut TcpStream, opcode: u8, payload: &[u8]) -> std::io::Result<()> {
    let mut frame = Vec::with_capacity(payload.len() + 10);
    frame.push(0x80 | opcode);
    match payload.len() {
        n if n < 126 => frame.push(n as u8),
        n if n <= u16::MAX as usize => {
            frame.push(126);
            frame.extend_from_slice(&(n as u16).to_be_bytes());
        }
        n => {
            frame.push(127);
            frame.extend_from_slice(&(n as u64).to_be_bytes());
        }
    }
    frame.extend_from_slice(payload);
    s.write_all(&frame)
}

/// Next complete data message (`None` after a control frame).
fn read_message(r: &mut BufReader<TcpStream>, client: &Client) -> Result<Option<Vec<u8>>, ()> {
    let mut message = Vec::new();
    loop {
        let mut head = [0u8; 2];
        r.read_exact(&mut head).map_err(|_| ())?;
        let fin = head[0] & 0x80 != 0;
        let opcode = head[0] & 0x0f;
        let masked = head[1] & 0x80 != 0;
        let mut len = (head[1] & 0x7f) as u64;
        if len == 126 {
            let mut b = [0u8; 2];
            r.read_exact(&mut b).map_err(|_| ())?;
            len = u16::from_be_bytes(b) as u64;
        } else if len == 127 {
            let mut b = [0u8; 8];
            r.read_exact(&mut b).map_err(|_| ())?;
            len = u64::from_be_bytes(b);
        }
        if len > 16 * 1024 * 1024 || message.len() as u64 + len > 16 * 1024 * 1024 {
            return Err(()); // absurd message
        }
        let mut mask = [0u8; 4];
        if masked {
            r.read_exact(&mut mask).map_err(|_| ())?;
        }
        let mut payload = vec![0u8; len as usize];
        r.read_exact(&mut payload).map_err(|_| ())?;
        if masked {
            for (i, b) in payload.iter_mut().enumerate() {
                *b ^= mask[i % 4];
            }
        }
        match opcode {
            0x8 => return Err(()), // close
            0x9 => {
                // ping → pong
                if let Ok(mut s) = client.stream.lock() {
                    let _ = write_frame(&mut s, 0xA, &payload);
                }
                // Control frames may arrive between the fragments of a
                // message: keep collecting it instead of dropping it.
                if message.is_empty() {
                    return Ok(None);
                }
            }
            0xA if message.is_empty() => return Ok(None),
            0xA => {}
            0x0..=0x2 => {
                message.extend_from_slice(&payload);
                if fin {
                    return Ok(Some(message));
                }
            }
            _ => return Err(()),
        }
    }
}

// ---- Small crypto helpers (handshake + v5 auth) -------------------------------

/// Random enough for an auth salt/challenge or a generated password.
pub fn random_token() -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut bytes = Vec::with_capacity(32);
    for i in 0..4u64 {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u64(i);
        h.write_u128(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0),
        );
        bytes.extend_from_slice(&h.finish().to_le_bytes());
    }
    base64(&bytes)
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(32)
        .collect()
}

pub fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((data.len() + 2) / 3 * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            T[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            T[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

fn md_pad(data: &[u8]) -> Vec<u8> {
    let mut m = data.to_vec();
    let bits = (data.len() as u64).wrapping_mul(8);
    m.push(0x80);
    while m.len() % 64 != 56 {
        m.push(0);
    }
    m.extend_from_slice(&bits.to_be_bytes());
    m
}

pub fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    for block in md_pad(data).chunks(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[4 * i],
                block[4 * i + 1],
                block[4 * i + 2],
                block[4 * i + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A827999),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let t = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = t;
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d, e]) {
            *x = x.wrapping_add(y);
        }
    }
    let mut out = [0u8; 20];
    for (i, v) in h.iter().enumerate() {
        out[4 * i..4 * i + 4].copy_from_slice(&v.to_be_bytes());
    }
    out
}

pub fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    for block in md_pad(data).chunks(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[4 * i],
                block[4 * i + 1],
                block[4 * i + 2],
                block[4 * i + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *x = x.wrapping_add(y);
        }
    }
    let mut out = [0u8; 32];
    for (i, v) in h.iter().enumerate() {
        out[4 * i..4 * i + 4].copy_from_slice(&v.to_be_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    #[test]
    fn digests() {
        assert_eq!(
            hex(&sha1(b"abc")),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        assert_eq!(
            hex(&sha256(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64(b"fo"), "Zm8=");
    }

    #[test]
    fn v5_auth() {
        // Same computation as obs-websocket clients (checked with Python).
        let secret = base64(&sha256(b"hunter2abc"));
        let auth = base64(&sha256(format!("{secret}xyz").as_bytes()));
        assert_eq!(auth, "44gZHD/vLVj7Kq3oNHv+P6iH8Di07kDy350ZiQFZU88=");
    }

    #[test]
    fn websocket_accept_key() {
        // RFC 6455 example.
        let k = format!(
            "dGhlIHNhbXBsZSBub25jZQ=={}",
            "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
        );
        assert_eq!(base64(&sha1(k.as_bytes())), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
    }
}
