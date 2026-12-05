//! X11 backend.
//!
//! * The window manager publishes the focused window in `_NET_ACTIVE_WINDOW`
//!   on the root window (EWMH: i3, GNOME, KDE, Xfce, Openbox, ...); the
//!   window's own properties carry its class and title.
//! * XInput 2 raw events tell us when the user last touched a keyboard or
//!   mouse. The server's own idle time (`IDLETIME`, the screen saver's) is no
//!   good for that: games and video players reset it every few seconds to
//!   keep the screen on, so a game left open overnight would count as hours
//!   of use. It is only the fallback for servers without XInput 2.
//!
//! Focus is push based, like the Wayland backend. Raw input would wake the
//! client on every mouse movement, so it is sampled instead: the first event
//! after each [`State::tick`] is noted and the rest of that interval ignored.

use crate::privacy::{self, Window};
use std::collections::HashSet;
use std::os::fd::{AsFd, OwnedFd};
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use std::time::{Duration, Instant};
use x11rb::protocol::sync::{self, ConnectionExt as _, CreateAlarmAux, Int64, TESTTYPE, VALUETYPE};
use x11rb::protocol::xinput::{self, ConnectionExt as _, XIEventMask};
use x11rb::protocol::xproto::{Atom, AtomEnum, ChangeWindowAttributesAux, ConnectionExt as _, EventMask, Window as Xid};
use x11rb::rust_connection::RustConnection;

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        _NET_ACTIVE_WINDOW,
        _NET_CLIENT_LIST,
        _NET_WM_NAME,
        UTF8_STRING,
    }
}

/// How the user going idle is detected.
enum Idle {
    /// Raw events from the input devices.
    Input(Input),
    /// The server's idle time: an alarm for it rising past the timeout, one
    /// for it falling back below.
    Counter { idle_alarm: sync::Alarm, resume_alarm: sync::Alarm },
}

struct Input {
    timeout: Duration,
    /// Raw events to ask for; empty to stop listening.
    mask: XIEventMask,
    /// The XTEST devices, through which programs inject synthetic input.
    synthetic: Vec<u16>,
    listening: bool,
    /// Input was seen no later than this.
    last_input: Instant,
    idle: bool,
}

pub struct State {
    conn: RustConnection,
    root: Xid,
    atoms: Atoms,
    idle: Idle,
    /// The focused window; 0 when there is none.
    active: Xid,
    app: String,
    title: String,
    /// Sticky: Chromium only names a private window on its new-tab page.
    private: HashSet<Xid>,
    focus_changed: bool,
    idle_changed: Option<bool>,
}

impl State {
    /// The focused window, if any.
    pub fn focused(&self) -> Option<Window<'_>> {
        (self.active != 0).then(|| Window { app: &self.app, title: &self.title, private: self.private.contains(&self.active) })
    }

    pub fn take_focus_change(&mut self) -> bool {
        std::mem::take(&mut self.focus_changed)
    }

    pub fn take_idle_change(&mut self) -> Option<bool> {
        self.idle_changed.take()
    }

    /// Handle everything the server has sent. Called when the connection is
    /// readable; also picks up events that were queued while waiting for a reply.
    pub fn dispatch(&mut self) -> Result<(), String> {
        while let Some(event) = self.conn.poll_for_event().map_err(err)? {
            match event {
                Event::PropertyNotify(e) if e.window == self.root => {
                    if e.atom == self.atoms._NET_ACTIVE_WINDOW {
                        self.read_active()?;
                    } else if e.atom == self.atoms._NET_CLIENT_LIST && !self.private.is_empty() {
                        // Window ids are reused, so forget windows that have closed.
                        let open = self.window_list()?;
                        self.private.retain(|w| open.contains(w));
                    }
                }
                Event::PropertyNotify(e) if e.window == self.active => {
                    if e.atom == self.atoms._NET_WM_NAME || e.atom == Atom::from(AtomEnum::WM_NAME) {
                        self.read_title()?;
                        self.focus_changed = true;
                    } else if e.atom == Atom::from(AtomEnum::WM_CLASS) {
                        self.app = self.read_class()?;
                        self.focus_changed = true;
                    }
                }
                Event::SyncAlarmNotify(e) => {
                    if let Idle::Counter { idle_alarm, resume_alarm } = self.idle {
                        if e.alarm == idle_alarm {
                            self.idle_changed = Some(true);
                        } else if e.alarm == resume_alarm {
                            self.idle_changed = Some(false);
                        }
                    }
                }
                Event::XinputRawKeyPress(e) => self.on_input(e.sourceid)?,
                Event::XinputRawButtonPress(e) => self.on_input(e.sourceid)?,
                Event::XinputRawMotion(e) => self.on_input(e.sourceid)?,
                Event::XinputRawTouchBegin(e) => self.on_input(e.sourceid)?,
                Event::XinputRawTouchUpdate(e) => self.on_input(e.sourceid)?,
                _ => {}
            }
        }
        self.conn.flush().map_err(err)
    }

    /// How often [`State::tick`] wants to be called, if at all.
    pub fn tick_interval(&self) -> Option<Duration> {
        match &self.idle {
            Idle::Input(input) => Some((input.timeout / 12).clamp(Duration::from_secs(1), Duration::from_secs(15))),
            Idle::Counter { .. } => None,
        }
    }

    /// Check whether the user has gone idle, and listen for input again.
    pub fn tick(&mut self) -> Result<(), String> {
        let Idle::Input(input) = &mut self.idle else { return Ok(()) };
        if input.idle {
            return Ok(());
        }
        if !input.listening {
            // Input after the one that stopped the listening went unseen, so
            // the last of it may have been as late as now.
            input.last_input = Instant::now();
            self.listen(true)?;
        } else if input.last_input.elapsed() >= input.timeout {
            input.idle = true;
            self.idle_changed = Some(true);
        }
        self.conn.flush().map_err(err)
    }

    /// The user pressed or moved something.
    fn on_input(&mut self, device: u16) -> Result<(), String> {
        let Idle::Input(input) = &mut self.idle else { return Ok(()) };
        if !input.listening || input.synthetic.contains(&device) {
            return Ok(());
        }
        input.last_input = Instant::now();
        if input.idle {
            input.idle = false;
            self.idle_changed = Some(false);
        }
        // Enough to know for this interval; sleep through the rest of it.
        self.listen(false)
    }

    fn listen(&mut self, on: bool) -> Result<(), String> {
        let Idle::Input(input) = &mut self.idle else { return Ok(()) };
        input.listening = on;
        let mask = if on { input.mask } else { XIEventMask::from(0u32) };
        select_raw_input(&self.conn, self.root, mask)
    }

    fn read_active(&mut self) -> Result<(), String> {
        let active = self.property(self.root, self.atoms._NET_ACTIVE_WINDOW, AtomEnum::WINDOW.into())?
            .and_then(|v| v.get(..4).map(|b| u32::from_ne_bytes([b[0], b[1], b[2], b[3]])))
            .unwrap_or(0);
        if active == self.active {
            return Ok(());
        }
        // Title changes are only interesting on the focused window. Either
        // window may already be gone; the resulting errors are ignored.
        if self.active != 0 {
            self.watch(self.active, EventMask::NO_EVENT)?;
        }
        self.active = active;
        self.app.clear();
        self.title.clear();
        if active != 0 {
            self.watch(active, EventMask::PROPERTY_CHANGE)?;
            self.app = self.read_class()?;
            self.read_title()?;
        }
        self.focus_changed = true;
        Ok(())
    }

    fn watch(&self, window: Xid, mask: EventMask) -> Result<(), String> {
        self.conn
            .change_window_attributes(window, &ChangeWindowAttributesAux::new().event_mask(mask))
            .map_err(err)?
            .ignore_error();
        Ok(())
    }

    fn read_title(&mut self) -> Result<(), String> {
        let title = match self.property(self.active, self.atoms._NET_WM_NAME, self.atoms.UTF8_STRING)? {
            Some(t) => t,
            None => self.property(self.active, AtomEnum::WM_NAME.into(), AtomEnum::ANY.into())?.unwrap_or_default(),
        };
        self.title = String::from_utf8_lossy(&title).into_owned();
        if privacy::opens_private_window(&self.title) {
            self.private.insert(self.active);
        }
        Ok(())
    }

    /// The class half of `WM_CLASS` ("instance\0class\0"), lower-cased so it
    /// matches the app ids the same programs use on Wayland.
    fn read_class(&self) -> Result<String, String> {
        let raw = self.property(self.active, AtomEnum::WM_CLASS.into(), AtomEnum::STRING.into())?.unwrap_or_default();
        let mut parts = raw.split(|b| *b == 0).filter(|p| !p.is_empty());
        let instance = parts.next();
        Ok(String::from_utf8_lossy(parts.next().or(instance).unwrap_or_default()).to_lowercase())
    }

    fn window_list(&self) -> Result<HashSet<Xid>, String> {
        let raw = self.property(self.root, self.atoms._NET_CLIENT_LIST, AtomEnum::WINDOW.into())?.unwrap_or_default();
        Ok(raw.chunks_exact(4).map(|b| u32::from_ne_bytes([b[0], b[1], b[2], b[3]])).collect())
    }

    /// A property's bytes; `None` if it is unset, empty, or the window is gone.
    fn property(&self, window: Xid, property: Atom, ty: Atom) -> Result<Option<Vec<u8>>, String> {
        let cookie = self.conn.get_property(false, window, property, ty, 0, 4096).map_err(err)?;
        match cookie.reply() {
            Ok(reply) if !reply.value.is_empty() => Ok(Some(reply.value)),
            Ok(_) | Err(x11rb::errors::ReplyError::X11Error(_)) => Ok(None),
            Err(e) => Err(err(e)),
        }
    }
}

/// Connect to the X server. The returned fd becomes readable when events arrive.
pub fn connect(idle_timeout_secs: u64) -> Result<(State, OwnedFd), String> {
    let (conn, screen) = x11rb::connect(None).map_err(|e| format!("cannot connect to the X server: {e}"))?;
    let root = conn.setup().roots[screen].root;
    let atoms = Atoms::new(&conn).map_err(err)?.reply().map_err(err)?;

    let idle = match input_idle(&conn, root, idle_timeout_secs)? {
        Some(input) => Idle::Input(input),
        None => {
            eprintln!(
                "usagetime-client: this X server does not support XInput 2; apps that keep the screen awake \
                 (games, video players) will count as in use for as long as they are open"
            );
            counter_idle(&conn, idle_timeout_secs)?
        }
    };

    conn.change_window_attributes(root, &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE))
        .map_err(err)?
        .check()
        .map_err(err)?;

    let fd = conn.stream().as_fd().try_clone_to_owned().map_err(err)?;
    let mut state = State {
        conn,
        root,
        atoms,
        idle,
        active: 0,
        app: String::new(),
        title: String::new(),
        private: HashSet::new(),
        focus_changed: false,
        idle_changed: None,
    };
    if state.property(root, atoms._NET_ACTIVE_WINDOW, AtomEnum::WINDOW.into())?.is_none() {
        return Err("this window manager does not publish _NET_ACTIVE_WINDOW, needed to see the focused window".into());
    }
    state.read_active()?;
    state.dispatch()?;
    Ok((state, fd))
}

/// Start listening for raw input; `None` if the server has no XInput 2.
fn input_idle(conn: &RustConnection, root: Xid, idle_timeout_secs: u64) -> Result<Option<Input>, String> {
    // 2.2 added touch; an older server answers with the version it has.
    let Ok(version) = conn.xinput_xi_query_version(2, 2).map_err(err)?.reply() else { return Ok(None) };
    if version.major_version < 2 {
        return Ok(None);
    }
    let mut mask = XIEventMask::RAW_KEY_PRESS | XIEventMask::RAW_BUTTON_PRESS | XIEventMask::RAW_MOTION;
    if (version.major_version, version.minor_version) >= (2, 2) {
        mask |= XIEventMask::RAW_TOUCH_BEGIN | XIEventMask::RAW_TOUCH_UPDATE;
    }
    // Synthetic input is not the user: some programs press a key now and then
    // to keep the screen on.
    let devices = conn.xinput_xi_query_device(xinput::Device::ALL).map_err(err)?.reply().map_err(err)?;
    let synthetic = devices.infos.iter().filter(|d| d.name.starts_with(b"Virtual core XTEST")).map(|d| d.deviceid).collect();
    select_raw_input(conn, root, mask)?;
    Ok(Some(Input {
        timeout: Duration::from_secs(idle_timeout_secs),
        mask,
        synthetic,
        listening: true,
        last_input: Instant::now(),
        idle: false,
    }))
}

fn select_raw_input(conn: &RustConnection, root: Xid, mask: XIEventMask) -> Result<(), String> {
    let all = xinput::EventMask { deviceid: xinput::Device::ALL.into(), mask: vec![mask] };
    conn.xinput_xi_select_events(root, &[all]).map_err(err)?.ignore_error();
    Ok(())
}

/// Have the server raise alarms as its idle time crosses the timeout.
fn counter_idle(conn: &RustConnection, idle_timeout_secs: u64) -> Result<Idle, String> {
    conn.sync_initialize(3, 1)
        .map_err(err)?
        .reply()
        .map_err(|_| "this X server does not support the Sync extension, needed for AFK detection".to_string())?;
    let counters = conn.sync_list_system_counters().map_err(err)?.reply().map_err(err)?;
    let idletime = counters
        .counters
        .iter()
        .find(|c| c.name == b"IDLETIME")
        .ok_or("this X server has no IDLETIME counter, needed for AFK detection")?
        .counter;

    // Any input resets the counter to zero.
    let timeout_ms = (idle_timeout_secs * 1000).min(i64::MAX as u64) as i64;
    let threshold = Int64 { hi: (timeout_ms >> 32) as i32, lo: timeout_ms as u32 };
    let alarm = |test: TESTTYPE| -> Result<sync::Alarm, String> {
        let id = conn.generate_id().map_err(err)?;
        let aux = CreateAlarmAux::new()
            .counter(idletime)
            .value_type(VALUETYPE::ABSOLUTE)
            .value(threshold)
            .test_type(test)
            .delta(Int64 { hi: 0, lo: 0 })
            .events(1u32);
        conn.sync_create_alarm(id, &aux).map_err(err)?.check().map_err(err)?;
        Ok(id)
    };
    let idle_alarm = alarm(TESTTYPE::POSITIVE_TRANSITION)?;
    let resume_alarm = alarm(TESTTYPE::NEGATIVE_TRANSITION)?;
    Ok(Idle::Counter { idle_alarm, resume_alarm })
}

fn err(e: impl std::fmt::Display) -> String {
    format!("X11: {e}")
}
