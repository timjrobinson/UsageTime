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

        let s = settings.clone();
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

fn complete(s: &AiSettings, system: &str, user: &str) -> Result<String, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(300)))
        .http_status_as_error(false)
        .build()
        .into();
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
        let base = if base.is_empty() { "https://api.openai.com/v1" } else { base };
        let url = format!("{base}/chat/completions");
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
}
