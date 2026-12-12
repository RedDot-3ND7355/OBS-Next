//! A tiny blocking HTTPS client (TLS through the OS) for the few web APIs
//! OBS Next calls (Twitch sign-in and moderation, Kick's channel lookup).

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

pub struct Response {
    pub status: u16,
    pub body: String,
    /// The body as received (images…).
    pub raw: Vec<u8>,
    /// Where a redirect points.
    pub location: Option<String>,
}

impl Response {
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    pub fn json(&self) -> serde_json::Value {
        serde_json::from_str(&self.body).unwrap_or_default()
    }

    /// The API's error message, or the status.
    pub fn error(&self) -> String {
        let v = self.json();
        v["message"]
            .as_str()
            .map(String::from)
            .unwrap_or_else(|| format!("HTTP {}", self.status))
    }
}

/// `method` `url` (https only) with headers and an optional body.
pub fn request(
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> Result<Response, String> {
    let rest = url
        .strip_prefix("https://")
        .ok_or("only https:// addresses")?;
    let (host, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let tcp = TcpStream::connect((host, 443)).map_err(|e| format!("can't reach {host}: {e}"))?;
    let _ = tcp.set_read_timeout(Some(Duration::from_secs(15)));
    let _ = tcp.set_write_timeout(Some(Duration::from_secs(15)));
    let tls = native_tls::TlsConnector::new().map_err(|e| e.to_string())?;
    let mut s = tls.connect(host, tcp).map_err(|e| format!("{host}: {e}"))?;
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n");
    if !headers
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("user-agent"))
    {
        req.push_str("User-Agent: OBS-Next\r\n");
    }
    if !headers
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("accept"))
    {
        req.push_str("Accept: application/json\r\n");
    }
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if let Some(b) = body {
        req.push_str(&format!("Content-Length: {}\r\n", b.len()));
    } else if matches!(method, "POST" | "PUT" | "PATCH") {
        req.push_str("Content-Length: 0\r\n");
    }
    req.push_str("\r\n");
    if let Some(b) = body {
        req.push_str(b);
    }
    s.write_all(req.as_bytes()).map_err(|e| e.to_string())?;
    let mut raw = Vec::new();
    // Servers may end TLS abruptly after "Connection: close": keep what came.
    let _ = s.read_to_end(&mut raw);
    parse(&raw).ok_or_else(|| format!("{host}: no answer"))
}

fn parse(raw: &[u8]) -> Option<Response> {
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&raw[..split]).to_string();
    let mut body = raw[split + 4..].to_vec();
    let status: u16 = head.split_whitespace().nth(1)?.parse().ok()?;
    let chunked = head.lines().any(|l| {
        let l = l.to_ascii_lowercase();
        l.starts_with("transfer-encoding:") && l.contains("chunked")
    });
    if chunked {
        body = dechunk(&body);
    }
    let location = head.lines().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim()
            .eq_ignore_ascii_case("location")
            .then(|| v.trim().to_string())
    });
    Some(Response {
        status,
        body: String::from_utf8_lossy(&body).into_owned(),
        raw: body,
        location,
    })
}

fn dechunk(mut b: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let Some(eol) = b.windows(2).position(|w| w == b"\r\n") else {
            break;
        };
        let size_txt = String::from_utf8_lossy(&b[..eol]);
        let Ok(size) = usize::from_str_radix(size_txt.split(';').next().unwrap_or("").trim(), 16)
        else {
            break;
        };
        b = &b[eol + 2..];
        if size == 0 || b.len() < size {
            out.extend_from_slice(&b[..size.min(b.len())]);
            break;
        }
        out.extend_from_slice(&b[..size]);
        b = &b[(size + 2).min(b.len())..];
    }
    out
}

/// GET a file (an image…), following up to 3 redirects. Capped at `max`
/// bytes.
pub fn get_bytes(url: &str, max: usize) -> Result<Vec<u8>, String> {
    let mut url = url.to_string();
    for _ in 0..4 {
        let r = request("GET", &url, &[("Accept", "*/*")], None)?;
        match (r.status, r.location) {
            (301 | 302 | 303 | 307 | 308, Some(next)) => {
                url = if next.starts_with("https://") {
                    next
                } else if let Some(path) = next.strip_prefix('/') {
                    let host = url
                        .strip_prefix("https://")
                        .and_then(|r| r.split('/').next())
                        .unwrap_or_default()
                        .to_string();
                    format!("https://{host}/{path}")
                } else {
                    return Err(format!("redirect to {next}"));
                };
            }
            (200..=299, _) if r.raw.len() <= max => return Ok(r.raw),
            (200..=299, _) => return Err("too large".into()),
            (s, _) => return Err(format!("HTTP {s}")),
        }
    }
    Err("too many redirects".into())
}

/// application/x-www-form-urlencoded value.
pub fn form_encode(v: &str) -> String {
    let mut out = String::new();
    for b in v.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_chunked() {
        let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n";
        let r = parse(raw).expect("response");
        assert_eq!(r.status, 200);
        assert_eq!(r.body, "hello world");
    }
}
