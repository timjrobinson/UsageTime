//! Linux client: Wayland or X11 window/idle watcher, tray icon and upload loop.
//!
//! Everything is event driven. The process sleeps in one `poll()` until the
//! display server reports a focus/idle change, the tray is clicked, or a flush
//! or (on X11) input sampling timer fires. Activity is sent a moment after each change, so the dashboard
//! is live, and every `flush_interval_secs` to keep the open span growing.

mod tray;
mod wayland;
mod x11;

use crate::Args;
use crate::config::{self, Config};
use crate::privacy::{self, Window};
use crate::tracker::Tracker;
use calloop::channel::{self, Channel, Sender};
use calloop::generic::Generic;
use calloop::signals::{Signal, Signals};
use calloop::timer::{TimeoutAction, Timer};
use calloop::{EventLoop, Interest, LoopHandle, LoopSignal, Mode, PostAction};
use std::fs;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, SystemTime};
use usagetime_common::{DeviceInfo, IngestRequest, Span, now_ms};

pub enum Msg {
    TogglePause,
    ToggleIncognito,
    OpenDashboard,
    OpenSettings,
    Quit,
    Uploaded { sent: Vec<Span>, result: Result<(), String> },
}

#[derive(PartialEq)]
enum Exit {
    No,
    Quit,
    Restart,
}

/// Where focus and idle changes come from.
pub enum Watcher {
    Wayland(wayland::State),
    X11(x11::State),
}

impl Watcher {
    /// The focused window, if any.
    fn focused(&self) -> Option<Window<'_>> {
        match self {
            Watcher::Wayland(s) => s.focused(),
            Watcher::X11(s) => s.focused(),
        }
    }

    fn take_focus_change(&mut self) -> bool {
        match self {
            Watcher::Wayland(s) => s.take_focus_change(),
            Watcher::X11(s) => s.take_focus_change(),
        }
    }

    fn take_idle_change(&mut self) -> Option<bool> {
        match self {
            Watcher::Wayland(s) => s.take_idle_change(),
            Watcher::X11(s) => s.take_idle_change(),
        }
    }
}

pub struct App {
    cfg: Config,
    cfg_path: PathBuf,
    cfg_mtime: Option<SystemTime>,
    device: DeviceInfo,
    tracker: Tracker,
    watcher: Watcher,
    upload_tx: mpsc::Sender<IngestRequest>,
    in_flight: bool,
    /// A flush is already scheduled for the latest change.
    flush_soon: bool,
    handle: LoopHandle<'static, App>,
    server_ok: Option<bool>,
    spool: PathBuf,
    tray: Option<ksni::blocking::Handle<tray::UsageTray>>,
    stop: LoopSignal,
    exit: Exit,
}

pub fn run(args: Args) -> Result<(), String> {
    let cfg = Config::load_or_create(&args.config)?;
    let state_dir = config::state_dir();
    fs::create_dir_all(&state_dir).map_err(|e| format!("create {}: {e}", state_dir.display()))?;

    // One tracker per session, otherwise every span would be reported twice.
    let lock = fs::File::create(state_dir.join("lock")).map_err(|e| format!("lock file: {e}"))?;
    if lock.try_lock().is_err() {
        return Err("another usagetime-client is already running".into());
    }

    let device = DeviceInfo { id: config::device_id()?, name: cfg.device_name.clone(), platform: "linux".into() };
    let mut event_loop: EventLoop<'static, App> = EventLoop::try_new().map_err(|e| format!("event loop: {e}"))?;
    let handle = event_loop.handle();

    // Must come before any thread is spawned: the signals are blocked on this
    // thread and delivered through the event loop, and new threads inherit that.
    let signals = Signals::new(&[Signal::SIGINT, Signal::SIGTERM, Signal::SIGHUP]).map_err(|e| format!("signals: {e}"))?;
    handle
        .insert_source(signals, |_, _, app| app.quit(Exit::Quit))
        .map_err(|e| format!("signals: {e}"))?;

    let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
    let watcher = if wayland || std::env::var_os("DISPLAY").is_none() {
        let (wl, source) = wayland::connect(cfg.idle_timeout_secs)?;
        source.insert(handle.clone()).map_err(|e| format!("wayland source: {e}"))?;
        Watcher::Wayland(wl)
    } else {
        let (x, fd) = x11::connect(cfg.idle_timeout_secs)?;
        if let Some(interval) = x.tick_interval() {
            handle
                .insert_source(Timer::from_duration(interval), move |_, _, app| {
                    if let Watcher::X11(x) = &mut app.watcher
                        && let Err(e) = x.tick()
                    {
                        eprintln!("usagetime-client: {e}");
                        app.quit(Exit::Quit);
                    }
                    TimeoutAction::ToDuration(interval)
                })
                .map_err(|e| format!("timer: {e}"))?;
        }
        handle
            .insert_source(Generic::new(fd, Interest::READ, Mode::Level), |_, _, app| {
                if let Watcher::X11(x) = &mut app.watcher {
                    x.dispatch().map_err(std::io::Error::other)?;
                }
                Ok(PostAction::Continue)
            })
            .map_err(|e| format!("x11 source: {e}"))?;
        Watcher::X11(x)
    };

    // Tray clicks and upload results arrive on this channel.
    let (tx, rx): (Sender<Msg>, Channel<Msg>) = channel::channel();
    handle
        .insert_source(rx, |event, _, app| {
            if let channel::Event::Msg(msg) = event {
                app.on_msg(msg);
            }
        })
        .map_err(|e| format!("channel: {e}"))?;

    // Uploads run on their own thread so a slow server never delays the watcher.
    let (upload_tx, upload_rx) = mpsc::channel::<IngestRequest>();
    spawn_uploader(cfg.clone(), upload_rx, tx.clone());

    let interval = Duration::from_secs(cfg.flush_interval_secs);
    handle
        .insert_source(Timer::from_duration(interval), move |_, _, app| {
            app.on_tick();
            TimeoutAction::ToDuration(interval)
        })
        .map_err(|e| format!("timer: {e}"))?;

    let tray = if args.tray { tray::spawn(&cfg, tx.clone()) } else { None };

    let now = now_ms();
    let spool = state_dir.join("spool.json");
    let mut tracker = Tracker::new(now, cfg.min_span_secs as i64 * 1000);
    if let Ok(text) = fs::read_to_string(&spool)
        && let Ok(spans) = serde_json::from_str::<Vec<Span>>(&text)
    {
        tracker.restore(spans);
    }

    let mut app = App {
        cfg_mtime: mtime(&args.config),
        cfg_path: args.config,
        cfg,
        device,
        tracker,
        watcher,
        upload_tx,
        in_flight: false,
        flush_soon: false,
        handle: handle.clone(),
        server_ok: None,
        spool,
        tray,
        stop: event_loop.get_signal(),
        exit: Exit::No,
    };
    eprintln!("usagetime-client: tracking as \"{}\", reporting to {}", app.device.name, app.cfg.server_url);

    // First flush shortly after start so the device shows up right away.
    handle
        .insert_source(Timer::from_duration(Duration::from_secs(3)), |_, _, app| {
            app.flush();
            TimeoutAction::Drop
        })
        .map_err(|e| format!("timer: {e}"))?;

    let res = event_loop.run(None, &mut app, |app| app.sync());
    app.shutdown();
    if let Err(e) = res {
        return Err(format!("lost connection to the display server: {e}"));
    }
    if app.exit == Exit::Restart {
        use std::os::unix::process::CommandExt;
        drop(lock);
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let err = std::process::Command::new(exe).args(std::env::args_os().skip(1)).exec();
        return Err(format!("restart failed: {err}"));
    }
    Ok(())
}

impl App {
    /// Runs after every batch of events: push what the display server told us into the tracker.
    fn sync(&mut self) {
        let now = now_ms();
        let mut changed = false;
        if let Some(idle) = self.watcher.take_idle_change() {
            if idle {
                self.tracker.set_idle(now - self.cfg.idle_timeout_secs as i64 * 1000);
            } else {
                self.tracker.set_resumed(now);
            }
            self.update_tray();
            changed = true;
        }
        if self.watcher.take_focus_change() {
            changed |= self.refocus(now);
        }
        if changed {
            self.flush_soon();
        }
    }

    /// Tell the tracker what is focused, after the privacy settings had their say.
    fn refocus(&mut self, now: i64) -> bool {
        let focus = self.watcher.focused().and_then(|w| privacy::apply(&self.cfg, w));
        self.tracker.set_focus(now, focus)
    }

    /// Send the change that just happened once it has settled, so the server
    /// sees it within seconds. A burst of changes shares one upload.
    fn flush_soon(&mut self) {
        if self.flush_soon {
            return;
        }
        // Just past `min_span_secs`, when the new span is known not to be a blip.
        let delay = Duration::from_secs(self.cfg.min_span_secs + 1);
        self.flush_soon = self
            .handle
            .insert_source(Timer::from_duration(delay), |_, _, app| {
                app.flush_soon = false;
                app.flush();
                TimeoutAction::Drop
            })
            .is_ok();
    }

    fn on_tick(&mut self) {
        self.tracker.tick(now_ms(), self.cfg.flush_interval_secs as i64 * 1000);
        self.flush();
        let m = mtime(&self.cfg_path);
        if m != self.cfg_mtime {
            self.cfg_mtime = m;
            match Config::load_or_create(&self.cfg_path) {
                Ok(_) => {
                    eprintln!("usagetime-client: settings changed, restarting");
                    self.quit(Exit::Restart);
                }
                Err(e) => eprintln!("usagetime-client: ignoring invalid settings: {e}"),
            }
        }
    }

    fn flush(&mut self) {
        if self.in_flight {
            return;
        }
        let events = self.tracker.pending(now_ms());
        if events.is_empty() {
            return;
        }
        self.in_flight = self.upload_tx.send(IngestRequest { device: self.device.clone(), events }).is_ok();
    }

    fn on_msg(&mut self, msg: Msg) {
        match msg {
            Msg::TogglePause => {
                let paused = !self.tracker.is_paused();
                self.tracker.set_paused(now_ms(), paused);
                self.update_tray();
                self.flush();
            }
            Msg::ToggleIncognito => {
                let on = !self.cfg.track_incognito;
                match config::save_track_incognito(&self.cfg_path, on) {
                    Ok(()) => {
                        // Applied in place: a restart would forget which windows are private.
                        self.cfg.track_incognito = on;
                        self.cfg_mtime = mtime(&self.cfg_path);
                        if self.refocus(now_ms()) {
                            self.flush_soon();
                        }
                        self.update_tray();
                    }
                    Err(e) => eprintln!("usagetime-client: could not save settings: {e}"),
                }
            }
            Msg::OpenDashboard => open(&self.cfg.server_url),
            Msg::OpenSettings => open(&self.cfg_path.to_string_lossy()),
            Msg::Quit => self.quit(Exit::Quit),
            Msg::Uploaded { sent, result } => {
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
                self.update_tray();
            }
        }
    }

    fn write_spool(&self, spans: &[Span]) {
        if let Ok(json) = serde_json::to_vec(spans) {
            let tmp = self.spool.with_extension("tmp");
            if fs::write(&tmp, json).is_ok() {
                let _ = fs::rename(&tmp, &self.spool);
            }
        }
    }

    fn update_tray(&self) {
        let Some(tray) = &self.tray else { return };
        let status = if self.tracker.is_paused() {
            tray::Status::Paused
        } else if self.tracker.is_idle() {
            tray::Status::Afk
        } else {
            tray::Status::Tracking
        };
        let (server_ok, track_incognito) = (self.server_ok, self.cfg.track_incognito);
        tray.update(move |t| {
            t.status = status;
            t.server_ok = server_ok;
            t.track_incognito = track_incognito;
        });
    }

    fn quit(&mut self, how: Exit) {
        self.exit = how;
        self.stop.stop();
    }

    /// Last chance to deliver: try once, otherwise leave it in the spool for next start.
    fn shutdown(&mut self) {
        let now = now_ms();
        self.tracker.finish(now);
        let events = self.tracker.pending(now);
        if !events.is_empty() {
            let req = IngestRequest { device: self.device.clone(), events };
            match post(&agent(3), &self.cfg, &req) {
                Ok(()) => {
                    let _ = fs::remove_file(&self.spool);
                }
                Err(_) => self.write_spool(&req.events),
            }
        }
        if let Some(tray) = self.tray.take() {
            tray.shutdown();
        }
    }
}

fn mtime(path: &std::path::Path) -> Option<SystemTime> {
    fs::metadata(path).and_then(|m| m.modified()).ok()
}

fn open(target: &str) {
    match std::process::Command::new("xdg-open").arg(target).spawn() {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
        Err(e) => eprintln!("usagetime-client: could not open {target}: {e}"),
    }
}

fn agent(timeout_secs: u64) -> ureq::Agent {
    ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(timeout_secs))).build().into()
}

fn post(agent: &ureq::Agent, cfg: &Config, req: &IngestRequest) -> Result<(), String> {
    let mut call = agent.post(format!("{}/api/v1/ingest", cfg.server_url));
    if !cfg.token.is_empty() {
        call = call.header("Authorization", format!("Bearer {}", cfg.token));
    }
    call.send_json(req).map(|_| ()).map_err(|e| e.to_string())
}

fn spawn_uploader(cfg: Config, rx: mpsc::Receiver<IngestRequest>, tx: Sender<Msg>) {
    std::thread::Builder::new()
        .name("upload".into())
        .spawn(move || {
            let agent = agent(15);
            while let Ok(req) = rx.recv() {
                let result = post(&agent, &cfg, &req);
                if tx.send(Msg::Uploaded { sent: req.events, result }).is_err() {
                    break;
                }
            }
        })
        .expect("spawn upload thread");
}
