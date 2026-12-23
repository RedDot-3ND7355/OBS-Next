//! The aim trainer's input overlays, served by OBS Next itself, the way the
//! AimTrainerKbmOverlay companion serves them: same address
//! (http://127.0.0.1:17833, or 17834 / 17835 if that's taken), same pages,
//! same WebSocket messages. The companion app isn't needed any more.
//!
//! - `/overlaykbm`, `/overlaykbm3d`: the keyboard & mouse overlays, fed with
//!   `kbm` messages on `/ws` (keys, buttons, wheel, raw mouse movement), also
//!   when the page itself comes from aim.bnsbuddy.com.
//! - `/overlay`, `/overlay3d`: the controller overlays with a small script
//!   added in front: `navigator.getGamepads()` returns the controllers OBS
//!   Next reads (`pads` messages on `/ws`), so they keep moving while a game
//!   is focused. In a browser they only see pads while their own window is.
//! - `/api/overlay/*`: forwarded to aim.bnsbuddy.com (PB alerts with
//!   `?user=`); the live stream endpoint isn't, so pages fall back to polling.
//!
//! Input comes from `global_input`. Listens on 127.0.0.1 only; pages from
//! other sites can't connect to `/ws`.

use super::global_input;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// The ports the overlay pages look for the companion on.
pub const PORTS: [u16; 3] = [17833, 17834, 17835];

const OVERLAY: &str = include_str!("../../overlays/overlays/overlay.html");
const OVERLAY_3D: &str = include_str!("../../overlays/overlays/overlay3d.html");
const OVERLAY_KBM: &str = include_str!("../../overlays/overlays/overlaykbm.html");
const OVERLAY_KBM_3D: &str = include_str!("../../overlays/overlays/overlaykbm3d.html");
const THREE: &[u8] = include_bytes!("../../overlays/companion/web/three.module.min.js");

/// Added in front of the controller overlays' own scripts.
const PAD_SHIM: &str = r#"<script>
/* OBS Next: controllers come from OBS Next (read for the whole PC), so this
   overlay keeps working while a game is focused. */
(()=>{const pads=[];let ws=null;
const fire=(t,g)=>{try{const e=new Event(t);e.gamepad=g;dispatchEvent(e)}catch(_){}};
const mk=p=>({id:p.id,index:p.index,connected:true,mapping:"standard",timestamp:performance.now(),axes:p.axes.slice(),
  buttons:p.buttons.map(v=>({pressed:v>0.5,touched:v>0.05,value:v})),vibrationActuator:null});
function apply(list){const seen=new Set();
  for(const p of list){seen.add(p.index);const had=pads[p.index];pads[p.index]=mk(p);if(!had)fire("gamepadconnected",pads[p.index])}
  for(let i=0;i<pads.length;i++)if(pads[i]&&!seen.has(i)){const g=pads[i];g.connected=false;pads[i]=null;fire("gamepaddisconnected",g)}}
try{Object.defineProperty(Navigator.prototype,"getGamepads",{configurable:true,value:function(){const n=Math.max(4,pads.length),o=[];for(let i=0;i<n;i++)o.push(pads[i]||null);return o}})}catch(_){}
function connect(){try{ws=new WebSocket("ws://"+location.host+"/ws")}catch(_){setTimeout(connect,1000);return}
  ws.onmessage=e=>{let m;try{m=JSON.parse(e.data)}catch(_){return}if(m&&m.type==="pads")apply(m.pads||[])};
  ws.onclose=()=>{apply([]);setTimeout(connect,1000)}}
connect()})();
</script>
"#;

static STARTED: AtomicBool = AtomicBool::new(false);
static PORT: AtomicU16 = AtomicU16::new(0);
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn clients() -> &'static Mutex<Vec<(u64, TcpStream)>> {
    static C: OnceLock<Mutex<Vec<(u64, TcpStream)>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(Vec::new()))
}

/// Asked to start already (cheap check for per-frame callers).
pub fn started() -> bool {
    STARTED.load(Ordering::Relaxed)
}

/// The port being served on, once started.
pub fn port() -> Option<u16> {
    match PORT.load(Ordering::Relaxed) {
        0 => None,
        p => Some(p),
    }
}

/// A browser source URL that this server feeds: the trainer's overlay pages
/// (from aim.bnsbuddy.com or this server).
pub fn wants(url: &str) -> bool {
    let u = url.to_ascii_lowercase();
    u.contains("aim.bnsbuddy.com/overlay")
        || PORTS
            .iter()
            .any(|p| u.contains(&format!("127.0.0.1:{p}")) || u.contains(&format!("localhost:{p}")))
}

/// Start serving (once; later calls do nothing).
pub fn ensure_started() {
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    global_input::start();
    let listener = PORTS
        .iter()
        .find_map(|p| TcpListener::bind(("127.0.0.1", *p)).ok());
    let Some(listener) = listener else {
        eprintln!("overlay server: ports 17833-17835 are all taken");
        return;
    };
    let port = listener.local_addr().map(|a| a.port()).unwrap_or(0);
    PORT.store(port, Ordering::Relaxed);
    eprintln!("overlay server: http://127.0.0.1:{port}/overlaykbm (also /overlay, /overlay3d, /overlaykbm3d)");
    let _ = std::thread::Builder::new()
        .name("overlay-server".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                let _ = std::thread::Builder::new()
                    .name("overlay-client".into())
                    .spawn(move || handle(stream));
            }
        });
    let _ = std::thread::Builder::new()
        .name("overlay-feed".into())
        .spawn(broadcaster);
}

struct Request {
    target: String,
    path: String,
    headers: Vec<(String, String)>,
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

fn read_request(reader: &mut BufReader<TcpStream>) -> Option<Request> {
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let mut parts = line.split_whitespace();
    let method = parts.next()?;
    let target = parts.next()?.to_string();
    if method != "GET" && method != "HEAD" {
        return None;
    }
    let mut headers = Vec::new();
    let mut total = line.len();
    loop {
        line.clear();
        if reader.read_line(&mut line).ok()? == 0 {
            return None;
        }
        total += line.len();
        if total > 16 * 1024 {
            return None;
        }
        let l = line.trim_end();
        if l.is_empty() {
            break;
        }
        if let Some((k, v)) = l.split_once(':') {
            headers.push((k.trim().to_ascii_lowercase(), v.trim().to_string()));
        }
    }
    let path = target.split('?').next().unwrap_or("/").to_string();
    Some(Request {
        target,
        path,
        headers,
    })
}

fn respond(stream: &mut TcpStream, status: &str, ctype: &str, body: &[u8]) {
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

/// Only pages from this PC or the trainer's site may connect (like the
/// companion): a random website can't read your keys. No Origin at all is a
/// program, not a web page (browsers always send one). "null" is refused:
/// any website can produce it from a sandboxed frame. A local overlay file
/// sends `file://`.
fn origin_ok(origin: Option<&str>) -> bool {
    let Some(o) = origin else { return true };
    let o = o.trim().to_ascii_lowercase();
    if o == "file://" || o == "https://aim.bnsbuddy.com" {
        return true;
    }
    let host = o
        .strip_prefix("http://")
        .or_else(|| o.strip_prefix("https://"))
        .unwrap_or("");
    let host = host.split('/').next().unwrap_or("");
    let host = if host.starts_with('[') {
        host.split(']').next().map(|h| &h[1..]).unwrap_or("")
    } else {
        host.split(':').next().unwrap_or("")
    };
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

/// A controller overlay page with the gamepad script in front of its own.
fn with_shim(page: &str) -> String {
    match page.find("<script") {
        Some(i) => format!("{}{PAD_SHIM}{}", &page[..i], &page[i..]),
        None => format!("{page}{PAD_SHIM}"),
    }
}

fn handle(stream: TcpStream) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let Ok(read_half) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(read_half);
    let mut out = stream;
    let Some(req) = read_request(&mut reader) else {
        respond(&mut out, "400 Bad Request", "text/plain", b"bad request");
        return;
    };
    let upgrade = req
        .header("upgrade")
        .is_some_and(|u| u.eq_ignore_ascii_case("websocket"));
    if upgrade && req.path == "/ws" {
        websocket(req, reader, out);
        return;
    }
    const HTML: &str = "text/html; charset=utf-8";
    match req.path.as_str() {
        "/" | "/overlaykbm" | "/overlaykbm.html" => {
            respond(&mut out, "200 OK", HTML, OVERLAY_KBM.as_bytes())
        }
        "/overlaykbm3d" | "/overlaykbm3d.html" => {
            respond(&mut out, "200 OK", HTML, OVERLAY_KBM_3D.as_bytes())
        }
        "/overlay" | "/overlay.html" => {
            respond(&mut out, "200 OK", HTML, with_shim(OVERLAY).as_bytes())
        }
        "/overlay3d" | "/overlay3d.html" => {
            respond(&mut out, "200 OK", HTML, with_shim(OVERLAY_3D).as_bytes())
        }
        "/vendor/three.module.min.js" => {
            respond(&mut out, "200 OK", "text/javascript; charset=utf-8", THREE)
        }
        "/favicon.svg" | "/favicon.ico" => respond(&mut out, "204 No Content", "text/plain", b""),
        "/status" => {
            let n = clients().lock().map(|c| c.len()).unwrap_or(0);
            let body = format!(
                r#"{{"app":"OBS Next","version":"{}","clients":{n}}}"#,
                env!("CARGO_PKG_VERSION")
            );
            respond(&mut out, "200 OK", "application/json", body.as_bytes());
        }
        // Server-sent events can't be forwarded through this simple proxy:
        // a 404 makes the pages poll instead.
        "/api/overlay/stream" => respond(&mut out, "404 Not Found", "text/plain", b"not here"),
        p if p.starts_with("/api/overlay/") => {
            let url = format!("https://aim.bnsbuddy.com{}", req.target);
            match super::http::request("GET", &url, &[("Accept", "application/json")], None) {
                Ok(r) => {
                    let status = format!("{} OK", r.status);
                    respond(&mut out, &status, "application/json", &r.raw);
                }
                Err(_) => respond(&mut out, "502 Bad Gateway", "application/json", b"{}"),
            }
        }
        _ => respond(&mut out, "404 Not Found", "text/plain", b"not found"),
    }
}

fn websocket(req: Request, mut reader: BufReader<TcpStream>, mut out: TcpStream) {
    if !origin_ok(req.header("origin")) {
        respond(
            &mut out,
            "403 Forbidden",
            "text/plain",
            b"origin not allowed",
        );
        return;
    }
    let Some(key) = req.header("sec-websocket-key") else {
        respond(&mut out, "400 Bad Request", "text/plain", b"missing key");
        return;
    };
    let accept = super::websocket::base64(&super::websocket::sha1(
        format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes(),
    ));
    let resp = format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
    );
    if out.write_all(resp.as_bytes()).is_err() {
        return;
    }
    let _ = out.set_write_timeout(Some(Duration::from_secs(2)));
    let _ = reader.get_ref().set_read_timeout(None);
    // First state right away (like the companion).
    let snap = global_input::snapshot();
    let _ = write_frame(&mut out, 1, kbm_message(&snap, 0).as_bytes());
    let _ = write_frame(&mut out, 1, pads_message(&snap).as_bytes());
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let Ok(sender) = out.try_clone() else {
        return;
    };
    if let Ok(mut c) = clients().lock() {
        c.push((id, sender));
    }
    // Read until the page goes away (answer pings, ignore the rest).
    loop {
        match read_frame(&mut reader) {
            Some((8, _)) | None => break,
            Some((9, payload)) => {
                if let Ok(mut c) = clients().lock() {
                    if let Some((_, s)) = c.iter_mut().find(|(i, _)| *i == id) {
                        let _ = write_frame(s, 10, &payload);
                    }
                }
            }
            Some(_) => {}
        }
    }
    if let Ok(mut c) = clients().lock() {
        if let Some(i) = c.iter().position(|(i, _)| *i == id) {
            let (_, s) = c.remove(i);
            let _ = write_frame(&mut { s }, 8, &[]);
        }
    }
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

/// One frame from the page: (opcode, unmasked payload).
fn read_frame(r: &mut BufReader<TcpStream>) -> Option<(u8, Vec<u8>)> {
    let mut head = [0u8; 2];
    r.read_exact(&mut head).ok()?;
    let opcode = head[0] & 0x0f;
    let masked = head[1] & 0x80 != 0;
    let mut len = (head[1] & 0x7f) as u64;
    if len == 126 {
        let mut b = [0u8; 2];
        r.read_exact(&mut b).ok()?;
        len = u16::from_be_bytes(b) as u64;
    } else if len == 127 {
        let mut b = [0u8; 8];
        r.read_exact(&mut b).ok()?;
        len = u64::from_be_bytes(b);
    }
    if len > 1 << 20 {
        return None;
    }
    let mut mask = [0u8; 4];
    if masked {
        r.read_exact(&mut mask).ok()?;
    }
    let mut payload = vec![0u8; len as usize];
    r.read_exact(&mut payload).ok()?;
    if masked {
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= mask[i % 4];
        }
    }
    Some((opcode, payload))
}

fn session_id() -> &'static str {
    static S: OnceLock<String> = OnceLock::new();
    S.get_or_init(|| {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        format!("n{t:x}")
    })
}

/// The companion's `kbm` message.
fn kbm_message(snap: &global_input::Snapshot, n: u64) -> String {
    serde_json::json!({
        "type": "kbm",
        "sid": session_id(),
        "n": n,
        "keys": snap.keys,
        "b": snap.buttons,
        "mx": snap.mx,
        "my": snap.my,
        "wh": snap.wheel,
        "play": true,
        "src": "obs-next",
    })
    .to_string()
}

/// Controllers for the gamepad script.
fn pads_message(snap: &global_input::Snapshot) -> String {
    let pads: Vec<serde_json::Value> = snap
        .pads
        .iter()
        .enumerate()
        .map(|(i, p)| {
            serde_json::json!({
                "index": i,
                "id": p.id,
                "buttons": p.buttons,
                "axes": p.axes,
            })
        })
        .collect();
    serde_json::json!({ "type": "pads", "pads": pads }).to_string()
}

/// Send what changed, at most every 8 ms (~120 Hz), and the full state once
/// a second as a keep-alive.
fn broadcaster() {
    let mut last_seq = u64::MAX;
    let mut last_sent = Instant::now();
    let mut last_pads = String::new();
    let mut n = 0u64;
    loop {
        let empty = clients().lock().map(|c| c.is_empty()).unwrap_or(true);
        if empty {
            // No page connected: look again a few times a second.
            std::thread::sleep(Duration::from_millis(250));
            continue;
        }
        std::thread::sleep(Duration::from_millis(8));
        let seq = global_input::seq();
        let force = last_sent.elapsed() >= Duration::from_secs(1);
        if seq == last_seq && !force {
            continue;
        }
        last_seq = seq;
        last_sent = Instant::now();
        let snap = global_input::snapshot();
        n += 1;
        let kbm = kbm_message(&snap, n);
        let pads = pads_message(&snap);
        let send_pads = force || pads != last_pads;
        last_pads = pads.clone();
        if let Ok(mut c) = clients().lock() {
            c.retain_mut(|(_, s)| {
                write_frame(s, 1, kbm.as_bytes()).is_ok()
                    && (!send_pads || write_frame(s, 1, pads.as_bytes()).is_ok())
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origins() {
        assert!(origin_ok(None));
        assert!(!origin_ok(Some("null")));
        assert!(!origin_ok(Some("")));
        assert!(origin_ok(Some("file://")));
        assert!(origin_ok(Some("https://aim.bnsbuddy.com")));
        assert!(origin_ok(Some("http://127.0.0.1:17833")));
        assert!(origin_ok(Some("http://localhost:8080")));
        assert!(origin_ok(Some("http://[::1]:17833")));
        assert!(!origin_ok(Some("https://evil.example")));
        assert!(!origin_ok(Some("http://127.0.0.1.evil.example")));
    }

    #[test]
    fn urls() {
        assert!(wants("https://aim.bnsbuddy.com/overlaykbm?scale=2"));
        assert!(wants("http://127.0.0.1:17833/overlay"));
        assert!(!wants("https://example.com/overlay"));
    }

    #[test]
    fn shim_goes_first() {
        let page = with_shim("<html><head></head><body><script>main()</script></body></html>");
        let shim = page.find("getGamepads").unwrap();
        let main = page.find("main()").unwrap();
        assert!(shim < main);
    }
}
