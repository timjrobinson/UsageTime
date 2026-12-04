//! Server settings: edited on the dashboard's Settings page and stored in the
//! database, with the model connection optionally pinned by the environment.

use crate::db;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
pub struct Settings {
    /// IANA zone used when a request does not name one. Empty = the server's zone.
    pub timezone: String,
    pub ai: AiSettings,
}

/// How to reach the language model used for automatic classification.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct AiSettings {
    pub enabled: bool,
    /// "anthropic" or "openai" (any OpenAI-compatible chat completions API).
    pub provider: String,
    /// API root. Empty = the provider's default.
    pub base_url: String,
    pub model: String,
    pub api_key: String,
    /// Free text describing what counts as productive for this person.
    pub about_me: String,
}

impl Default for AiSettings {
    fn default() -> Self {
        AiSettings {
            enabled: false,
            provider: "anthropic".into(),
            base_url: String::new(),
            model: "claude-haiku-5-5".into(),
            api_key: String::new(),
            about_me: String::new(),
        }
    }
}

/// Environment variables that take precedence over what the dashboard saved,
/// so a key can live in a `.env` file instead of the database.
pub const ENV_AI_API_KEY: &str = "USAGETIME_AI_API_KEY";
pub const ENV_AI_BASE_URL: &str = "USAGETIME_AI_BASE_URL";
pub const ENV_AI_MODEL: &str = "USAGETIME_AI_MODEL";
pub const ENV_AI_PROVIDER: &str = "USAGETIME_AI_PROVIDER";
pub const ENV_AI_ENABLED: &str = "USAGETIME_AI_ENABLED";

pub fn env(key: &str) -> Option<String> {
    std::env::var(key).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

/// Exactly what the dashboard saved. Use this when changing settings, so that
/// values from the environment are never written into the database.
pub fn stored(conn: &rusqlite::Connection) -> Settings {
    db::get_setting(conn, "settings").and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

pub fn save(conn: &rusqlite::Connection, settings: &Settings) -> rusqlite::Result<()> {
    db::set_setting(conn, "settings", &serde_json::to_string(settings).unwrap_or_default())
}

/// The settings in force: the stored ones with the environment applied on top.
pub fn load(conn: &rusqlite::Connection) -> Settings {
    with_env(stored(conn), env)
}

fn with_env(mut s: Settings, env: impl Fn(&str) -> Option<String>) -> Settings {
    if let Some(v) = env(ENV_AI_PROVIDER) {
        s.ai.provider = provider(&v);
    }
    if let Some(v) = env(ENV_AI_BASE_URL) {
        // A custom address without a named provider means an OpenAI-compatible API.
        if env(ENV_AI_PROVIDER).is_none() {
            s.ai.provider = "openai".into();
        }
        s.ai.base_url = v;
    }
    if let Some(v) = env(ENV_AI_MODEL) {
        s.ai.model = v;
    }
    if let Some(v) = env(ENV_AI_API_KEY) {
        s.ai.api_key = v;
    }
    if let Some(v) = env(ENV_AI_ENABLED) {
        s.ai.enabled = matches!(v.to_lowercase().as_str(), "1" | "true" | "yes" | "on");
    }
    s
}

pub fn provider(name: &str) -> String {
    if name.eq_ignore_ascii_case("anthropic") { "anthropic" } else { "openai" }.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn environment_overrides_stored_settings() {
        let stored = Settings { ai: AiSettings { api_key: "from-dashboard".into(), about_me: "me".into(), ..Default::default() }, ..Default::default() };
        let vars = |k: &str| match k {
            ENV_AI_BASE_URL => Some("http://10.0.0.2:4090/v1".to_string()),
            ENV_AI_API_KEY => Some("from-env".to_string()),
            ENV_AI_ENABLED => Some("true".to_string()),
            _ => None,
        };
        let s = with_env(stored.clone(), vars);
        assert_eq!((s.ai.provider.as_str(), s.ai.base_url.as_str(), s.ai.api_key.as_str()), ("openai", "http://10.0.0.2:4090/v1", "from-env"));
        assert!(s.ai.enabled);
        assert_eq!((s.ai.model.as_str(), s.ai.about_me.as_str()), ("claude-haiku-5-5", "me"));

        let untouched = with_env(stored, |_| None);
        assert_eq!((untouched.ai.provider.as_str(), untouched.ai.api_key.as_str()), ("anthropic", "from-dashboard"));
        assert!(!untouched.ai.enabled);
    }
}
