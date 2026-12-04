//! Privacy settings, applied to every focused window before the tracker sees it.
//!
//! Platform independent: a backend only has to describe the focused window.

use crate::config::Config;
use crate::tracker::Focus;
use usagetime_common::normalize_title;

/// The focused window as a platform backend reports it.
pub struct Window<'a> {
    pub app: &'a str,
    pub title: &'a str,
    /// The window showed a private new-tab page at some point: see
    /// [`opens_private_window`].
    pub private: bool,
}

/// What to record for a focused window. `None` = nothing at all.
pub fn apply(cfg: &Config, w: Window) -> Option<Focus> {
    let app = w.app.to_lowercase();
    if cfg.ignore_apps.iter().any(|a| a.to_lowercase() == app) {
        return None;
    }
    if !cfg.track_incognito && (w.private || is_private_title(w.title)) {
        return None;
    }
    let title = w.title.to_lowercase();
    let hidden = cfg.hide_titles_containing.iter().any(|h| !h.is_empty() && title.contains(&h.to_lowercase()));
    Some(Focus {
        app: if w.app.is_empty() { "unknown".into() } else { w.app.to_string() },
        title: if hidden { "(hidden)".into() } else { normalize_title(w.title) },
    })
}

/// Browsers that label every title of a private window: Firefox and its forks
/// end it with "Private Browsing", Edge inserts "[InPrivate]".
pub fn is_private_title(title: &str) -> bool {
    let t = title.trim_end().to_lowercase();
    t.ends_with("private browsing") || t.contains("[inprivate]")
}

/// Chromium browsers (Chrome, Brave, ...) do not label private windows: the
/// only giveaway is the new-tab page such a window opens with, "New Incognito
/// Tab". Backends remember a window that showed it as private until it closes.
pub fn opens_private_window(title: &str) -> bool {
    let t = title.trim_start().to_lowercase();
    ["new incognito tab", "new private tab", "new inprivate tab"].iter().any(|p| t.starts_with(p))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn win<'a>(app: &'a str, title: &'a str, private: bool) -> Window<'a> {
        Window { app, title, private }
    }

    #[test]
    fn recognises_private_windows() {
        assert!(is_private_title("Example Domain — Mozilla Firefox Private Browsing"));
        assert!(is_private_title("News - [InPrivate] - Microsoft Edge"));
        assert!(!is_private_title("What is private browsing? - Wikipedia — Mozilla Firefox"));
        assert!(!is_private_title("Example Domain - Google Chrome"));
        assert!(opens_private_window("New Incognito Tab - Google Chrome"));
        assert!(opens_private_window("New Private Tab - Brave"));
        assert!(!opens_private_window("New Tab - Google Chrome"));
        assert!(!opens_private_window("How to open a new incognito tab - Google Search - Google Chrome"));
    }

    #[test]
    fn private_windows_are_skipped_unless_enabled() {
        let mut cfg = Config::default();
        assert!(apply(&cfg, win("firefox", "Bank — Mozilla Firefox Private Browsing", false)).is_none());
        // A Chromium window remembered as private, now on an ordinary page.
        assert!(apply(&cfg, win("google-chrome", "Bank - Google Chrome", true)).is_none());
        assert!(apply(&cfg, win("google-chrome", "Bank - Google Chrome", false)).is_some());
        cfg.track_incognito = true;
        let f = apply(&cfg, win("google-chrome", "Bank - Google Chrome", true)).unwrap();
        assert_eq!((f.app.as_str(), f.title.as_str()), ("google-chrome", "Bank - Google Chrome"));
    }

    #[test]
    fn ignored_apps_and_hidden_titles() {
        let cfg = Config { ignore_apps: vec!["KeePassXC".into()], hide_titles_containing: vec!["bank".into()], ..Config::default() };
        assert!(apply(&cfg, win("keepassxc", "Passwords", false)).is_none());
        assert_eq!(apply(&cfg, win("firefox", "My Bank — Mozilla Firefox", false)).unwrap().title, "(hidden)");
        assert_eq!(apply(&cfg, win("", "(3) Inbox", false)).unwrap(), Focus { app: "unknown".into(), title: "Inbox".into() });
    }
}
