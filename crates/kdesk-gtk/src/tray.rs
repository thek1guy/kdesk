//! Tray icon (StatusNotifierItem, which KDE and most other desktops speak).

use crate::backend::{Msg, TrayCmd};
use async_channel::Sender;
use ksni::menu::{MenuItem, StandardItem};
use ksni::{ToolTip, Tray};

pub struct KdeskTray {
    pub tx: Sender<Msg>,
    /// Is the server running? Decides the Start/Stop label.
    pub running: bool,
    /// One line for the tooltip, e.g. "Streaming to Pixel 7".
    pub status: String,
}

impl KdeskTray {
    fn send(&self, cmd: TrayCmd) {
        let _ = self.tx.try_send(Msg::Tray(cmd));
    }
}

impl Tray for KdeskTray {
    fn id(&self) -> String {
        "org.k1.kdesk".into()
    }

    fn title(&self) -> String {
        "kDesk".into()
    }

    fn icon_name(&self) -> String {
        "video-display".into()
    }

    fn tool_tip(&self) -> ToolTip {
        ToolTip {
            icon_name: "video-display".into(),
            icon_pixmap: Vec::new(),
            title: "kDesk".into(),
            description: self.status.clone(),
        }
    }

    /// Left click.
    fn activate(&mut self, _x: i32, _y: i32) {
        self.send(TrayCmd::Show);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        vec![
            StandardItem {
                label: "Show kDesk".into(),
                icon_name: "window".into(),
                activate: Box::new(|t: &mut Self| t.send(TrayCmd::Show)),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: if self.running { "Stop" } else { "Start" }.into(),
                icon_name: if self.running {
                    "media-playback-stop"
                } else {
                    "media-playback-start"
                }
                .into(),
                activate: Box::new(|t: &mut Self| t.send(TrayCmd::ToggleServer)),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Quit".into(),
                icon_name: "application-exit".into(),
                activate: Box::new(|t: &mut Self| t.send(TrayCmd::Quit)),
                ..Default::default()
            }
            .into(),
        ]
    }
}
