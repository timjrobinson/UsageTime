//! Minimal Model Context Protocol server (Streamable HTTP, stateless) so
//! agents can be pointed at `http://host:7878/mcp` and query activity directly.

use crate::api::{ApiError, S, When, clean_rule, day_view, range_view};
use crate::rules::Rule;
use crate::{brief, db};
use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use usagetime_common::now_ms;

fn tools() -> Value {
    let tz = json!({"type": "string", "description": "IANA time zone, e.g. Europe/London. Defaults to the server's setting."});
    json!([
        {
            "name": "get_day",
            "description": "Report of one day of the user's computer activity: active/AFK time, productivity pulse, top apps and window titles, and a timeline of work sessions in local time. Scores run from -2 (very distracting) to +2 (very productive).",
            "inputSchema": {"type": "object", "properties": {
                "date": {"type": "string", "description": "YYYY-MM-DD, 'today' or 'yesterday'. Defaults to today."},
                "tz": tz
            }}
        },
        {
            "name": "get_range",
            "description": "Per-day totals (active time, productivity pulse, productive/distracting time, first and last activity) plus top apps and activities across a date range. Use it for trends and week/month reviews.",
            "inputSchema": {"type": "object", "properties": {
                "from": {"type": "string", "description": "First day, YYYY-MM-DD."},
                "to": {"type": "string", "description": "Last day, YYYY-MM-DD. Defaults to today."},
                "days": {"type": "integer", "description": "Alternative to `from`: the last N days ending at `to`."},
                "tz": tz
            }}
        },
        {
            "name": "search_activities",
            "description": "Search recorded activities by app name or window title and get the time spent on each, e.g. how long was spent on a project, site or document.",
            "inputSchema": {"type": "object", "properties": {
                "query": {"type": "string", "description": "Case-insensitive text to find in the app name or window title. Empty lists the most-used activities."},
                "days": {"type": "integer", "description": "Only count the last N days (default 30)."},
                "unscored_only": {"type": "boolean", "description": "Only activities with no productivity score yet."},
                "limit": {"type": "integer", "description": "Max results (default 50)."}
            }}
        },
        {
            "name": "list_rules",
            "description": "List the user's classification rules: which apps and window titles count as productive or distracting.",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "set_rule",
            "description": "Create or update a classification rule. It immediately re-scores all matching past activity and applies to future activity. Give `app`, `title_contains`, or both. Only do this when the user asked for it.",
            "inputSchema": {"type": "object", "required": ["score"], "properties": {
                "app": {"type": "string", "description": "App (window class) to match, e.g. firefox. Omit for any app."},
                "title_contains": {"type": "string", "description": "Text the window title must contain, e.g. YouTube. Omit for any title."},
                "score": {"type": "integer", "minimum": -2, "maximum": 2, "description": "-2 very distracting … +2 very productive."},
                "category": {"type": "string", "description": "Optional category, e.g. Development."}
            }}
        }
    ])
}

fn arg_str(args: &Value, key: &str) -> Option<String> {
    args.get(key).and_then(Value::as_str).map(str::to_string)
}

fn call(state: &crate::AppState, name: &str, args: &Value) -> Result<String, ApiError> {
    let when = When {
        date: arg_str(args, "date"),
        from: arg_str(args, "from"),
        to: arg_str(args, "to"),
        days: args.get("days").and_then(Value::as_i64),
        tz: arg_str(args, "tz"),
        format: None,
    };
    match name {
        "get_day" => {
            let (view, tz) = day_view(state, &when)?;
            Ok(brief::day(&view, tz))
        }
        "get_range" => Ok(brief::range(&range_view(state, &when)?)),
        "search_activities" => {
            let q = arg_str(args, "query").unwrap_or_default();
            let since = now_ms() - when.days.unwrap_or(30).clamp(1, 3650) * 86_400_000;
            let unscored = args.get("unscored_only").and_then(Value::as_bool).unwrap_or(false);
            let limit = args.get("limit").and_then(Value::as_i64).unwrap_or(50).clamp(1, 500);
            let rows = db::search_activities(&state.db.lock().unwrap(), &q, unscored, since, limit)?;
            if rows.is_empty() {
                return Ok("No matching activity.".into());
            }
            let total: i64 = rows.iter().map(|r| r.secs).sum();
            let mut out = format!("{} matching activities, {} in total:\n\n", rows.len(), brief::dur(total));
            for r in rows {
                let score = r.activity.score.map_or("?".to_string(), |s| format!("{s:+}"));
                out += &format!("- {} · [{score}] {} — {}\n", brief::dur(r.secs), r.activity.app, r.activity.title);
            }
            Ok(out)
        }
        "list_rules" => {
            let rules = db::rules(&state.db.lock().unwrap())?;
            if rules.is_empty() {
                return Ok("No rules yet.".into());
            }
            let mut out = String::new();
            for r in rules {
                let app = r.app.as_deref().unwrap_or("any app");
                let title = r.title.map_or("any title".to_string(), |t| format!("title {} \"{t}\"", if r.mode == "exact" { "is" } else { "contains" }));
                let cat = r.category.map_or(String::new(), |c| format!(", category {c}"));
                out += &format!("- #{}: {app}, {title} → {:+}{cat} ({} activities)\n", r.id, r.score, r.matches);
            }
            Ok(out)
        }
        "set_rule" => {
            let score = args.get("score").and_then(Value::as_i64).ok_or_else(|| crate::api::bad("score is required"))?;
            let rule = clean_rule(Rule {
                id: 0,
                app: arg_str(args, "app"),
                title: arg_str(args, "title_contains"),
                mode: "contains".into(),
                score,
                category: arg_str(args, "category"),
                created_at: 0,
                matches: 0,
            })?;
            let id = db::upsert_rule(&mut state.db.lock().unwrap(), &rule)?;
            state.changed();
            Ok(format!("Saved rule #{id}; matching activity has been re-scored."))
        }
        other => Err(crate::api::bad(format!("unknown tool: {other}"))),
    }
}

pub async fn handle(State(state): S, Json(req): Json<Value>) -> Response {
    let id = req.get("id").cloned();
    let method = req.get("method").and_then(Value::as_str).unwrap_or_default();
    // Notifications carry no id and get no body.
    let Some(id) = id else { return StatusCode::ACCEPTED.into_response() };
    let params = req.get("params").cloned().unwrap_or(Value::Null);
    let result = match method {
        "initialize" => Ok(json!({
            "protocolVersion": params.get("protocolVersion").and_then(Value::as_str).unwrap_or("2025-06-18"),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "usagetime", "version": env!("CARGO_PKG_VERSION")},
            "instructions": "UsageTime records which apps and window titles the user had focused, on all of their devices, and how productive that time was (-2..+2). Use get_day for a single day and get_range for trends."
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tools() })),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or_default();
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            Ok(match call(&state, name, &args) {
                Ok(text) => json!({"content": [{"type": "text", "text": text}], "isError": false}),
                Err(ApiError(_, msg)) => json!({"content": [{"type": "text", "text": msg}], "isError": true}),
            })
        }
        _ => Err(json!({"code": -32601, "message": format!("method not found: {method}")})),
    };
    Json(match result {
        Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        Err(error) => json!({"jsonrpc": "2.0", "id": id, "error": error}),
    })
    .into_response()
}
