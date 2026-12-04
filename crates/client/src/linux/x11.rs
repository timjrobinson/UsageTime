//! X11 backend.
//!
//! * The window manager publishes the focused window in `_NET_ACTIVE_WINDOW`
//!   on the root window (EWMH: i3, GNOME, KDE, Xfce, Openbox, ...); the
//!   window's own properties carry its class and title.
//! * The Sync extension's `IDLETIME` counter raises an alarm when the user
//!   stops and resumes input.
//!
//! Both are push based, like the Wayland backend: nothing is polled.

use crate::privacy::{self, Window};
use std::collections::HashSet;
use std::os::fd::{AsFd, OwnedFd};
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::sync::{self, ConnectionExt as _, CreateAlarmAux, Int64, TESTTYPE, VALUETYPE};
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

pub struct State {
    conn: RustConnection,
    root: Xid,
    atoms: Atoms,
    idle_alarm: sync::Alarm,
    resume_alarm: sync::Alarm,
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
                Event::SyncAlarmNotify(e) if e.alarm == self.idle_alarm => self.idle_changed = Some(true),
                Event::SyncAlarmNotify(e) if e.alarm == self.resume_alarm => self.idle_changed = Some(false),
                _ => {}
            }
        }
        self.conn.flush().map_err(err)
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

    // One alarm for the idle time rising past the timeout, one for it falling
    // back below (any input resets the counter to zero).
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

    conn.change_window_attributes(root, &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE))
        .map_err(err)?
        .check()
        .map_err(err)?;

    let fd = conn.stream().as_fd().try_clone_to_owned().map_err(err)?;
    let mut state = State {
        conn,
        root,
        atoms,
        idle_alarm,
        resume_alarm,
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

fn err(e: impl std::fmt::Display) -> String {
    format!("X11: {e}")
}
