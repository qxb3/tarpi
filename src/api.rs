use anyhow::{anyhow, bail, Context, Result};
use reqwest::{Client, RequestBuilder};
use serde_json::{json, Value};
use std::time::Duration;

/// Thin client for the SillyTavern HTTP API. Only `tarpi import-st` uses it
/// (copying things over from a SillyTavern server); chatting never does.
///
/// SillyTavern protects its API with a session cookie plus a CSRF token
/// (`GET /csrf-token`, sent back as the `x-csrf-token` header).
#[derive(Clone)]
pub struct Api {
    http: Client,
    base: String,
    csrf: String,
}

impl Api {
    pub async fn connect(base: &str) -> Result<Api> {
        let http = Client::builder()
            .cookie_store(true)
            .connect_timeout(Duration::from_secs(10))
            .build()
            .context("building HTTP client")?;
        let mut api = Api {
            http,
            base: base.trim_end_matches('/').to_string(),
            csrf: String::new(),
        };
        api.refresh_csrf().await?;
        Ok(api)
    }

    async fn refresh_csrf(&mut self) -> Result<()> {
        let resp = self
            .http
            .get(format!("{}/csrf-token", self.base))
            .timeout(Duration::from_secs(15))
            .send()
            .await
            .with_context(|| format!("could not reach SillyTavern at {}", self.base))?;
        let status = resp.status();
        if !status.is_success() {
            bail!("GET /csrf-token returned {}", status);
        }
        let v: Value = resp.json().await.context("parsing /csrf-token response")?;
        self.csrf = v
            .get("token")
            .and_then(|t| t.as_str())
            .ok_or_else(|| anyhow!("/csrf-token response had no token"))?
            .to_string();
        Ok(())
    }

    /// Start a POST request with the CSRF header attached.
    pub fn post(&self, path: &str) -> RequestBuilder {
        self.http
            .post(format!("{}{}", self.base, path))
            .header("x-csrf-token", self.csrf.as_str())
    }

    /// The card picture (`GET /characters/<avatar>`: the card PNG itself).
    pub async fn character_image(&self, avatar: &str) -> Result<Vec<u8>> {
        let mut url = reqwest::Url::parse(&self.base).context("bad server address")?;
        url.path_segments_mut()
            .map_err(|_| anyhow!("bad server address"))?
            .pop_if_empty()
            .push("characters")
            .push(avatar);
        let resp = self
            .http
            .get(url)
            .timeout(Duration::from_secs(30))
            .send()
            .await
            .context("GET /characters/<avatar>")?;
        let status = resp.status();
        if !status.is_success() {
            bail!("the server has no picture for this character ({})", status);
        }
        Ok(resp.bytes().await.context("reading the picture")?.to_vec())
    }

    async fn post_json(&self, path: &str, body: &Value) -> Result<Value> {
        let resp = self
            .post(path)
            .timeout(Duration::from_secs(30))
            .json(body)
            .send()
            .await
            .with_context(|| format!("POST {}", path))?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            bail!("{} returned {}: {}", path, status, short(&text, 300));
        }
        serde_json::from_str(&text).with_context(|| format!("invalid JSON from {}", path))
    }

    /// The user's settings.json (as served by `/api/settings/get`), parsed.
    pub async fn settings(&self) -> Result<Value> {
        let v = self.post_json("/api/settings/get", &json!({})).await?;
        let raw = v
            .get("settings")
            .and_then(|s| s.as_str())
            .ok_or_else(|| anyhow!("settings response had no `settings` string"))?;
        serde_json::from_str(raw).context("parsing SillyTavern settings.json")
    }

    /// The system prompt presets of the server: the `sysprompt` list of the
    /// `/api/settings/get` response (each entry an object, or a JSON string of
    /// one). Empty when the server has none or is too old to send them.
    pub async fn sysprompts(&self) -> Result<Vec<Value>> {
        let v = self.post_json("/api/settings/get", &json!({})).await?;
        let list = match v.get("sysprompt") {
            Some(Value::Array(a)) => a.clone(),
            _ => Vec::new(),
        };
        Ok(list
            .into_iter()
            .filter_map(|x| match x {
                Value::String(s) => serde_json::from_str::<Value>(&s).ok(),
                Value::Object(_) => Some(x),
                _ => None,
            })
            .collect())
    }

    pub async fn characters(&self) -> Result<Vec<Value>> {
        let v = self.post_json("/api/characters/all", &json!({})).await?;
        match v {
            Value::Array(a) => Ok(a),
            _ => bail!("unexpected response from /api/characters/all"),
        }
    }

    /// Chat files for a character. Each entry has `file_name` ("x.jsonl"),
    /// `file_id` and `last_mes` (file mtime in ms).
    pub async fn chats(&self, avatar: &str) -> Result<Vec<Value>> {
        let v = self
            .post_json("/api/characters/chats", &json!({ "avatar_url": avatar }))
            .await?;
        match v {
            Value::Array(a) => Ok(a),
            _ => Ok(Vec::new()), // `{error: true}` when the character has no chat folder yet
        }
    }

    /// Raw chat lines: first element is the header, the rest are messages.
    pub async fn load_chat(&self, avatar: &str, ch_name: &str, file: &str) -> Result<Vec<Value>> {
        let v = self
            .post_json(
                "/api/chats/get",
                &json!({ "ch_name": ch_name, "file_name": file, "avatar_url": avatar }),
            )
            .await?;
        match v {
            Value::Array(a) => Ok(a),
            _ => Ok(Vec::new()), // `{}` when the file does not exist
        }
    }

    /// A GET against the server (the session cookie from the CSRF dance
    /// rides along), parsed as JSON. Used best-effort for RP preset lists:
    /// callers treat any error as "this server shape has none".
    pub async fn get_json(&self, path: &str) -> Result<Value> {
        let resp = self
            .http
            .get(format!("{}{}", self.base, path))
            .header("x-csrf-token", self.csrf.as_str())
            .timeout(Duration::from_secs(15))
            .send()
            .await
            .with_context(|| format!("GET {}", path))?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            bail!("GET {} returned {}: {}", path, status, short(&text, 300));
        }
        serde_json::from_str(&text).with_context(|| format!("invalid JSON from {}", path))
    }

    /// The server's RP presets (SillyTavern Chat-Completion presets), as
    /// `(name, preset JSON)` pairs: the active one from the settings
    /// payload first, then whatever named presets the server lists
    /// (best effort — endpoint shapes vary by ST version, and a server
    /// that offers none simply yields the active one or nothing).
    pub async fn oai_presets(&self, settings: &Value) -> Vec<(String, Value)> {
        let mut out: Vec<(String, Value)> = Vec::new();
        if let Some(oai) = settings.get("oai_settings").filter(|v| v.is_object()) {
            let named = settings
                .get("preset_settings_openai")
                .and_then(|v| v.as_str())
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .unwrap_or("SillyTavern (active)");
            out.push((named.to_string(), oai.clone()));
        }
        if let Ok(list) = self.get_json("/api/presets/openai").await {
            for (name, full) in preset_list_items(&list) {
                if out.iter().any(|(n, _)| n == &name) {
                    continue;
                }
                match full {
                    Some(obj) => out.push((name, obj)),
                    None => {
                        let path = format!("/api/presets/openai/{}", url_encode(&name));
                        if let Ok(obj) = self.get_json(&path).await {
                            if obj.is_object() {
                                out.push((name, obj));
                            }
                        }
                    }
                }
            }
        }
        out
    }
}

/// Read a preset-list response generously: an array of names, an array of
/// `{name, …}` objects (ones carrying `prompts` are full presets), or an
/// object with a `presets` array. Yields `(name, full preset if inline)`.
pub fn preset_list_items(v: &Value) -> Vec<(String, Option<Value>)> {
    let arr: Vec<Value> = match v {
        Value::Array(a) => a.clone(),
        Value::Object(o) => match o.get("presets") {
            Some(Value::Array(a)) => a.clone(),
            _ => Vec::new(),
        },
        _ => Vec::new(),
    };
    let mut out = Vec::new();
    for item in &arr {
        match item {
            Value::String(s) if !s.trim().is_empty() => {
                out.push((s.trim().to_string(), None))
            }
            Value::Object(_) => {
                let name = crate::jv::jstr(item, "name");
                let name = if name.trim().is_empty() {
                    crate::jv::jstr(item, "presetName")
                } else {
                    name
                };
                if name.trim().is_empty() {
                    continue;
                }
                let full = if item.get("prompts").is_some() {
                    Some(item.clone())
                } else {
                    None
                };
                out.push((name, full));
            }
            _ => {}
        }
    }
    out
}

fn url_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn preset_list_parses_names_and_inline_presets() {
        // Names only.
        let v = json!(["Default", "Voyage"]);
        assert_eq!(
            preset_list_items(&v),
            vec![
                ("Default".to_string(), None),
                ("Voyage".to_string(), None)
            ]
        );
        // Objects with names; one carries the full preset inline.
        let v = json!([{"name":"Meta"},{"name":"Voyage","prompts":[],"temperature":1}]);
        let items = preset_list_items(&v);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0], ("Meta".to_string(), None));
        assert_eq!(items[1].0, "Voyage");
        assert!(items[1].1.is_some());
        // Wrapped in an object; junk entries skipped.
        let v = json!({"presets": ["  ", 7, {"presetName":"Old"}]});
        assert_eq!(
            preset_list_items(&v),
            vec![("Old".to_string(), None)]
        );
        assert!(preset_list_items(&json!({"nope": true})).is_empty());
        assert!(preset_list_items(&Value::Null).is_empty());
    }

    #[test]
    fn url_encode_keeps_names_intact() {
        assert_eq!(url_encode("Voyage Universal"), "Voyage%20Universal");
        assert_eq!(url_encode("a/b?c"), "a%2Fb%3Fc");
        assert_eq!(url_encode("plain-1.2"), "plain-1.2");
    }
}

pub fn short(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let cut: String = s.chars().take(max).collect();
        format!("{}…", cut)
    }
}
