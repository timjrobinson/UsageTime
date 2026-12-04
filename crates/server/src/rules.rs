//! Classification rules: how a user's "this is productive / distracting"
//! decisions are generalised to every matching activity, past and future.

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Rule {
    #[serde(default)]
    pub id: i64,
    /// Match this app (window class), case-insensitive. `None` = any app.
    #[serde(default)]
    pub app: Option<String>,
    /// Match against the window title. `None` = any title.
    #[serde(default)]
    pub title: Option<String>,
    /// "contains" (default) or "exact".
    #[serde(default = "default_mode")]
    pub mode: String,
    /// -2 (very distracting) ..= 2 (very productive).
    pub score: i64,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub created_at: i64,
    /// Number of known activities this rule currently decides.
    #[serde(default)]
    pub matches: i64,
}

fn default_mode() -> String {
    "contains".into()
}

/// Rules prepared for fast matching, most specific first.
pub struct Matcher {
    rules: Vec<(Rule, Option<String>, Option<String>)>,
}

impl Matcher {
    pub fn new(mut rules: Vec<Rule>) -> Self {
        // The most specific rule wins: an exact title beats "title contains",
        // which beats a whole-app rule. Longer needles and app-scoped rules
        // are more specific; newer rules break remaining ties.
        rules.sort_by_key(|r| {
            let title_len = r.title.as_ref().map_or(0, |t| t.chars().count());
            std::cmp::Reverse((r.title.is_some() && r.mode == "exact", r.title.is_some(), r.app.is_some(), title_len, r.id))
        });
        let rules = rules
            .into_iter()
            .map(|r| {
                let app = r.app.as_ref().map(|a| a.to_lowercase());
                let title = r.title.as_ref().map(|t| t.to_lowercase());
                (r, app, title)
            })
            .collect();
        Matcher { rules }
    }

    pub fn find(&self, app: &str, title: &str) -> Option<&Rule> {
        let app = app.to_lowercase();
        let title = title.to_lowercase();
        self.rules
            .iter()
            .find(|(r, r_app, r_title)| {
                r_app.as_ref().is_none_or(|a| *a == app)
                    && r_title.as_ref().is_none_or(|t| if r.mode == "exact" { *t == title } else { title.contains(t.as_str()) })
            })
            .map(|(r, _, _)| r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(id: i64, app: Option<&str>, title: Option<&str>, mode: &str, score: i64) -> Rule {
        Rule { id, app: app.map(Into::into), title: title.map(Into::into), mode: mode.into(), score, category: None, created_at: 0, matches: 0 }
    }

    #[test]
    fn same_site_scores_differently_per_browser() {
        let m = Matcher::new(vec![
            rule(1, Some("firefox"), None, "contains", 0),
            rule(2, Some("firefox"), Some("YouTube"), "contains", -2),
            rule(3, Some("google-chrome"), Some("youtube"), "contains", 2),
            rule(4, Some("google-chrome"), Some("Lofi beats - YouTube - Google Chrome"), "exact", -1),
        ]);
        assert_eq!(m.find("Firefox", "Cat video - YouTube — Mozilla Firefox").unwrap().score, -2);
        assert_eq!(m.find("firefox", "Rust docs — Mozilla Firefox").unwrap().score, 0);
        assert_eq!(m.find("google-chrome", "Playtest #12 - YouTube - Google Chrome").unwrap().score, 2);
        assert_eq!(m.find("google-chrome", "Lofi beats - YouTube - Google Chrome").unwrap().score, -1);
        assert!(m.find("code", "main.rs").is_none());
    }
}
