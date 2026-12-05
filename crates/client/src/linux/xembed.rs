//! XEmbed tray icon, for the bars that have no StatusNotifierItem host:
//! i3bar, polybar, stalonetray, trayer, the Xfce and LXDE panels.
//!
//! Follows the freedesktop System Tray Protocol: a window of ours is handed to
//! whoever owns the `_NET_SYSTEM_TRAY_S<screen>` selection, and that program
//! shows it. Such a tray only gives us a window, so the icon and the menu that
//! a click opens are drawn here with core X requests. Runs on a thread of its
//! own, asleep until the X server has an event for it.

use super::Msg;
use crate::tray::{self, Entry, State};
use calloop::channel::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ButtonPressEvent, ChangeGCAux, ClientMessageEvent, ColormapAlloc, ConnectionExt as _, CreateGCAux, CreateWindowAux, EventMask,
    Font, Gcontext, GrabMode, GrabStatus, ImageFormat, Point, PropMode, Rectangle, Screen, Visualid, Window, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        MANAGER,
        _NET_SYSTEM_TRAY_OPCODE,
        _NET_SYSTEM_TRAY_VISUAL,
        _NET_WM_NAME,
        _XEMBED_INFO,
        UTF8_STRING,
        _USAGETIME_TRAY,
    }
}

const SYSTEM_TRAY_REQUEST_DOCK: u32 = 0;
const XEMBED_MAPPED: u32 = 1;
/// What our own messages to the tray thread carry in their first field.
const WAKE_REDRAW: u32 = 0;
const WAKE_QUIT: u32 = 1;

pub struct Handle {
    conn: Arc<RustConnection>,
    control: Window,
    wake: Atom,
    state: Arc<Mutex<State>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Handle {
    pub fn update(&self, state: State) {
        let mut current = self.state.lock().unwrap();
        if *current != state {
            *current = state;
            drop(current);
            self.wake(WAKE_REDRAW);
        }
    }

    pub fn shutdown(mut self) {
        self.wake(WAKE_QUIT);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }

    fn wake(&self, what: u32) {
        let event = ClientMessageEvent::new(32, self.control, self.wake, [what, 0, 0, 0, 0]);
        let _ = self.conn.send_event(false, self.control, EventMask::NO_EVENT, event);
        let _ = self.conn.flush();
    }
}

/// Start the tray thread. The icon appears as soon as a tray exists, which at
/// login may be a moment after the client starts.
pub fn spawn(state: State, tx: Sender<Msg>) -> Result<Handle, String> {
    let (conn, screen_num) = x11rb::connect(None).map_err(err)?;
    let conn = Arc::new(conn);
    let screen = conn.setup().roots[screen_num].clone();
    let atoms = Atoms::new(&*conn).map_err(err)?.reply().map_err(err)?;
    let selection = conn.intern_atom(false, format!("_NET_SYSTEM_TRAY_S{screen_num}").as_bytes()).map_err(err)?.reply().map_err(err)?.atom;

    // Receives our own wake-ups, and `MANAGER` announcements go to the root.
    let control = conn.generate_id().map_err(err)?;
    conn.create_window(0, control, screen.root, -1, -1, 1, 1, 0, WindowClass::INPUT_ONLY, 0, &CreateWindowAux::new()).map_err(err)?;
    conn.change_window_attributes(screen.root, &x11rb::protocol::xproto::ChangeWindowAttributesAux::new().event_mask(EventMask::STRUCTURE_NOTIFY))
        .map_err(err)?;

    let state = Arc::new(Mutex::new(state));
    let mut tray = Tray {
        conn: conn.clone(),
        screen,
        atoms,
        selection,
        control,
        state: state.clone(),
        tx,
        manager: 0,
        icon: None,
        menu: None,
    };
    tray.dock()?;
    let waiting = tray.icon.is_none();
    conn.flush().map_err(err)?;
    let thread = std::thread::Builder::new()
        .name("tray".into())
        .spawn(move || {
            if let Err(e) = tray.run() {
                eprintln!("usagetime-client: tray icon stopped ({e})");
            }
        })
        .map_err(err)?;
    if waiting {
        eprintln!("usagetime-client: no system tray yet; the icon will appear when one starts");
    }
    Ok(Handle { conn, control, wake: atoms._USAGETIME_TRAY, state, thread: Some(thread) })
}

struct Icon {
    window: Window,
    gc: Gcontext,
    depth: u8,
    width: u16,
    height: u16,
}

struct Menu {
    window: Window,
    gc: Gcontext,
    font: Font,
    entries: Vec<Entry>,
    /// Top edge of each entry, plus the bottom edge of the last.
    rows: Vec<i16>,
    width: u16,
    ascent: i16,
    hover: Option<usize>,
    opened: Instant,
}

struct Tray {
    conn: Arc<RustConnection>,
    screen: Screen,
    atoms: Atoms,
    selection: Atom,
    control: Window,
    state: Arc<Mutex<State>>,
    tx: Sender<Msg>,
    /// The tray's window; 0 while there is no tray.
    manager: Window,
    icon: Option<Icon>,
    menu: Option<Menu>,
}

const MENU_BG: u32 = 0x2b2d31;
const MENU_FG: u32 = 0xe8e8e8;
const MENU_DIM: u32 = 0x9aa0a6;
const MENU_HOVER: u32 = 0x3a6fb5;
const MENU_LINE: u32 = 0x4a4d52;
const GUTTER: i16 = 14;
const PAD: i16 = 12;

impl Tray {
    fn run(&mut self) -> Result<(), String> {
        loop {
            let event = self.conn.wait_for_event().map_err(err)?;
            if !self.handle(event)? {
                self.close_menu()?;
                self.undock()?;
                let _ = self.conn.destroy_window(self.control);
                return self.conn.flush().map_err(err);
            }
            self.conn.flush().map_err(err)?;
        }
    }

    /// Returns false when asked to quit.
    fn handle(&mut self, event: Event) -> Result<bool, String> {
        let icon = self.icon.as_ref().map_or(0, |i| i.window);
        let menu = self.menu.as_ref().map_or(0, |m| m.window);
        match event {
            Event::ClientMessage(e) if e.window == self.control && e.type_ == self.atoms._USAGETIME_TRAY => {
                if e.data.as_data32()[0] == WAKE_QUIT {
                    return Ok(false);
                }
                self.draw_icon()?;
                // The menu shows the old state; it is simplest to put it away.
                self.close_menu()?;
            }
            // A tray started (or replaced the one that was running).
            Event::ClientMessage(e) if e.type_ == self.atoms.MANAGER && e.data.as_data32()[1] == self.selection => {
                self.undock()?;
                self.dock()?;
            }
            Event::DestroyNotify(e) if e.window == self.manager && self.manager != 0 => {
                self.close_menu()?;
                self.undock()?;
            }
            // Now inside the tray, whose depth ours matches: show its
            // background behind the icon. (Not possible before, under the root.)
            Event::ReparentNotify(e) if e.window == icon => {
                let aux = x11rb::protocol::xproto::ChangeWindowAttributesAux::new().background_pixmap(x11rb::protocol::xproto::BackPixmap::PARENT_RELATIVE);
                self.conn.change_window_attributes(icon, &aux).map_err(err)?.ignore_error();
                self.draw_icon()?;
            }
            Event::Expose(e) if e.window == icon && e.count == 0 => self.draw_icon()?,
            Event::ConfigureNotify(e) if e.window == icon => {
                if let Some(i) = &mut self.icon
                    && (i.width, i.height) != (e.width, e.height)
                {
                    (i.width, i.height) = (e.width, e.height);
                    self.draw_icon()?;
                }
            }
            Event::ButtonPress(e) if e.event == icon && menu == 0 && matches!(e.detail, 1..=3) => self.open_menu(&e)?,
            Event::Expose(e) if e.window == menu && e.count == 0 => self.draw_menu()?,
            // The pointer is grabbed while the menu is open, so these arrive
            // wherever it is, with positions relative to the menu.
            Event::MotionNotify(e) if e.event == menu => {
                let over = self.menu.as_ref().and_then(|m| m.item_at(e.event_x, e.event_y));
                if let Some(m) = &mut self.menu
                    && m.hover != over
                {
                    m.hover = over;
                    self.draw_menu()?;
                }
            }
            Event::ButtonPress(e) if e.event == menu => {
                if self.menu.as_ref().is_some_and(|m| !m.contains(e.event_x, e.event_y)) {
                    self.close_menu()?;
                }
            }
            Event::ButtonRelease(e) if e.event == menu => {
                let Some(m) = &self.menu else { return Ok(true) };
                // The release of the click that opened the menu is not a choice.
                if m.opened.elapsed() < Duration::from_millis(250) {
                    return Ok(true);
                }
                if let Some(Entry::Item { action, .. }) = m.item_at(e.event_x, e.event_y).map(|i| &m.entries[i]) {
                    let action = *action;
                    self.close_menu()?;
                    let _ = self.tx.send(Msg::Tray(action));
                }
            }
            _ => {}
        }
        Ok(true)
    }

    /// Hand a fresh icon window to the tray, if there is one.
    fn dock(&mut self) -> Result<(), String> {
        let conn = &*self.conn;
        let owner = conn.get_selection_owner(self.selection).map_err(err)?.reply().map_err(err)?.owner;
        if owner == 0 {
            return Ok(());
        }
        // To hear of the tray going away.
        conn.change_window_attributes(owner, &x11rb::protocol::xproto::ChangeWindowAttributesAux::new().event_mask(EventMask::STRUCTURE_NOTIFY))
            .map_err(err)?
            .ignore_error();

        // A tray that can show transparency names a 32-bit visual to use.
        let wanted: Option<Visualid> = conn
            .get_property(false, owner, self.atoms._NET_SYSTEM_TRAY_VISUAL, AtomEnum::VISUALID, 0, 1)
            .map_err(err)?
            .reply()
            .ok()
            .and_then(|r| r.value32().and_then(|mut v| v.next()));
        let argb = wanted.filter(|id| self.screen.allowed_depths.iter().any(|d| d.depth == 32 && d.visuals.iter().any(|v| v.visual_id == *id)));

        let window = conn.generate_id().map_err(err)?;
        let events = EventMask::EXPOSURE | EventMask::STRUCTURE_NOTIFY | EventMask::BUTTON_PRESS;
        let depth = if let Some(visual) = argb {
            let colormap = conn.generate_id().map_err(err)?;
            conn.create_colormap(ColormapAlloc::NONE, colormap, self.screen.root, visual).map_err(err)?;
            let aux = CreateWindowAux::new().background_pixel(0).border_pixel(0).colormap(colormap).event_mask(events);
            conn.create_window(32, window, self.screen.root, 0, 0, 24, 24, 0, WindowClass::INPUT_OUTPUT, visual, &aux).map_err(err)?;
            conn.free_colormap(colormap).map_err(err)?;
            32
        } else {
            let aux = CreateWindowAux::new().background_pixel(0).event_mask(events);
            conn.create_window(0, window, self.screen.root, 0, 0, 24, 24, 0, WindowClass::INPUT_OUTPUT, 0, &aux).map_err(err)?;
            self.screen.root_depth
        };
        conn.change_property8(PropMode::REPLACE, window, self.atoms._NET_WM_NAME, self.atoms.UTF8_STRING, b"UsageTime").map_err(err)?;
        conn.change_property8(PropMode::REPLACE, window, AtomEnum::WM_NAME, AtomEnum::STRING, b"UsageTime").map_err(err)?;
        conn.change_property8(PropMode::REPLACE, window, AtomEnum::WM_CLASS, AtomEnum::STRING, b"usagetime-client\0UsageTime\0").map_err(err)?;
        conn.change_property32(PropMode::REPLACE, window, self.atoms._XEMBED_INFO, self.atoms._XEMBED_INFO, &[0, XEMBED_MAPPED]).map_err(err)?;
        let gc = conn.generate_id().map_err(err)?;
        conn.create_gc(gc, window, &CreateGCAux::new().graphics_exposures(0)).map_err(err)?;

        let dock = ClientMessageEvent::new(32, owner, self.atoms._NET_SYSTEM_TRAY_OPCODE, [x11rb::CURRENT_TIME, SYSTEM_TRAY_REQUEST_DOCK, window, 0, 0]);
        conn.send_event(false, owner, EventMask::NO_EVENT, dock).map_err(err)?;
        self.manager = owner;
        self.icon = Some(Icon { window, gc, depth, width: 24, height: 24 });
        Ok(())
    }

    fn undock(&mut self) -> Result<(), String> {
        self.manager = 0;
        if let Some(icon) = self.icon.take() {
            self.conn.destroy_window(icon.window).map_err(err)?.ignore_error();
        }
        Ok(())
    }

    fn draw_icon(&self) -> Result<(), String> {
        let Some(icon) = &self.icon else { return Ok(()) };
        let size = icon.width.min(icon.height);
        if size == 0 {
            return Ok(());
        }
        let status = self.state.lock().unwrap().status;
        let (x, y) = (((icon.width - size) / 2) as i16, ((icon.height - size) / 2) as i16);

        // There is no drawing with alpha in the core protocol. So paint the
        // background, read it back, and lay the icon over it here. That also
        // looks right without a compositor, when the window's own alpha
        // channel means nothing.
        self.conn.clear_area(false, icon.window, 0, 0, 0, 0).map_err(err)?;
        let under = self.conn.get_image(ImageFormat::Z_PIXMAP, icon.window, x, y, size, size, !0).map_err(err)?.reply();
        // Fails while the window is not on screen; an Expose follows when it is.
        let Ok(under) = under else { return Ok(()) };
        let mut data = under.data;
        if data.len() != size as usize * size as usize * 4 {
            return Ok(());
        }
        let msb_first = self.conn.setup().image_byte_order == x11rb::protocol::xproto::ImageOrder::MSB_FIRST;
        for (out, px) in data.chunks_exact_mut(4).zip(tray::icon_argb(status, size as i32).chunks_exact(4)) {
            // Stored as B, G, R, A, or the reverse; the icon is A, R, G, B.
            if !msb_first {
                out.reverse();
            }
            let a = px[0] as u32;
            let over = |c: u8, under: u8| ((c as u32 * a + under as u32 * (255 - a)) / 255) as u8;
            out.copy_from_slice(&[over(255, out[0]), over(px[1], out[1]), over(px[2], out[2]), over(px[3], out[3])]);
            if !msb_first {
                out.reverse();
            }
        }
        self.conn.put_image(ImageFormat::Z_PIXMAP, icon.window, icon.gc, size, size, x, y, 0, icon.depth, &data).map_err(err)?;
        Ok(())
    }

    fn open_menu(&mut self, click: &ButtonPressEvent) -> Result<(), String> {
        let conn = &*self.conn;
        let entries = self.state.lock().unwrap().menu();

        // Core fonts: plain, but on every X server and no library to load.
        let big = self.icon.as_ref().is_some_and(|i| i.height >= 40);
        let names: &[&[u8]] = if big { &[b"12x24", b"10x20", b"fixed"] } else { &[b"9x15", b"8x13", b"fixed"] };
        let font = conn.generate_id().map_err(err)?;
        if !names.iter().any(|name| conn.open_font(font, name).is_ok_and(|c| c.check().is_ok())) {
            return Err("X11: no core font for the menu".into());
        }
        let metrics = conn.query_font(font).map_err(err)?.reply().map_err(err)?;
        let (char_width, ascent) = (metrics.max_bounds.character_width.max(1), metrics.font_ascent);
        let row_height = ascent + metrics.font_descent + 10;

        let mut rows = Vec::with_capacity(entries.len() + 1);
        let (mut y, mut chars) = (4i16, 0usize);
        for entry in &entries {
            rows.push(y);
            match entry {
                Entry::Separator => y += 9,
                Entry::Info(label) => (y, chars) = (y + row_height, chars.max(ascii(label).len())),
                Entry::Item { label, .. } => (y, chars) = (y + row_height, chars.max(ascii(label).len())),
            }
        }
        rows.push(y);
        let width = (GUTTER + chars as i16 * char_width + PAD) as u16;
        let height = (y + 4) as u16;

        // Next to the pointer, on the side that has room, and clear of it so
        // that letting go of the button does not pick an entry.
        let (sw, sh) = (self.screen.width_in_pixels as i16, self.screen.height_in_pixels as i16);
        let x = (click.root_x - width as i16 / 2).clamp(0, (sw - width as i16).max(0));
        let y = if click.root_y > sh / 2 { click.root_y - height as i16 - 6 } else { click.root_y + 6 };
        let y = y.clamp(0, (sh - height as i16).max(0));

        let window = conn.generate_id().map_err(err)?;
        let aux = CreateWindowAux::new()
            .background_pixel(MENU_BG)
            .border_pixel(MENU_LINE)
            .override_redirect(1)
            .save_under(1)
            .event_mask(EventMask::EXPOSURE);
        conn.create_window(0, window, self.screen.root, x, y, width, height, 1, WindowClass::INPUT_OUTPUT, 0, &aux).map_err(err)?;
        let gc = conn.generate_id().map_err(err)?;
        conn.create_gc(gc, window, &CreateGCAux::new().font(font).graphics_exposures(0)).map_err(err)?;
        conn.map_window(window).map_err(err)?;
        conn.configure_window(window, &x11rb::protocol::xproto::ConfigureWindowAux::new().stack_mode(x11rb::protocol::xproto::StackMode::ABOVE)).map_err(err)?;

        let pointer = EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE | EventMask::POINTER_MOTION;
        let grab = conn
            .grab_pointer(false, window, pointer, GrabMode::ASYNC, GrabMode::ASYNC, x11rb::NONE, x11rb::NONE, x11rb::CURRENT_TIME)
            .map_err(err)?
            .reply()
            .map_err(err)?;
        self.menu = Some(Menu { window, gc, font, entries, rows, width, ascent, hover: None, opened: Instant::now() });
        if grab.status != GrabStatus::SUCCESS {
            // Without the grab a click elsewhere could never dismiss it.
            return self.close_menu();
        }
        Ok(())
    }

    fn close_menu(&mut self) -> Result<(), String> {
        if let Some(menu) = self.menu.take() {
            self.conn.ungrab_pointer(x11rb::CURRENT_TIME).map_err(err)?;
            self.conn.free_gc(menu.gc).map_err(err)?;
            self.conn.close_font(menu.font).map_err(err)?;
            self.conn.destroy_window(menu.window).map_err(err)?;
        }
        Ok(())
    }

    fn draw_menu(&self) -> Result<(), String> {
        let Some(m) = &self.menu else { return Ok(()) };
        let conn = &*self.conn;
        for (i, entry) in m.entries.iter().enumerate() {
            let (top, bottom) = (m.rows[i], m.rows[i + 1]);
            let bg = if m.hover == Some(i) { MENU_HOVER } else { MENU_BG };
            conn.change_gc(m.gc, &ChangeGCAux::new().foreground(bg)).map_err(err)?;
            conn.poly_fill_rectangle(m.window, m.gc, &[Rectangle { x: 0, y: top, width: m.width, height: (bottom - top) as u16 }]).map_err(err)?;
            let baseline = top + 5 + m.ascent;
            match entry {
                Entry::Separator => {
                    conn.change_gc(m.gc, &ChangeGCAux::new().foreground(MENU_LINE)).map_err(err)?;
                    let y = top + 4;
                    conn.poly_line(x11rb::protocol::xproto::CoordMode::ORIGIN, m.window, m.gc, &[Point { x: 0, y }, Point { x: m.width as i16, y }]).map_err(err)?;
                }
                Entry::Info(label) => {
                    conn.change_gc(m.gc, &ChangeGCAux::new().foreground(MENU_DIM).background(bg)).map_err(err)?;
                    conn.image_text8(m.window, m.gc, GUTTER, baseline, &ascii(label)).map_err(err)?;
                }
                Entry::Item { label, .. } => {
                    conn.change_gc(m.gc, &ChangeGCAux::new().foreground(MENU_FG).background(bg)).map_err(err)?;
                    conn.image_text8(m.window, m.gc, GUTTER, baseline, &ascii(label)).map_err(err)?;
                }
            }
        }
        Ok(())
    }
}

impl Menu {
    fn contains(&self, x: i16, y: i16) -> bool {
        x >= 0 && x < self.width as i16 && y >= 0 && y < *self.rows.last().unwrap_or(&0) + 4
    }

    /// The clickable entry under a point, if any.
    fn item_at(&self, x: i16, y: i16) -> Option<usize> {
        if x < 0 || x >= self.width as i16 {
            return None;
        }
        let i = self.rows.windows(2).position(|r| y >= r[0] && y < r[1])?;
        matches!(self.entries[i], Entry::Item { .. }).then_some(i)
    }
}

/// Core fonts are Latin-1 at best; keep to ASCII.
fn ascii(label: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(label.len());
    for c in label.chars() {
        match c {
            '…' => out.extend_from_slice(b"..."),
            '·' => out.push(b'-'),
            c if c.is_ascii() && !c.is_ascii_control() => out.push(c as u8),
            _ => out.push(b'?'),
        }
    }
    out.truncate(200);
    out
}

fn err(e: impl std::fmt::Display) -> String {
    format!("X11: {e}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_labels_are_reduced_to_ascii() {
        assert_eq!(ascii("Configure…"), b"Configure...");
        assert_eq!(ascii("Paused · server offline"), b"Paused - server offline");
        assert_eq!(ascii("http://höst"), b"http://h?st");
    }
}
