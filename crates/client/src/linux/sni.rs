//! StatusNotifierItem tray icon (Waybar, KDE, GNOME + AppIndicator, ...).

use super::Msg;
use crate::tray::{self, Entry, State};
use calloop::channel::Sender;
use ksni::blocking::TrayMethods;

pub struct SniTray {
    pub state: State,
    tx: Sender<Msg>,
}

pub type Handle = ksni::blocking::Handle<SniTray>;

/// Fails when no StatusNotifierWatcher is running: the desktop has no tray,
/// or only an older XEmbed one (see `xembed`).
pub fn spawn(state: State, tx: Sender<Msg>) -> Result<Handle, String> {
    SniTray { state, tx }.spawn().map_err(|e| e.to_string())
}

impl ksni::Tray for SniTray {
    /// A left click shows the menu too, rather than picking an entry for the user.
    const MENU_ON_ACTIVATE: bool = true;

    fn id(&self) -> String {
        "usagetime-client".into()
    }

    fn title(&self) -> String {
        "UsageTime".into()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        [24, 48].into_iter().map(|size| ksni::Icon { width: size, height: size, data: tray::icon_argb(self.state.status, size) }).collect()
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: "UsageTime".into(),
            description: format!("{}\n{}", self.state.status_line(), self.state.server_url),
            ..Default::default()
        }
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::*;
        let entries = self.state.menu().into_iter().map(|entry| match entry {
            Entry::Info(label) => StandardItem { label, enabled: false, ..Default::default() }.into(),
            Entry::Separator => MenuItem::Separator,
            Entry::Item { label, action } => StandardItem {
                label: label.into(),
                activate: Box::new(move |t: &mut Self| drop(t.tx.send(Msg::Tray(action)))),
                ..Default::default()
            }
            .into(),
        });
        entries.collect()
    }
}
