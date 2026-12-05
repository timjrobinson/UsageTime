//! HTTP API: ingestion for clients, JSON for the dashboard, JSON/Markdown for agents.

use crate::rules::Rule;
use crate::settings::{self, Settings};
use crate::{AppState, ai, brief, db, timeline};
use axum::body::Bytes;
use axum::extract::{Path, Query, Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use chrono::{Duration, NaiveDate};
use chrono_tz::Tz;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use usagetime_common::{IngestRequest, now_ms, seal};

pub type S = State<Arc<AppState>>;

pub struct ApiError(pub StatusCode, pub String);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

impl From<rusqlite::Error> for ApiError {
    fn from(e: rusqlite::Error) -> Self {
        ApiError(StatusCode::INTERNAL_SERVER_ERROR, format!("database error: {e}"))
    }
}

pub fn bad(msg: impl Into<String>) -> ApiError {
    ApiError(StatusCode::BAD_REQUEST, msg.into())
}

type R<T> = Result<T, ApiError>;

pub fn router(state: Arc<AppState>) -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/v1/ingest", post(ingest))
        .route("/api/v1/changes", get(changes))
        .route("/api/v1/day", get(day))
        .route("/api/v1/range", get(range))
        .route("/api/v1/brief", get(brief_md))
        .route("/api/v1/activities", get(activities))
        .route("/api/v1/categories", get(categories))
        .route("/api/v1/rules", get(list_rules).post(create_rule))
        .route("/api/v1/rules/{id}", put(update_rule).delete(delete_rule))
        .route("/api/v1/devices", get(list_devices))
        .route("/api/v1/devices/{id}", put(rename_device).delete(delete_device))
        .route("/api/v1/settings", get(get_settings).put(put_settings))
        .route("/api/v1/ai/run", post(ai_run))
        .route("/mcp", post(crate::mcp::handle))
        .layer(axum::middleware::from_fn_with_state(state, auth))
        // Not behind the token check because the token is not sent: the body
        // only opens with a key derived from it.
        .route("/api/v1/ingest/sealed", post(ingest_sealed))
        // Open endpoints: enough for a client or UI to discover whether a token is needed.
        .route("/api/v1/status", get(status))
        .route("/api/v1/docs", get(docs))
}

/// When the server has a token, every data endpoint requires it.
async fn auth(State(state): S, req: Request, next: Next) -> Response {
    if let Some(token) = &state.token {
        let header_ok = req
            .headers()
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .is_some_and(|t| t == token);
        let query_ok = req.uri().query().is_some_and(|q| q.split('&').any(|kv| kv.strip_prefix("token=") == Some(token.as_str())));
        if !header_ok && !query_ok {
            return ApiError(StatusCode::UNAUTHORIZED, "missing or wrong token (send Authorization: Bearer <token>)".into()).into_response();
        }
    }
    next.run(req).await
}

async fn status(State(state): S) -> Json<Value> {
    Json(json!({ "name": "usagetime-server", "version": env!("CARGO_PKG_VERSION"), "auth_required": state.token.is_some() }))
}

async fn docs() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "text/markdown; charset=utf-8")], include_str!("../../../docs/API.md"))
}

async fn ingest(State(state): S, Json(req): Json<IngestRequest>) -> R<Json<Value>> {
    Ok(Json(store(&state, req)?))
}

/// The same as `ingest`, for a client that will not send its token or its
/// activity in the clear: see `usagetime_common::seal`. The answer is sealed
/// too, which is how the client knows that this server has its token.
async fn ingest_sealed(State(state): S, body: Bytes) -> R<Response> {
    let Some(token) = &state.token else {
        return Err(bad("this server has no token, so it cannot open sealed uploads; start it with --token"));
    };
    let key = seal::Key::from_token(token);
    let Some((plain, nonce)) = key.open_request(&body) else {
        return Err(ApiError(StatusCode::UNAUTHORIZED, "the upload does not open with this server's token".into()));
    };
    let req = serde_json::from_slice(&plain).map_err(|e| bad(format!("not an ingest request: {e}")))?;
    let answer = store(&state, req)?;
    Ok(([(header::CONTENT_TYPE, "application/octet-stream")], key.seal_response(&nonce, answer.to_string().as_bytes())).into_response())
}

fn store(state: &AppState, mut req: IngestRequest) -> R<Value> {
    if req.device.id.trim().is_empty() || req.device.id.len() > 128 {
        return Err(bad("device.id is required"));
    }
    if req.device.name.trim().is_empty() {
        req.device.name = req.device.id.chars().take(8).collect();
    }
    for ev in &mut req.events {
        ev.app = ev.app.chars().take(120).collect();
        ev.title = ev.title.chars().take(400).collect();
    }
    let stored = db::ingest(&mut state.db.lock().unwrap(), &req)?;
    if stored > 0 {
        state.changed();
    }
    Ok(json!({ "stored": stored }))
}

#[derive(Deserialize)]
struct Since {
    since: Option<i64>,
}

/// Long poll: answers as soon as the data differs from version `since`, or
/// after a quiet 25 seconds with the version unchanged. Dashboards use it to
/// redraw the moment a client reports something.
async fn changes(State(state): S, Query(q): Query<Since>) -> Json<Value> {
    let mut rx = state.changes.subscribe();
    let version = match q.since {
        None => *rx.borrow(),
        Some(since) => match tokio::time::timeout(std::time::Duration::from_secs(25), rx.wait_for(|v| *v != since)).await {
            Ok(Ok(v)) => *v,
            _ => since,
        },
    };
    Json(json!({ "version": version }))
}

#[derive(Deserialize, Default)]
pub struct When {
    /// YYYY-MM-DD, `today` or `yesterday`. Defaults to today.
    pub date: Option<String>,
    pub from: Option<String>,
    pub to: Option<String>,
    /// Alternative to from/to: the last N days ending today.
    pub days: Option<i64>,
    /// IANA time zone, e.g. Europe/London. Defaults to the server setting.
    pub tz: Option<String>,
    pub format: Option<String>,
}

pub fn resolve_tz(state: &AppState, tz: Option<&str>) -> R<Tz> {
    let name = match tz.filter(|t| !t.is_empty()) {
        Some(t) => t.to_string(),
        None => {
            let configured = settings::load(&state.db.lock().unwrap()).timezone;
            if configured.is_empty() { iana_time_zone::get_timezone().unwrap_or_else(|_| "UTC".into()) } else { configured }
        }
    };
    name.parse::<Tz>().map_err(|_| bad(format!("unknown time zone \"{name}\" (use an IANA name such as Europe/London)")))
}

pub fn parse_date(tz: Tz, s: Option<&str>) -> R<NaiveDate> {
    let today = timeline::today(tz, now_ms());
    match s.map(str::trim).filter(|s| !s.is_empty()) {
        None | Some("today") => Ok(today),
        Some("yesterday") => Ok(today - Duration::days(1)),
        Some(s) => NaiveDate::parse_from_str(s, "%Y-%m-%d").map_err(|_| bad(format!("bad date \"{s}\" (expected YYYY-MM-DD)"))),
    }
}

pub fn day_view(state: &AppState, when: &When) -> R<(timeline::DayView, Tz)> {
    let tz = resolve_tz(state, when.tz.as_deref())?;
    let date = parse_date(tz, when.date.as_deref())?;
    let (start, end) = (timeline::day_start(tz, date), timeline::day_start(tz, date + Duration::days(1)));
    let loaded = db::load(&state.db.lock().unwrap(), start, end)?;
    Ok((timeline::day_view(loaded, tz, date, now_ms()), tz))
}

pub fn range_view(state: &AppState, when: &When) -> R<timeline::RangeView> {
    let tz = resolve_tz(state, when.tz.as_deref())?;
    let to = parse_date(tz, when.to.as_deref())?;
    let from = match (&when.from, when.days) {
        (Some(f), _) => parse_date(tz, Some(f))?,
        (None, days) => to - Duration::days(days.unwrap_or(7).clamp(1, 400) - 1),
    };
    if from > to {
        return Err(bad("`from` is after `to`"));
    }
    if (to - from).num_days() > 400 {
        return Err(bad("range too long (max 400 days)"));
    }
    let (start, end) = (timeline::day_start(tz, from), timeline::day_start(tz, to + Duration::days(1)));
    let loaded = db::load(&state.db.lock().unwrap(), start, end)?;
    Ok(timeline::range_view(loaded, tz, from, to))
}

fn markdown(text: String) -> Response {
    ([(header::CONTENT_TYPE, "text/markdown; charset=utf-8")], text).into_response()
}

async fn day(State(state): S, Query(when): Query<When>) -> R<Response> {
    let (view, tz) = day_view(&state, &when)?;
    Ok(if when.format.as_deref() == Some("md") { markdown(brief::day(&view, tz)) } else { Json(view).into_response() })
}

async fn range(State(state): S, Query(when): Query<When>) -> R<Response> {
    let view = range_view(&state, &when)?;
    Ok(if when.format.as_deref() == Some("md") { markdown(brief::range(&view)) } else { Json(view).into_response() })
}

/// Markdown report: one day by default, a range when from/to/days is given.
async fn brief_md(State(state): S, Query(when): Query<When>) -> R<Response> {
    if when.from.is_some() || when.to.is_some() || when.days.is_some() {
        Ok(markdown(brief::range(&range_view(&state, &when)?)))
    } else {
        let (view, tz) = day_view(&state, &when)?;
        Ok(markdown(brief::day(&view, tz)))
    }
}

#[derive(Deserialize)]
struct Search {
    #[serde(default)]
    q: String,
    #[serde(default)]
    unscored: Option<String>,
    /// Only count time from the last N days (default 30).
    days: Option<i64>,
    limit: Option<i64>,
}

async fn activities(State(state): S, Query(s): Query<Search>) -> R<Json<Value>> {
    let unscored = matches!(s.unscored.as_deref(), Some("1" | "true"));
    let since = now_ms() - s.days.unwrap_or(30).clamp(1, 3650) * 86_400_000;
    let rows = db::search_activities(&state.db.lock().unwrap(), &s.q, unscored, since, s.limit.unwrap_or(100).clamp(1, 1000))?;
    Ok(Json(json!({ "activities": rows })))
}

async fn categories(State(state): S) -> R<Json<Value>> {
    Ok(Json(json!({ "categories": db::categories(&state.db.lock().unwrap())? })))
}

async fn list_rules(State(state): S) -> R<Json<Value>> {
    Ok(Json(json!({ "rules": db::rules(&state.db.lock().unwrap())? })))
}

pub fn clean_rule(mut rule: Rule) -> R<Rule> {
    let tidy = |s: Option<String>| s.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    rule.app = tidy(rule.app);
    rule.title = tidy(rule.title);
    rule.category = tidy(rule.category);
    if rule.app.is_none() && rule.title.is_none() {
        return Err(bad("a rule needs an app, a title, or both"));
    }
    if !(-2..=2).contains(&rule.score) {
        return Err(bad("score must be between -2 and 2"));
    }
    if rule.mode != "exact" {
        rule.mode = "contains".into();
    }
    Ok(rule)
}

async fn create_rule(State(state): S, Json(rule): Json<Rule>) -> R<Json<Value>> {
    let rule = clean_rule(rule)?;
    let id = db::upsert_rule(&mut state.db.lock().unwrap(), &rule)?;
    state.changed();
    Ok(Json(json!({ "id": id })))
}

async fn update_rule(State(state): S, Path(id): Path<i64>, Json(rule): Json<Rule>) -> R<Json<Value>> {
    let rule = clean_rule(rule)?;
    if !db::update_rule(&mut state.db.lock().unwrap(), id, &rule)? {
        return Err(ApiError(StatusCode::NOT_FOUND, "no such rule".into()));
    }
    state.changed();
    Ok(Json(json!({ "id": id })))
}

async fn delete_rule(State(state): S, Path(id): Path<i64>) -> R<Json<Value>> {
    if !db::delete_rule(&mut state.db.lock().unwrap(), id)? {
        return Err(ApiError(StatusCode::NOT_FOUND, "no such rule".into()));
    }
    state.changed();
    Ok(Json(json!({ "deleted": id })))
}

async fn list_devices(State(state): S) -> R<Json<Value>> {
    Ok(Json(json!({ "devices": db::devices(&state.db.lock().unwrap())? })))
}

#[derive(Deserialize)]
struct Rename {
    name: String,
}

async fn rename_device(State(state): S, Path(id): Path<String>, Json(body): Json<Rename>) -> R<Json<Value>> {
    let name = body.name.trim();
    if name.is_empty() {
        return Err(bad("name is required"));
    }
    if !db::rename_device(&state.db.lock().unwrap(), &id, name)? {
        return Err(ApiError(StatusCode::NOT_FOUND, "no such device".into()));
    }
    state.changed();
    Ok(Json(json!({ "id": id, "name": name })))
}

async fn delete_device(State(state): S, Path(id): Path<String>) -> R<Json<Value>> {
    if !db::delete_device(&mut state.db.lock().unwrap(), &id)? {
        return Err(ApiError(StatusCode::NOT_FOUND, "no such device".into()));
    }
    state.changed();
    Ok(Json(json!({ "deleted": id })))
}

/// Settings as shown to the UI: the API key itself is never sent back.
/// `ai.from_env` names the fields pinned by environment variables, which the
/// dashboard cannot change.
fn public_settings(s: &Settings) -> Value {
    let pinned: Vec<&str> = [
        ("enabled", settings::ENV_AI_ENABLED),
        ("provider", settings::ENV_AI_PROVIDER),
        ("base_url", settings::ENV_AI_BASE_URL),
        ("model", settings::ENV_AI_MODEL),
        ("api_key", settings::ENV_AI_API_KEY),
    ]
    .into_iter()
    .filter(|(_, var)| settings::env(var).is_some())
    .map(|(field, _)| field)
    .collect();
    json!({
        "timezone": s.timezone,
        "server_timezone": iana_time_zone::get_timezone().unwrap_or_else(|_| "UTC".into()),
        "ai": {
            "enabled": s.ai.enabled,
            "provider": s.ai.provider,
            "base_url": s.ai.base_url,
            "model": s.ai.model,
            "api_key_set": !s.ai.api_key.is_empty(),
            "about_me": s.ai.about_me,
            "from_env": pinned,
        }
    })
}

async fn get_settings(State(state): S) -> Json<Value> {
    Json(public_settings(&settings::load(&state.db.lock().unwrap())))
}

#[derive(Deserialize)]
struct SettingsPatch {
    timezone: Option<String>,
    ai: Option<AiPatch>,
}

#[derive(Deserialize)]
struct AiPatch {
    enabled: Option<bool>,
    provider: Option<String>,
    base_url: Option<String>,
    model: Option<String>,
    /// Omit to keep the stored key; send "" to remove it.
    api_key: Option<String>,
    about_me: Option<String>,
}

async fn put_settings(State(state): S, Json(patch): Json<SettingsPatch>) -> R<Json<Value>> {
    let conn = state.db.lock().unwrap();
    // Patch what is stored, not what is in force: environment values stay out of the database.
    let mut s = settings::stored(&conn);
    if let Some(tz) = patch.timezone {
        let tz = tz.trim().to_string();
        if !tz.is_empty() && tz.parse::<Tz>().is_err() {
            return Err(bad(format!("unknown time zone \"{tz}\"")));
        }
        s.timezone = tz;
    }
    if let Some(ai) = patch.ai {
        if let Some(v) = ai.enabled {
            s.ai.enabled = v;
        }
        if let Some(v) = ai.provider {
            s.ai.provider = settings::provider(&v);
        }
        if let Some(v) = ai.base_url {
            s.ai.base_url = v.trim().to_string();
        }
        if let Some(v) = ai.model {
            s.ai.model = v.trim().to_string();
        }
        if let Some(v) = ai.api_key {
            s.ai.api_key = v.trim().to_string();
        }
        if let Some(v) = ai.about_me {
            s.ai.about_me = v;
        }
    }
    settings::save(&conn, &s)?;
    Ok(Json(public_settings(&settings::load(&conn))))
}

async fn ai_run(State(state): S) -> R<Json<Value>> {
    match ai::run(&state).await {
        Ok(o) => Ok(Json(json!({ "classified": o.classified }))),
        Err(e) => Err(ApiError(StatusCode::BAD_GATEWAY, e)),
    }
}
