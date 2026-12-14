use async_channel::{Receiver, Sender};
use ksni::blocking::{Handle, TrayMethods};
use ksni::menu::*;
use ksni::{Category, Icon, MenuItem, Status, ToolTip, Tray};
use libadwaita as adw;

use crate::models::PresenceState;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayAction {
    ShowWindow,
    ToggleWindow,
    AnswerIncomingCall,
    RejectIncomingCall,
    HangupCall,
    SetPresence(PresenceState),
    Quit,
}

pub struct DeskphoneTray {
    tx: Sender<TrayAction>,
    pub presence: PresenceState,
    pub pbx_presence: bool,
    pub call_info: Option<String>,
    pub has_incoming_call: bool,
    pub icon_theme_path: String,
}

pub fn is_sandboxed() -> bool {
    std::env::var_os("FLATPAK_ID").is_some()
        || std::env::var_os("SNAP").is_some()
        || std::path::Path::new("/.flatpak-info").exists()
}

impl DeskphoneTray {
    pub fn new(tx: Sender<TrayAction>, presence: PresenceState) -> Self {
        let icon_path = if is_sandboxed() {
            String::new()
        } else if std::path::Path::new("/app/share/icons").exists() {
            "/app/share/icons".to_string()
        } else {
            format!("{}/icons", adw::glib::user_data_dir().to_string_lossy())
        };
        Self {
            tx,
            presence,
            pbx_presence: true,
            call_info: None,
            has_incoming_call: false,
            icon_theme_path: icon_path,
        }
    }

    pub fn spawn_service(
        initial_presence: PresenceState,
    ) -> (Option<Handle<Self>>, Receiver<TrayAction>) {
        let (tx, rx) = async_channel::unbounded();
        let tray = Self::new(tx, initial_presence);
        let sandboxed = is_sandboxed();
        let handle = match tray.disable_dbus_name(sandboxed).spawn() {
            Ok(h) => {
                println!(
                    "[Deskphone] StatusNotifierItem / tray icon registered in system tray (sandboxed={}).",
                    sandboxed
                );
                Some(h)
            }
            Err(e) => {
                eprintln!(
                    "[Deskphone] Notice: failed to start StatusNotifierItem (sandboxed={}, err={:?}).",
                    sandboxed, e
                );
                None
            }
        };
        (handle, rx)
    }
}

impl Tray for DeskphoneTray {
    fn id(&self) -> String {
        crate::APP_ID.into()
    }

    fn category(&self) -> Category {
        Category::Communications
    }

    fn title(&self) -> String {
        "Deskphone".into()
    }

    fn status(&self) -> Status {
        if self.has_incoming_call {
            Status::NeedsAttention
        } else {
            Status::Active
        }
    }

    fn icon_name(&self) -> String {
        "call-start-symbolic".into()
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        vec![render_handset_icon(24, [0xee, 0xee, 0xec])]
    }

    fn attention_icon_name(&self) -> String {
        "call-incoming-symbolic".into()
    }

    fn attention_icon_pixmap(&self) -> Vec<Icon> {
        vec![render_handset_icon(24, [0x2e, 0xc2, 0x7e])]
    }

    fn icon_theme_path(&self) -> String {
        self.icon_theme_path.clone()
    }

    fn tool_tip(&self) -> ToolTip {
        use crate::i18n::{tr, trf};
        let description = match (&self.call_info, self.has_incoming_call) {
            (Some(info), true) => trf("Incoming call: {info}", &[("info", info)]),
            (None, true) => tr("Incoming call…"),
            (Some(info), false) => trf("In call: {info}", &[("info", info)]),
            (None, false) => trf("Status: {status}", &[("status", &self.presence.label())]),
        };
        ToolTip {
            title: "Deskphone".into(),
            description,
            icon_name: "call-start-symbolic".into(),
            ..Default::default()
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        if self.has_incoming_call {
            let _ = self.tx.try_send(TrayAction::ShowWindow);
        } else {
            let _ = self.tx.try_send(TrayAction::ToggleWindow);
        }
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        use crate::i18n::{tr, trf};
        let mut items = Vec::new();

        if self.has_incoming_call {
            let unknown = tr("Unknown");
            let caller = self.call_info.as_deref().unwrap_or(&unknown);
            let tx_ans = self.tx.clone();
            items.push(
                StandardItem {
                    label: trf("Answer call ({caller})", &[("caller", caller)]),
                    icon_name: "call-start-symbolic".into(),
                    activate: Box::new(move |_| {
                        let _ = tx_ans.try_send(TrayAction::AnswerIncomingCall);
                    }),
                    ..Default::default()
                }
                .into(),
            );
            let tx_rej = self.tx.clone();
            items.push(
                StandardItem {
                    label: tr("Decline call"),
                    icon_name: "call-stop-symbolic".into(),
                    activate: Box::new(move |_| {
                        let _ = tx_rej.try_send(TrayAction::RejectIncomingCall);
                    }),
                    ..Default::default()
                }
                .into(),
            );
            items.push(MenuItem::Separator);
        } else if let Some(ref call) = self.call_info {
            items.push(
                StandardItem {
                    label: trf("Active call: {call}", &[("call", call)]),
                    enabled: false,
                    ..Default::default()
                }
                .into(),
            );
            let tx_hang = self.tx.clone();
            items.push(
                StandardItem {
                    label: tr("End call"),
                    icon_name: "call-stop-symbolic".into(),
                    activate: Box::new(move |_| {
                        let _ = tx_hang.try_send(TrayAction::HangupCall);
                    }),
                    ..Default::default()
                }
                .into(),
            );
            items.push(MenuItem::Separator);
        }

        let tx_show = self.tx.clone();
        items.push(
            StandardItem {
                label: tr("Show Deskphone"),
                icon_name: "focus-windows-symbolic".into(),
                activate: Box::new(move |_| {
                    let _ = tx_show.try_send(TrayAction::ShowWindow);
                }),
                ..Default::default()
            }
            .into(),
        );

        items.push(MenuItem::Separator);

        // Flat RadioGroup directly in the menu for 1-click status changes.
        // Only show "Away" when connected to a PBX that supports server-side presence;
        // "Available" and "Do Not Disturb" (local DND) work across all providers.
        let tx_pres = self.tx.clone();
        let show_away = self.pbx_presence;
        let (selected_idx, options) = if show_away {
            let sel = match self.presence {
                PresenceState::Available => 0,
                PresenceState::Away => 1,
                PresenceState::Busy => 2,
                _ => usize::MAX,
            };
            (
                sel,
                vec![
                    RadioItem {
                        label: tr("Available"),
                        icon_name: "user-available-symbolic".into(),
                        ..Default::default()
                    },
                    RadioItem {
                        label: tr("Away"),
                        icon_name: "user-away-symbolic".into(),
                        ..Default::default()
                    },
                    RadioItem {
                        label: tr("Do Not Disturb"),
                        icon_name: "user-busy-symbolic".into(),
                        ..Default::default()
                    },
                ],
            )
        } else {
            let sel = match self.presence {
                PresenceState::Available => 0,
                PresenceState::Busy => 1,
                _ => usize::MAX,
            };
            (
                sel,
                vec![
                    RadioItem {
                        label: tr("Available"),
                        icon_name: "user-available-symbolic".into(),
                        ..Default::default()
                    },
                    RadioItem {
                        label: tr("Do Not Disturb"),
                        icon_name: "user-busy-symbolic".into(),
                        ..Default::default()
                    },
                ],
            )
        };

        items.push(
            RadioGroup {
                selected: selected_idx,
                select: Box::new(move |tray: &mut Self, idx: usize| {
                    let next = if tray.pbx_presence {
                        match idx {
                            0 => PresenceState::Available,
                            1 => PresenceState::Away,
                            2 => PresenceState::Busy,
                            _ => return,
                        }
                    } else {
                        match idx {
                            0 => PresenceState::Available,
                            1 => PresenceState::Busy,
                            _ => return,
                        }
                    };
                    tray.presence = next;
                    let _ = tx_pres.try_send(TrayAction::SetPresence(next));
                }),
                options,
            }
            .into(),
        );

        items.push(MenuItem::Separator);

        let tx_quit = self.tx.clone();
        items.push(
            StandardItem {
                label: tr("Quit"),
                icon_name: "application-exit-symbolic".into(),
                activate: Box::new(move |_| {
                    let _ = tx_quit.try_send(TrayAction::Quit);
                }),
                ..Default::default()
            }
            .into(),
        );

        items
    }
}

/// Renders a crisp, clean fallback ARGB32 handset icon for desktop environments whose icon theme
/// does not ship `call-start-symbolic` (e.g. minimal Waybar / KDE / XFCE themes).
fn render_handset_icon(size: i32, rgb: [u8; 3]) -> Icon {
    let s = size as usize;
    let mut data = vec![0u8; s * s * 4];
    let cx = (size as f32 - 1.0) * 0.5;
    let cy = (size as f32 - 1.0) * 0.5;
    let r_outer = size as f32 * 0.44;
    let r_inner = size as f32 * 0.27;

    for y in 0..s {
        for x in 0..s {
            let fx = x as f32 - cx;
            let fy = y as f32 - cy;
            let dist = (fx * fx + fy * fy).sqrt();
            // Curved phone receiver arc in lower-left / diagonal quadrant + rounded earpieces
            let angle = fy.atan2(fx); // radians
            let in_arc = dist >= r_inner && dist <= r_outer && (0.45..=2.68).contains(&angle);
            let ear1 = ((fx - (-size as f32 * 0.24)).powi(2) + (fy - (-size as f32 * 0.14)).powi(2)).sqrt()
                <= size as f32 * 0.16;
            let ear2 = ((fx - (size as f32 * 0.22)).powi(2) + (fy - (size as f32 * 0.24)).powi(2)).sqrt()
                <= size as f32 * 0.16;
            let stem = dist >= r_inner * 0.85
                && dist <= r_outer * 1.02
                && (angle >= 2.25 || angle <= -2.25 || (0.25..=1.15).contains(&angle));
            if in_arc || ear1 || ear2 || stem {
                let idx = (y * s + x) * 4;
                // StatusNotifierItem expects network byte order ARGB32
                data[idx] = 0xff;
                data[idx + 1] = rgb[0];
                data[idx + 2] = rgb[1];
                data[idx + 3] = rgb[2];
            }
        }
    }

    Icon {
        width: size,
        height: size,
        data,
    }
}
