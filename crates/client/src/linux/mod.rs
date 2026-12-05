//! Linux client: Wayland or X11 window/idle watcher, tray icon and upload loop.
//!
//! Everything is event driven. The process sleeps in one `poll()` until the
//! display server reports a focus/idle change, the tray is clicked, or a flush
//! or (on X11) input sampling timer fires. Activity is sent a moment after each change, so the dashboard
//! is live, and every `flush_interval_secs` to keep the open span growing.

mod sni;
mod wayland;
mod x11;
mod xembed;

use crate::Args;
use crate::privacy::Window;
use crate::session::{self, Event, Session, Then};
use crate::tray::{self, Action};
use calloop::channel::{self, Channel, Sender};
use calloop::generic::Generic;
use calloop::signals::{Signal, Signals};
use calloop::timer::{TimeoutAction, Timer};
use calloop::{EventLoop, Interest, LoopHandle, LoopSignal, Mode, PostAction};
use std::time::Duration;

pub enum Msg {
    /// Something was picked from the tray menu.
    Tray(Action),
    /// An upload finished, or the "Configure…" page was saved.
    Session(Event),
}

#[derive(PartialEq)]
enum Exit {
    No,
    Quit,
    Restart,
}

/// The tray icon, in whichever of the two protocols the desktop speaks.
enum Tray {
    Sni(sni::Handle),
    Xembed(xembed::Handle),
}

impl Tray {
    /// StatusNotifierItem where there is a host for it, otherwise XEmbed.
    fn spawn(state: tray::State, tx: Sender<Msg>) -> Option<Tray> {
        let sni = match sni::spawn(state.clone(), tx.clone()) {
            Ok(handle) => return Some(Tray::Sni(handle)),
            Err(e) => e,
        };
        if std::env::var_os("DISPLAY").is_some_and(|d| !d.is_empty()) {
            match xembed::spawn(state, tx) {
                Ok(handle) => return Some(Tray::Xembed(handle)),
                Err(e) => eprintln!("usagetime-client: no XEmbed tray ({e})"),
            }
        }
        eprintln!("usagetime-client: no system tray available ({sni}); running without an icon");
        None
    }

    fn update(&self, state: tray::State) {
        match self {
            Tray::Sni(handle) => {
                handle.update(move |t| t.state = state);
            }
            Tray::Xembed(handle) => handle.update(state),
        }
    }

    fn shutdown(self) {
        match self {
            Tray::Sni(handle) => {
                handle.shutdown();
            }
            Tray::Xembed(handle) => handle.shutdown(),
        }
    }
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
    session: Session,
    watcher: Watcher,
    /// A flush is already scheduled for the latest change.
    flush_soon: bool,
    handle: LoopHandle<'static, App>,
    tray: Option<Tray>,
    stop: LoopSignal,
    exit: Exit,
}

pub fn run(args: Args) -> Result<(), String> {
    let mut event_loop: EventLoop<'static, App> = EventLoop::try_new().map_err(|e| format!("event loop: {e}"))?;
    let handle = event_loop.handle();

    // Must come before any thread is spawned: the signals are blocked on this
    // thread and delivered through the event loop, and new threads inherit that.
    let signals = Signals::new(&[Signal::SIGINT, Signal::SIGTERM, Signal::SIGHUP]).map_err(|e| format!("signals: {e}"))?;
    handle
        .insert_source(signals, |_, _, app| app.quit(Exit::Quit))
        .map_err(|e| format!("signals: {e}"))?;

    // Tray clicks and upload results arrive on this channel.
    let (tx, rx): (Sender<Msg>, Channel<Msg>) = channel::channel();
    handle
        .insert_source(rx, |event, _, app| {
            if let channel::Event::Msg(msg) = event {
                app.on_msg(msg);
            }
        })
        .map_err(|e| format!("channel: {e}"))?;

    let session_tx = tx.clone();
    let session = Session::start(&args, "linux", std::sync::Arc::new(move |event| drop(session_tx.send(Msg::Session(event)))))?;
    let idle_timeout_secs = session.cfg.idle_timeout_secs;

    let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
    let watcher = if wayland || std::env::var_os("DISPLAY").is_none() {
        let (wl, source) = wayland::connect(idle_timeout_secs)?;
        source.insert(handle.clone()).map_err(|e| format!("wayland source: {e}"))?;
        Watcher::Wayland(wl)
    } else {
        let (x, fd) = x11::connect(idle_timeout_secs)?;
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

    let interval = Duration::from_secs(session.cfg.flush_interval_secs);
    handle
        .insert_source(Timer::from_duration(interval), move |_, _, app| {
            let then = app.session.tick();
            app.then(then);
            TimeoutAction::ToDuration(interval)
        })
        .map_err(|e| format!("timer: {e}"))?;

    let tray = if args.tray { Tray::spawn(session.tray_state(), tx) } else { None };

    let mut app = App { session, watcher, flush_soon: false, handle: handle.clone(), tray, stop: event_loop.get_signal(), exit: Exit::No };

    // First flush shortly after start so the device shows up right away.
    handle
        .insert_source(Timer::from_duration(Duration::from_secs(3)), |_, _, app| {
            app.session.flush();
            TimeoutAction::Drop
        })
        .map_err(|e| format!("timer: {e}"))?;

    let res = event_loop.run(None, &mut app, |app| app.sync());
    app.session.shutdown();
    if let Some(tray) = app.tray.take() {
        tray.shutdown();
    }
    if let Err(e) = res {
        return Err(format!("lost connection to the display server: {e}"));
    }
    if app.exit == Exit::Restart {
        drop(app);
        return Err(session::restart());
    }
    Ok(())
}

impl App {
    /// Runs after every batch of events: push what the display server told us into the tracker.
    fn sync(&mut self) {
        let mut changed = false;
        if let Some(idle) = self.watcher.take_idle_change() {
            // The idle timeout itself is back-dated, so it counts as away.
            self.session.set_idle(idle, self.session.cfg.idle_timeout_secs as i64 * 1000);
            self.update_tray();
            changed = true;
        }
        if self.watcher.take_focus_change() {
            changed |= self.session.set_focus(self.watcher.focused());
        }
        if changed {
            self.flush_soon();
        }
    }

    /// Send the change that just happened once it has settled, so the server
    /// sees it within seconds. A burst of changes shares one upload.
    fn flush_soon(&mut self) {
        if self.flush_soon {
            return;
        }
        let delay = Duration::from_secs(self.session.settle_secs());
        self.flush_soon = self
            .handle
            .insert_source(Timer::from_duration(delay), |_, _, app| {
                app.flush_soon = false;
                app.session.flush();
                TimeoutAction::Drop
            })
            .is_ok();
    }

    fn on_msg(&mut self, msg: Msg) {
        let then = match msg {
            Msg::Tray(action) => self.session.act(action),
            Msg::Session(event) => self.session.handle(event),
        };
        self.then(then);
    }

    fn then(&mut self, then: Then) {
        match then {
            Then::Nothing => {}
            Then::UpdateTray => self.update_tray(),
            Then::Refocus => {
                if self.session.set_focus(self.watcher.focused()) {
                    self.flush_soon();
                }
            }
            Then::Restart => self.quit(Exit::Restart),
            Then::Quit => self.quit(Exit::Quit),
        }
    }

    fn update_tray(&self) {
        if let Some(tray) = &self.tray {
            tray.update(self.session.tray_state());
        }
    }

    fn quit(&mut self, how: Exit) {
        self.exit = how;
        self.stop.stop();
    }
}
