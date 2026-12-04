//! StatusNotifierItem tray icon (works with Waybar, KDE, GNOME + AppIndicator, ...).

use super::Msg;
use crate::config::Config;
use calloop::channel::Sender;
use ksni::blocking::TrayMethods;

#[derive(Clone, Copy, PartialEq)]
pub enum Status {
    Tracking,
    Afk,
    Paused,
}

pub struct UsageTray {
    pub status: Status,
    pub server_ok: Option<bool>,
    pub track_incognito: bool,
    server_url: String,
    tx: Sender<Msg>,
}

pub fn spawn(cfg: &Config, tx: Sender<Msg>) -> Option<ksni::blocking::Handle<UsageTray>> {
    let tray = UsageTray { status: Status::Tracking, server_ok: None, track_incognito: cfg.track_incognito, server_url: cfg.server_url.clone(), tx };
    match tray.spawn() {
        Ok(handle) => Some(handle),
        Err(e) => {
            eprintln!("usagetime-client: no system tray available ({e}); running without an icon");
            None
        }
    }
}

impl UsageTray {
    fn send(&self, msg: Msg) {
        let _ = self.tx.send(msg);
    }

    fn status_line(&self) -> String {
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
}

impl ksni::Tray for UsageTray {
    fn id(&self) -> String {
        "usagetime-client".into()
    }

    fn title(&self) -> String {
        "UsageTime".into()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        vec![icon(self.status, 24), icon(self.status, 48)]
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: "UsageTime".into(),
            description: format!("{}\n{}", self.status_line(), self.server_url),
            ..Default::default()
        }
    }

    /// Left click opens the dashboard.
    fn activate(&mut self, _x: i32, _y: i32) {
        self.send(Msg::OpenDashboard);
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::*;
        vec![
            StandardItem { label: self.status_line(), enabled: false, ..Default::default() }.into(),
            MenuItem::Separator,
            StandardItem {
                label: if self.status == Status::Paused { "Start tracking" } else { "Stop tracking" }.into(),
                activate: Box::new(|t: &mut Self| t.send(Msg::TogglePause)),
                ..Default::default()
            }
            .into(),
            CheckmarkItem {
                label: "Track private windows".into(),
                checked: self.track_incognito,
                activate: Box::new(|t: &mut Self| t.send(Msg::ToggleIncognito)),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Open dashboard".into(),
                activate: Box::new(|t: &mut Self| t.send(Msg::OpenDashboard)),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Settings…".into(),
                activate: Box::new(|t: &mut Self| t.send(Msg::OpenSettings)),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Quit".into(),
                activate: Box::new(|t: &mut Self| t.send(Msg::Quit)),
                ..Default::default()
            }
            .into(),
        ]
    }
}

/// Draw the icon: a clock face tinted by status, or a pause symbol when stopped.
fn icon(status: Status, size: i32) -> ksni::Icon {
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
    ksni::Icon { width: size, height: size, data }
}

fn coverage(distance: f32, half_width: f32) -> f32 {
    (half_width - distance + 0.5).clamp(0.0, 1.0)
}

fn dist_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let (dx, dy) = (bx - ax, by - ay);
    let len2 = dx * dx + dy * dy;
    let t = if len2 == 0.0 { 0.0 } else { (((px - ax) * dx + (py - ay) * dy) / len2).clamp(0.0, 1.0) };
    ((px - ax - t * dx).powi(2) + (py - ay - t * dy).powi(2)).sqrt()
}
