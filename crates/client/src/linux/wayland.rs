//! Wayland backend.
//!
//! * `wlr-foreign-toplevel-management` tells us which window is focused and its
//!   title (Hyprland, Sway, niri, river, labwc, Wayfire, COSMIC, ...).
//! * `ext-idle-notify` tells us when the user stops and resumes input, whether
//!   or not an app is inhibiting the screen from blanking.
//!
//! Both are push based, so the client uses no CPU while nothing changes.

use super::{App, Watcher};
use crate::privacy::{self, Window};
use calloop_wayland_source::WaylandSource;
use std::collections::HashMap;
use wayland_client::backend::ObjectId;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, event_created_child};
use wayland_protocols::ext::idle_notify::v1::client::{ext_idle_notification_v1, ext_idle_notifier_v1};
use wayland_protocols_wlr::foreign_toplevel::v1::client::{
    zwlr_foreign_toplevel_handle_v1::{self, ZwlrForeignToplevelHandleV1},
    zwlr_foreign_toplevel_manager_v1::{self, ZwlrForeignToplevelManagerV1},
};

const STATE_ACTIVATED: u32 = 2;

#[derive(Default)]
struct Toplevel {
    app_id: String,
    title: String,
    activated: bool,
    /// Sticky: Chromium only names a private window on its new-tab page.
    private: bool,
}

#[derive(Default)]
pub struct State {
    toplevels: HashMap<ObjectId, Toplevel>,
    focused: Option<ObjectId>,
    focus_changed: bool,
    idle_changed: Option<bool>,
    // Kept alive for the lifetime of the connection.
    _idle: Option<ext_idle_notification_v1::ExtIdleNotificationV1>,
}

impl State {
    /// The focused window, if any.
    pub fn focused(&self) -> Option<Window<'_>> {
        let t = self.toplevels.get(self.focused.as_ref()?)?;
        Some(Window { app: &t.app_id, title: &t.title, private: t.private })
    }

    pub fn take_focus_change(&mut self) -> bool {
        std::mem::take(&mut self.focus_changed)
    }

    pub fn take_idle_change(&mut self) -> Option<bool> {
        self.idle_changed.take()
    }
}

pub fn connect(idle_timeout_secs: u64) -> Result<(State, WaylandSource<App>), String> {
    let conn = Connection::connect_to_env()
        .map_err(|e| format!("cannot connect to a Wayland compositor ({e}), and DISPLAY is not set for X11"))?;
    let (globals, queue) = registry_queue_init::<App>(&conn).map_err(|e| format!("wayland registry: {e}"))?;
    let qh = queue.handle();

    let seat: wl_seat::WlSeat = globals.bind(&qh, 1..=1, ()).map_err(|e| format!("no wl_seat: {e}"))?;
    let notifier: ext_idle_notifier_v1::ExtIdleNotifierV1 = globals
        .bind(&qh, 1..=2, ())
        .map_err(|_| "this compositor does not support ext-idle-notify-v1, needed for AFK detection".to_string())?;
    let _manager: ZwlrForeignToplevelManagerV1 = globals.bind(&qh, 1..=3, ()).map_err(|_| {
        "this compositor does not support wlr-foreign-toplevel-management, needed to see the focused window \
         (supported: Hyprland, Sway, niri, river, labwc, Wayfire, COSMIC)"
            .to_string()
    })?;

    let timeout_ms = (idle_timeout_secs * 1000).min(u32::MAX as u64) as u32;
    // Idle must mean "no keyboard or mouse input", nothing else. The plain
    // notification is held off by idle inhibitors, which games and video
    // players set to keep the screen on: a game left open overnight would
    // count as hours of use. Version 2 has a request that ignores inhibitors.
    let idle = if notifier.version() >= 2 {
        notifier.get_input_idle_notification(timeout_ms, &seat, &qh, ())
    } else {
        eprintln!(
            "usagetime-client: this compositor only has ext-idle-notify version 1; apps that keep the screen \
             awake (games, video players) will count as in use for as long as they are open"
        );
        notifier.get_idle_notification(timeout_ms, &seat, &qh, ())
    };
    let state = State { _idle: Some(idle), ..Default::default() };
    Ok((state, WaylandSource::new(conn, queue)))
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for App {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<wl_seat::WlSeat, ()> for App {
    fn event(_: &mut Self, _: &wl_seat::WlSeat, _: wl_seat::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<ext_idle_notifier_v1::ExtIdleNotifierV1, ()> for App {
    fn event(_: &mut Self, _: &ext_idle_notifier_v1::ExtIdleNotifierV1, _: ext_idle_notifier_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<ext_idle_notification_v1::ExtIdleNotificationV1, ()> for App {
    fn event(app: &mut Self, _: &ext_idle_notification_v1::ExtIdleNotificationV1, event: ext_idle_notification_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        let Watcher::Wayland(wl) = &mut app.watcher else { return };
        match event {
            ext_idle_notification_v1::Event::Idled => wl.idle_changed = Some(true),
            ext_idle_notification_v1::Event::Resumed => wl.idle_changed = Some(false),
            _ => {}
        }
    }
}

impl Dispatch<ZwlrForeignToplevelManagerV1, ()> for App {
    fn event(app: &mut Self, _: &ZwlrForeignToplevelManagerV1, event: zwlr_foreign_toplevel_manager_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let zwlr_foreign_toplevel_manager_v1::Event::Toplevel { toplevel } = event
            && let Watcher::Wayland(wl) = &mut app.watcher
        {
            wl.toplevels.insert(toplevel.id(), Toplevel::default());
        }
    }

    event_created_child!(App, ZwlrForeignToplevelManagerV1, [
        zwlr_foreign_toplevel_manager_v1::EVT_TOPLEVEL_OPCODE => (ZwlrForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ZwlrForeignToplevelHandleV1, ()> for App {
    fn event(app: &mut Self, handle: &ZwlrForeignToplevelHandleV1, event: zwlr_foreign_toplevel_handle_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        use zwlr_foreign_toplevel_handle_v1::Event;
        let Watcher::Wayland(wl) = &mut app.watcher else { return };
        let id = handle.id();
        match event {
            Event::Title { title } => {
                if let Some(t) = wl.toplevels.get_mut(&id) {
                    t.private |= privacy::opens_private_window(&title);
                    t.title = title;
                }
            }
            Event::AppId { app_id } => {
                if let Some(t) = wl.toplevels.get_mut(&id) {
                    t.app_id = app_id;
                }
            }
            Event::State { state } => {
                if let Some(t) = wl.toplevels.get_mut(&id) {
                    t.activated = state
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .any(|c| u32::from_ne_bytes(*c) == STATE_ACTIVATED);
                }
            }
            // `done` commits the batch of property changes above.
            Event::Done => {
                let activated = wl.toplevels.get(&id).is_some_and(|t| t.activated);
                if activated {
                    wl.focused = Some(id);
                    wl.focus_changed = true;
                } else if wl.focused.as_ref() == Some(&id) {
                    // Lost focus; another window's `done` will claim it if one is focused.
                    wl.focused = wl.toplevels.iter().find(|(_, t)| t.activated).map(|(k, _)| k.clone());
                    wl.focus_changed = true;
                }
            }
            Event::Closed => {
                wl.toplevels.remove(&id);
                if wl.focused.as_ref() == Some(&id) {
                    wl.focused = None;
                    wl.focus_changed = true;
                }
                handle.destroy();
            }
            _ => {}
        }
    }
}
