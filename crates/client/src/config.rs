use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Config {
    /// Where to send data. Keep it on localhost to stay fully local.
    pub server_url: String,
    /// Bearer token, only needed if the server was started with one.
    pub token: String,
    /// Name shown for this machine in the dashboard.
    pub device_name: String,
    /// Seconds without keyboard/mouse input before time counts as AFK.
    pub idle_timeout_secs: u64,
    /// How often buffered activity is sent to the server.
    pub flush_interval_secs: u64,
    /// Window switches shorter than this are folded into the previous span.
    pub min_span_secs: u64,
    /// Whether private browser windows (Incognito, Private Browsing, InPrivate)
    /// are recorded. Off by default: time in them leaves a gap, as if paused.
    pub track_incognito: bool,
    /// Windows whose title contains one of these (case-insensitive) are
    /// reported with the title replaced by "(hidden)".
    pub hide_titles_containing: Vec<String>,
    /// Apps (window class / app id, case-insensitive) that are never reported.
    pub ignore_apps: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            server_url: format!("http://127.0.0.1:{}", usagetime_common::DEFAULT_PORT),
            token: String::new(),
            device_name: hostname(),
            idle_timeout_secs: 180,
            flush_interval_secs: 30,
            min_span_secs: 2,
            track_incognito: false,
            hide_titles_containing: vec![],
            ignore_apps: vec![],
        }
    }
}

const TEMPLATE: &str = r#"# UsageTime client settings. Saved changes are picked up automatically.

# Where activity is sent. Leave on localhost to keep everything on this machine,
# or point it at another computer running usagetime-server.
server_url = "{server_url}"

# Only needed if the server was started with --token.
token = ""

# Name shown for this machine in the dashboard.
device_name = "{device_name}"

# Seconds without keyboard or mouse input before time counts as AFK.
idle_timeout_secs = 180

# How often buffered activity is sent to the server.
flush_interval_secs = 30

# Window switches shorter than this many seconds are folded into the previous one.
min_span_secs = 2

# Private browser windows (Incognito, Private Browsing, InPrivate) are not
# recorded at all unless this is true.
track_incognito = false

# Titles containing any of these are reported as "(hidden)", e.g. ["bank"].
hide_titles_containing = []

# Apps (window class) that are never reported, e.g. ["1password", "keepassxc"].
ignore_apps = []
"#;

impl Config {
    /// Load the config, writing a commented default file on first run.
    pub fn load_or_create(path: &Path) -> Result<Config, String> {
        if !path.exists() {
            if let Some(dir) = path.parent() {
                fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
            }
            let d = Config::default();
            let text = TEMPLATE
                .replace("{server_url}", &d.server_url)
                .replace("{device_name}", &d.device_name.replace('"', ""));
            fs::write(path, text).map_err(|e| format!("write {}: {e}", path.display()))?;
        }
        let text = fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
        let mut cfg: Config = toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        cfg.server_url = cfg.server_url.trim().trim_end_matches('/').to_string();
        cfg.idle_timeout_secs = cfg.idle_timeout_secs.max(10);
        cfg.flush_interval_secs = cfg.flush_interval_secs.clamp(5, 3600);
        Ok(cfg)
    }
}

/// Save what the "Configure…" page edits, keeping the rest of the settings file.
pub fn save_configured(path: &Path, server_url: &str, token: &str, track_incognito: bool) -> Result<(), String> {
    let quoted = |s: &str| toml::Value::String(s.to_string()).to_string();
    save_settings(path, &[("server_url", quoted(server_url)), ("token", quoted(token)), ("track_incognito", track_incognito.to_string())])
}

/// What the user typed as a server address, as a URL: the scheme is optional
/// (`192.168.1.10:7878` means http) and a trailing slash is dropped.
pub fn normalize_server_url(input: &str) -> Option<String> {
    let s = input.trim();
    let (scheme, rest) = ["http://", "https://"].iter().find_map(|p| s.strip_prefix(p).map(|rest| (*p, rest))).unwrap_or(("http://", s));
    let rest = rest.trim_end_matches('/');
    let usable = !rest.is_empty() && !rest.starts_with('/') && !rest.contains(char::is_whitespace);
    usable.then(|| format!("{scheme}{rest}"))
}

/// Set top-level keys to TOML literals.
fn save_settings(path: &Path, settings: &[(&str, String)]) -> Result<(), String> {
    let mut text = fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    for (key, literal) in settings {
        text = with_setting(&text, key, literal);
    }
    fs::write(path, text).map_err(|e| format!("write {}: {e}", path.display()))
}

fn with_setting(text: &str, key: &str, literal: &str) -> String {
    let line = format!("{key} = {literal}");
    let is_setting = |l: &str| l.trim_start().strip_prefix(key).is_some_and(|rest| rest.trim_start().starts_with('='));
    if !text.lines().any(is_setting) {
        // Top-level keys must come before any [table], so it goes first.
        return format!("{line}\n{text}");
    }
    let mut out: String = text.lines().map(|l| if is_setting(l) { line.as_str() } else { l }).collect::<Vec<_>>().join("\n");
    out.push('\n');
    out
}

#[cfg(test)]
fn with_track_incognito(text: &str, value: bool) -> String {
    with_setting(text, "track_incognito", &value.to_string())
}

fn env_dir(var: &str, fallback: &str) -> PathBuf {
    match std::env::var_os(var) {
        Some(v) if !v.is_empty() => PathBuf::from(v),
        _ => PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(fallback),
    }
}

pub fn default_config_path() -> PathBuf {
    env_dir("XDG_CONFIG_HOME", ".config").join("usagetime/client.toml")
}

pub fn state_dir() -> PathBuf {
    env_dir("XDG_STATE_HOME", ".local/state").join("usagetime")
}

pub fn hostname() -> String {
    // macOS has neither file; `scutil` knows the name from System Settings.
    let scutil = || {
        let out = std::process::Command::new("scutil").args(["--get", "ComputerName"]).output().ok()?;
        String::from_utf8(out.stdout).ok()
    };
    fs::read_to_string("/proc/sys/kernel/hostname")
        .or_else(|_| fs::read_to_string("/etc/hostname"))
        .ok()
        .or_else(|| if cfg!(target_os = "macos") { scutil() } else { None })
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var("HOSTNAME").ok())
        .or_else(|| std::env::var("COMPUTERNAME").ok())
        .unwrap_or_else(|| "my-computer".into())
}

/// Stable per-install device id, generated on first run.
pub fn device_id() -> Result<String, String> {
    let dir = state_dir();
    let path = dir.join("device-id");
    if let Ok(s) = fs::read_to_string(&path) {
        let s = s.trim().to_string();
        if !s.is_empty() {
            return Ok(s);
        }
    }
    fs::create_dir_all(&dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    let mut bytes = [0u8; 16];
    let random = fs::File::open("/dev/urandom").and_then(|mut f| {
        use std::io::Read;
        f.read_exact(&mut bytes)
    });
    if random.is_err() {
        // Not security sensitive: it only has to be unique among your own devices.
        let seed = usagetime_common::now_ms() as u128 ^ ((std::process::id() as u128) << 64);
        bytes = seed.to_le_bytes();
    }
    let id: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    fs::write(&path, &id).map_err(|e| format!("write {}: {e}", path.display()))?;
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_windows_are_not_tracked_by_default() {
        assert!(!Config::default().track_incognito);
        assert!(!toml::from_str::<Config>("device_name = \"old config\"").unwrap().track_incognito);
        assert!(!toml::from_str::<Config>(TEMPLATE).unwrap().track_incognito);
    }

    #[test]
    fn toggling_keeps_the_rest_of_the_file() {
        let on = with_track_incognito(TEMPLATE, true);
        assert!(toml::from_str::<Config>(&on).unwrap().track_incognito);
        assert_eq!(on.lines().count(), TEMPLATE.lines().count());
        assert!(on.contains("# Only needed if the server was started with --token."));
        assert!(!toml::from_str::<Config>(&with_track_incognito(&on, false)).unwrap().track_incognito);
        // A file written before the setting existed gains it.
        let old = "server_url = \"http://example\"\n";
        let cfg: Config = toml::from_str(&with_track_incognito(old, true)).unwrap();
        assert!(cfg.track_incognito);
        assert_eq!(cfg.server_url, "http://example");
    }

    #[test]
    fn changing_the_server_keeps_the_rest_of_the_file() {
        let token = r#"se"cret\1"#;
        let text = with_setting(TEMPLATE, "server_url", "\"https://time.example.org\"");
        let text = with_setting(&text, "token", &toml::Value::String(token.into()).to_string());
        let cfg: Config = toml::from_str(&text).unwrap();
        assert_eq!(cfg.server_url, "https://time.example.org");
        assert_eq!(cfg.token, token);
        assert_eq!(text.lines().count(), TEMPLATE.lines().count());
        assert_eq!(cfg.idle_timeout_secs, 180);
    }

    #[test]
    fn server_addresses_may_omit_the_scheme() {
        assert_eq!(normalize_server_url(" 192.168.1.10:7878/ ").as_deref(), Some("http://192.168.1.10:7878"));
        assert_eq!(normalize_server_url("https://time.example.org").as_deref(), Some("https://time.example.org"));
        assert_eq!(normalize_server_url(""), None);
        assert_eq!(normalize_server_url("http://"), None);
        assert_eq!(normalize_server_url("not a url"), None);
    }
}
