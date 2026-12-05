//! Talking to the server, shared by every platform backend.

use crate::config::Config;
use std::time::{Duration, SystemTime};
use usagetime_common::IngestRequest;

/// How long a server stays trusted without being asked again who it is.
const VERIFIED_FOR: Duration = Duration::from_secs(90);

/// Sends activity to the configured server.
///
/// A laptop or phone roams: away from home the configured address may not
/// answer, or may belong to somebody else's machine. So before the token and
/// any activity are sent to a server that has not answered recently, it is
/// asked (without credentials) whether it is a UsageTime server at all.
pub struct Uploader {
    agent: ureq::Agent,
    verified: Option<SystemTime>,
}

impl Uploader {
    pub fn new(timeout_secs: u64) -> Self {
        let agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(timeout_secs))).build().into();
        Uploader { agent, verified: None }
    }

    pub fn send(&mut self, cfg: &Config, req: &IngestRequest) -> Result<(), String> {
        // Wall-clock time, so that a suspend counts: the network may have changed.
        let fresh = self.verified.and_then(|t| t.elapsed().ok()).is_some_and(|age| age < VERIFIED_FOR);
        self.verified = None;
        if !fresh {
            self.identify(cfg)?;
        }
        let mut call = self.agent.post(format!("{}/api/v1/ingest", cfg.server_url));
        if !cfg.token.is_empty() {
            call = call.header("Authorization", format!("Bearer {}", cfg.token));
        }
        call.send_json(req).map_err(|e| e.to_string())?;
        self.verified = Some(SystemTime::now());
        Ok(())
    }

    fn identify(&self, cfg: &Config) -> Result<(), String> {
        let mut res = self.agent.get(format!("{}/api/v1/status", cfg.server_url)).call().map_err(|e| e.to_string())?;
        let status: serde_json::Value = res.body_mut().read_json().map_err(|_| not_ours(cfg))?;
        if status["name"] == "usagetime-server" { Ok(()) } else { Err(not_ours(cfg)) }
    }
}

fn not_ours(cfg: &Config) -> String {
    format!("{} is not a UsageTime server", cfg.server_url)
}

/// The dashboard's address, carrying the token so the browser does not ask for
/// it. It travels in the fragment, which browsers do not send to the server.
pub fn stats_url(cfg: &Config) -> String {
    if cfg.token.is_empty() {
        return cfg.server_url.clone();
    }
    let mut url = format!("{}/#token=", cfg.server_url);
    for b in cfg.token.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            url.push(b as char);
        } else {
            url.push_str(&format!("%{b:02X}"));
        }
    }
    url
}

/// Open a URL or file with the desktop's default program.
pub fn open(target: &str) {
    let opener = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    match std::process::Command::new(opener).arg(target).spawn() {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
        Err(e) => eprintln!("usagetime-client: could not open {target}: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stats_url_carries_the_token_in_the_fragment() {
        let mut cfg = Config { server_url: "http://10.0.0.2:7878".into(), ..Config::default() };
        assert_eq!(stats_url(&cfg), "http://10.0.0.2:7878");
        cfg.token = "a b&c#d/é".into();
        assert_eq!(stats_url(&cfg), "http://10.0.0.2:7878/#token=a%20b%26c%23d%2F%C3%A9");
    }
}
