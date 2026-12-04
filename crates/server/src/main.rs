//! UsageTime server: receives activity from clients, stores it in SQLite, and
//! serves the dashboard plus a JSON / Markdown / MCP API for agents.

mod ai;
mod api;
mod brief;
mod db;
mod mcp;
mod rules;
mod settings;
mod timeline;

use axum::Router;
use axum::http::{StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

pub struct AppState {
    pub db: Mutex<rusqlite::Connection>,
    pub token: Option<String>,
    pub ai_lock: tokio::sync::Mutex<()>,
    /// Bumped whenever stored data changes; `/api/v1/changes` waits on it so
    /// open dashboards refresh at once.
    pub changes: tokio::sync::watch::Sender<i64>,
}

impl AppState {
    pub fn changed(&self) {
        self.changes.send_modify(|v| *v += 1);
    }
}

#[derive(rust_embed::RustEmbed)]
#[folder = "../../web/dist"]
struct Assets;

/// Serve the embedded web UI; unknown paths get the app shell.
async fn assets(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    if path.starts_with("api/") {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    }
    let (file, name) = match Assets::get(path) {
        Some(f) if !path.is_empty() => (Some(f), path),
        _ => (Assets::get("index.html"), "index.html"),
    };
    match file {
        Some(f) => {
            // Hashed build assets never change; the shell must always be fresh.
            let cache = if name.starts_with("assets/") { "public, max-age=31536000, immutable" } else { "no-cache" };
            ([(header::CONTENT_TYPE, f.metadata.mimetype().to_string()), (header::CACHE_CONTROL, cache.to_string())], f.data).into_response()
        }
        None => (StatusCode::NOT_FOUND, "not found").into_response(),
    }
}

fn data_dir() -> PathBuf {
    match std::env::var_os("XDG_DATA_HOME") {
        Some(v) if !v.is_empty() => PathBuf::from(v),
        _ => PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/share"),
    }
    .join("usagetime")
}

fn die(msg: &str) -> ! {
    eprintln!("usagetime-server: {msg}");
    std::process::exit(1)
}

const HELP: &str = "\
Receives activity from UsageTime clients and serves the dashboard and agent API.

USAGE: usagetime-server [OPTIONS]

OPTIONS:
  --bind <addr:port>  Address to listen on [default: 127.0.0.1:7878]
                      Use 0.0.0.0:7878 to accept other devices on your network.
  --db <path>         Database file [default: ~/.local/share/usagetime/usagetime.db]
  --token <token>     Require this token from clients, the dashboard and agents.
                      Strongly recommended when not bound to 127.0.0.1.

Each option can also be set with USAGETIME_BIND, USAGETIME_DB, USAGETIME_TOKEN.

The model used for automatic classification is normally set up on the
dashboard's Settings page. These variables take precedence over it, which keeps
an API key out of the database (for instance in a systemd EnvironmentFile):
  USAGETIME_AI_BASE_URL  OpenAI-compatible API root, e.g. http://10.0.0.2:4090/v1
  USAGETIME_AI_API_KEY   Key sent as \"Authorization: Bearer <key>\"
  USAGETIME_AI_MODEL     Model name
  USAGETIME_AI_PROVIDER  \"openai\" (any compatible API) or \"anthropic\"
  USAGETIME_AI_ENABLED   true/false: classify new activity automatically";

#[tokio::main]
async fn main() {
    let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let mut bind = env("USAGETIME_BIND").unwrap_or_else(|| format!("127.0.0.1:{}", usagetime_common::DEFAULT_PORT));
    let mut db_path = env("USAGETIME_DB").map(PathBuf::from).unwrap_or_else(|| data_dir().join("usagetime.db"));
    let mut token = env("USAGETIME_TOKEN");
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut value = |name: &str| args.next().unwrap_or_else(|| die(&format!("{name} needs a value")));
        match a.as_str() {
            "--bind" => bind = value("--bind"),
            "--db" => db_path = PathBuf::from(value("--db")),
            "--token" => token = Some(value("--token")),
            "--version" | "-V" => return println!("usagetime-server {}", env!("CARGO_PKG_VERSION")),
            "--help" | "-h" => return println!("usagetime-server {}\n{HELP}", env!("CARGO_PKG_VERSION")),
            other => die(&format!("unknown argument: {other} (try --help)")),
        }
    }
    let addr: SocketAddr = bind.parse().unwrap_or_else(|_| die(&format!("bad --bind address \"{bind}\" (expected ip:port)")));
    let conn = db::open(&db_path).unwrap_or_else(|e| die(&e));
    let state = Arc::new(AppState {
        db: Mutex::new(conn),
        token,
        ai_lock: tokio::sync::Mutex::new(()),
        // Starts at the clock so a restarted server never repeats an old value.
        changes: tokio::sync::watch::Sender::new(usagetime_common::now_ms()),
    });

    let app = Router::new().merge(api::router(state.clone())).fallback(assets).with_state(state.clone());
    let listener = tokio::net::TcpListener::bind(addr).await.unwrap_or_else(|e| die(&format!("cannot listen on {addr}: {e}")));

    eprintln!("usagetime-server {}: dashboard at http://{addr}  (database: {})", env!("CARGO_PKG_VERSION"), db_path.display());
    if !addr.ip().is_loopback() && state.token.is_none() {
        eprintln!("usagetime-server: WARNING: reachable from other machines without a token; anyone on the network can read your activity. Set --token.");
    }

    tokio::spawn(ai::background(state));
    let shutdown = async {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("signal handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    };
    if let Err(e) = axum::serve(listener, app).with_graceful_shutdown(shutdown).await {
        die(&format!("server error: {e}"));
    }
}
