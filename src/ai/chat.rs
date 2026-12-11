//! Ultra-light native Gemini & DeepSeek client (DPAPI-sealed API keys)
//! plus a clean frameless app-window launcher for account sign-in.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::clipboard::secret::{seal, unseal};
use crate::config::data_dir;
use crate::events::{AppEvent, EventSender};
use crate::kept;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Provider {
    #[default]
    Gemini,
    DeepSeek,
}

impl Provider {
    pub fn name(self) -> &'static str {
        match self {
            Provider::Gemini => "Gemini",
            Provider::DeepSeek => "DeepSeek",
        }
    }

    pub fn url(self) -> &'static str {
        match self {
            Provider::Gemini => "https://gemini.google.com/",
            Provider::DeepSeek => "https://chat.deepseek.com/",
        }
    }
}

#[derive(Debug)]
pub struct Reply {
    pub provider: Provider,
    pub job: u64,
    pub answer: Result<String, String>,
}

#[derive(Default, Serialize, Deserialize)]
struct KeyStore {
    #[serde(default)]
    gemini: Option<String>,
    #[serde(default)]
    deepseek: Option<String>,
}

fn key_file() -> PathBuf {
    data_dir().join("ai-keys.json")
}

pub fn load_key(p: Provider) -> Option<String> {
    let store: KeyStore = kept::load(&key_file());
    let sealed = match p {
        Provider::Gemini => store.gemini,
        Provider::DeepSeek => store.deepseek,
    }?;
    unseal(&sealed).filter(|k| !k.trim().is_empty())
}

pub fn save_key(p: Provider, key: &str) {
    let mut store: KeyStore = kept::load(&key_file());
    let sealed = seal(key.trim());
    match p {
        Provider::Gemini => store.gemini = sealed,
        Provider::DeepSeek => store.deepseek = sealed,
    }
    let _ = kept::save(&key_file(), &store);
}

pub fn clear_key(p: Provider) {
    let mut store: KeyStore = kept::load(&key_file());
    match p {
        Provider::Gemini => store.gemini = None,
        Provider::DeepSeek => store.deepseek = None,
    }
    let _ = kept::save(&key_file(), &store);
}

pub fn parse_gemini_reply(status: u16, body: &str) -> Result<String, String> {
    let v: serde_json::Value = serde_json::from_str(body).map_err(|_| format!("HTTP {status}"))?;
    if status >= 400 {
        let msg = v.pointer("/error/message").and_then(|m| m.as_str()).unwrap_or("Request failed");
        return Err(msg.to_string());
    }
    let parts = v.pointer("/candidates/0/content/parts").and_then(|p| p.as_array()).ok_or("No response")?;
    let text: String = parts.iter().filter_map(|p| p.get("text").and_then(|t| t.as_str())).collect::<Vec<_>>().join("");
    if text.trim().is_empty() { Err("Empty response".into()) } else { Ok(text.trim().to_string()) }
}

pub fn parse_deepseek_reply(status: u16, body: &str) -> Result<String, String> {
    let v: serde_json::Value = serde_json::from_str(body).map_err(|_| format!("HTTP {status}"))?;
    if status >= 400 {
        let msg = v.pointer("/error/message").and_then(|m| m.as_str()).unwrap_or("Request failed");
        return Err(msg.to_string());
    }
    let text = v.pointer("/choices/0/message/content").and_then(|t| t.as_str()).ok_or("No response")?;
    if text.trim().is_empty() { Err("Empty response".into()) } else { Ok(text.trim().to_string()) }
}

pub fn ask(tx: EventSender, provider: Provider, job: u64, key: String, prompt: String) {
    crate::net::spawn("ai-chat", move || {
        let answer = run_ask(provider, &key, &prompt);
        tx.send(AppEvent::Ai(Reply { provider, job, answer }));
    });
}

fn run_ask(provider: Provider, key: &str, prompt: &str) -> Result<String, String> {
    let net = crate::net::Net::new().map_err(|e| e.to_string())?;
    match provider {
        Provider::Gemini => {
            let url = format!("https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-flash:generateContent?key={}", crate::net::url_encode(key));
            let body = serde_json::json!({
                "contents": [{ "parts": [{ "text": prompt }] }]
            });
            let (status, text) = net.post_json(&url, None, &body).map_err(|e| e.to_string())?;
            parse_gemini_reply(status, &text)
        }
        Provider::DeepSeek => {
            let url = "https://api.deepseek.com/chat/completions";
            let body = serde_json::json!({
                "model": "deepseek-chat",
                "messages": [{ "role": "user", "content": prompt }]
            });
            let (status, text) = net.post_json(url, Some(key), &body).map_err(|e| e.to_string())?;
            parse_deepseek_reply(status, &text)
        }
    }
}

fn find_browser() -> Option<PathBuf> {
    let mut candidates = vec![
        PathBuf::from(r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"),
        PathBuf::from(r"C:\Program Files\Microsoft\Edge\Application\msedge.exe"),
        PathBuf::from(r"C:\Program Files\BraveSoftware\Brave-Browser\Application\brave.exe"),
    ];
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let p = PathBuf::from(local);
        candidates.push(p.join(r"BraveSoftware\Brave-Browser\Application\brave.exe"));
        candidates.push(p.join(r"Microsoft\Edge\Application\msedge.exe"));
    }
    candidates.into_iter().find(|p| p.is_file())
}

/// Opens Gemini or DeepSeek in a clean frameless app window with a dedicated
/// persistent profile in `data\ai-profile\` so account login stays saved and
/// PixelPerch's own RAM stays near zero.
pub fn open_app_window(provider: Provider) {
    let url = provider.url();
    if let Some(exe) = find_browser() {
        let profile = data_dir().join("ai-profile");
        let _ = std::fs::create_dir_all(&profile);
        let spawned = std::process::Command::new(exe)
            .arg(format!("--app={url}"))
            .arg(format!("--user-data-dir={}", profile.display()))
            .arg("--window-size=480,720")
            .spawn();
        if spawned.is_ok() {
            return;
        }
    }
    crate::controls::system::open(url);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_gemini_success_and_error() {
        let ok = r#"{"candidates":[{"content":{"parts":[{"text":"Hello from Gemini!"}]}}]}"#;
        assert_eq!(parse_gemini_reply(200, ok).unwrap(), "Hello from Gemini!");
        let err = r#"{"error":{"message":"API key not valid"}}"#;
        assert_eq!(parse_gemini_reply(400, err).unwrap_err(), "API key not valid");
    }

    #[test]
    fn parses_deepseek_success_and_error() {
        let ok = r#"{"choices":[{"message":{"content":"Hello from DeepSeek!"}}]}"#;
        assert_eq!(parse_deepseek_reply(200, ok).unwrap(), "Hello from DeepSeek!");
        let err = r#"{"error":{"message":"Insufficient Balance"}}"#;
        assert_eq!(parse_deepseek_reply(402, err).unwrap_err(), "Insufficient Balance");
    }
}
