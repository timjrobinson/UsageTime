//! What the tray icon shows and offers, independent of how a platform draws it.

#[derive(Clone, Copy, PartialEq)]
pub enum Status {
    Tracking,
    Afk,
    Paused,
}

/// Everything the icon and its menu depend on.
#[derive(Clone, PartialEq)]
pub struct State {
    pub status: Status,
    pub server_ok: Option<bool>,
    pub server_url: String,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Action {
    TogglePause,
    /// Open the server's dashboard in the browser.
    Stats,
    /// Open the settings page: server address, token, private windows.
    Configure,
    Quit,
}

pub enum Entry {
    /// A line of text that cannot be clicked.
    Info(String),
    Separator,
    Item { label: &'static str, action: Action },
}

impl State {
    pub fn status_line(&self) -> String {
        let what = match self.status {
            Status::Tracking => "Tracking",
            Status::Afk => "Away from keyboard",
            Status::Paused => "Paused",
        };
        match self.server_ok {
            Some(false) => format!("{what} · server offline, buffering"),
            _ => what.to_string(),
        }
    }

    /// The menu, top to bottom. Every platform shows these entries.
    pub fn menu(&self) -> Vec<Entry> {
        let item = |label, action| Entry::Item { label, action };
        vec![
            Entry::Info(self.status_line()),
            Entry::Info(self.server_url.clone()),
            Entry::Separator,
            item("Stats", Action::Stats),
            item("Configure…", Action::Configure),
            Entry::Separator,
            item(if self.status == Status::Paused { "Start tracking" } else { "Stop tracking" }, Action::TogglePause),
            item("Quit", Action::Quit),
        ]
    }
}

/// Draw the icon: a clock face tinted by status, or a pause symbol when
/// stopped. Returns `size * size` pixels of straight (not premultiplied)
/// alpha, red, green, blue. (macOS uses system symbols instead.)
#[cfg(target_os = "linux")]
pub fn icon_argb(status: Status, size: i32) -> Vec<u8> {
    let (r, g, b) = match status {
        Status::Tracking => (0x3e, 0xcf, 0x6e),
        Status::Afk => (0xf5, 0xb8, 0x3d),
        Status::Paused => (0x9a, 0xa0, 0xa6),
    };
    let s = size as f32;
    let c = s / 2.0;
    let radius = s * 0.46;
    let stroke = s * 0.085;
    let mut data = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
            let d = ((px - c).powi(2) + (py - c).powi(2)).sqrt();
            let disc = (radius - d + 0.5).clamp(0.0, 1.0);
            let cut = match status {
                Status::Paused => {
                    let bar = |bx: f32| coverage(dist_segment(px, py, bx, c - s * 0.2, bx, c + s * 0.2), stroke);
                    bar(c - s * 0.13).max(bar(c + s * 0.13))
                }
                _ => {
                    let minute = dist_segment(px, py, c, c, c, c - s * 0.27);
                    let hour = dist_segment(px, py, c, c, c + s * 0.2, c);
                    coverage(minute.min(hour), stroke)
                }
            };
            let alpha = (disc * (1.0 - cut) * 255.0) as u8;
            data.extend_from_slice(&[alpha, r, g, b]);
        }
    }
    data
}

#[cfg(target_os = "linux")]
fn coverage(distance: f32, half_width: f32) -> f32 {
    (half_width - distance + 0.5).clamp(0.0, 1.0)
}

#[cfg(target_os = "linux")]
fn dist_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let (dx, dy) = (bx - ax, by - ay);
    let len2 = dx * dx + dy * dy;
    let t = if len2 == 0.0 { 0.0 } else { (((px - ax) * dx + (py - ay) * dy) / len2).clamp(0.0, 1.0) };
    ((px - ax - t * dx).powi(2) + (py - ay - t * dy).powi(2)).sqrt()
}
