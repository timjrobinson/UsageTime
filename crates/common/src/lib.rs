//! Wire types shared by the UsageTime client and server.
//!
//! The protocol is deliberately tiny so that new clients (other desktops, phones,
//! browser extensions) only need to POST JSON to `/api/v1/ingest`.

pub mod seal;

use serde::{Deserialize, Serialize};
use std::time::{SystemTime, UNIX_EPOCH};

/// Default port the server listens on and the client reports to.
pub const DEFAULT_PORT: u16 = 7878;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SpanKind {
    /// The user was present and `app`/`title` was the focused window.
    Active,
    /// No keyboard or mouse input for longer than the idle timeout.
    Afk,
}

/// A contiguous stretch of time on one device. Timestamps are Unix milliseconds (UTC).
///
/// `(device, start)` identifies a span: re-sending a span with the same `start`
/// and a later `end` extends it, which is how the client keeps the open span live.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Span {
    pub start: i64,
    pub end: i64,
    pub kind: SpanKind,
    #[serde(default)]
    pub app: String,
    #[serde(default)]
    pub title: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct DeviceInfo {
    /// Stable unique id generated once per install.
    pub id: String,
    /// Human readable name, e.g. the hostname.
    pub name: String,
    /// "linux", "windows", "macos", "android", ...
    #[serde(default)]
    pub platform: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct IngestRequest {
    pub device: DeviceInfo,
    pub events: Vec<Span>,
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Strip the noise that makes otherwise identical window titles look different:
/// spinner glyphs that terminals animate in the title, and unread counters such
/// as "(3) Inbox". Keeps the number of distinct activities (and tiny spans) down.
pub fn normalize_title(raw: &str) -> String {
    let mut s = raw.trim();
    loop {
        let before = s;
        // Leading spinner / status glyphs (braille patterns, dingbats, bullets).
        s = s.trim_start_matches(|c: char| {
            matches!(c as u32, 0x2800..=0x28FF | 0x2700..=0x27BF | 0x25A0..=0x25FF | 0x2022 | 0x00B7)
                || c.is_whitespace()
        });
        // Leading "(12) " / "[12] " notification counters.
        for (open, close) in [('(', ')'), ('[', ']')] {
            if let Some(rest) = s.strip_prefix(open)
                && let Some(end) = rest.find(close)
                && end > 0
                && end <= 4
                && rest[..end].chars().all(|c| c.is_ascii_digit() || c == '+')
            {
                s = rest[end + 1..].trim_start();
            }
        }
        if s == before {
            break;
        }
    }
    s.chars().take(300).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_spinners_and_counters() {
        assert_eq!(normalize_title("⠋ building usagetime"), "building usagetime");
        assert_eq!(normalize_title("✳ Fix tracker"), "Fix tracker");
        assert_eq!(normalize_title("(3) Inbox - Mail"), "Inbox - Mail");
        assert_eq!(normalize_title("(99+) YouTube"), "YouTube");
        assert_eq!(normalize_title("(draft) notes"), "(draft) notes");
        assert_eq!(normalize_title("  plain  "), "plain");
    }
}
