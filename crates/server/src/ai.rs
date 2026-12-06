//! Optional automatic classification with a language model.
//!
//! The user's own rules always win. The model only fills in activities that no
//! rule covers, and uses the existing rules as examples of the user's taste.
//! Works with the Claude API or any OpenAI-compatible endpoint (Ollama,
//! LM Studio, llama.cpp, OpenRouter, ...), so it can stay fully local.

use crate::settings::{self, AiSettings};
use crate::{AppState, db};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

const BATCH: i64 = 40;
const MAX_BATCHES: usize = 5;

const SYSTEM: &str = "You classify a person's computer activity for their personal time tracker.\n\
Each activity is an app (window class) and a window title. For each one, judge how productive that time most likely was for this person:\n\
  2 = very productive (core work, focused creation)\n\
  1 = productive (supporting work: work communication, documentation, planning)\n\
  0 = neutral (system utilities, file managers, settings, ambiguous)\n\
 -1 = distracting (casual browsing, news, shopping)\n\
 -2 = very distracting (entertainment, social media feeds, games)\n\
Also give a short category of one to three words, such as \"Development\", \"Communication\", \"Entertainment\", \"Writing\", \"Design\", \"Research\"; reuse the categories you are given where they fit.\n\
The person's own rules are the ground truth for their preferences: follow their pattern for similar activities.\n\
If a title says too little to judge, use 0.\n\
Reply with JSON only, no prose and no code fences, in exactly this shape:\n\
{\"items\":[{\"id\":123,\"score\":1,\"category\":\"Development\"}]}\n\
Include every id you were given exactly once.";

pub struct Outcome {
    pub classified: usize,
}

/// Classify up to a few batches of unclassified activities.
pub async fn run(state: &Arc<AppState>) -> Result<Outcome, String> {
    // One run at a time, so the same activities are never sent twice.
    let _guard = state.ai_lock.lock().await;
    let settings = settings::load(&state.db.lock().unwrap()).ai;
    if settings.provider == "anthropic" && settings.api_key.is_empty() {
        return Err("no API key configured".into());
    }
    let mut classified = 0;
    let mut model: Option<String> = None;
    for _ in 0..MAX_BATCHES {
        let (candidates, rules, categories) = {
            let conn = state.db.lock().unwrap();
            (
                db::ai_candidates(&conn, BATCH).map_err(|e| e.to_string())?,
                db::rules(&conn).map_err(|e| e.to_string())?,
                db::categories(&conn).map_err(|e| e.to_string())?,
            )
        };
        if candidates.is_empty() {
            break;
        }
        let mut user = String::new();
        if !settings.about_me.trim().is_empty() {
            user += &format!("About this person:\n{}\n\n", settings.about_me.trim());
        }
        if !rules.is_empty() {
            let examples: Vec<Value> = rules
                .iter()
                .take(60)
                .map(|r| json!({"app": r.app, "title_match": r.title, "match": r.mode, "score": r.score, "category": r.category}))
                .collect();
            user += &format!("Their rules (null = any):\n{}\n\n", Value::Array(examples));
        }
        if !categories.is_empty() {
            user += &format!("Categories in use: {}\n\n", categories.join(", "));
        }
        let items: Vec<Value> = candidates.iter().map(|(id, app, title)| json!({"id": id, "app": app, "title": title})).collect();
        user += &format!("Activities to classify:\n{}", Value::Array(items));

        // Asked once per run, and only when there is something to classify.
        if model.is_none() {
            let s = settings.clone();
            model = Some(tokio::task::spawn_blocking(move || served_model(&s)).await.map_err(|e| e.to_string())??);
        }
        let mut s = settings.clone();
        s.model = model.clone().unwrap_or_default();
        let text = tokio::task::spawn_blocking(move || complete(&s, SYSTEM, &user)).await.map_err(|e| e.to_string())??;
        let parsed = parse(&text)?;

        // Anything the model skipped is marked as seen so it is not retried forever.
        let verdicts: Vec<db::Verdict> = candidates
            .iter()
            .map(|(id, _, _)| (*id, parsed.iter().find(|p| p.id == *id).map(|p| (p.score.clamp(-2, 2), p.category.clone().filter(|c| !c.is_empty())))))
            .collect();
        classified += verdicts.iter().filter(|v| v.1.is_some()).count();
        db::store_ai(&mut state.db.lock().unwrap(), &verdicts).map_err(|e| e.to_string())?;
        state.changed();
        if (candidates.len() as i64) < BATCH {
            break;
        }
    }
    Ok(Outcome { classified })
}

#[derive(Deserialize)]
struct Item {
    id: i64,
    score: i64,
    #[serde(default)]
    category: Option<String>,
}

/// Models sometimes wrap JSON in prose or fences; take the outermost object.
fn parse(text: &str) -> Result<Vec<Item>, String> {
    #[derive(Deserialize)]
    struct Reply {
        items: Vec<Item>,
    }
    let (start, end) = (text.find('{'), text.rfind('}'));
    let json = match (start, end) {
        (Some(s), Some(e)) if e > s => &text[s..=e],
        _ => return Err("the model did not return JSON".into()),
    };
    serde_json::from_str::<Reply>(json).map(|r| r.items).map_err(|e| format!("could not read the model's reply: {e}"))
}

/// The model to ask for. A local endpoint serves whatever its owner loaded
/// last, which may no longer be the model named in the settings, so an
/// OpenAI-compatible endpoint is asked what it has (`GET <base>/models`):
/// the configured model if it is there, otherwise the one that is loaded.
/// An endpoint that does not answer that is simply asked for the configured
/// model.
fn served_model(s: &AiSettings) -> Result<String, String> {
    let configured = s.model.trim();
    if s.provider == "anthropic" {
        return Ok(configured.to_string());
    }
    let mut req = agent(20).get(format!("{}/models", openai_base(s)));
    if !s.api_key.is_empty() {
        req = req.header("Authorization", format!("Bearer {}", s.api_key));
    }
    let listed = req.call().ok().filter(|r| r.status().is_success()).and_then(|mut r| r.body_mut().read_json::<Value>().ok());
    let chosen = match listed.as_ref().and_then(|list| choose(configured, list)) {
        Some(model) => model,
        None if !configured.is_empty() => configured.to_string(),
        None => return Err(format!("no model is configured and {}/models does not name one", openai_base(s))),
    };
    // Said once per change, not on every run.
    static LAST: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
    let mut last = LAST.lock().unwrap();
    if chosen != configured && *last != chosen {
        eprintln!("usagetime-server: AI: using \"{chosen}\", which the endpoint is serving, instead of \"{configured}\"");
    }
    *last = chosen.clone();
    Ok(chosen)
}

/// Pick from an OpenAI-style model list: `configured` if it is listed and not
/// marked as unloaded, otherwise the first text model, preferring ones marked
/// as loaded. `None` when the list names nothing usable.
fn choose(configured: &str, list: &Value) -> Option<String> {
    let loaded = |m: &Value| m.pointer("/status/value").and_then(Value::as_str).map(|v| v == "loaded");
    let is_chat = |m: &Value| {
        let outputs_text = m.pointer("/architecture/output_modalities").and_then(Value::as_array).is_none_or(|o| o.iter().any(|v| v == "text"));
        let id = m["id"].as_str().unwrap_or_default().to_lowercase();
        outputs_text && m["type"] != "embedding" && !id.contains("embed")
    };
    let models: Vec<&Value> = list["data"].as_array()?.iter().filter(|m| m["id"].is_string()).collect();
    let named = |m: &&Value| m["id"] == configured || m["aliases"].as_array().is_some_and(|a| a.iter().any(|v| v == configured));
    if models.iter().any(|m| named(m) && loaded(m) != Some(false)) {
        return Some(configured.to_string());
    }
    let chat: Vec<&Value> = models.into_iter().filter(|m| is_chat(m)).collect();
    let pick = chat.iter().find(|m| loaded(m) == Some(true)).or_else(|| chat.iter().find(|m| loaded(m).is_none()))?;
    pick["id"].as_str().map(str::to_string)
}

fn agent(timeout_secs: u64) -> ureq::Agent {
    ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(timeout_secs))).http_status_as_error(false).build().into()
}

fn openai_base(s: &AiSettings) -> &str {
    let base = s.base_url.trim().trim_end_matches('/');
    if base.is_empty() { "https://api.openai.com/v1" } else { base }
}

fn complete(s: &AiSettings, system: &str, user: &str) -> Result<String, String> {
    let agent = agent(300);
    let base = s.base_url.trim().trim_end_matches('/');
    let (url, request, body) = if s.provider == "anthropic" {
        let base = if base.is_empty() { "https://api.anthropic.com" } else { base };
        let url = format!("{base}/v1/messages");
        let req = agent.post(&url).header("x-api-key", &s.api_key).header("anthropic-version", "2026-10-21");
        let body = json!({
            "model": s.model,
            "max_tokens": 16000,
            "system": system,
            "messages": [{"role": "user", "content": user}],
        });
        (url, req, body)
    } else {
        let url = format!("{}/chat/completions", openai_base(s));
        let mut req = agent.post(&url);
        if !s.api_key.is_empty() {
            req = req.header("Authorization", format!("Bearer {}", s.api_key));
        }
        let body = json!({
            "model": s.model,
            "messages": [{"role": "system", "content": system}, {"role": "user", "content": user}],
        });
        (url, req, body)
    };
    let mut resp = request.send_json(&body).map_err(|e| format!("{url}: {e}"))?;
    let status = resp.status();
    let value: Value = resp.body_mut().read_json().map_err(|e| format!("{url}: HTTP {status}, unreadable response ({e})"))?;
    if !status.is_success() {
        let msg = value.pointer("/error/message").and_then(Value::as_str).unwrap_or("request failed");
        return Err(format!("{url}: HTTP {status}: {msg}"));
    }
    if s.provider == "anthropic" {
        // A classifier may decline a request: HTTP 200 with stop_reason "refusal".
        if value["stop_reason"] == "refusal" {
            return Err("the model declined to classify this batch".into());
        }
        let text: String = value["content"]
            .as_array()
            .map(|blocks| blocks.iter().filter(|b| b["type"] == "text").filter_map(|b| b["text"].as_str()).collect())
            .unwrap_or_default();
        Ok(text)
    } else {
        Ok(value.pointer("/choices/0/message/content").and_then(Value::as_str).unwrap_or_default().to_string())
    }
}

/// Background loop: classify new activities every few minutes while enabled.
pub async fn background(state: Arc<AppState>) {
    let mut last_error = String::new();
    loop {
        tokio::time::sleep(Duration::from_secs(300)).await;
        let enabled = settings::load(&state.db.lock().unwrap()).ai.enabled;
        if !enabled {
            continue;
        }
        match run(&state).await {
            Ok(o) if o.classified > 0 => eprintln!("usagetime-server: AI classified {} activities", o.classified),
            Ok(_) => last_error.clear(),
            Err(e) => {
                if e != last_error {
                    eprintln!("usagetime-server: AI classification failed: {e}");
                    last_error = e;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn parses_fenced_reply() {
        let items = super::parse("Sure!\n```json\n{\"items\":[{\"id\":7,\"score\":-2,\"category\":\"Entertainment\"},{\"id\":8,\"score\":2}]}\n```").unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!((items[0].id, items[0].score, items[0].category.as_deref()), (7, -2, Some("Entertainment")));
        assert!(super::parse("no json here").is_err());
    }

    #[test]
    fn uses_the_configured_model_while_it_is_served_and_the_loaded_one_otherwise() {
        use serde_json::json;
        let choose = |configured: &str, list: serde_json::Value| super::choose(configured, &list);
        // A local server after its model was swapped (the shape llama-swap style servers give).
        let swapped = json!({"data": [
            {"id": "nomic-embed-text:v1.5", "type": "embedding", "status": {"value": "loaded"}, "architecture": {"output_modalities": ["embedding"]}},
            {"id": "old-model", "status": {"value": "unloaded"}},
            {"id": "new-model", "status": {"value": "loaded"}, "aliases": ["new"], "architecture": {"output_modalities": ["text"]}},
        ]});
        assert_eq!(choose("old-model", swapped.clone()).as_deref(), Some("new-model"));
        assert_eq!(choose("gone-model", swapped.clone()).as_deref(), Some("new-model"));
        assert_eq!(choose("", swapped.clone()).as_deref(), Some("new-model"));
        assert_eq!(choose("new-model", swapped.clone()).as_deref(), Some("new-model"));
        assert_eq!(choose("new", swapped).as_deref(), Some("new"));
        // A plain list without load state: the configured model if listed, else the first that is not for embeddings.
        let plain = json!({"data": [{"id": "text-embedding-3"}, {"id": "a"}, {"id": "b"}]});
        assert_eq!(choose("b", plain.clone()).as_deref(), Some("b"));
        assert_eq!(choose("c", plain).as_deref(), Some("a"));
        // Nothing usable: the caller falls back to the configured name.
        assert_eq!(choose("x", json!({"data": [{"id": "e", "type": "embedding"}]})), None);
        assert_eq!(choose("x", json!({"error": "no"})), None);
    }
}
