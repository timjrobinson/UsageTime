//! Talking to the server, shared by every platform backend.

use crate::config::Config;
use std::time::{Duration, SystemTime};
use usagetime_common::{IngestRequest, seal};

/// How long a server without a token stays trusted without being asked again who it is.
const VERIFIED_FOR: Duration = Duration::from_secs(90);

/// Sends activity to the configured server.
///
/// A laptop or phone roams: away from home the configured address may not
/// answer, or may belong to somebody else's machine. So with a token, neither
/// it nor the activity is sent in the clear: the upload is encrypted with a
/// key derived from the token, and it only counts as delivered when the
/// answer proves that the server has the token too (`usagetime_common::seal`).
///
/// Without a token there is nothing to prove with; the server is then only
/// asked whether it is a UsageTime server at all before activity is sent.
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
        if cfg.token.is_empty() { self.send_plain(cfg, req) } else { self.send_sealed(cfg, req) }
    }

    fn send_sealed(&self, cfg: &Config, req: &IngestRequest) -> Result<(), String> {
        let key = seal::Key::from_token(&cfg.token);
        let (body, nonce) = key.seal_request(&serde_json::to_vec(req).map_err(|e| e.to_string())?);
        let sent = self.agent.post(format!("{}/api/v1/ingest/sealed", cfg.server_url)).header("Content-Type", "application/octet-stream").send(&body[..]);
        let mut res = sent.map_err(|e| match e {
            ureq::Error::StatusCode(401) => format!("{} has a different token", cfg.server_url),
            ureq::Error::StatusCode(404) => format!("{} does not take encrypted uploads: not a UsageTime server, or one that needs updating", cfg.server_url),
            e => e.to_string(),
        })?;
        let answer = res.body_mut().read_to_vec().map_err(|e| e.to_string())?;
        // Anything can answer 200. Only the server with the token can seal the answer.
        key.open_response(&nonce, &answer).map(|_| ()).ok_or_else(|| format!("{} did not prove that it has the token", cfg.server_url))
    }

    fn send_plain(&mut self, cfg: &Config, req: &IngestRequest) -> Result<(), String> {
        // Wall-clock time, so that a suspend counts: the network may have changed.
        let fresh = self.verified.and_then(|t| t.elapsed().ok()).is_some_and(|age| age < VERIFIED_FOR);
        self.verified = None;
        if !fresh {
            self.identify(cfg)?;
        }
        self.agent.post(format!("{}/api/v1/ingest", cfg.server_url)).send_json(req).map_err(|e| e.to_string())?;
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
/// it. It travels in the fragment, which browsers do not send to the server,
/// but the page that is served can read it: only open this once the server
/// has proved that it has the token already.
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
