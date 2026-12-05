//! What every platform backend does once it knows the focused window and the
//! idle state: track, buffer, upload, and act on the tray menu.
//!
//! A backend owns the event loop. It feeds focus and idle changes in, calls
//! [`Session::tick`] on the flush timer, and passes on the [`Event`]s that
//! arrive (on other threads) through the `notify` callback it supplied.

use crate::Args;
use crate::config::{self, Config};
use crate::configure::{self, Saved};
use crate::net::{self, Uploader};
use crate::privacy::{self, Window};
use crate::tracker::Tracker;
use crate::tray::{self, Action};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::time::SystemTime;
use usagetime_common::{DeviceInfo, IngestRequest, Span, now_ms};

/// Something that finished on another thread.
pub enum Event {
    Uploaded { sent: Vec<Span>, result: Result<(), String> },
    /// The "Configure…" page was saved.
    Configured(Saved),
}

/// Hands an [`Event`] to the backend's event loop. Called from other threads.
pub type Notify = Arc<dyn Fn(Event) + Send + Sync>;

/// What the backend has to do after the session handled something.
#[derive(PartialEq, Debug)]
pub enum Then {
    Nothing,
    /// The tray should be redrawn from [`Session::tray_state`].
    UpdateTray,
    /// Privacy settings changed: report the focused window again.
    Refocus,
    /// Settings changed: stop and start again with [`restart`].
    Restart,
    Quit,
}

pub struct Session {
    pub cfg: Config,
    cfg_path: PathBuf,
    cfg_mtime: Option<SystemTime>,
    device: DeviceInfo,
    tracker: Tracker,
    upload_tx: mpsc::Sender<IngestRequest>,
    in_flight: bool,
    server_ok: Option<bool>,
    spool: PathBuf,
    notify: Notify,
    /// The "Configure…" page, while it is being served.
    configure_url: Option<String>,
    /// Held for as long as this client runs.
    _lock: fs::File,
}

impl Session {
    pub fn start(args: &Args, platform: &str, notify: Notify) -> Result<Session, String> {
        let cfg = Config::load_or_create(&args.config)?;
        let state_dir = config::state_dir();
        fs::create_dir_all(&state_dir).map_err(|e| format!("create {}: {e}", state_dir.display()))?;

        // One tracker per session, otherwise every span would be reported twice.
        let lock = fs::File::create(state_dir.join("lock")).map_err(|e| format!("lock file: {e}"))?;
        if lock.try_lock().is_err() {
            return Err("another usagetime-client is already running".into());
        }

        let device = DeviceInfo { id: config::device_id()?, name: cfg.device_name.clone(), platform: platform.into() };
        let spool = state_dir.join("spool.json");
        let mut tracker = Tracker::new(now_ms(), cfg.min_span_secs as i64 * 1000);
        if let Ok(text) = fs::read_to_string(&spool)
            && let Ok(spans) = serde_json::from_str::<Vec<Span>>(&text)
        {
            tracker.restore(spans);
        }

        // Uploads run on their own thread so a slow server never delays the watcher.
        let (upload_tx, upload_rx) = mpsc::channel::<IngestRequest>();
        let (upload_cfg, upload_notify) = (cfg.clone(), notify.clone());
        std::thread::Builder::new()
            .name("upload".into())
            .spawn(move || {
                let mut uploader = Uploader::new(15);
                while let Ok(req) = upload_rx.recv() {
                    let result = uploader.send(&upload_cfg, &req);
                    upload_notify(Event::Uploaded { sent: req.events, result });
                }
            })
            .map_err(|e| format!("upload thread: {e}"))?;

        eprintln!("usagetime-client: tracking as \"{}\", reporting to {}", device.name, cfg.server_url);
        Ok(Session {
            cfg_mtime: mtime(&args.config),
            cfg_path: args.config.clone(),
            cfg,
            device,
            tracker,
            upload_tx,
            in_flight: false,
            server_ok: None,
            spool,
            notify,
            configure_url: None,
            _lock: lock,
        })
    }

    /// Tell the tracker what is focused, after the privacy settings had their
    /// say. Returns whether that changed anything.
    pub fn set_focus(&mut self, focus: Option<Window>) -> bool {
        let focus = focus.and_then(|w| privacy::apply(&self.cfg, w));
        self.tracker.set_focus(now_ms(), focus)
    }

    /// The user stopped touching the machine `idle_for_ms` ago, or is back.
    pub fn set_idle(&mut self, idle: bool, idle_for_ms: i64) {
        if idle {
            self.tracker.set_idle(now_ms() - idle_for_ms);
        } else {
            self.tracker.set_resumed(now_ms());
        }
    }

    /// How long a change should settle before it is sent: just past
    /// `min_span_secs`, when the new span is known not to be a blip.
    pub fn settle_secs(&self) -> u64 {
        self.cfg.min_span_secs + 1
    }

    /// Send what the server has not seen, unless an upload is under way.
    pub fn flush(&mut self) {
        if self.in_flight {
            return;
        }
        let events = self.tracker.pending(now_ms());
        if events.is_empty() {
            return;
        }
        self.in_flight = self.upload_tx.send(IngestRequest { device: self.device.clone(), events }).is_ok();
    }

    /// Call every `flush_interval_secs`.
    pub fn tick(&mut self) -> Then {
        self.tracker.tick(now_ms(), self.cfg.flush_interval_secs as i64 * 1000);
        self.flush();
        let m = mtime(&self.cfg_path);
        if m != self.cfg_mtime {
            self.cfg_mtime = m;
            match Config::load_or_create(&self.cfg_path) {
                Ok(_) => {
                    eprintln!("usagetime-client: settings changed, restarting");
                    return Then::Restart;
                }
                Err(e) => eprintln!("usagetime-client: ignoring invalid settings: {e}"),
            }
        }
        Then::Nothing
    }

    /// Something was picked from the tray menu.
    pub fn act(&mut self, action: Action) -> Then {
        match action {
            Action::TogglePause => {
                let paused = !self.tracker.is_paused();
                self.tracker.set_paused(now_ms(), paused);
                self.flush();
                Then::UpdateTray
            }
            Action::Stats => {
                self.open_stats();
                Then::Nothing
            }
            Action::Configure => {
                self.configure();
                Then::Nothing
            }
            Action::Quit => Then::Quit,
        }
    }

    /// Open the dashboard. The token is only passed along once the server has
    /// proved that it has it, by answering an empty sealed upload: whatever
    /// serves the page can read the token out of the address.
    fn open_stats(&self) {
        if self.cfg.token.is_empty() {
            return net::open(&self.cfg.server_url);
        }
        let (cfg, device) = (self.cfg.clone(), self.device.clone());
        std::thread::spawn(move || match Uploader::new(5).send(&cfg, &IngestRequest { device, events: Vec::new() }) {
            Ok(()) => net::open(&net::stats_url(&cfg)),
            Err(e) => {
                eprintln!("usagetime-client: opening the dashboard without the token: {e}");
                net::open(&cfg.server_url)
            }
        });
    }

    /// Open the settings page in the browser. It is served until it is saved,
    /// so choosing "Configure…" again shows the same page.
    fn configure(&mut self) {
        if self.configure_url.is_none() {
            let notify = self.notify.clone();
            match configure::serve(&self.cfg, move |saved| notify(Event::Configured(saved))) {
                Ok(url) => self.configure_url = Some(url),
                Err(e) => {
                    eprintln!("usagetime-client: no settings page ({e}); opening the settings file instead");
                    return net::open(&self.cfg_path.to_string_lossy());
                }
            }
        }
        if let Some(url) = &self.configure_url {
            net::open(url);
        }
    }

    pub fn handle(&mut self, event: Event) -> Then {
        match event {
            Event::Uploaded { sent, result } => {
                self.in_flight = false;
                match result {
                    Ok(()) => {
                        self.tracker.ack(&sent);
                        let _ = fs::remove_file(&self.spool);
                        if self.server_ok != Some(true) {
                            eprintln!("usagetime-client: connected to {}", self.cfg.server_url);
                        }
                        self.server_ok = Some(true);
                    }
                    Err(e) => {
                        // Keep everything on disk until the server is back.
                        self.write_spool(&sent);
                        if self.server_ok != Some(false) {
                            eprintln!("usagetime-client: server unreachable, buffering locally ({e})");
                        }
                        self.server_ok = Some(false);
                    }
                }
                Then::UpdateTray
            }
            Event::Configured(saved) => {
                self.configure_url = None;
                let same_server = saved.server_url == self.cfg.server_url && saved.token == self.cfg.token;
                if same_server && saved.track_incognito == self.cfg.track_incognito {
                    return Then::Nothing;
                }
                if let Err(e) = config::save_configured(&self.cfg_path, &saved.server_url, &saved.token, saved.track_incognito) {
                    eprintln!("usagetime-client: could not save settings: {e}");
                    Then::Nothing
                } else if same_server {
                    // Applied in place: a restart would forget which windows are private.
                    self.cfg.track_incognito = saved.track_incognito;
                    self.cfg_mtime = mtime(&self.cfg_path);
                    Then::Refocus
                } else {
                    eprintln!("usagetime-client: now reporting to {}, restarting", saved.server_url);
                    Then::Restart
                }
            }
        }
    }

    pub fn tray_state(&self) -> tray::State {
        let status = if self.tracker.is_paused() {
            tray::Status::Paused
        } else if self.tracker.is_idle() {
            tray::Status::Afk
        } else {
            tray::Status::Tracking
        };
        tray::State { status, server_ok: self.server_ok, server_url: self.cfg.server_url.clone() }
    }

    fn write_spool(&self, spans: &[Span]) {
        if let Ok(json) = serde_json::to_vec(spans) {
            let tmp = self.spool.with_extension("tmp");
            if fs::write(&tmp, json).is_ok() {
                let _ = fs::rename(&tmp, &self.spool);
            }
        }
    }

    /// Last chance to deliver: try once, otherwise leave it in the spool for next start.
    pub fn shutdown(&mut self) {
        let now = now_ms();
        self.tracker.finish(now);
        let events = self.tracker.pending(now);
        if !events.is_empty() {
            let req = IngestRequest { device: self.device.clone(), events };
            match Uploader::new(3).send(&self.cfg, &req) {
                Ok(()) => {
                    let _ = fs::remove_file(&self.spool);
                }
                Err(_) => self.write_spool(&req.events),
            }
        }
    }
}

/// Replace this process with a fresh one, after [`Session::shutdown`] and
/// with the session dropped (it holds the lock). Only returns on failure.
pub fn restart() -> String {
    use std::os::unix::process::CommandExt;
    match std::env::current_exe() {
        Ok(exe) => format!("restart failed: {}", std::process::Command::new(exe).args(std::env::args_os().skip(1)).exec()),
        Err(e) => format!("restart failed: {e}"),
    }
}

fn mtime(path: &std::path::Path) -> Option<SystemTime> {
    fs::metadata(path).and_then(|m| m.modified()).ok()
}
