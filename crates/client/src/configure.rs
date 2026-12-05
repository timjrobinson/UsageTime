//! The "Configure…" page: server address, token and private-window tracking.
//!
//! The client has no GUI toolkit, so the form is a web page it serves to the
//! user's own browser. The listener is bound to the loopback interface on a
//! port the system picks, and only answers under a random path that is part of
//! the URL the browser is opened at: nothing else on the machine, and no web
//! page, can read the token from it or post a change to it.

use crate::config::{self, Config};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

/// What the form was saved with. The URL is already normalised.
#[derive(Clone, Debug, PartialEq)]
pub struct Saved {
    pub server_url: String,
    pub token: String,
    pub track_incognito: bool,
}

/// Start serving the page and return its URL. `on_save` runs, on the server's
/// thread, when the form is submitted with valid values; the page is served
/// until then, and the thread sleeps in `accept` in between.
pub fn serve(cfg: &Config, on_save: impl FnOnce(Saved) + Send + 'static) -> Result<String, String> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(|e| format!("listen on localhost: {e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let mut secret = [0u8; 16];
    std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut secret)).map_err(|e| format!("/dev/urandom: {e}"))?;
    let secret: String = secret.iter().map(|b| format!("{b:02x}")).collect();
    let url = format!("http://127.0.0.1:{port}/{secret}/");

    let mut current = Saved { server_url: cfg.server_url.clone(), token: cfg.token.clone(), track_incognito: cfg.track_incognito };
    std::thread::Builder::new()
        .name("configure".into())
        .spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                match answer(stream, &secret, &mut current) {
                    Ok(true) => break,
                    Ok(false) | Err(_) => {}
                }
            }
            on_save(current);
        })
        .map_err(|e| e.to_string())?;
    Ok(url)
}

/// Handle one request. Returns true once the form has been saved.
fn answer(mut stream: TcpStream, secret: &str, current: &mut Saved) -> std::io::Result<bool> {
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    let mut reader = BufReader::new(stream.try_clone()?.take(64 * 1024));
    let mut request = String::new();
    reader.read_line(&mut request)?;
    let mut length = 0usize;
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header)? == 0 || header.trim().is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().unwrap_or(0);
        }
    }
    let mut parts = request.split_whitespace();
    let (method, path) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));

    // Read even what will be refused: closing on unread data resets the connection.
    let mut posted = vec![0u8; length.min(16 * 1024)];
    reader.read_exact(&mut posted)?;

    let (status, body, saved) = if path != format!("/{secret}/") {
        ("404 Not Found", page("Not found", "<p>This is not the settings page. Choose <b>Configure…</b> from the UsageTime tray icon to open it.</p>"), false)
    } else if method == "POST" {
        match parse_form(&String::from_utf8_lossy(&posted)) {
            Ok(saved) => {
                *current = saved;
                ("200 OK", page("Saved", &format!("<p>Saved. UsageTime now reports to <b>{}</b>.</p><p class=muted>You can close this tab.</p>", escape(&current.server_url))), true)
            }
            Err((attempt, problem)) => ("200 OK", form(&attempt, Some(&problem)), false),
        }
    } else {
        ("200 OK", form(current, None), false)
    };
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )?;
    stream.flush()?;
    Ok(saved)
}

/// The submitted form, or what was typed and what is wrong with it.
fn parse_form(body: &str) -> Result<Saved, (Saved, String)> {
    let mut saved = Saved { server_url: String::new(), token: String::new(), track_incognito: false };
    for pair in body.split('&') {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        let value = decode(value);
        match name {
            "server_url" => saved.server_url = value.trim().to_string(),
            "token" => saved.token = value.trim().to_string(),
            "track_incognito" => saved.track_incognito = true,
            _ => {}
        }
    }
    match config::normalize_server_url(&saved.server_url) {
        Some(url) => Ok(Saved { server_url: url, ..saved }),
        None => {
            let problem = format!("\"{}\" is not a server address. Try something like http://192.168.1.10:7878", saved.server_url);
            Err((saved, problem))
        }
    }
}

/// Undo `application/x-www-form-urlencoded`.
fn decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < bytes.len() && hex(bytes[i + 1]).is_some() && hex(bytes[i + 2]).is_some() => {
                out.push(hex(bytes[i + 1]).unwrap() * 16 + hex(bytes[i + 2]).unwrap());
                i += 2;
            }
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#39;")
}

fn form(values: &Saved, problem: Option<&str>) -> String {
    let problem = problem.map(|p| format!("<p class=problem>{}</p>", escape(p))).unwrap_or_default();
    let checked = if values.track_incognito { " checked" } else { "" };
    page(
        "Configure",
        &format!(
            r#"<form method="post" autocomplete="off">
{problem}
<label for="server_url">Server address</label>
<input id="server_url" name="server_url" value="{url}" placeholder="http://192.168.1.10:7878" spellcheck="false" autofocus required>
<p class="muted">Where this computer sends its activity: the address of the machine running usagetime-server.</p>
<label for="token">Token</label>
<input id="token" name="token" type="password" value="{token}" spellcheck="false">
<p class="muted">Only if the server was started with a token. Leave empty otherwise.</p>
<label class="check"><input type="checkbox" name="track_incognito"{checked}> Track private windows</label>
<p class="muted">Off: time in Incognito, Private Browsing and InPrivate windows is not recorded at all.</p>
<button type="submit">Save</button>
</form>"#,
            url = escape(&values.server_url),
            token = escape(&values.token),
        ),
    )
}

fn page(title: &str, body: &str) -> String {
    format!(
        r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>UsageTime · {title}</title>
<style>
:root {{ color-scheme: light dark; --bg: #f5f6f8; --card: #fff; --fg: #1c1e21; --muted: #667; --line: #d5d8dd; --accent: #2f9e58; }}
@media (prefers-color-scheme: dark) {{ :root {{ --bg: #16181c; --card: #1f2227; --fg: #e8e8e8; --muted: #9aa0a6; --line: #363a41; }} }}
body {{ margin: 0; background: var(--bg); color: var(--fg); font: 15px/1.45 system-ui, sans-serif; }}
main {{ max-width: 30rem; margin: 8vh auto; padding: 1.5rem 1.75rem; background: var(--card); border: 1px solid var(--line); border-radius: 10px; }}
h1 {{ font-size: 1.15rem; margin: 0 0 1.25rem; }}
label {{ display: block; font-weight: 600; margin-top: 1.1rem; }}
label.check {{ display: flex; gap: .5rem; align-items: center; }}
input:not([type=checkbox]) {{ width: 100%; box-sizing: border-box; margin-top: .35rem; padding: .5rem .6rem; font: inherit; color: inherit; background: var(--bg); border: 1px solid var(--line); border-radius: 6px; }}
input[type=checkbox] {{ width: 1.05rem; height: 1.05rem; accent-color: var(--accent); }}
.muted {{ color: var(--muted); font-size: .87rem; margin: .3rem 0 0; }}
.problem {{ color: #d0453a; margin: 0; }}
button {{ margin-top: 1.5rem; padding: .55rem 1.4rem; font: inherit; font-weight: 600; color: #fff; background: var(--accent); border: 0; border-radius: 6px; cursor: pointer; }}
</style></head>
<body><main><h1>UsageTime · {title}</h1>
{body}
</main></body></html>
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_submitted_form() {
        let saved = parse_form("server_url=192.168.1.10%3A7878%2F&token=a+b%26c%3D%C3%A9&track_incognito=on").unwrap();
        assert_eq!(saved, Saved { server_url: "http://192.168.1.10:7878".into(), token: "a b&c=é".into(), track_incognito: true });
        // An unticked box is simply absent.
        assert!(!parse_form("server_url=https%3A%2F%2Ftime.example.org&token=").unwrap().track_incognito);
        let (attempt, problem) = parse_form("server_url=not+a+url&token=t").unwrap_err();
        assert_eq!(attempt.server_url, "not a url");
        assert!(problem.contains("not a server address"));
        assert_eq!(decode("100%"), "100%");
    }

    #[test]
    fn values_cannot_break_out_of_the_page() {
        let html = form(&Saved { server_url: "\"><script>".into(), token: "'&".into(), track_incognito: true }, Some("<b>"));
        assert!(!html.contains("<script>"));
        assert!(html.contains("&quot;&gt;&lt;script&gt;"));
        assert!(html.contains("&#39;&amp;"));
        assert!(html.contains("&lt;b&gt;"));
        assert!(html.contains(" checked"));
    }

    #[test]
    fn serves_only_under_its_secret_path_and_saves_once() {
        let (tx, rx) = std::sync::mpsc::channel();
        let url = serve(&Config::default(), move |saved| tx.send(saved).unwrap()).unwrap();
        let (addr, path) = url.strip_prefix("http://").unwrap().split_once('/').unwrap();
        let request = |head: String, body: &str| {
            let mut stream = TcpStream::connect(addr).unwrap();
            write!(stream, "{head}\r\nHost: {addr}\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
            let mut response = String::new();
            stream.read_to_string(&mut response).unwrap();
            response
        };
        assert!(request("GET / HTTP/1.1".into(), "").starts_with("HTTP/1.1 404"));
        assert!(request("POST /wrong/ HTTP/1.1".into(), "server_url=evil").starts_with("HTTP/1.1 404"));
        let page = request(format!("GET /{path} HTTP/1.1"), "");
        assert!(page.starts_with("HTTP/1.1 200") && page.contains("name=\"server_url\" value=\"http://127.0.0.1:7878\""));
        assert!(request(format!("POST /{path} HTTP/1.1"), "server_url=&token=x").contains("is not a server address"));
        assert!(rx.try_recv().is_err());
        assert!(request(format!("POST /{path} HTTP/1.1"), "server_url=10.0.0.2%3A7878&token=x&track_incognito=on").contains("Saved"));
        let saved = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(saved, Saved { server_url: "http://10.0.0.2:7878".into(), token: "x".into(), track_incognito: true });
        // The page is gone once saved.
        assert!(TcpStream::connect(addr).is_err() || request(format!("GET /{path} HTTP/1.1"), "").is_empty());
    }
}
