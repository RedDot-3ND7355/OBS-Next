//! Kick account (public API, https://docs.kick.com): sign in through the
//! browser (OAuth 2.1 with PKCE; the answer comes back to a tiny listener
//! on `REDIRECT`), then send messages and moderate (delete, time out, ban,
//! unban). Needs the user's own Kick app (Client ID + Secret) with
//! `REDIRECT` as its redirect URL.

use super::http;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Port of the sign-in listener, and the redirect URL the Kick app needs.
pub const PORT: u16 = 47423;
pub const REDIRECT: &str = "http://localhost:47423/callback";
const SCOPES: &str =
    "user:read channel:read chat:write moderation:ban moderation:chat_message:manage";
const API: &str = "https://api.kick.com/public/v1";

#[derive(Clone, Debug)]
pub struct Tokens {
    pub access: String,
    pub refresh: String,
}

/// base64url without padding (PKCE values).
fn b64url(bytes: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, &b)| n | (b as u32) << (16 - 8 * i));
        for k in 0..chunk.len() + 1 {
            out.push(A[(n >> (18 - 6 * k) & 63) as usize] as char);
        }
    }
    out
}

/// A random PKCE verifier, its S256 challenge, and a random state.
pub fn pkce() -> Result<(String, String, String), String> {
    use sha2::Digest;
    let mut raw = [0u8; 48];
    getrandom::getrandom(&mut raw).map_err(|e| format!("no randomness: {e}"))?;
    let verifier = b64url(&raw[..32]);
    let state = b64url(&raw[32..]);
    let challenge = b64url(&sha2::Sha256::digest(verifier.as_bytes()));
    Ok((verifier, challenge, state))
}

/// The page that asks the user to allow OBS Next.
pub fn authorize_url(client_id: &str, challenge: &str, state: &str) -> String {
    let e = http::form_encode;
    format!(
        "https://id.kick.com/oauth/authorize?response_type=code&client_id={}&redirect_uri={}&scope={}&code_challenge={}&code_challenge_method=S256&state={}",
        e(client_id),
        e(REDIRECT),
        e(SCOPES).replace('+', "%20"),
        e(challenge),
        e(state)
    )
}

/// Wait (up to 5 min, or until `cancel`) for the browser to come back to
/// `REDIRECT` with the code; checks `state`.
pub fn wait_for_code(state: &str, cancel: &AtomicBool) -> Result<String, String> {
    let listener = std::net::TcpListener::bind(("127.0.0.1", PORT))
        .map_err(|e| format!("port {PORT} is busy ({e}): close what uses it and try again"))?;
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let until = Instant::now() + Duration::from_secs(300);
    while Instant::now() < until {
        if cancel.load(Ordering::SeqCst) {
            return Err("cancelled".into());
        }
        let mut s = match listener.accept() {
            Ok((s, _)) => s,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(200));
                continue;
            }
            Err(e) => return Err(e.to_string()),
        };
        let _ = s.set_nonblocking(false);
        let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
        let mut buf = [0u8; 4096];
        let n = s.read(&mut buf).unwrap_or(0);
        let req = String::from_utf8_lossy(&buf[..n]);
        let line = req.lines().next().unwrap_or_default();
        // "GET /callback?code=…&state=… HTTP/1.1" (other requests: favicon…)
        let Some(query) = line
            .strip_prefix("GET /callback?")
            .and_then(|q| q.split(' ').next())
        else {
            let _ = s.write_all(
                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
            continue;
        };
        let param = |k: &str| {
            query.split('&').find_map(|kv| {
                let (a, b) = kv.split_once('=')?;
                (a == k).then(|| url_decode(b))
            })
        };
        let (msg, result) = match (param("code"), param("state"), param("error")) {
            (Some(code), Some(st), _) if st == state => (
                "Signed in to Kick. You can close this tab and go back to OBS Next.",
                Ok(code),
            ),
            (_, _, Some(err)) => (
                "Kick sign-in was cancelled.",
                Err(format!("Kick said: {err}")),
            ),
            _ => (
                "This sign-in link doesn't match: try again from OBS Next.",
                Err("the sign-in didn't match (state)".into()),
            ),
        };
        let page = format!(
            "<!doctype html><meta charset=utf-8><title>OBS Next</title><body style=\"font-family:sans-serif;background:#0d121a;color:#e2e8f0;padding:40px\"><h2>{msg}</h2></body>"
        );
        let _ = s.write_all(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}",
                page.len()
            )
            .as_bytes(),
        );
        return result;
    }
    Err("no answer from the browser within 5 minutes".into())
}

fn url_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' if i + 2 < b.len() => {
                match std::str::from_utf8(&b[i + 1..i + 3])
                    .ok()
                    .and_then(|h| u8::from_str_radix(h, 16).ok())
                    .ok_or(())
                {
                    Ok(v) => {
                        out.push(v);
                        i += 3;
                        continue;
                    }
                    Err(_) => out.push(b'%'),
                }
            }
            b'+' => out.push(b' '),
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn token_request(form: &str) -> Result<Tokens, String> {
    let r = http::request(
        "POST",
        "https://id.kick.com/oauth/token",
        &[("Content-Type", "application/x-www-form-urlencoded")],
        Some(form),
    )?;
    let v = r.json();
    if !r.ok() {
        return Err(v["error_description"]
            .as_str()
            .or_else(|| v["error"].as_str())
            .map(String::from)
            .unwrap_or_else(|| format!("HTTP {}", r.status)));
    }
    Ok(Tokens {
        access: v["access_token"].as_str().ok_or("no token")?.to_string(),
        refresh: v["refresh_token"].as_str().unwrap_or_default().to_string(),
    })
}

/// The code from the browser → tokens.
pub fn exchange(
    client_id: &str,
    secret: &str,
    code: &str,
    verifier: &str,
) -> Result<Tokens, String> {
    let e = http::form_encode;
    token_request(&format!(
        "grant_type=authorization_code&client_id={}&client_secret={}&redirect_uri={}&code_verifier={}&code={}",
        e(client_id),
        e(secret),
        e(REDIRECT),
        e(verifier),
        e(code)
    ))
}

pub fn refresh(client_id: &str, secret: &str, refresh: &str) -> Result<Tokens, String> {
    let e = http::form_encode;
    token_request(&format!(
        "grant_type=refresh_token&client_id={}&client_secret={}&refresh_token={}",
        e(client_id),
        e(secret),
        e(refresh)
    ))
}

pub fn revoke(access: &str) {
    let _ = http::request(
        "POST",
        &format!(
            "https://id.kick.com/oauth/revoke?token={}&token_hint_type=access_token",
            http::form_encode(access)
        ),
        &[],
        None,
    );
}

/// Calls for one signed-in user on one channel.
#[derive(Clone)]
pub struct Api {
    pub access: String,
    /// The channel's broadcaster user id (0: not looked up).
    pub broadcaster: u64,
}

impl Api {
    fn call(
        &self,
        method: &str,
        path: &str,
        body: Option<serde_json::Value>,
    ) -> Result<serde_json::Value, String> {
        let auth = format!("Bearer {}", self.access);
        let body = body.map(|b| b.to_string());
        let mut headers = vec![("Authorization", auth.as_str())];
        if body.is_some() {
            headers.push(("Content-Type", "application/json"));
        }
        let r = http::request(method, &format!("{API}{path}"), &headers, body.as_deref())?;
        if r.status == 401 {
            return Err("401 expired".into());
        }
        if !r.ok() {
            return Err(r.error());
        }
        Ok(r.json())
    }

    /// The signed-in user: (id, name).
    pub fn me(&self) -> Result<(u64, String), String> {
        let v = self.call("GET", "/users", None)?;
        let u = &v["data"][0];
        Ok((
            u["user_id"].as_u64().ok_or("Kick didn't say who you are")?,
            u["name"].as_str().unwrap_or_default().to_string(),
        ))
    }

    /// A channel's broadcaster user id from its name.
    pub fn channel_id(&self, slug: &str) -> Result<u64, String> {
        let slug: String = slug
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .collect();
        let v = self.call("GET", &format!("/channels?slug={slug}"), None)?;
        v["data"][0]["broadcaster_user_id"]
            .as_u64()
            .ok_or_else(|| format!("no Kick channel \"{slug}\""))
    }

    pub fn send(&self, text: &str, reply_to: Option<&str>) -> Result<(), String> {
        let mut b = serde_json::json!({
            "broadcaster_user_id": self.broadcaster,
            "content": text,
            "type": "user",
        });
        if let Some(id) = reply_to.filter(|id| !id.is_empty()) {
            b["reply_to_message_id"] = id.into();
        }
        self.call("POST", "/chat", Some(b)).map(|_| ())
    }

    pub fn delete_message(&self, id: &str) -> Result<(), String> {
        let id: String = id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
            .collect();
        self.call("DELETE", &format!("/chat/{id}"), None)
            .map(|_| ())
    }

    /// Ban, or time out for `minutes` (1–10080).
    pub fn ban(&self, user_id: u64, minutes: Option<u32>) -> Result<(), String> {
        let mut b = serde_json::json!({
            "broadcaster_user_id": self.broadcaster,
            "user_id": user_id,
        });
        if let Some(m) = minutes {
            b["duration"] = m.clamp(1, 10080).into();
        }
        self.call("POST", "/moderation/bans", Some(b)).map(|_| ())
    }

    pub fn unban(&self, user_id: u64) -> Result<(), String> {
        let b = serde_json::json!({
            "broadcaster_user_id": self.broadcaster,
            "user_id": user_id,
        });
        self.call("DELETE", "/moderation/bans", Some(b)).map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64url() {
        assert_eq!(b64url(b""), "");
        assert_eq!(b64url(b"f"), "Zg");
        assert_eq!(b64url(b"fo"), "Zm8");
        assert_eq!(b64url(b"foo"), "Zm9v");
        assert_eq!(b64url(&[0xfb, 0xff]), "-_8");
    }

    #[test]
    fn pkce_challenge() {
        // RFC 7636 appendix B.
        use sha2::Digest;
        let v = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(
            b64url(&sha2::Sha256::digest(v.as_bytes())),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        let (verifier, challenge, state) = pkce().unwrap();
        assert_eq!(verifier.len(), 43);
        assert_eq!(challenge.len(), 43);
        assert!(!state.is_empty());
    }

    #[test]
    fn browser_comes_back() {
        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        let c = cancel.clone();
        let waiter = std::thread::spawn(move || wait_for_code("st8", &c));
        // A stray request first, then the real one.
        let mut ok = None;
        for path in ["/favicon.ico", "/callback?code=a%2Fb&state=st8"] {
            for _ in 0..50 {
                if let Ok(mut s) = std::net::TcpStream::connect(("127.0.0.1", PORT)) {
                    let _ = write!(s, "GET {path} HTTP/1.1\r\nHost: localhost\r\n\r\n");
                    let mut reply = String::new();
                    let _ = s.read_to_string(&mut reply);
                    ok = Some(reply);
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        assert!(ok.unwrap_or_default().contains("Signed in to Kick"));
        assert_eq!(waiter.join().unwrap(), Ok("a/b".to_string()));
    }

    #[test]
    fn decodes_query() {
        assert_eq!(url_decode("a%20b+c%2F"), "a b c/");
        assert_eq!(url_decode("bad%2"), "bad%2");
    }
}
