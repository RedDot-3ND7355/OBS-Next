//! Twitch account: sign-in with the device-code flow (the user enters a
//! code on twitch.tv/activate; no password ever goes through OBS Next),
//! token refresh, and the Helix calls the Chat panel's moderation uses.
//! Needs a Twitch application's Client ID (public client, from
//! dev.twitch.tv/console), entered in Settings → Chat. All blocking: call
//! from a worker thread.

use super::http::{form_encode, request};

/// Chat, and moderating it (as the broadcaster or one of its moderators);
/// then the dashboard panels: Twitch Stats, Activity Feed and Stream
/// Information (see `DASH_SCOPES`).
pub const SCOPES: &str = "chat:read chat:edit user:read:chat user:write:chat \
     moderator:manage:banned_users moderator:manage:chat_messages \
     moderator:manage:chat_settings moderator:manage:announcements \
     channel:manage:broadcast moderator:read:followers channel:read:subscriptions \
     bits:read channel:read:redemptions moderator:read:chatters \
     moderator:manage:shoutouts channel:manage:polls channel:manage:predictions";

/// What each dashboard scope is for (a sign-in from before they were
/// asked for lacks them: the panels say what signing in again adds).
pub const DASH_SCOPES: [(&str, &str); 7] = [
    ("channel:manage:broadcast", "editing your stream information"),
    ("moderator:read:followers", "followers"),
    ("channel:read:subscriptions", "subscribers"),
    ("bits:read", "cheers"),
    ("channel:read:redemptions", "channel point redemptions"),
    ("moderator:read:chatters", "chatter count"),
    ("moderator:manage:shoutouts", "shoutouts"),
];

#[derive(Clone, Debug)]
pub struct DeviceCode {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    /// Seconds between polls, and until the code expires.
    pub interval: u64,
    pub expires_in: u64,
}

#[derive(Clone, Debug)]
pub struct Tokens {
    pub access: String,
    pub refresh: String,
}

pub enum Poll {
    /// Not entered yet (keep polling).
    Pending,
    Done(Tokens),
    Failed(String),
}

/// Start signing in: a code for the user to enter at `verification_uri`.
pub fn start_device(client_id: &str) -> Result<DeviceCode, String> {
    let body = format!(
        "client_id={}&scopes={}",
        form_encode(client_id),
        form_encode(SCOPES)
    );
    let r = request(
        "POST",
        "https://id.twitch.tv/oauth2/device",
        &[("Content-Type", "application/x-www-form-urlencoded")],
        Some(&body),
    )?;
    if !r.ok() {
        return Err(format!("Twitch refused the sign-in: {}", r.error()));
    }
    let v = r.json();
    Ok(DeviceCode {
        device_code: v["device_code"].as_str().unwrap_or_default().into(),
        user_code: v["user_code"].as_str().unwrap_or_default().into(),
        verification_uri: v["verification_uri"]
            .as_str()
            .unwrap_or("https://www.twitch.tv/activate")
            .into(),
        interval: v["interval"].as_u64().unwrap_or(5).max(1),
        expires_in: v["expires_in"].as_u64().unwrap_or(1800),
    })
}

/// Has the user entered the code yet?
pub fn poll_device(client_id: &str, device_code: &str) -> Poll {
    let body = format!(
        "client_id={}&scopes={}&device_code={}&grant_type=urn:ietf:params:oauth:grant-type:device_code",
        form_encode(client_id),
        form_encode(SCOPES),
        form_encode(device_code)
    );
    let r = match request(
        "POST",
        "https://id.twitch.tv/oauth2/token",
        &[("Content-Type", "application/x-www-form-urlencoded")],
        Some(&body),
    ) {
        Ok(r) => r,
        Err(e) => return Poll::Failed(e),
    };
    let v = r.json();
    if r.ok() {
        return Poll::Done(Tokens {
            access: v["access_token"].as_str().unwrap_or_default().into(),
            refresh: v["refresh_token"].as_str().unwrap_or_default().into(),
        });
    }
    match v["message"].as_str().unwrap_or_default() {
        "authorization_pending" | "slow_down" => Poll::Pending,
        m if !m.is_empty() => Poll::Failed(m.to_string()),
        _ => Poll::Failed(r.error()),
    }
}

/// New tokens from the refresh token.
pub fn refresh(client_id: &str, refresh: &str) -> Result<Tokens, String> {
    let body = format!(
        "client_id={}&grant_type=refresh_token&refresh_token={}",
        form_encode(client_id),
        form_encode(refresh)
    );
    let r = request(
        "POST",
        "https://id.twitch.tv/oauth2/token",
        &[("Content-Type", "application/x-www-form-urlencoded")],
        Some(&body),
    )?;
    if !r.ok() {
        return Err(r.error());
    }
    let v = r.json();
    Ok(Tokens {
        access: v["access_token"].as_str().unwrap_or_default().into(),
        refresh: v["refresh_token"].as_str().unwrap_or(refresh).into(),
    })
}

/// The last refresh: (the access token it replaced, what it gave).
static LATEST: std::sync::Mutex<Option<(String, Tokens)>> = std::sync::Mutex::new(None);

/// New tokens after `failed`'s access token was refused. Twitch's refresh
/// tokens work once, so workers that hit an expired token at the same time
/// share one refresh: whoever comes second gets the tokens the first got.
pub fn refresh_once(client_id: &str, failed: &Tokens) -> Result<Tokens, String> {
    let mut latest = LATEST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((from, t)) = latest.as_ref() {
        if *from == failed.access {
            return Ok(t.clone());
        }
    }
    let fresh = refresh(client_id, &failed.refresh)?;
    *latest = Some((failed.access.clone(), fresh.clone()));
    Ok(fresh)
}

/// Who the token belongs to: (login, user id, the scopes the user
/// allowed). Err("expired") when it needs refreshing.
pub fn validate_scopes(access: &str) -> Result<(String, String, Vec<String>), String> {
    let auth = format!("OAuth {access}");
    let r = request(
        "GET",
        "https://id.twitch.tv/oauth2/validate",
        &[("Authorization", &auth)],
        None,
    )?;
    if r.status == 401 {
        return Err("expired".into());
    }
    if !r.ok() {
        return Err(r.error());
    }
    let v = r.json();
    let scopes = v["scopes"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|s| s.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    Ok((
        v["login"].as_str().unwrap_or_default().into(),
        v["user_id"].as_str().unwrap_or_default().into(),
        scopes,
    ))
}

/// A Helix call failed because the access token expired (refresh, retry).
pub fn is_expired(e: &str) -> bool {
    let e = e.to_lowercase();
    e.contains("invalid oauth token") || e == "http 401" || e == "expired"
}

/// Sign out: the token stops working.
pub fn revoke(client_id: &str, access: &str) {
    let body = format!(
        "client_id={}&token={}",
        form_encode(client_id),
        form_encode(access)
    );
    let _ = request(
        "POST",
        "https://id.twitch.tv/oauth2/revoke",
        &[("Content-Type", "application/x-www-form-urlencoded")],
        Some(&body),
    );
}

/// Helix calls as the signed-in user (`me`) on `broadcaster`'s chat.
#[derive(Clone)]
pub struct Helix {
    pub client_id: String,
    pub access: String,
    pub me: String,
    pub broadcaster: String,
}

impl Helix {
    fn call(
        &self,
        method: &str,
        path: &str,
        body: Option<serde_json::Value>,
    ) -> Result<serde_json::Value, String> {
        let auth = format!("Bearer {}", self.access);
        let text = body.map(|b| b.to_string());
        let r = request(
            method,
            &format!("https://api.twitch.tv/helix/{path}"),
            &[
                ("Authorization", &auth),
                ("Client-Id", &self.client_id),
                ("Content-Type", "application/json"),
            ],
            text.as_deref(),
        )?;
        if r.ok() {
            Ok(r.json())
        } else {
            Err(r.error())
        }
    }

    /// A GET on Helix (`path` after /helix/).
    pub fn get(&self, path: &str) -> Result<serde_json::Value, String> {
        self.call("GET", path, None)
    }

    /// A user's id from their login name.
    pub fn user_id(&self, login: &str) -> Result<String, String> {
        let v = self.call("GET", &format!("users?login={}", form_encode(login)), None)?;
        v["data"][0]["id"]
            .as_str()
            .map(String::from)
            .ok_or_else(|| format!("no Twitch user \"{login}\""))
    }

    fn q(&self) -> String {
        format!(
            "broadcaster_id={}&moderator_id={}",
            self.broadcaster, self.me
        )
    }

    pub fn send(&self, text: &str, reply_to: Option<&str>) -> Result<(), String> {
        let mut body = serde_json::json!({
            "broadcaster_id": self.broadcaster,
            "sender_id": self.me,
            "message": text,
        });
        if let Some(id) = reply_to {
            body["reply_parent_message_id"] = id.into();
        }
        let v = self.call("POST", "chat/messages", Some(body))?;
        match v["data"][0]["is_sent"].as_bool() {
            Some(false) => Err(v["data"][0]["drop_reason"]["message"]
                .as_str()
                .unwrap_or("message not sent")
                .to_string()),
            _ => Ok(()),
        }
    }

    pub fn delete_message(&self, id: &str) -> Result<(), String> {
        self.call(
            "DELETE",
            &format!(
                "moderation/chat?{}&message_id={}",
                self.q(),
                form_encode(id)
            ),
            None,
        )
        .map(|_| ())
    }

    /// Ban (`seconds` None) or time out.
    pub fn ban(&self, user_id: &str, seconds: Option<u32>, reason: &str) -> Result<(), String> {
        let mut data = serde_json::json!({ "user_id": user_id, "reason": reason });
        if let Some(s) = seconds {
            data["duration"] = s.into();
        }
        self.call(
            "POST",
            &format!("moderation/bans?{}", self.q()),
            Some(serde_json::json!({ "data": data })),
        )
        .map(|_| ())
    }

    pub fn unban(&self, user_id: &str) -> Result<(), String> {
        self.call(
            "DELETE",
            &format!(
                "moderation/bans?{}&user_id={}",
                self.q(),
                form_encode(user_id)
            ),
            None,
        )
        .map(|_| ())
    }

    pub fn clear_chat(&self) -> Result<(), String> {
        self.call("DELETE", &format!("moderation/chat?{}", self.q()), None)
            .map(|_| ())
    }

    /// Chat modes (slow_mode, follower_mode, subscriber_mode,
    /// emote_mode, unique_chat_mode…).
    pub fn chat_settings(&self) -> Result<serde_json::Value, String> {
        let v = self.call("GET", &format!("chat/settings?{}", self.q()), None)?;
        Ok(v["data"][0].clone())
    }

    pub fn set_chat_settings(
        &self,
        changes: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        let v = self.call(
            "PATCH",
            &format!("chat/settings?{}", self.q()),
            Some(changes),
        )?;
        Ok(v["data"][0].clone())
    }

    // ---- Dashboard (the broadcaster's own channel) ----

    /// The live stream, if live: viewer_count, started_at, game_name, title.
    pub fn stream(&self) -> Result<Option<serde_json::Value>, String> {
        let v = self.call("GET", &format!("streams?user_id={}", self.broadcaster), None)?;
        Ok(v["data"].get(0).cloned())
    }

    /// Channel information: title, game_id / game_name, tags,
    /// broadcaster_language, content_classification_labels,
    /// is_branded_content.
    pub fn channel(&self) -> Result<serde_json::Value, String> {
        let v = self.call(
            "GET",
            &format!("channels?broadcaster_id={}", self.broadcaster),
            None,
        )?;
        Ok(v["data"][0].clone())
    }

    /// Change channel information (only the fields given).
    pub fn set_channel(&self, changes: serde_json::Value) -> Result<(), String> {
        self.call(
            "PATCH",
            &format!("channels?broadcaster_id={}", self.broadcaster),
            Some(changes),
        )
        .map(|_| ())
    }

    /// Follower count, and the newest follower (name) when allowed to see
    /// the list (moderator:read:followers).
    pub fn followers(&self) -> Result<(u64, Option<String>), String> {
        let v = self.call(
            "GET",
            &format!("channels/followers?broadcaster_id={}&first=1", self.broadcaster),
            None,
        )?;
        Ok((
            v["total"].as_u64().unwrap_or(0),
            v["data"][0]["user_name"].as_str().map(String::from),
        ))
    }

    /// Subscriber count and sub points (channel:read:subscriptions).
    pub fn subscribers(&self) -> Result<(u64, u64), String> {
        let v = self.call(
            "GET",
            &format!("subscriptions?broadcaster_id={}&first=1", self.broadcaster),
            None,
        )?;
        Ok((
            v["total"].as_u64().unwrap_or(0),
            v["points"].as_u64().unwrap_or(0),
        ))
    }

    /// People in chat (moderator:read:chatters).
    pub fn chatters(&self) -> Result<u64, String> {
        let v = self.call("GET", &format!("chat/chatters?{}&first=1", self.q()), None)?;
        Ok(v["total"].as_u64().unwrap_or(0))
    }

    /// Categories matching `query`: (id, name).
    pub fn search_categories(&self, query: &str) -> Result<Vec<(String, String)>, String> {
        let v = self.call(
            "GET",
            &format!("search/categories?query={}&first=10", form_encode(query)),
            None,
        )?;
        Ok(v["data"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|c| {
                        (
                            c["id"].as_str().unwrap_or_default().to_string(),
                            c["name"].as_str().unwrap_or_default().to_string(),
                        )
                    })
                    .filter(|(id, _)| !id.is_empty())
                    .collect()
            })
            .unwrap_or_default())
    }

    /// Content classification labels: (id, name, description).
    pub fn classification_labels(&self) -> Result<Vec<(String, String, String)>, String> {
        let v = self.call("GET", "content_classification_labels?locale=en-US", None)?;
        Ok(v["data"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|c| {
                        let s = |k: &str| c[k].as_str().unwrap_or_default().to_string();
                        (s("id"), s("name"), s("description"))
                    })
                    .collect()
            })
            .unwrap_or_default())
    }

    /// Shout out another channel (moderator:manage:shoutouts).
    pub fn shoutout(&self, to_user_id: &str) -> Result<(), String> {
        self.call(
            "POST",
            &format!(
                "chat/shoutouts?from_broadcaster_id={}&to_broadcaster_id={}&moderator_id={}",
                self.broadcaster,
                form_encode(to_user_id),
                self.me
            ),
            None,
        )
        .map(|_| ())
    }

    /// Subscribe a WebSocket session to an EventSub event.
    pub fn eventsub_subscribe(&self, body: serde_json::Value) -> Result<(), String> {
        self.call("POST", "eventsub/subscriptions", Some(body)).map(|_| ())
    }

    pub fn announce(&self, text: &str) -> Result<(), String> {
        self.call(
            "POST",
            &format!("chat/announcements?{}", self.q()),
            Some(serde_json::json!({ "message": text })),
        )
        .map(|_| ())
    }
}
