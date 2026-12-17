use gtk4 as gtk;
use gtk::prelude::*;
use libadwaita as adw;
use adw::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;
use gtk::glib;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Plays one ringtone cycle on `device_id` at `volume_percent` (`0..=100`).
/// Uses freedesktop system sounds via `pw-play` / `paplay` when available and falls back
/// to the built-in pure-Rust chime synthesizer (guaranteed to work inside Flatpak sandboxes).
pub fn play_ringtone_once(
    device_id: &str,
    volume_percent: u8,
    keep_playing: Option<&Arc<AtomicBool>>,
) -> bool {
    let vol_pct = volume_percent.min(100);
    if vol_pct == 0 {
        return false;
    }
    let dev = device_id.trim();
    let vol_f32 = vol_pct as f32 / 100.0;
    let pa_vol = ((vol_f32 * 65536.0).round() as u32).clamp(1, 65536);
    let pw_vol = format!("{:.2}", vol_f32);

    let candidates = [
        "/usr/share/sounds/freedesktop/stereo/phone-incoming-call.oga",
        "/usr/share/sounds/freedesktop/stereo/bell.oga",
    ];
    let played_external = if let Some(sound_path) =
        candidates.iter().find(|p| std::path::Path::new(p).exists())
    {
        let spawn_result = if !dev.is_empty() && dev != "default" {
            std::process::Command::new("paplay")
                .arg(format!("--device={}", dev))
                .arg(format!("--volume={}", pa_vol))
                .arg(sound_path)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .or_else(|_| {
                    std::process::Command::new("pw-play")
                        .env("LC_ALL", "C")
                        .arg(format!("--target={}", dev))
                        .arg(format!("--volume={}", pw_vol))
                        .arg(sound_path)
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null())
                        .spawn()
                })
        } else {
            std::process::Command::new("pw-play")
                .env("LC_ALL", "C")
                .arg(format!("--volume={}", pw_vol))
                .arg(sound_path)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .or_else(|_| {
                    std::process::Command::new("paplay")
                        .arg(format!("--volume={}", pa_vol))
                        .arg(sound_path)
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null())
                        .spawn()
                })
        };

        if let Ok(mut child) = spawn_result {
            if let Some(flag) = keep_playing {
                loop {
                    if !flag.load(Ordering::SeqCst) {
                        let _ = child.kill();
                        let _ = child.wait();
                        return true;
                    }
                    match child.try_wait() {
                        Ok(Some(_)) => break,
                        Ok(None) => std::thread::sleep(Duration::from_millis(80)),
                        Err(_) => break,
                    }
                }
                true
            } else {
                child.wait().map(|s| s.success()).unwrap_or(false)
            }
        } else {
            false
        }
    } else {
        false
    };

    if played_external {
        return true;
    }

    let synth_vol = (vol_f32 * 0.45).clamp(0.02, 0.45);
    deskphone_core::rtp::AudioDeviceManager::play_ringtone_burst_on_device(
        dev,
        keep_playing,
        synth_vol,
    )
}

#[derive(Clone)]
struct RingtonePlayer {
    is_ringing: Arc<AtomicBool>,
}

impl RingtonePlayer {
    fn new() -> Self {
        Self {
            is_ringing: Arc::new(AtomicBool::new(false)),
        }
    }

    fn start(&self, device_id: &str, volume_percent: u8, muted: bool) {
        if muted || volume_percent == 0 {
            return;
        }
        if self.is_ringing.swap(true, Ordering::SeqCst) {
            return;
        }
        let ringing = self.is_ringing.clone();
        let dev = device_id.trim().to_string();
        let vol = volume_percent.min(100);
        std::thread::spawn(move || {
            while ringing.load(Ordering::SeqCst) {
                if !play_ringtone_once(&dev, vol, Some(&ringing)) {
                    break;
                }

                // Pause between rings (approx 1.2s) unless stopped
                for _ in 0..12 {
                    if !ringing.load(Ordering::SeqCst) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        });
    }

    fn stop(&self) {
        self.is_ringing.store(false, Ordering::SeqCst);
    }

    /// Plays a subtle single call-waiting beep (10% volume) so an active call
    /// is never drowned out by the full ringtone.
    fn play_call_waiting_beep(&self, device_id: &str, muted: bool) {
        if muted {
            return;
        }
        let dev = device_id.trim().to_string();
        std::thread::spawn(move || {
            let sound_path = "/usr/share/sounds/freedesktop/stereo/message-new-instant.oga";
            let played_external = if std::path::Path::new(sound_path).exists() {
                let spawn_result = if !dev.is_empty() && dev != "default" {
                    std::process::Command::new("paplay")
                        .arg(format!("--device={}", dev))
                        .arg("--volume=6554")
                        .arg(sound_path)
                        .spawn()
                        .or_else(|_| {
                            std::process::Command::new("pw-play")
                                .env("LC_ALL", "C")
                                .arg(format!("--target={}", dev))
                                .arg("--volume=0.10")
                                .arg(sound_path)
                                .spawn()
                        })
                } else {
                    std::process::Command::new("pw-play")
                        .env("LC_ALL", "C")
                        .arg("--volume=0.10")
                        .arg(sound_path)
                        .spawn()
                        .or_else(|_| {
                            std::process::Command::new("paplay")
                                .arg("--volume=6554")
                                .arg(sound_path)
                                .spawn()
                        })
                };
                if let Ok(mut child) = spawn_result {
                    let _ = child.wait();
                    true
                } else {
                    false
                }
            } else {
                false
            };
            if !played_external {
                deskphone_core::rtp::AudioDeviceManager::play_call_waiting_tone_on_device(&dev, 0.10);
            }
        });
    }
}

use crate::ui::format_caller_display;

/// Resolves a called extension or target number (e.g. for group call signaling) against the
/// phonebook or speed dials to obtain the called colleague's display name.
pub fn resolve_called_colleague_name(
    target_num: &str,
    contacts: &[crate::models::Contact],
    speed_dials: &[crate::models::SpeedDialEntry],
) -> Option<String> {
    let norm = |s: &str| -> String {
        s.trim()
            .chars()
            .filter(|c| c.is_ascii_digit() || *c == '+')
            .collect()
    };
    let tgt_raw = target_num.trim();
    let tgt = norm(tgt_raw);
    if tgt.is_empty() {
        return None;
    }

    // 1. Exact match in phonebook (extension, primary phone, or extra phones)
    if let Some(c) = contacts.iter().find(|c| {
        let ext = norm(&c.extension);
        let phone = norm(&c.phone);
        (!ext.is_empty() && ext == tgt)
            || (!phone.is_empty() && phone == tgt)
            || c.extra_phones.iter().any(|ep| {
                let n = norm(&ep.number);
                !n.is_empty() && n == tgt
            })
    }) {
        let name = crate::ui::sidebar::format_hotkey_display_name(&c.name);
        if !name.trim().is_empty() {
            return Some(name);
        }
    }

    // 2. Extension suffix match (e.g. full number with area code ending in a 3+ digit extension)
    if tgt.len() >= 3 {
        if let Some(c) = contacts.iter().find(|c| {
            let ext = norm(&c.extension);
            let phone = norm(&c.phone);
            (!ext.is_empty() && ext.len() >= 3 && tgt.ends_with(&ext))
                || (!phone.is_empty() && phone.len() > tgt.len() && phone.ends_with(&tgt))
                || c.extra_phones.iter().any(|ep| {
                    let n = norm(&ep.number);
                    n.len() > tgt.len() && n.ends_with(&tgt)
                })
        }) {
            let name = crate::ui::sidebar::format_hotkey_display_name(&c.name);
            if !name.trim().is_empty() {
                return Some(name);
            }
        }
    }

    // 3. Fallback via speed dials / favorites
    if let Some(sd) = speed_dials.iter().find(|sd| {
        let num = norm(&sd.number);
        !num.is_empty() && (num == tgt || (num.len() >= 3 && tgt.ends_with(&num)))
    }) {
        let name = crate::ui::sidebar::format_hotkey_display_name(&sd.name);
        if !name.trim().is_empty() && name != tgt_raw {
            return Some(name);
        }
    }

    None
}

/// Maximum number of parked/held calls alongside 1 active call (4 simultaneous calls total, matching SwyxIt).
pub(crate) const MAX_HELD_CALLS: usize = 3;

/// Decision for [`check_outgoing_dial_guard`] before initiating a new outbound SIP call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OutgoingDialGuard {
    Allow,
    IgnoreDuplicate,
    BusyDialing,
    AllLinesBusy,
}

/// Prevents accidental double-dials (e.g. double-clicking a speed dial or call button),
/// blocks starting a second call while Line 1 is still dialing/ringing (unconnected), and
/// blocks starting a 5th call while all 4 lines (1 active + [`MAX_HELD_CALLS`] held) are occupied.
pub(crate) fn check_outgoing_dial_guard(
    number: &str,
    active_call: Option<&ActiveCall>,
    held_count: usize,
    last_dial: Option<(&str, Duration)>,
) -> OutgoingDialGuard {
    if let Some((prev_num, elapsed)) = last_dial {
        if prev_num == number && elapsed < Duration::from_millis(1500) {
            return OutgoingDialGuard::IgnoreDuplicate;
        }
    }
    if let Some(cur) = active_call {
        if !cur.is_connected {
            if cur.full_number == number || cur.extension == number {
                return OutgoingDialGuard::IgnoreDuplicate;
            }
            return OutgoingDialGuard::BusyDialing;
        }
        if held_count >= MAX_HELD_CALLS {
            return OutgoingDialGuard::AllLinesBusy;
        }
    }
    OutgoingDialGuard::Allow
}

/// Decision for [`check_incoming_answer_guard`] before answering an incoming call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum IncomingAnswerGuard {
    Allow,
    IgnoreEmpty,
    AllLinesBusy,
}

/// Prevents double-clicking Answer (empty Call-ID creating a phantom `"call-in"` line) and
/// blocks answering a 5th call when all 4 lines (1 active connected + [`MAX_HELD_CALLS`] held) are occupied.
pub(crate) fn check_incoming_answer_guard(
    call_id: &str,
    is_demo: bool,
    active_call: Option<&ActiveCall>,
    held_count: usize,
) -> IncomingAnswerGuard {
    if call_id.trim().is_empty() && !is_demo {
        return IncomingAnswerGuard::IgnoreEmpty;
    }
    if active_call.is_some_and(|c| c.is_connected) && held_count >= MAX_HELD_CALLS {
        return IncomingAnswerGuard::AllLinesBusy;
    }
    IncomingAnswerGuard::Allow
}

/// Merges a live RFC 4235 SIP BLF state into an existing Swyx REST presence state so
/// `Busy`/`Ringing` updates appear immediately while REST `Away`/`LoggedOut` is preserved.
pub(crate) fn merge_swyx_blf_presence(
    current: PresenceState,
    blf: PresenceState,
) -> PresenceState {
    match blf {
        PresenceState::Busy | PresenceState::Ringing => blf,
        PresenceState::Available => {
            if matches!(current, PresenceState::Busy | PresenceState::Ringing) {
                PresenceState::Available
            } else {
                current
            }
        }
        _ => current,
    }
}

use crate::engine_bridge::{EngineBridge, SoftphoneEvent};
use crate::models::{
    ActiveCall, AudioMode, HeldCall, PresenceState, TelephonyMode,
};
use crate::ui::chat_window::{open_chat_window, ChatWindowHandle};
use crate::ui::contacts_view::create_contacts_view;
use crate::ui::incall_view::{create_active_call_bar, create_incall_view};
use crate::ui::journal_view::create_journal_view;
use crate::ui::sidebar::create_sidebar;

pub struct MainWindow {
    pub window: adw::ApplicationWindow,
    pub dial_entry: gtk::SearchEntry,
    /// `true` when no real SIP/PBX server account is configured yet.
    pub is_unconfigured: bool,
    /// Types text into the quick-dial search entry in `--demo` capture mode so autocomplete opens.
    pub type_demo_dial: Rc<dyn Fn(&str)>,
    /// Dismisses any visible quick-dial autocomplete card during `--demo` captures.
    pub dismiss_demo_autocomplete: Rc<dyn Fn()>,
    /// Shows the call journal page (used for `--demo` screenshots/reels).
    pub show_demo_journal: Rc<dyn Fn()>,
    /// Shows the in-call page with sample data (used for `--demo` screenshots/reels).
    pub show_demo_call: Rc<dyn Fn()>,
    /// Shows the in-call page with an active call and a parallel held call (used for `--demo`).
    pub show_demo_multicall: Rc<dyn Fn()>,
    /// Triggers the sample incoming / call-waiting banner in `--demo` mode.
    pub trigger_demo_incoming: Rc<dyn Fn()>,
    /// Answers the active `--demo` incoming / call-waiting banner.
    pub trigger_demo_answer: Rc<dyn Fn()>,
    /// Swaps the active `--demo` call with the first held call.
    #[allow(dead_code)]
    pub trigger_demo_swap: Rc<dyn Fn()>,
    /// Merges the active `--demo` call with the first held call.
    pub trigger_demo_merge: Rc<dyn Fn()>,
    /// Hangs up the active `--demo` call (ends call & hides Active Call Bar).
    pub trigger_demo_hangup: Rc<dyn Fn()>,
    /// Updates the in-call timer text (used for `--demo` reel captures).
    pub set_demo_call_timer: Rc<dyn Fn(&str)>,
    /// Shows the contacts page (used for `--demo` screenshots/reels).
    pub show_demo_contacts: Rc<dyn Fn()>,
}

impl MainWindow {
    pub fn new(app: &adw::Application) -> Self {
        // Load custom CSS
        let css_provider = gtk::CssProvider::new();
        css_provider.load_from_data(include_str!("../style.css"));
        if let Some(display) = gtk::gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &display,
                &css_provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
            let icon_theme = gtk::IconTheme::for_display(&display);
            let manifest_icons = concat!(env!("CARGO_MANIFEST_DIR"), "/data/icons");
            icon_theme.add_search_path(manifest_icons);
            icon_theme.add_search_path("data/icons");
            icon_theme.add_search_path(adw::glib::user_data_dir().join("icons"));
        }

        // Data store & SwyxBridge (in `--demo` mode, load purely in-memory fictional showcase data)
        let is_demo = crate::is_demo_mode();
        let bridge = Rc::new(crate::swyx_bridge::SwyxBridge::new());
        let store = if is_demo {
            crate::swyx_bridge::build_demo_store()
        } else {
            bridge.load_or_init_data()
        };
        let is_unconfigured =
            !is_demo && (store.server_ip.trim().is_empty() || store.user_name.trim().is_empty());
        EngineBridge::set_audio_devices(&store.audio_output_device, &store.audio_input_device);
        let initial_caps = if is_demo {
            crate::swyx_bridge::ProviderKind::Swyx.capabilities()
        } else {
            store.provider.capabilities()
        };
        let provider_caps = Rc::new(std::cell::Cell::new(initial_caps));
        let ringtone_player = RingtonePlayer::new();

        let (initial_width, initial_height, initial_maximized) = if is_demo {
            let capture_size = std::env::var("DESKPHONE_CAPTURE_SIZE")
                .ok()
                .and_then(|s| {
                    let (w, h) = s.split_once('x')?;
                    Some((w.trim().parse::<i32>().ok()?, h.trim().parse::<i32>().ok()?))
                });
            match capture_size {
                Some((w, h)) => (w.clamp(360, 3840), h.clamp(520, 2160), false),
                None => (680, 620, false),
            }
        } else {
            (
                store.window_width.clamp(360, 3840),
                store.window_height.clamp(520, 2160),
                store.window_maximized,
            )
        };

        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("Deskphone")
            .icon_name(crate::APP_ID)
            .default_width(initial_width)
            .default_height(initial_height)
            .width_request(360)
            .height_request(520)
            .build();
        if initial_maximized {
            window.maximize();
        }

        // Application State
        let current_audio = Rc::new(RefCell::new(AudioMode::Headset));
        let current_presence = Rc::new(RefCell::new(PresenceState::Available));
        let journal_entries = Rc::new(RefCell::new(store.journal.clone()));

        // Deduplicate contacts & speed dials (do not overwrite live presence with stale sd.state)
        let mut initial_contacts = store.contacts.clone();
        let mut seen_emp_ids = std::collections::HashSet::new();
        initial_contacts.retain(|c| {
            if c.id.starts_with("swyx-") {
                seen_emp_ids.insert(c.id.clone())
            } else {
                true
            }
        });
        // Preload cached profile photos from disk before initial render
        for c in &initial_contacts {
            crate::ui::preload_cached_contact_photo(c);
        }
        let contacts_list = Rc::new(RefCell::new(initial_contacts));

        let mut dedup_speed_dials: Vec<crate::models::SpeedDialEntry> = Vec::new();
        for sd in &store.speed_dials {
            let already = dedup_speed_dials.iter().any(|existing| {
                (!sd.number.is_empty() && existing.number == sd.number)
                    || (sd.entity_id > 0 && existing.entity_id == sd.entity_id)
            });
            if !already {
                dedup_speed_dials.push(sd.clone());
            }
        }
        if dedup_speed_dials.len() != store.speed_dials.len() {
            let mut st_clean = store.clone();
            st_clean.speed_dials = dedup_speed_dials.clone();
            bridge.save_data(&st_clean);
        }
        let speed_dials = Rc::new(RefCell::new(dedup_speed_dials));
        let current_telephony_mode = Rc::new(RefCell::new(TelephonyMode::Softphone));

        let active_call: Rc<RefCell<Option<ActiveCall>>> = Rc::new(RefCell::new(None));
        let held_calls: Rc<RefCell<Vec<HeldCall>>> = Rc::new(RefCell::new(Vec::new()));

        // Toasts: content overlay + sidebar overlay behind one `Toaster` (see ui/mod.rs)
        let content_toasts = adw::ToastOverlay::new();
        let sidebar_toasts = adw::ToastOverlay::new();

        // 1. Navigation Split View: sleek fixed 235px left sidebar in 2- and 3-pane modes
        // so it never stretches/jumps while resizing (expands to full width when collapsed <= 590px).
        let split_view = adw::NavigationSplitView::new();
        split_view.set_min_sidebar_width(235.0);
        split_view.set_max_sidebar_width(235.0);
        split_view.set_sidebar_width_fraction(0.35);
        let toast_overlay = crate::ui::Toaster::new(content_toasts.clone(), sidebar_toasts.clone(), split_view.clone());

        // 2. Right Content Area: AdwToolbarView (flat HeaderBar with automatic scroll shadow)
        let content_toolbar = adw::ToolbarView::new();
        let content_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        // Adwaita pattern: toasts overlay the content page only (above content, below header bar)
        content_toasts.set_child(Some(&content_box));
        content_toolbar.set_content(Some(&content_toasts));
        let content_nav_page = adw::NavigationPage::builder()
            .child(&content_toolbar)
            .title(&crate::i18n::tr("Call Journal"))
            .build();

        let content_header = adw::HeaderBar::new();
        content_header.add_css_class("content-header");
        content_header.set_centering_policy(adw::CenteringPolicy::Loose);

        // Search button at start of content header
        let search_button = gtk::ToggleButton::new();
        search_button.set_icon_name("edit-find-symbolic");
        search_button.add_css_class("flat");
        search_button.set_tooltip_text(Some(&crate::i18n::tr("Search")));
        search_button.update_property(&[gtk::accessible::Property::Label(&crate::i18n::tr("Search"))]);
        search_button.set_visible(true);
        content_header.pack_start(&search_button);

        let window_title = adw::WindowTitle::new(&crate::i18n::tr("Call Journal"), "");
        content_header.set_title_widget(Some(&window_title));

        let conn_spinner = gtk::Spinner::new();
        conn_spinner.set_tooltip_text(Some(&crate::i18n::tr("Connecting to phone server…")));
        conn_spinner.start();
        conn_spinner.set_visible(true);

        let passive_badge = gtk::Label::new(Some(&crate::i18n::tr("Read-only")));
        passive_badge.add_css_class("sidebar-badge");
        passive_badge.set_visible(false);

        // GNOME HIG Primary Menu
        let menu = gtk::gio::Menu::new();
        menu.append(Some(&crate::i18n::tr("Preferences")), Some("win.preferences"));
        menu.append(Some(&crate::i18n::tr("Keyboard Shortcuts")), Some("win.shortcuts"));
        menu.append(Some(&crate::i18n::tr("About Deskphone")), Some("win.about"));
        menu.append(Some(&crate::i18n::tr("Quit")), Some("win.quit"));

        let primary_menu_btn = gtk::MenuButton::new();
        primary_menu_btn.set_icon_name("open-menu-symbolic");
        primary_menu_btn.set_menu_model(Some(&menu));
        primary_menu_btn.set_primary(true); // GNOME HIG: automatically binds F10 to open the primary menu
        primary_menu_btn.add_css_class("flat");
        primary_menu_btn.set_tooltip_text(Some(&crate::i18n::tr("Main Menu")));
        primary_menu_btn.update_property(&[gtk::accessible::Property::Label(&crate::i18n::tr("Main Menu"))]);

        content_header.pack_end(&primary_menu_btn);
        content_toolbar.add_top_bar(&content_header);

        // 2a. Connection / Onboarding Banner (AdwBanner)
        let conn_banner = adw::Banner::builder()
            .title(&if is_unconfigured {
                crate::i18n::tr("No account configured")
            } else {
                crate::i18n::tr("Connecting…")
            })
            .revealed(!is_demo)
            .build();
        if is_unconfigured {
            conn_banner.set_button_label(Some(&crate::i18n::tr("Set Up")));
            conn_spinner.stop();
            conn_spinner.set_visible(false);
        } else if is_demo {
            conn_spinner.stop();
            conn_spinner.set_visible(false);
        } else {
            conn_banner.add_css_class("conn-banner-connecting");
        }
        let win_banner_pref = window.clone();
        conn_banner.connect_button_clicked(move |_| {
            let _ = gtk::prelude::WidgetExt::activate_action(&win_banner_pref, "win.preferences", None);
        });
        content_box.append(&conn_banner);

        // Desktop slot for call / pickup banners (moved into window-level mobile overlay when collapsed)
        let desktop_banner_slot = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content_box.append(&desktop_banner_slot);

        // 2b. In-App Call Signaling Banner (minimal Libadwaita layout without overflow)
        let call_banner = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        call_banner.add_css_class("incoming-call-banner");
        call_banner.set_visible(false);

        let banner_avatar = adw::Avatar::new(34, Some("?"), true);
        banner_avatar.set_valign(gtk::Align::Center);
        call_banner.append(&banner_avatar);

        let banner_info_box = gtk::Box::new(gtk::Orientation::Vertical, 1);
        banner_info_box.set_hexpand(true);
        banner_info_box.set_valign(gtk::Align::Center);

        let banner_name = gtk::Label::new(None);
        banner_name.add_css_class("heading");
        banner_name.set_halign(gtk::Align::Start);
        banner_name.set_hexpand(true);
        banner_name.set_ellipsize(gtk::pango::EllipsizeMode::End);
        banner_info_box.append(&banner_name);

        let banner_details = gtk::Label::new(None);
        banner_details.add_css_class("caption");
        banner_details.add_css_class("dim-label");
        banner_details.set_halign(gtk::Align::Start);
        banner_details.set_hexpand(true);
        banner_details.set_ellipsize(gtk::pango::EllipsizeMode::End);
        banner_info_box.append(&banner_details);

        call_banner.append(&banner_info_box);

        let banner_actions = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        banner_actions.set_valign(gtk::Align::Center);

        let current_incoming_call_id = Rc::new(RefCell::new(String::new()));
        let duplicate_incoming_call_ids: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let current_incoming_caller_name = Rc::new(RefCell::new(String::new()));
        let current_caller_number = Rc::new(RefCell::new(String::new()));
        let last_dial_attempt: Rc<RefCell<Option<(String, std::time::Instant)>>> =
            Rc::new(RefCell::new(None));
        let line_op_in_flight = Rc::new(Cell::new(false));

        let can_transfer_call: Rc<dyn Fn() -> bool> = {
            let act = active_call.clone();
            let in_cid = current_incoming_call_id.clone();
            Rc::new(move || act.borrow().is_some() || !in_cid.borrow().trim().is_empty())
        };
        let pending_contact_resync = Rc::new(std::cell::Cell::new(false));

        let answer_btn = gtk::Button::builder()
            .icon_name("call-start-symbolic")
            .css_classes(["circular", "call-banner-answer"])
            .tooltip_text(crate::i18n::tr("Answer"))
            .build();
        banner_actions.append(&answer_btn);

        let set_answer_all_busy: Rc<dyn Fn(bool)> = {
            let btn = answer_btn.clone();
            Rc::new(move |all_busy: bool| {
                btn.set_sensitive(!all_busy);
                if all_busy {
                    btn.set_tooltip_text(Some(&crate::i18n::tr(
                        "All 4 lines are busy — hang up a call first.",
                    )));
                } else {
                    btn.set_tooltip_text(Some(&crate::i18n::tr("Answer")));
                }
            })
        };

        let reject_btn = gtk::Button::builder()
            .icon_name("call-stop-symbolic")
            .css_classes(["circular", "call-banner-reject"])
            .tooltip_text(crate::i18n::tr("Reject"))
            .build();
        banner_actions.append(&reject_btn);

        call_banner.append(&banner_actions);
        crate::ui::attach_call_drag_source(&call_banner);
        desktop_banner_slot.append(&call_banner);

        // 2c. In-App Call Pickup / Gruppenruf-Signalisierungs-Banner (minimalistisch)
        let pickup_revealer = gtk::Revealer::new();
        pickup_revealer.set_transition_type(gtk::RevealerTransitionType::SlideDown);
        pickup_revealer.set_reveal_child(false);

        let pickup_banner = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        pickup_banner.add_css_class("pickup-call-banner");

        let pickup_avatar = adw::Avatar::new(34, Some("?"), true);
        pickup_avatar.set_valign(gtk::Align::Center);
        pickup_banner.append(&pickup_avatar);

        let pickup_info_box = gtk::Box::new(gtk::Orientation::Vertical, 1);
        pickup_info_box.set_hexpand(true);
        pickup_info_box.set_valign(gtk::Align::Center);

        let pickup_name = gtk::Label::new(None);
        pickup_name.add_css_class("heading");
        pickup_name.set_halign(gtk::Align::Start);
        pickup_name.set_hexpand(true);
        pickup_name.set_ellipsize(gtk::pango::EllipsizeMode::End);
        pickup_info_box.append(&pickup_name);

        let pickup_details = gtk::Label::new(None);
        pickup_details.add_css_class("caption");
        pickup_details.add_css_class("dim-label");
        pickup_details.set_halign(gtk::Align::Start);
        pickup_details.set_hexpand(true);
        pickup_details.set_ellipsize(gtk::pango::EllipsizeMode::End);
        pickup_info_box.append(&pickup_details);

        pickup_banner.append(&pickup_info_box);

        let pickup_actions = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        pickup_actions.set_valign(gtk::Align::Center);

        let current_pickup_ext = Rc::new(RefCell::new(String::new()));
        let current_pickup_name = Rc::new(RefCell::new(String::new()));

        let pickup_btn = gtk::Button::builder()
            .icon_name("call-start-symbolic")
            .css_classes(["circular", "call-banner-answer"])
            .tooltip_text(&crate::i18n::tr("Pick up colleague's call"))
            .build();

        let trigger_call_holder: Rc<RefCell<Option<Rc<dyn Fn(String, String)>>>> = Rc::new(RefCell::new(None));
        let transfer_call_holder: Rc<RefCell<Option<Rc<dyn Fn(String, String)>>>> = Rc::new(RefCell::new(None));
        let select_number_holder: Rc<RefCell<Option<Rc<dyn Fn(String)>>>> = Rc::new(RefCell::new(None));
        let fav_changed_holder: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));
        let sidebar_reload_hotkeys_holder: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));
        let refresh_wide_speed_dial_holder: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));
        let open_chat_holder: Rc<RefCell<Option<Rc<dyn Fn(String, String)>>>> = Rc::new(RefCell::new(None));
        let tc_pickup = trigger_call_holder.clone();
        let p_ext_btn = current_pickup_ext.clone();
        let p_name_btn = current_pickup_name.clone();
        let p_rev_btn = pickup_revealer.clone();
        let bridge_pickup = bridge.clone();

        pickup_btn.connect_clicked(move |_| {
            p_rev_btn.set_reveal_child(false);
            let ext = p_ext_btn.borrow().clone();
            let cname = p_name_btn.borrow().clone();
            if !ext.is_empty() {
                let st = bridge_pickup.load_or_init_data();
                let dial_target = crate::models::format_pickup_number(&st.pickup_prefix, &ext);
                if let Some(ref tc) = *tc_pickup.borrow() {
                    tc(crate::i18n::trf("Pickup {name}", &[("name", &cname)]), dial_target);
                }
            }
        });
        pickup_actions.append(&pickup_btn);

        let p_rev_close = pickup_revealer.clone();
        let pickup_close_btn = gtk::Button::from_icon_name("window-close-symbolic");
        pickup_close_btn.add_css_class("flat");
        pickup_close_btn.add_css_class("circular");
        pickup_close_btn.add_css_class("call-banner-close");
        pickup_close_btn.set_tooltip_text(Some(&crate::i18n::tr("Dismiss")));
        pickup_close_btn.connect_clicked(move |_| {
            p_rev_close.set_reveal_child(false);
        });
        pickup_actions.append(&pickup_close_btn);

        pickup_banner.append(&pickup_actions);
        pickup_revealer.set_child(Some(&pickup_banner));
        desktop_banner_slot.append(&pickup_revealer);

        let content_stack = adw::ViewStack::new();
        content_stack.set_hhomogeneous(false);
        content_stack.set_vhomogeneous(false);
        content_stack.set_vexpand(true);
        content_stack.set_hexpand(true);

        // Initialize Native Softphone Engine Bridge
        let engine_bridge = Rc::new(
            EngineBridge::new().expect("Failed to initialize EngineBridge")
        );

        // Wire In-Call DTMF action
        let eb_dtmf = engine_bridge.clone();
        let active_c_dtmf = active_call.clone();
        let toast_dtmf = toast_overlay.clone();
        let on_send_dtmf = Rc::new(move |digit: char| {
            let cid = active_c_dtmf
                .borrow()
                .as_ref()
                .map(|c| c.id.clone())
                .unwrap_or_else(|| "active-call".into());
            let eb = eb_dtmf.clone();
            let toast_o = toast_dtmf.clone();
            glib::MainContext::default().spawn_local(async move {
                if let Err(e) = eb.send_dtmf(&cid, digit).await {
                    let t = adw::Toast::new(&format!("DTMF: {}", e));
                    t.set_timeout(2);
                    toast_o.add_toast(t);
                }
            });
        });

        let swap_held_holder: Rc<RefCell<Option<Rc<dyn Fn(Option<String>)>>>> =
            Rc::new(RefCell::new(None));
        let merge_held_holder: Rc<RefCell<Option<Rc<dyn Fn(Option<String>)>>>> =
            Rc::new(RefCell::new(None));

        // 3. Full In-Call Components (Available for detailed in-call screen with live DTMF)
        let dtmf_cb_incall = on_send_dtmf.clone();
        let swap_in_h = swap_held_holder.clone();
        let merge_in_h = merge_held_holder.clone();
        let incall_comps = create_incall_view(
            move |d| dtmf_cb_incall(d),
            move |cid| {
                if let Some(ref f) = *swap_in_h.borrow() {
                    f(Some(cid));
                }
            },
            move |cid| {
                if let Some(ref f) = *merge_in_h.borrow() {
                    f(Some(cid));
                }
            },
        );

        // Click number label in Active Call view to copy phone number / extension
        {
            let act_cp = active_call.clone();
            let win_cp = window.clone();
            let toast_cp = toast_overlay.clone();
            incall_comps.caller_ext_button.connect_clicked(move |_| {
                let num = act_cp
                    .borrow()
                    .as_ref()
                    .map(|c| {
                        if !c.full_number.trim().is_empty() {
                            c.full_number.clone()
                        } else {
                            c.extension.clone()
                        }
                    })
                    .filter(|s| !s.trim().is_empty());
                if let Some(num) = num {
                    win_cp.clipboard().set_text(&num);
                    let t = adw::Toast::new(&crate::i18n::trf("Copied: {number}", &[("number", &num)]));
                    t.set_timeout(2);
                    toast_cp.add_toast(t);
                }
            });
        }

        // 4. Sidebar Setup
        let cs_select = content_stack.clone();
        let win_title_sel = window_title.clone();
        let sb_btn = search_button.clone();
        let journal_search_bar_holder: Rc<RefCell<Option<gtk::SearchBar>>> = Rc::new(RefCell::new(None));
        let contacts_search_bar_holder: Rc<RefCell<Option<gtk::SearchBar>>> = Rc::new(RefCell::new(None));
        let journal_mark_seen_holder: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));
        let badge_journal_holder: Rc<RefCell<Option<gtk::Label>>> = Rc::new(RefCell::new(None));
        let sidebar_list_holder: Rc<RefCell<Option<gtk::ListBox>>> = Rc::new(RefCell::new(None));
        let j_sb_holder = journal_search_bar_holder.clone();
        let c_sb_holder = contacts_search_bar_holder.clone();
        let j_seen_holder = journal_mark_seen_holder.clone();
        let b_holder = badge_journal_holder.clone();
        let sb_list_sel = sidebar_list_holder.clone();
        let win_clone = window.clone();
        let cur_page = Rc::new(RefCell::new(String::from("journal")));
        let cur_page_sel = cur_page.clone();
        let auto_dismiss_holder: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));
        let auto_dismiss_sel = auto_dismiss_holder.clone();
        let sv_select = split_view.clone();
        let c_page_sel = content_nav_page.clone();

        let on_select = Rc::new(move |page: &str| {
            if let Some(d) = auto_dismiss_sel.borrow().as_ref() {
                d();
            }
            if let Some(lb) = sb_list_sel.borrow().as_ref() {
                let target_idx = match page {
                    "journal" => Some(0),
                    "contacts" => Some(1),
                    "voicebox" => Some(2),
                    _ => None,
                };
                if let Some(idx) = target_idx {
                    if let Some(row) = lb.row_at_index(idx) {
                        lb.select_row(Some(&row));
                    }
                } else {
                    lb.unselect_all();
                }
            }
            let prev = cur_page_sel.borrow().clone();
            *cur_page_sel.borrow_mut() = page.to_string();

            // Beim Verlassen des Rufjournals: Ungesehene Anrufe als gesehen markieren & Badge ausblenden
            if prev == "journal" && page != "journal" {
                if let Some(mark_seen) = j_seen_holder.borrow().as_ref() {
                    mark_seen();
                }
                if let Some(b) = b_holder.borrow().as_ref() {
                    b.set_visible(false);
                }
            }

            // Switch to content page automatically in compact / mobile views
            sv_select.set_show_content(true);

            match page {
                "journal" => {
                    let t = crate::i18n::tr("Call Journal");
                    c_page_sel.set_title(&t);
                    win_title_sel.set_title(&t);
                    cs_select.set_visible_child_name("journal");
                    sb_btn.set_visible(true);
                    if let Some(j_sbar) = j_sb_holder.borrow().as_ref() {
                        sb_btn.set_active(j_sbar.is_search_mode());
                        j_sbar.set_key_capture_widget(Some(&win_clone));
                    }
                    if let Some(c_sbar) = c_sb_holder.borrow().as_ref() {
                        c_sbar.set_search_mode(false);
                        c_sbar.set_key_capture_widget(gtk::Widget::NONE);
                    }
                    // Nach kurzem Hinsehen (2 Sekunden) ungesehene Anrufe automatisch als gesehen markieren
                    let j_seen_cb = j_seen_holder.clone();
                    let b_cb = b_holder.clone();
                    gtk::glib::timeout_add_local_once(std::time::Duration::from_millis(2000), move || {
                        if let Some(mark_seen) = j_seen_cb.borrow().as_ref() {
                            mark_seen();
                        }
                        if let Some(b) = b_cb.borrow().as_ref() {
                            b.set_visible(false);
                        }
                    });
                }
                "contacts" => {
                    let t = crate::i18n::tr("Contacts");
                    c_page_sel.set_title(&t);
                    win_title_sel.set_title(&t);
                    cs_select.set_visible_child_name("contacts");
                    sb_btn.set_visible(true);
                    if let Some(c_sbar) = c_sb_holder.borrow().as_ref() {
                        sb_btn.set_active(c_sbar.is_search_mode());
                        c_sbar.set_key_capture_widget(Some(&win_clone));
                    }
                    if let Some(j_sbar) = j_sb_holder.borrow().as_ref() {
                        j_sbar.set_search_mode(false);
                        j_sbar.set_key_capture_widget(gtk::Widget::NONE);
                    }
                }
                "voicebox" => {
                    let t = crate::i18n::tr("Voicemail");
                    c_page_sel.set_title(&t);
                    win_title_sel.set_title(&t);
                    cs_select.set_visible_child_name("voicebox");
                    sb_btn.set_visible(false);
                    if let Some(j_sbar) = j_sb_holder.borrow().as_ref() {
                        j_sbar.set_search_mode(false);
                        j_sbar.set_key_capture_widget(gtk::Widget::NONE);
                    }
                    if let Some(c_sbar) = c_sb_holder.borrow().as_ref() {
                        c_sbar.set_search_mode(false);
                        c_sbar.set_key_capture_widget(gtk::Widget::NONE);
                    }
                }
                "incall" => {
                    let t = crate::i18n::tr("Active Call");
                    c_page_sel.set_title(&t);
                    win_title_sel.set_title(&t);
                    cs_select.set_visible_child_name("incall");
                    sb_btn.set_visible(false);
                    if let Some(j_sbar) = j_sb_holder.borrow().as_ref() {
                        j_sbar.set_search_mode(false);
                        j_sbar.set_key_capture_widget(gtk::Widget::NONE);
                    }
                    if let Some(c_sbar) = c_sb_holder.borrow().as_ref() {
                        c_sbar.set_search_mode(false);
                        c_sbar.set_key_capture_widget(gtk::Widget::NONE);
                    }
                }
                _ => (),
            }
        });

        let on_sel_active_bar = on_select.clone();
        let swap_bar_h = swap_held_holder.clone();
        let merge_bar_h = merge_held_holder.clone();
        let active_call_bar = create_active_call_bar(
            active_call.clone(),
            move || on_sel_active_bar("incall"),
            move |cid| {
                if let Some(ref f) = *swap_bar_h.borrow() {
                    f((!cid.is_empty()).then_some(cid));
                }
            },
            move |cid| {
                if let Some(ref f) = *merge_bar_h.borrow() {
                    f((!cid.is_empty()).then_some(cid));
                }
            },
        );
        content_box.append(&active_call_bar.revealer);

        let mobile_strip_refresh_holder: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));
        let sync_held_ui: Rc<dyn Fn(&[HeldCall])> = {
            let sync_in = incall_comps.sync_held_calls.clone();
            let sync_bar = active_call_bar.sync_held_calls.clone();
            let mobile_ref = mobile_strip_refresh_holder.clone();
            Rc::new(move |list: &[HeldCall]| {
                sync_in(list);
                sync_bar(list);
                if let Some(ref f) = *mobile_ref.borrow() {
                    f();
                }
            })
        };

        // Call action placeholders to be connected
        let active_c_swap = active_call.clone();
        let held_c_swap = held_calls.clone();
        let active_c_hang = active_call.clone();
        let held_c_hang = held_calls.clone();
        let active_c_trig = active_call.clone();
        let held_c_trig = held_calls.clone();

        let toast_overlay_cti = toast_overlay.clone();
        let on_toggle_cti = move |mode: TelephonyMode| {
            let msg = match mode {
                TelephonyMode::Cti => crate::i18n::tr("CTI mode enabled (desk phone control active)"),
                TelephonyMode::Softphone => crate::i18n::tr("Softphone mode enabled (PC audio active)"),
            };
            let toast = adw::Toast::new(&msg);
            toast.set_timeout(2);
            toast_overlay_cti.add_toast(toast);
        };

        let registered_account: Rc<RefCell<String>> = Rc::new(RefCell::new(store.extension.clone()));
        let last_local_presence_change: Rc<Cell<Option<std::time::Instant>>> =
            Rc::new(Cell::new(None));
        let last_local_fwd_change: Rc<Cell<Option<std::time::Instant>>> =
            Rc::new(Cell::new(None));
        let pre_system_dnd_presence: Rc<Cell<Option<PresenceState>>> = Rc::new(Cell::new(None));
        let pre_auto_away_presence: Rc<Cell<Option<PresenceState>>> = Rc::new(Cell::new(None));
        let screen_locked_state: Rc<Cell<bool>> = Rc::new(Cell::new(false));
        let autostart_toggle_holder: Rc<
            RefCell<Option<Rc<dyn Fn(crate::swyx_bridge::AutostartMode)>>>,
        > = Rc::new(RefCell::new(None));

        let own_presence_label = |state: PresenceState| -> String {
            match state {
                PresenceState::Busy => crate::i18n::tr("Do Not Disturb"),
                other => other.label(),
            }
        };

        // Wire forward persistence & active PBX sync callback
        let bridge_fwd = bridge.clone();
        let eb_fwd = engine_bridge.clone();
        let toast_fwd = toast_overlay.clone();
        let caps_fwd = provider_caps.clone();
        let last_fwd_local = last_local_fwd_change.clone();
        let on_forward_changed = move |enabled: bool, number: String| {
            last_fwd_local.set(Some(std::time::Instant::now()));
            let mut st = bridge_fwd.load_or_init_data();
            let prev_enabled = st.forward_enabled;
            let prev_num = st.forward_number.clone();
            st.forward_enabled = enabled;
            st.forward_number = number.clone();
            bridge_fwd.save_data(&st);

            if !st.passive_mode
                && caps_fwd.get().call_forwarding
                && (prev_enabled != enabled || (enabled && prev_num != number))
            {
                eb_fwd.set_call_forwarding(enabled, number.clone());
                let msg = if enabled && !number.is_empty() {
                    crate::i18n::trf("Call forwarding active to {number}", &[("number", &number)])
                } else {
                    crate::i18n::tr("Call forwarding disabled")
                };
                let t = adw::Toast::new(&msg);
                t.set_timeout(2);
                toast_fwd.add_toast(t);
            }
        };

        // Initialize StatusNotifierItem (System-Tray) icon for GNOME Top-Bar / Statusleiste
        let (tray_h_opt, tray_rx) = crate::tray::DeskphoneTray::spawn_service(*current_presence.borrow());
        let tray_handle = Rc::new(RefCell::new(tray_h_opt));

        // Wire presence change callback to sync user status with Swyx PBX / SIP
        let bridge_pres = bridge.clone();
        let eb_pres = engine_bridge.clone();
        let toast_pres = toast_overlay.clone();
        let h_pres = tray_handle.clone();
        let last_pres_local = last_local_presence_change.clone();
        let pre_dnd_pres = pre_system_dnd_presence.clone();
        let pre_away_pres = pre_auto_away_presence.clone();
        let on_presence_changed = move |state: PresenceState, status_text: String| {
            last_pres_local.set(Some(std::time::Instant::now()));
            pre_dnd_pres.set(None);
            pre_away_pres.set(None);
            let clean_note = status_text.trim().to_string();
            let mut st = bridge_pres.load_or_init_data();
            if st.status_text != clean_note {
                st.status_text = clean_note.clone();
                bridge_pres.save_data(&st);
            }
            if !st.passive_mode {
                eb_pres.set_user_presence(state, clean_note.clone());
                let status_lbl = own_presence_label(state);
                let msg = if clean_note.is_empty() {
                    crate::i18n::trf("Presence status: {status}", &[("status", &status_lbl)])
                } else {
                    format!(
                        "{} — {}",
                        crate::i18n::trf("Presence status: {status}", &[("status", &status_lbl)]),
                        clean_note
                    )
                };
                let t = adw::Toast::new(&msg);
                t.set_timeout(2);
                toast_pres.add_toast(t);
            }
            if let Some(ref h) = *h_pres.borrow() {
                h.update(move |t| {
                    t.presence = state;
                });
            }
        };

        // We will wire closures with refs to sidebar and incall components below
        let on_sel_sidebar = on_select.clone();
        let tc_hk = trigger_call_holder.clone();
        let bridge_hk = bridge.clone();
        let on_hotkey_click = move |name: String, number: String, presence: PresenceState| {
            if presence == PresenceState::Ringing {
                let st = bridge_hk.load_or_init_data();
                let dial_target = crate::models::format_pickup_number(&st.pickup_prefix, &number);
                if let Some(ref tc) = *tc_hk.borrow() {
                    tc(crate::i18n::trf("Pickup {name}", &[("name", &name)]), dial_target);
                }
            } else if let Some(ref tc) = *tc_hk.borrow() {
                tc(name, number);
            }
        };

        let tr_hk = transfer_call_holder.clone();
        let on_sidebar_transfer = move |name: String, number: String| {
            if let Some(ref tr) = *tr_hk.borrow() {
                tr(name, number);
            }
        };

        let sn_hk = select_number_holder.clone();
        let on_sidebar_copy = move |number: String| {
            if let Some(ref sn) = *sn_hk.borrow() {
                sn(number);
            }
        };

        let fav_hk = fav_changed_holder.clone();
        let on_sidebar_fav = move || {
            if let Some(ref f) = *fav_hk.borrow() {
                f();
            }
        };

        let ch_hk = open_chat_holder.clone();
        let on_sidebar_chat = move |name: String, number: String| {
            if let Some(ref ch) = *ch_hk.borrow() {
                ch(name, number);
            }
        };

        let br_dp_save = bridge.clone();
        let on_dialpad_toggle = move |visible: bool| {
            let mut st = br_dp_save.load_or_init_data();
            if st.show_dialpad != visible {
                st.show_dialpad = visible;
                br_dp_save.save_data(&st);
            }
        };

        let initial_dialpad_visible = store.show_dialpad
            || (is_demo && std::env::var_os("DESKPHONE_CAPTURE_DIALPAD").is_some());
        let tc_sb_dial = trigger_call_holder.clone();
        let sidebar_comps = create_sidebar(
            contacts_list.clone(),
            speed_dials.clone(),
            toast_overlay.clone(),
            current_audio.clone(),
            current_presence.clone(),
            current_telephony_mode.clone(),
            store.user_name.clone(),
            store.extension.clone(),
            store.status_text.clone(),
            store.forward_number.clone(),
            store.forward_enabled,
            initial_dialpad_visible,
            can_transfer_call.clone(),
            move |name, number| {
                if let Some(ref tc) = *tc_sb_dial.borrow() {
                    tc(name, number);
                }
            },
            move |page| on_sel_sidebar(page),
            on_toggle_cti,
            on_forward_changed,
            on_presence_changed,
            on_hotkey_click,
            on_sidebar_transfer,
            on_sidebar_copy,
            on_sidebar_fav,
            on_sidebar_chat,
            on_dialpad_toggle,
        );
        window.add_css_class("call-blocked");
        (sidebar_comps.set_backend_ready)(false);
        *sidebar_list_holder.borrow_mut() = Some(sidebar_comps.list_box.clone());
        *badge_journal_holder.borrow_mut() = Some(sidebar_comps.journal_badge.clone());
        *auto_dismiss_holder.borrow_mut() = Some(sidebar_comps.dismiss_autocomplete.clone());
        let reload_hk_inner = sidebar_comps.reload_hotkeys.clone();
        let rw_for_hk = refresh_wide_speed_dial_holder.clone();
        *sidebar_reload_hotkeys_holder.borrow_mut() = Some(Rc::new(move || {
            reload_hk_inner();
            if let Some(ref f) = *rw_for_hk.borrow() {
                f();
            }
        }));

        let is_initially_short = !initial_maximized && initial_height <= 595 && initial_width < 850;
        let initial_hotkeys_visible =
            store.show_hotkeys_sidebar && !(initial_dialpad_visible && is_initially_short);
        sidebar_comps.hotkeys_toggle_btn.set_active(initial_hotkeys_visible);
        sidebar_comps.hotkeys_revealer.set_reveal_child(initial_hotkeys_visible);
        let br_hk_save = bridge.clone();
        sidebar_comps.hotkeys_toggle_btn.connect_toggled(move |btn| {
            let show = btn.is_active();
            let mut st = br_hk_save.load_or_init_data();
            if st.show_hotkeys_sidebar != show {
                st.show_hotkeys_sidebar = show;
                br_hk_save.save_data(&st);
            }
        });

        let ringtone_vol_cache = Rc::new(std::cell::Cell::new(store.ringtone_volume.min(100)));
        sidebar_comps.primary_menu_btn.set_menu_model(Some(&menu));
        sidebar_comps.ringtone_mute_btn.set_active(store.ringtone_muted);
        (sidebar_comps.update_ringtone_indicator)(store.ringtone_muted, store.ringtone_volume);
        {
            let br_rt = bridge.clone();
            let rp_rt = ringtone_player.clone();
            let upd_rt = sidebar_comps.update_ringtone_indicator.clone();
            let vol_rt = ringtone_vol_cache.clone();
            sidebar_comps.ringtone_mute_btn.connect_toggled(move |btn| {
                let muted = btn.is_active();
                let vol = if is_demo {
                    vol_rt.get()
                } else {
                    let mut st = br_rt.load_or_init_data();
                    st.ringtone_muted = muted;
                    br_rt.save_data(&st);
                    let v = st.ringtone_volume.min(100);
                    vol_rt.set(v);
                    v
                };
                (upd_rt)(muted, vol);
                if muted {
                    rp_rt.stop();
                }
            });
        }

        content_header.pack_end(&conn_spinner);

        let journal_reload_holder: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));
        let contacts_reload_holder: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));
        let gnome_contacts_sync_holder: Rc<RefCell<Option<Rc<dyn Fn(bool)>>>> = Rc::new(RefCell::new(None));
        let reconnect_holder: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));

        // GNOME HIG menu actions: win.preferences, win.about, and win.quit
        let act_pref = gtk::gio::SimpleAction::new("preferences", None);
        let win_set = window.clone();
        let br_set = bridge.clone();
        let eb_set = engine_bridge.clone();
        let st_set = Rc::new(RefCell::new(store.clone()));
        let toast_set = toast_overlay.clone();
        let u_av_set = sidebar_comps.user_avatar.clone();
        let u_id_set = sidebar_comps.update_user_identity.clone();
        let j_rel_set = journal_reload_holder.clone();
        let c_rel_set = contacts_reload_holder.clone();
        let gc_sync_set = gnome_contacts_sync_holder.clone();
        let autostart_sync_set = autostart_toggle_holder.clone();
        let reconn_set = reconnect_holder.clone();
        let upd_rt_set = sidebar_comps.update_ringtone_indicator.clone();
        let vol_rt_set = ringtone_vol_cache.clone();
        act_pref.connect_activate(move |_, _| {
            let latest_st = br_set.load_or_init_data();
            *st_set.borrow_mut() = latest_st;
            let j_cb = j_rel_set.clone();
            let c_cb = c_rel_set.clone();
            let gc_cb = gc_sync_set.clone();
            let auto_cb = autostart_sync_set.clone();
            let rc_cb = reconn_set.clone();
            let upd_cb = upd_rt_set.clone();
            let vol_cb = vol_rt_set.clone();
            crate::ui::settings_dialog::open_settings_dialog(
                &win_set,
                br_set.clone(),
                eb_set.clone(),
                st_set.clone(),
                toast_set.clone(),
                u_av_set.clone(),
                u_id_set.clone(),
                Rc::new(move || {
                    if let Some(r) = c_cb.borrow().as_ref() {
                        r();
                    }
                    if let Some(r) = j_cb.borrow().as_ref() {
                        r();
                    }
                }),
                Rc::new(move |enabled| {
                    if let Some(sync_fn) = gc_cb.borrow().as_ref() {
                        sync_fn(enabled);
                    }
                }),
                Rc::new(move |mode| {
                    if let Some(sync_auto_fn) = auto_cb.borrow().as_ref() {
                        sync_auto_fn(mode);
                    }
                }),
                Rc::new(move || {
                    if let Some(reconn) = rc_cb.borrow().as_ref() {
                        reconn();
                    }
                }),
                Rc::new(move |muted, vol| {
                    vol_cb.set(vol.min(100));
                    (upd_cb)(muted, vol);
                }),
            );
        });
        window.add_action(&act_pref);

        let act_shortcuts = gtk::gio::SimpleAction::new("shortcuts", None);
        let win_short = window.clone();
        act_shortcuts.connect_activate(move |_, _| {
            use crate::i18n::tr;
            let dlg = adw::ShortcutsDialog::new();

            let sec_nav = adw::ShortcutsSection::new(Some(&tr("General")));
            sec_nav.add(adw::ShortcutsItem::new(&tr("Search"), "<Primary>f"));
            sec_nav.add(adw::ShortcutsItem::new(&tr("Switch to Call Journal"), "<Alt>1"));
            sec_nav.add(adw::ShortcutsItem::new(&tr("Switch to Contacts"), "<Alt>2"));
            sec_nav.add(adw::ShortcutsItem::new(&tr("Switch to Voicemail"), "<Alt>3"));
            sec_nav.add(adw::ShortcutsItem::new(&tr("Main Menu"), "F10"));
            sec_nav.add(adw::ShortcutsItem::new(&tr("Open Preferences"), "<Primary>comma"));
            sec_nav.add(adw::ShortcutsItem::new(&tr("Show Keyboard Shortcuts"), "<Primary>question"));
            sec_nav.add(adw::ShortcutsItem::new(&tr("Close Window"), "<Primary>w"));
            sec_nav.add(adw::ShortcutsItem::new(&tr("Quit"), "<Primary>q"));
            dlg.add(sec_nav);

            let sec_call = adw::ShortcutsSection::new(Some(&tr("Telephony")));
            sec_call.add(adw::ShortcutsItem::new(&tr("Focus dial field"), "<Primary>l"));
            sec_call.add(adw::ShortcutsItem::new(&tr("Navigate dial suggestions"), "Up Down"));
            sec_call.add(adw::ShortcutsItem::new(&tr("Dial number directly (in dial field)"), "Return"));
            sec_call.add(adw::ShortcutsItem::new(&tr("Mute / unmute microphone"), "<Primary>m"));
            sec_call.add(adw::ShortcutsItem::new(&tr("Open row actions menu"), "<Shift>F10 Menu"));
            sec_call.add(adw::ShortcutsItem::new(&tr("Close search"), "Escape"));
            dlg.add(sec_call);

            crate::ui::present_adaptive_dialog(&dlg, &win_short);
        });
        window.add_action(&act_shortcuts);
        app.set_accels_for_action("win.preferences", &["<Primary>comma"]);
        app.set_accels_for_action("win.shortcuts", &["<Primary>question", "<Primary><Shift>question"]);
        app.set_accels_for_action("win.close", &["<Primary>w"]);
        app.set_accels_for_action("win.quit", &["<Primary>q"]);

        let act_focus_dial = gtk::gio::SimpleAction::new("focus-dial", None);
        let sv_dial = split_view.clone();
        let entry_dial = sidebar_comps.search_entry.clone();
        act_focus_dial.connect_activate(move |_, _| {
            if sv_dial.is_collapsed() {
                sv_dial.set_show_content(false);
            }
            entry_dial.grab_focus();
        });
        window.add_action(&act_focus_dial);
        app.set_accels_for_action("win.focus-dial", &["<Primary>l"]);

        let act_toggle_mute = gtk::gio::SimpleAction::new("toggle-mute", None);
        let act_mute_guard = active_call.clone();
        let btn_mute_acc = incall_comps.mute_button.clone();
        act_toggle_mute.connect_activate(move |_, _| {
            if act_mute_guard.borrow().is_some() {
                btn_mute_acc.emit_clicked();
            }
        });
        window.add_action(&act_toggle_mute);
        app.set_accels_for_action("win.toggle-mute", &["<Primary>m"]);

        for (action_name, page, accel) in [
            ("nav-journal", "journal", "<Alt>1"),
            ("nav-contacts", "contacts", "<Alt>2"),
            ("nav-voicemail", "voicebox", "<Alt>3"),
        ] {
            let act = gtk::gio::SimpleAction::new(action_name, None);
            let on_sel_acc = on_select.clone();
            act.connect_activate(move |_, _| {
                on_sel_acc(page);
            });
            window.add_action(&act);
            app.set_accels_for_action(&format!("win.{}", action_name), &[accel]);
        }

        let act_close = gtk::gio::SimpleAction::new("close", None);
        let win_close = window.clone();
        act_close.connect_activate(move |_, _| {
            win_close.close();
        });
        window.add_action(&act_close);

        let act_about = gtk::gio::SimpleAction::new("about", None);
        let win_about = window.clone();
        act_about.connect_activate(move |_, _| {
            let about_dlg = adw::AboutDialog::builder()
                .application_name("Deskphone")
                .application_icon(crate::APP_ID)
                .version(env!("CARGO_PKG_VERSION"))
                .developer_name("Martin Gawron")
                .copyright("© 2026 Martin Gawron")
                .website("https://deskphone.martingawron.com")
                .issue_url("https://github.com/megawron/deskphone/issues")
                .license_type(gtk::License::Gpl30)
                .build();
            crate::ui::present_adaptive_dialog(&about_dlg, &win_about);
        });
        window.add_action(&act_about);

        let force_quit = Rc::new(std::cell::Cell::new(false));
        let fq_quit = force_quit.clone();
        let ring_quit = ringtone_player.clone();
        let app_quit = app.clone();
        let act_quit = gtk::gio::SimpleAction::new("quit", None);
        act_quit.connect_activate(move |_, _| {
            fq_quit.set(true);
            ring_quit.stop();
            app_quit.quit();
        });
        window.add_action(&act_quit);

        // Safe URI handler action (tel:/sip:): fills the dial field without auto-calling
        let act_prefill = gtk::gio::SimpleAction::new(
            "prefill-number",
            Some(gtk::glib::VariantTy::STRING),
        );
        let sel_prefill = select_number_holder.clone();
        let win_prefill = window.clone();
        act_prefill.connect_activate(move |_, param| {
            if let Some(num) = param.and_then(|v| v.get::<String>()) {
                if !num.trim().is_empty() {
                    if let Some(ref sel) = *sel_prefill.borrow() {
                        sel(num);
                    }
                    win_prefill.set_visible(true);
                    win_prefill.present();
                }
            }
        });
        window.add_action(&act_prefill);

        // Process Tray Actions (Click on status bar icon or context menu items)
        let win_tray = window.clone();
        let ans_btn_tray = answer_btn.clone();
        let rej_btn_tray = reject_btn.clone();
        let hang_btn_tray = active_call_bar.hangup_btn.clone();
        let fq_tray = force_quit.clone();
        let app_tray = app.clone();
        let ring_tray = ringtone_player.clone();
        let sync_own_pres_tray = sidebar_comps.sync_own_presence.clone();
        let eb_tray = engine_bridge.clone();
        let br_tray = bridge.clone();
        let toast_tray = toast_overlay.clone();
        let h_tray_action = tray_handle.clone();
        let last_pres_tray = last_local_presence_change.clone();
        let pre_dnd_tray = pre_system_dnd_presence.clone();
        let pre_away_tray = pre_auto_away_presence.clone();

        glib::spawn_future_local(async move {
            while let Ok(action) = tray_rx.recv().await {
                match action {
                    crate::tray::TrayAction::ShowWindow => {
                        win_tray.set_visible(true);
                        win_tray.present();
                    }
                    crate::tray::TrayAction::ToggleWindow => {
                        if win_tray.is_visible() {
                            win_tray.set_visible(false);
                        } else {
                            win_tray.set_visible(true);
                            win_tray.present();
                        }
                    }
                    crate::tray::TrayAction::AnswerIncomingCall => {
                        win_tray.set_visible(true);
                        win_tray.present();
                        ans_btn_tray.emit_clicked();
                    }
                    crate::tray::TrayAction::RejectIncomingCall => {
                        rej_btn_tray.emit_clicked();
                    }
                    crate::tray::TrayAction::HangupCall => {
                        hang_btn_tray.emit_clicked();
                    }
                    crate::tray::TrayAction::SetPresence(new_pres) => {
                        last_pres_tray.set(Some(std::time::Instant::now()));
                        pre_dnd_tray.set(None);
                        pre_away_tray.set(None);
                        (sync_own_pres_tray)(new_pres, None);

                        let st = br_tray.load_or_init_data();
                        if !st.passive_mode {
                            eb_tray.set_user_presence(new_pres, st.status_text.clone());
                            let status_lbl = own_presence_label(new_pres);
                            let t = adw::Toast::new(&crate::i18n::trf("Presence status: {status}", &[("status", &status_lbl)]));
                            t.set_timeout(2);
                            toast_tray.add_toast(t);
                        }

                        if let Some(ref h) = *h_tray_action.borrow() {
                            h.update(move |t| {
                                t.presence = new_pres;
                            });
                        }
                    }
                    crate::tray::TrayAction::Quit => {
                        fq_tray.set(true);
                        ring_tray.stop();
                        app_tray.quit();
                    }
                }
            }
        });

        // Zero-Config Onboarding: the AdwBanner directly provides a non-blocking "Preferences" button
        // instead of popping up a blocking modal dialog on first launch.

        // Wire Swap Action (switch active Line 1 with a chosen or first held call)
        let s_caller = active_call_bar.caller_label.clone();
        let s_ext_swap = active_call_bar.ext_label.clone();
        let s_timer = active_call_bar.timer_label.clone();
        let s_mute_swap = active_call_bar.mute_btn.clone();
        let i_caller = incall_comps.caller_name_label.clone();
        let i_ext = incall_comps.caller_ext_label.clone();
        let i_timer = incall_comps.timer_label.clone();
        let i_hold_btn_swap = incall_comps.hold_button.clone();
        let i_mute_swap = incall_comps.mute_button.clone();
        let i_reset_dtmf_swap = incall_comps.reset_dtmf.clone();
        let sync_held_swap = sync_held_ui.clone();

        let eb_swap = engine_bridge.clone();
        let line_op_swap = line_op_in_flight.clone();
        let do_swap: Rc<dyn Fn(Option<String>)> = Rc::new(move |target_id: Option<String>| {
            if line_op_swap.get() {
                return;
            }
            let swap_result = {
                let mut act = active_c_swap.borrow_mut();
                let mut hld = held_c_swap.borrow_mut();

                if let Some(cur_act) = act.clone() {
                    // Never swap an unconnected ringing call onto hold (SIP cannot hold early dialogs)
                    if !cur_act.is_connected {
                        None
                    } else {
                        let idx = match target_id {
                            Some(ref tid) => hld.iter().position(|h| &h.id == tid),
                            None => (!hld.is_empty()).then_some(0),
                        };
                        if let Some(i) = idx {
                            let cur_hld = hld[i].clone();
                            hld[i] = HeldCall {
                                id: cur_act.id.clone(),
                                caller_name: cur_act.caller_name.clone(),
                                extension: cur_act.extension.clone(),
                                duration_secs: cur_act.duration_secs,
                            };
                            for j in (0..hld.len()).rev() {
                                if j != i && hld[j].id == cur_act.id {
                                    hld.remove(j);
                                }
                            }
                            *act = Some(ActiveCall {
                                id: cur_hld.id.clone(),
                                caller_name: cur_hld.caller_name.clone(),
                                extension: cur_hld.extension.clone(),
                                full_number: cur_hld.extension.clone(),
                                duration_secs: cur_hld.duration_secs,
                                is_muted: false,
                                is_held: false,
                                is_connected: true,
                            });
                            Some((cur_act, cur_hld, hld.clone()))
                        } else {
                            None
                        }
                    }
                } else {
                    None
                }
            };

            if let Some((cur_act, cur_hld, held_snapshot)) = swap_result {
                line_op_swap.set(true);
                let line_op_done = line_op_swap.clone();
                let eb = eb_swap.clone();
                let act_id = cur_act.id.clone();
                let act_was_held = cur_act.is_held;
                let hld_id = cur_hld.id.clone();
                glib::MainContext::default().spawn_local(async move {
                    if !act_was_held {
                        if let Err(e) = eb.hold(&act_id).await {
                            tracing::warn!("Swap hold({}) failed (local RTP isolated): {}", act_id, e);
                        }
                    }
                    if let Err(e) = eb.unhold(&hld_id).await {
                        tracing::warn!("Swap unhold({}) failed: {}", hld_id, e);
                    }
                    eb.set_mute(false).await;
                    line_op_done.set(false);
                });

                // Reset hold & mute buttons for newly active line
                i_hold_btn_swap.remove_css_class("suggested-action");
                i_hold_btn_swap.set_icon_name("media-playback-pause-symbolic");
                i_hold_btn_swap.set_tooltip_text(Some(&crate::i18n::tr("Hold / Swap")));
                s_ext_swap.set_text("");
                s_mute_swap.remove_css_class("call-btn-active-mute");
                s_mute_swap.set_icon_name("audio-input-microphone-symbolic");
                s_mute_swap.set_tooltip_text(Some(&crate::i18n::tr("Mute")));
                i_mute_swap.remove_css_class("call-btn-active-mute");
                i_mute_swap.set_icon_name("audio-input-microphone-symbolic");
                i_mute_swap.set_tooltip_text(Some(&crate::i18n::tr("Mute")));
                (i_reset_dtmf_swap)();

                // Update Active Call Bar & InCall View
                s_caller.set_text(&format_caller_display(&cur_hld.caller_name, &cur_hld.extension));
                s_timer.set_text(&format!(
                    "{:02}:{:02}",
                    cur_hld.duration_secs / 60,
                    cur_hld.duration_secs % 60
                ));
                i_caller.set_text(&cur_hld.caller_name);
                i_ext.set_text(&cur_hld.extension);
                i_timer.set_text(&format!(
                    "{:02}:{:02}",
                    cur_hld.duration_secs / 60,
                    cur_hld.duration_secs % 60
                ));

                sync_held_swap(&held_snapshot);
            }
        });
        *swap_held_holder.borrow_mut() = Some(do_swap.clone());

        // Wire Hangup & Active-Call Cleanup Action
        let eb_hang = engine_bridge.clone();
        let eb_promote = engine_bridge.clone();
        let s_dock_box = active_call_bar.container.clone();
        let s_caller_hang = active_call_bar.caller_label.clone();
        let s_ext_hang = active_call_bar.ext_label.clone();
        let s_timer_hang = active_call_bar.timer_label.clone();
        let s_mute_hang = active_call_bar.mute_btn.clone();
        let i_caller_hang = incall_comps.caller_name_label.clone();
        let i_ext_hang = incall_comps.caller_ext_label.clone();
        let i_timer_hang = incall_comps.timer_label.clone();
        let i_mute_hang = incall_comps.mute_button.clone();
        let i_hold_hang = incall_comps.hold_button.clone();
        let i_reset_dtmf_hang = incall_comps.reset_dtmf.clone();
        let on_sel_hang = on_select.clone();
        let ring_hang = ringtone_player.clone();
        let h_hang = tray_handle.clone();
        let pres_hang = current_presence.clone();
        let set_ans_busy_hang = set_answer_all_busy.clone();
        let sync_held_hang = sync_held_ui.clone();

        let finish_active_call_ui_with_hangup = move |hangup_cid: Option<String>| {
            ring_hang.stop();
            set_ans_busy_hang(false);
            let promoted = {
                let mut act = active_c_hang.borrow_mut();
                let mut hld = held_c_hang.borrow_mut();
                if !hld.is_empty() {
                    let held = hld.remove(0);
                    *act = Some(ActiveCall {
                        id: held.id.clone(),
                        caller_name: held.caller_name.clone(),
                        extension: held.extension.clone(),
                        full_number: held.extension.clone(),
                        duration_secs: held.duration_secs,
                        is_muted: false,
                        is_held: false,
                        is_connected: true,
                    });
                    Some((held, hld.clone()))
                } else {
                    *act = None;
                    None
                }
            };

            // Reset mute & hold indicators
            s_mute_hang.remove_css_class("call-btn-active-mute");
            s_mute_hang.set_icon_name("audio-input-microphone-symbolic");
            s_mute_hang.set_tooltip_text(Some(&crate::i18n::tr("Mute")));
            i_mute_hang.remove_css_class("call-btn-active-mute");
            i_mute_hang.set_icon_name("audio-input-microphone-symbolic");
            i_mute_hang.set_tooltip_text(Some(&crate::i18n::tr("Mute")));
            i_hold_hang.remove_css_class("suggested-action");
            i_hold_hang.set_icon_name("media-playback-pause-symbolic");
            i_hold_hang.set_tooltip_text(Some(&crate::i18n::tr("Hold")));
            (i_reset_dtmf_hang)();

            if let Some((held, remaining_held)) = promoted {
                // Serialize hangup of Line 1 BEFORE unhold of promoted call so SIP teardown completes
                // cleanly before resuming audio.
                let held_id_unhold = held.id.clone();
                let eb_u = eb_promote.clone();
                glib::MainContext::default().spawn_local(async move {
                    if let Some(cid) = hangup_cid {
                        let _ = eb_u.hangup(&cid).await;
                    }
                    let _ = eb_u.unhold(&held_id_unhold).await;
                    eb_u.set_mute(false).await;
                });

                s_caller_hang.set_text(&format_caller_display(&held.caller_name, &held.extension));
                s_ext_hang.set_text("");
                s_timer_hang.set_text(&format!(
                    "{:02}:{:02}",
                    held.duration_secs / 60,
                    held.duration_secs % 60
                ));

                i_caller_hang.set_text(&held.caller_name);
                i_ext_hang.set_text(&held.extension);
                i_timer_hang.set_text(&format!(
                    "{:02}:{:02}",
                    held.duration_secs / 60,
                    held.duration_secs % 60
                ));
                sync_held_hang(&remaining_held);

                if let Some(ref h) = *h_hang.borrow() {
                    let held_name = held.caller_name.clone();
                    h.update(move |t| {
                        t.call_info = Some(held_name);
                        t.has_incoming_call = false;
                        t.presence = PresenceState::Busy;
                    });
                }
            } else {
                // All calls ended
                if let Some(cid) = hangup_cid {
                    let eb_h = eb_promote.clone();
                    glib::MainContext::default().spawn_local(async move {
                        let _ = eb_h.hangup(&cid).await;
                    });
                }
                s_dock_box.set_visible(false);
                s_ext_hang.set_text("");
                sync_held_hang(&[]);
                on_sel_hang("journal");

                if let Some(ref h) = *h_hang.borrow() {
                    let cur_p = *pres_hang.borrow();
                    h.update(move |t| {
                        t.call_info = None;
                        t.has_incoming_call = false;
                        t.presence = cur_p;
                    });
                }
            }
        };

        let finish_active_call_ui = {
            let f = finish_active_call_ui_with_hangup.clone();
            move || f(None)
        };

        let active_c_for_hang = active_call.clone();
        let finish_for_hang = finish_active_call_ui_with_hangup.clone();
        let last_dial_hang = last_dial_attempt.clone();
        let _ = eb_hang;
        let do_hangup = move || {
            last_dial_hang.borrow_mut().take();
            let active_cid = active_c_for_hang.borrow().as_ref().map(|c| c.id.clone());
            finish_for_hang(active_cid);
        };

        let hang_c1 = do_hangup.clone();
        active_call_bar.hangup_btn.connect_clicked(move |_| {
            hang_c1();
        });

        let hang_c2 = do_hangup.clone();
        incall_comps.hangup_button.connect_clicked(move |_| {
            hang_c2();
        });

        // Wire Mute Action (Synchronized between in-call view and active-call bar)
        let eb_mute = engine_bridge.clone();
        let active_c_mute = active_call.clone();
        let i_mute_click = incall_comps.mute_button.clone();
        let s_mute_click = active_call_bar.mute_btn.clone();
        let toast_mute = toast_overlay.clone();

        let do_toggle_mute = {
            let active_c = active_c_mute.clone();
            let i_btn = i_mute_click.clone();
            let s_btn = s_mute_click.clone();
            let toast_o = toast_mute.clone();
            let eb = eb_mute.clone();

            move || {
                let mut act = active_c.borrow_mut();
                if let Some(ref mut call) = *act {
                    call.is_muted = !call.is_muted;
                    let is_muted = call.is_muted;

                    let eb_call = eb.clone();
                    glib::MainContext::default().spawn_local(async move {
                        eb_call.set_mute(is_muted).await;
                    });

                    if is_muted {
                        i_btn.add_css_class("call-btn-active-mute");
                        i_btn.set_icon_name("microphone-disabled-symbolic");
                        i_btn.set_tooltip_text(Some(&crate::i18n::tr("Unmute")));

                        s_btn.add_css_class("call-btn-active-mute");
                        s_btn.set_icon_name("microphone-disabled-symbolic");
                        s_btn.set_tooltip_text(Some(&crate::i18n::tr("Unmute")));

                        let toast = adw::Toast::new(&crate::i18n::tr("Microphone muted"));
                        toast.set_timeout(2);
                        toast_o.add_toast(toast);
                    } else {
                        i_btn.remove_css_class("call-btn-active-mute");
                        i_btn.set_icon_name("audio-input-microphone-symbolic");
                        i_btn.set_tooltip_text(Some(&crate::i18n::tr("Mute")));

                        s_btn.remove_css_class("call-btn-active-mute");
                        s_btn.set_icon_name("audio-input-microphone-symbolic");
                        s_btn.set_tooltip_text(Some(&crate::i18n::tr("Mute")));

                        let toast = adw::Toast::new(&crate::i18n::tr("Microphone active"));
                        toast.set_timeout(2);
                        toast_o.add_toast(toast);
                    }
                }
            }
        };

        let mute_c1 = do_toggle_mute.clone();
        incall_comps.mute_button.connect_clicked(move |_| {
            mute_c1();
        });

        let mute_c2 = do_toggle_mute.clone();
        active_call_bar.mute_btn.connect_clicked(move |_| {
            mute_c2();
        });

        // Wire Hold button in in-call view
        let eb_single_hold = engine_bridge.clone();
        let act_single_hold = active_call.clone();
        let hld_single_hold = held_calls.clone();
        let toast_hold = toast_overlay.clone();
        let h_btn_icon = incall_comps.hold_button.clone();
        let s_ext_hold = active_call_bar.ext_label.clone();
        let i_ext_hold = incall_comps.caller_ext_label.clone();
        let swap_cb = do_swap.clone();

        incall_comps.hold_button.connect_clicked(move |_| {
            if !hld_single_hold.borrow().is_empty() {
                swap_cb(None);
            } else {
                let mut act = act_single_hold.borrow_mut();
                if let Some(ref mut c) = *act {
                    c.is_held = !c.is_held;
                    let is_h = c.is_held;
                    let cid = c.id.clone();
                    let eb = eb_single_hold.clone();
                    glib::MainContext::default().spawn_local(async move {
                        if is_h {
                            let _ = eb.hold(&cid).await;
                        } else {
                            let _ = eb.unhold(&cid).await;
                        }
                    });

                    if is_h {
                        h_btn_icon.add_css_class("suggested-action");
                        h_btn_icon.set_icon_name("media-playback-start-symbolic");
                        h_btn_icon.set_tooltip_text(Some(&crate::i18n::tr("Resume")));
                        s_ext_hold.set_text(&crate::i18n::tr("On hold"));
                        i_ext_hold.set_text(&format!("{} • {}", c.extension, crate::i18n::tr("On hold")));
                        let t = adw::Toast::new(&crate::i18n::tr("Call on hold"));
                        t.set_timeout(2);
                        toast_hold.add_toast(t);
                    } else {
                        h_btn_icon.remove_css_class("suggested-action");
                        h_btn_icon.set_icon_name("media-playback-pause-symbolic");
                        h_btn_icon.set_tooltip_text(Some(&crate::i18n::tr("Hold")));
                        s_ext_hold.set_text("");
                        i_ext_hold.set_text(&c.extension);
                        let t = adw::Toast::new(&crate::i18n::tr("Call resumed"));
                        t.set_timeout(2);
                        toast_hold.add_toast(t);
                    }
                }
            }
        });

        // Modal-free call transfer / deflection (via drag & drop or actions menu on existing views)
        let eb_trans = engine_bridge.clone();
        let bridge_trans = bridge.clone();
        let act_trans = active_call.clone();
        let hld_trans = held_calls.clone();
        let in_cid_trans = current_incoming_call_id.clone();
        let cb_trans = call_banner.clone();
        let app_trans = app.clone();
        let ring_trans = ringtone_player.clone();
        let toast_trans = toast_overlay.clone();
        let finish_ui_trans = finish_active_call_ui.clone();

        let remove_held_call_ui: Rc<dyn Fn(&str)> = {
            let hld_ref = held_calls.clone();
            let sync_h = sync_held_ui.clone();
            let set_ans_busy_clr = set_answer_all_busy.clone();
            Rc::new(move |call_id: &str| {
                let snapshot = {
                    let mut hld = hld_ref.borrow_mut();
                    hld.retain(|h| h.id != call_id);
                    hld.clone()
                };
                sync_h(&snapshot);
                set_ans_busy_clr(false);
            })
        };

        let remove_held_for_trans = remove_held_call_ui.clone();
        let transfer_call: Rc<dyn Fn(String, String)> = Rc::new(move |target_name: String, target_number: String| {
            let dropped_tag = crate::ui::take_last_dropped_call_tag();
            let target: String = target_number
                .trim()
                .chars()
                .filter(|ch| !matches!(ch, ' ' | '-' | '/' | '(' | ')' | '.'))
                .collect();
            if target.is_empty() {
                return;
            }
            let disp = if !target_name.is_empty() && target_name != target {
                format!("{} ({})", target_name, target)
            } else {
                target.clone()
            };

            let cur_st = bridge_trans.load_or_init_data();
            let is_passive = cur_st.passive_mode || crate::is_demo_mode();

            // 0. Held call was dragged onto a contact -> transfer that held call
            if dropped_tag == "CALL_TRANSFER_HELD" || dropped_tag.starts_with("CALL_TRANSFER_HELD:") {
                let held_cid = dropped_tag
                    .strip_prefix("CALL_TRANSFER_HELD:")
                    .map(str::to_string)
                    .or_else(|| hld_trans.borrow().first().map(|h| h.id.clone()));
                if let Some(hcid) = held_cid {
                    if is_passive {
                        remove_held_for_trans(&hcid);
                        let t = adw::Toast::new(&crate::i18n::trf(
                            "Held line 2 transferred to {name}",
                            &[("name", &disp)],
                        ));
                        t.set_timeout(3);
                        toast_trans.add_toast(t);
                    } else {
                        let eb = eb_trans.clone();
                        let t_toast = toast_trans.clone();
                        let d_name = disp.clone();
                        let t_num = target.clone();
                        let rem_h = remove_held_for_trans.clone();
                        glib::MainContext::default().spawn_local(async move {
                            match eb.transfer(&hcid, &t_num).await {
                                Ok(_) => {
                                    rem_h(&hcid);
                                    let t = adw::Toast::new(&crate::i18n::trf(
                                        "Held line 2 transferred to {name}",
                                        &[("name", &d_name)],
                                    ));
                                    t.set_timeout(3);
                                    t_toast.add_toast(t);
                                }
                                Err(e) => {
                                    let err_s = e.to_string();
                                    let t = adw::Toast::new(&crate::i18n::trf(
                                        "Transfer failed: {error}",
                                        &[("error", &err_s)],
                                    ));
                                    t.set_timeout(3);
                                    t_toast.add_toast(t);
                                }
                            }
                        });
                    }
                    return;
                }
            }

            // 1. Incoming call is ringing -> deflect immediately (Deflect / Blind Transfer)
            let incoming_cid = in_cid_trans.borrow().clone();
            if !incoming_cid.is_empty() && act_trans.borrow().is_none() {
                ring_trans.stop();
                cb_trans.set_visible(false);
                app_trans.withdraw_notification("incoming-call");
                in_cid_trans.borrow_mut().clear();

                if is_passive {
                    let t = adw::Toast::new(&crate::i18n::trf(
                        "Incoming call deflected to {name}",
                        &[("name", &disp)],
                    ));
                    t.set_timeout(3);
                    toast_trans.add_toast(t);
                } else {
                    let eb = eb_trans.clone();
                    let t_toast = toast_trans.clone();
                    let d_name = disp.clone();
                    let t_num = target.clone();
                    glib::MainContext::default().spawn_local(async move {
                        match eb.transfer(&incoming_cid, &t_num).await {
                            Ok(_) => {
                                let t = adw::Toast::new(&crate::i18n::trf(
                                    "Incoming call deflected to {name}",
                                    &[("name", &d_name)],
                                ));
                                t.set_timeout(3);
                                t_toast.add_toast(t);
                            }
                            Err(e) => {
                                let err_s = e.to_string();
                                let t = adw::Toast::new(&crate::i18n::trf(
                                    "Transfer failed: {error}",
                                    &[("error", &err_s)],
                                ));
                                t.set_timeout(3);
                                t_toast.add_toast(t);
                            }
                        }
                    });
                }
                return;
            }

            // 2. Active call in progress -> transfer directly (Blind Transfer RFC 3515)
            let active_cid = act_trans.borrow().as_ref().map(|c| c.id.clone());
            if let Some(cid) = active_cid {
                if is_passive {
                    let t = adw::Toast::new(&crate::i18n::trf(
                        "Call transferred to {name}",
                        &[("name", &disp)],
                    ));
                    t.set_timeout(3);
                    toast_trans.add_toast(t);
                    finish_ui_trans();
                } else {
                    let eb = eb_trans.clone();
                    let t_toast = toast_trans.clone();
                    let d_name = disp.clone();
                    let t_num = target.clone();
                    let fin_ui = finish_ui_trans.clone();
                    glib::MainContext::default().spawn_local(async move {
                        match eb.transfer(&cid, &t_num).await {
                            Ok(_) => {
                                let t = adw::Toast::new(&crate::i18n::trf(
                                    "Call transferred to {name}",
                                    &[("name", &d_name)],
                                ));
                                t.set_timeout(3);
                                t_toast.add_toast(t);
                                fin_ui();
                            }
                            Err(e) => {
                                let err_s = e.to_string();
                                let t = adw::Toast::new(&crate::i18n::trf(
                                    "Transfer failed: {error}",
                                    &[("error", &err_s)],
                                ));
                                t.set_timeout(3);
                                t_toast.add_toast(t);
                            }
                        }
                    });
                }
            } else {
                let t = adw::Toast::new(&crate::i18n::trf(
                    "No active call to transfer to {name}",
                    &[("name", &disp)],
                ));
                t.set_timeout(2);
                toast_trans.add_toast(t);
            }
        });
        *transfer_call_holder.borrow_mut() = Some(transfer_call.clone());

        // Merge calls during consultation (RFC 3891 Attended Transfer: active <-> chosen held call)
        let connect_two_calls: Rc<dyn Fn(Option<String>)> = {
            let act_c = active_call.clone();
            let hld_c = held_calls.clone();
            let eb_att = engine_bridge.clone();
            let bridge_att = bridge.clone();
            let toast_att = toast_overlay.clone();
            let rem_held = remove_held_call_ui.clone();
            let fin_act = finish_active_call_ui.clone();
            let line_op_att = line_op_in_flight.clone();
            Rc::new(move |target_id: Option<String>| {
                if line_op_att.get() {
                    return;
                }
                let pair = {
                    let act = act_c.borrow();
                    let hld = hld_c.borrow();
                    let chosen_held = match target_id.as_deref() {
                        Some(tid) => hld.iter().find(|h| h.id == tid),
                        None => hld.first(),
                    };
                    if let (Some(cur_act), Some(cur_hld)) = (act.as_ref(), chosen_held) {
                        if !cur_act.is_connected {
                            let t = adw::Toast::new(&crate::i18n::tr(
                                "Wait until the call is answered before merging.",
                            ));
                            t.set_timeout(2);
                            toast_att.add_toast(t);
                            return;
                        }
                        Some((
                            cur_hld.id.clone(),
                            cur_hld.caller_name.clone(),
                            cur_act.id.clone(),
                            cur_act.caller_name.clone(),
                        ))
                    } else {
                        None
                    }
                };
                if let Some((held_id, held_name, act_id, act_name)) = pair {
                    let is_passive = bridge_att.load_or_init_data().passive_mode || crate::is_demo_mode();
                    if is_passive {
                        rem_held(&held_id);
                        if act_c.borrow().as_ref().is_some_and(|c| c.id == act_id) {
                            fin_act();
                        }
                        let t = adw::Toast::new(&crate::i18n::trf(
                            "Calls merged: {first} ↔ {second}",
                            &[("first", &held_name), ("second", &act_name)],
                        ));
                        t.set_timeout(3);
                        toast_att.add_toast(t);
                    } else {
                        line_op_att.set(true);
                        let line_op_done = line_op_att.clone();
                        let eb = eb_att.clone();
                        let t_toast = toast_att.clone();
                        let rem_h = rem_held.clone();
                        let fin_a = fin_act.clone();
                        let act_chk = act_c.clone();
                        glib::MainContext::default().spawn_local(async move {
                            match eb.attended_transfer(&held_id, &act_id).await {
                                Ok(_) => {
                                    rem_h(&held_id);
                                    if act_chk.borrow().as_ref().is_some_and(|c| c.id == act_id) {
                                        fin_a();
                                    }
                                    let t = adw::Toast::new(&crate::i18n::trf(
                                        "Calls merged: {first} ↔ {second}",
                                        &[("first", &held_name), ("second", &act_name)],
                                    ));
                                    t.set_timeout(3);
                                    t_toast.add_toast(t);
                                }
                                Err(e) => {
                                    let err_s = e.to_string();
                                    let t = adw::Toast::new(&crate::i18n::trf(
                                        "Merge failed: {error}",
                                        &[("error", &err_s)],
                                    ));
                                    t.set_timeout(3);
                                    t_toast.add_toast(t);
                                }
                            }
                            line_op_done.set(false);
                        });
                    }
                }
            })
        };
        *merge_held_holder.borrow_mut() = Some(connect_two_calls.clone());

        // Clicking Transfer in the in-call view:
        // - 1 held call -> direct attended transfer (merge)
        // - >= 2 held calls -> ask user to click Merge on the specific held row
        // - 0 held calls -> open Contacts view for blind/consultation transfer
        let hld_check = held_calls.clone();
        let conn_held3 = connect_two_calls.clone();
        let on_sel_trans = on_select.clone();
        let c_sb_trans = contacts_search_bar_holder.clone();
        let toast_btn_trans = toast_overlay.clone();
        incall_comps.transfer_button.connect_clicked(move |_| {
            let held_len = hld_check.borrow().len();
            if held_len == 1 {
                conn_held3(None);
            } else if held_len > 1 {
                let t = adw::Toast::new(&crate::i18n::tr(
                    "Click Merge on the held call you want to connect, or drag onto a contact",
                ));
                t.set_timeout(3);
                toast_btn_trans.add_toast(t);
            } else {
                on_sel_trans("contacts");
                if let Some(c_sbar) = c_sb_trans.borrow().as_ref() {
                    c_sbar.set_search_mode(true);
                }
                let t = adw::Toast::new(&crate::i18n::tr("Drag line onto a contact or right-click → Transfer Call"));
                t.set_timeout(3);
                toast_btn_trans.add_toast(t);
            }
        });

        // Wire Answer and Reject Buttons on Call Banner
        let eb_ans = engine_bridge.clone();
        let eb_rej = engine_bridge.clone();
        let in_cid_ans = current_incoming_call_id.clone();
        let in_name_ans = current_incoming_caller_name.clone();
        let in_num_ans = current_caller_number.clone();
        let cb_ans = call_banner.clone();
        let app_ans = app.clone();
        let toast_ans = toast_overlay.clone();
        let act_ans = active_call.clone();
        let hld_ans = held_calls.clone();
        let s_caller_ans = active_call_bar.caller_label.clone();
        let s_ext_ans = active_call_bar.ext_label.clone();
        let s_timer_ans = active_call_bar.timer_label.clone();
        let s_dock_ans = active_call_bar.container.clone();
        let s_mute_ans = active_call_bar.mute_btn.clone();
        let i_caller_ans = incall_comps.caller_name_label.clone();
        let i_ext_ans = incall_comps.caller_ext_label.clone();
        let i_timer_ans = incall_comps.timer_label.clone();
        let i_mute_ans = incall_comps.mute_button.clone();
        let i_hold_ans = incall_comps.hold_button.clone();
        let i_reset_dtmf_ans = incall_comps.reset_dtmf.clone();
        let on_sel_ans = on_select.clone();
        let win_ans = window.clone();
        let ring_ans = ringtone_player.clone();
        let hang_ans = do_hangup.clone();
        let dup_in_cids_ans = duplicate_incoming_call_ids.clone();
        let set_ans_busy_ans = set_answer_all_busy.clone();
        let sync_held_ans = sync_held_ui.clone();

        answer_btn.connect_clicked(move |_| {
            let cid = in_cid_ans.borrow().clone();
            match check_incoming_answer_guard(
                &cid,
                crate::is_demo_mode(),
                act_ans.borrow().as_ref(),
                hld_ans.borrow().len(),
            ) {
                IncomingAnswerGuard::Allow => {}
                IncomingAnswerGuard::IgnoreEmpty => return,
                IncomingAnswerGuard::AllLinesBusy => {
                    let t = adw::Toast::new(&crate::i18n::tr(
                        "All 4 lines are busy — hang up a call first.",
                    ));
                    t.set_timeout(3);
                    toast_ans.add_toast(t);
                    return;
                }
            }
            ring_ans.stop();
            // Answered call is no longer ringing (prevents false "Missed call" toast on hangup)
            in_cid_ans.borrow_mut().clear();
            dup_in_cids_ans.borrow_mut().clear();
            let name = in_name_ans.borrow().clone();
            let num = in_num_ans.borrow().clone();
            let eb = eb_ans.clone();
            let toast_o = toast_ans.clone();
            cb_ans.set_visible(false);
            app_ans.withdraw_notification("incoming-call");

            let disp_name = if !name.is_empty() { name.clone() } else { num.clone() };

            // If a connected call is active on Line 1, park it on hold.
            // If Line 1 is merely an unconnected outgoing dial, cancel it instead of parking a zombie call.
            let mut prev_to_hold: Option<String> = None;
            let mut prev_to_cancel: Option<String> = None;
            let held_snapshot = {
                let mut act = act_ans.borrow_mut();
                let mut hld = hld_ans.borrow_mut();
                if let Some(prev) = act.take() {
                    if !prev.is_connected {
                        prev_to_cancel = Some(prev.id);
                    } else {
                        if !prev.is_held {
                            prev_to_hold = Some(prev.id.clone());
                        }
                        hld.retain(|x| x.id != prev.id);
                        hld.insert(0, HeldCall {
                            id: prev.id,
                            caller_name: prev.caller_name.clone(),
                            extension: prev.extension.clone(),
                            duration_secs: prev.duration_secs,
                        });
                    }
                }
                *act = Some(ActiveCall {
                    id: if !cid.is_empty() {
                        cid.clone()
                    } else {
                        crate::engine_bridge::EngineBridge::new_call_id()
                    },
                    caller_name: disp_name.clone(),
                    extension: num.clone(),
                    full_number: num.clone(),
                    duration_secs: 0,
                    is_muted: false,
                    is_held: false,
                    is_connected: true,
                });
                hld.clone()
            };
            sync_held_ans(&held_snapshot);
            set_ans_busy_ans(held_snapshot.len() >= MAX_HELD_CALLS);

            // Reset mute & hold buttons for newly answered call
            s_mute_ans.remove_css_class("call-btn-active-mute");
            s_mute_ans.set_icon_name("audio-input-microphone-symbolic");
            s_mute_ans.set_tooltip_text(Some(&crate::i18n::tr("Mute")));
            i_mute_ans.remove_css_class("call-btn-active-mute");
            i_mute_ans.set_icon_name("audio-input-microphone-symbolic");
            i_mute_ans.set_tooltip_text(Some(&crate::i18n::tr("Mute")));
            i_hold_ans.remove_css_class("suggested-action");
            i_hold_ans.set_icon_name("media-playback-pause-symbolic");
            i_hold_ans.set_tooltip_text(Some(&crate::i18n::tr("Hold")));
            (i_reset_dtmf_ans)();

            s_caller_ans.set_text(&format_caller_display(&disp_name, &num));
            s_ext_ans.set_text("");
            s_timer_ans.set_text("00:00");
            s_dock_ans.set_visible(true);

            i_caller_ans.set_text(&disp_name);
            i_ext_ans.set_text(&num);
            i_timer_ans.set_text("00:00");

            on_sel_ans("incall");
            win_ans.present();

            if !cid.is_empty() {
                let hang_fail = hang_ans.clone();
                glib::MainContext::default().spawn_local(async move {
                    if let Some(cancel_id) = prev_to_cancel {
                        let _ = eb.hangup(&cancel_id).await;
                    }
                    if let Some(pid) = prev_to_hold {
                        if let Err(e) = eb.hold(&pid).await {
                            tracing::warn!("Answer hold({}) failed (local RTP isolated): {}", pid, e);
                        }
                    }
                    eb.set_mute(false).await;
                    if let Err(e) = eb.answer(&cid).await {
                        let err_str = e.to_string();
                        let t = adw::Toast::new(&crate::i18n::trf("Answer failed: {error}", &[("error", &err_str)]));
                        t.set_timeout(3);
                        toast_o.add_toast(t);
                        hang_fail();
                    }
                });
            }
        });

        let in_cid_rej = current_incoming_call_id.clone();
        let in_name_rej = current_incoming_caller_name.clone();
        let cb_rej = call_banner.clone();
        let app_rej = app.clone();
        let toast_rej = toast_overlay.clone();
        let ring_rej = ringtone_player.clone();
        let dup_in_cids_rej = duplicate_incoming_call_ids.clone();

        reject_btn.connect_clicked(move |_| {
            ring_rej.stop();
            let cid = in_cid_rej.borrow().clone();
            in_cid_rej.borrow_mut().clear();
            let extra_dup_cids: Vec<String> = std::mem::take(&mut *dup_in_cids_rej.borrow_mut());
            let name = in_name_rej.borrow().clone();
            let eb = eb_rej.clone();
            let toast_o = toast_rej.clone();
            cb_rej.set_visible(false);
            app_rej.withdraw_notification("incoming-call");

            let t = adw::Toast::new(&crate::i18n::trf("Call from {name} declined", &[("name", &name)]));
            t.set_timeout(2);
            toast_o.add_toast(t);

            if !cid.is_empty() || !extra_dup_cids.is_empty() {
                glib::MainContext::default().spawn_local(async move {
                    if !cid.is_empty() {
                        let _ = eb.reject(&cid, 486).await;
                    }
                    for dup_cid in extra_dup_cids {
                        let _ = eb.reject(&dup_cid, 486).await;
                    }
                });
            }
        });

        // Desktop signaling: GAction handlers for GNOME Shell interactive notifications
        let action_answer = gtk::gio::SimpleAction::new("answer-incoming-call", None);
        let ans_btn_act = answer_btn.clone();
        let win_act = window.clone();
        action_answer.connect_activate(move |_, _| {
            win_act.set_visible(true);
            win_act.present();
            ans_btn_act.emit_clicked();
        });
        app.add_action(&action_answer);

        let action_reject = gtk::gio::SimpleAction::new("reject-incoming-call", None);
        let rej_btn_act = reject_btn.clone();
        action_reject.connect_activate(move |_, _| {
            rej_btn_act.emit_clicked();
        });
        app.add_action(&action_reject);

        let action_show = gtk::gio::SimpleAction::new("show-window", None);
        let win_act2 = window.clone();
        action_show.connect_activate(move |_, _| {
            win_act2.set_visible(true);
            win_act2.present();
        });
        app.add_action(&action_show);

        // Wire Trigger Call Action
        let s_dock_call = active_call_bar.container.clone();
        let s_caller_trig = active_call_bar.caller_label.clone();
        let s_ext_trig = active_call_bar.ext_label.clone();
        let s_timer_trig = active_call_bar.timer_label.clone();
        let s_mute_trig = active_call_bar.mute_btn.clone();

        let i_caller_trig = incall_comps.caller_name_label.clone();
        let i_ext_trig = incall_comps.caller_ext_label.clone();
        let i_timer_trig = incall_comps.timer_label.clone();
        let i_mute_trig = incall_comps.mute_button.clone();
        let i_reset_dtmf_trig = incall_comps.reset_dtmf.clone();

        let is_backend_ready = Rc::new(RefCell::new(false));
        let is_backend_ready_call = is_backend_ready.clone();
        let cti_trig = current_telephony_mode.clone();
        let toast_trig = toast_overlay.clone();
        let eb_trig = engine_bridge.clone();
        let bridge_trig = bridge.clone();
        let active_c_trig_callid = active_call.clone();
        let on_sel_trig = on_select.clone();
        let h_trig = tray_handle.clone();
        let do_hangup_trig = do_hangup.clone();
        let last_dial_trig = last_dial_attempt.clone();
        let set_ans_busy_trig = set_answer_all_busy.clone();
        let sync_held_trig = sync_held_ui.clone();

        let trigger_call = move |name: String, raw_number: String| {
            let number: String = raw_number
                .trim()
                .chars()
                .filter(|ch| !matches!(ch, ' ' | '-' | '/' | '(' | ')' | '.'))
                .collect();
            if number.is_empty() {
                return;
            }
            if !crate::is_demo_mode() && !*is_backend_ready_call.borrow() {
                let toast = adw::Toast::new(&crate::i18n::tr("Connecting to phone server… Please wait a moment."));
                toast.set_timeout(3);
                toast_trig.add_toast(toast);
                return;
            }

            {
                let last_guard = last_dial_trig.borrow();
                let last_ref = last_guard
                    .as_ref()
                    .map(|(n, ts)| (n.as_str(), ts.elapsed()));
                let active_guard = active_c_trig.borrow();
                let held_count = held_c_trig.borrow().len();
                match check_outgoing_dial_guard(&number, active_guard.as_ref(), held_count, last_ref) {
                    OutgoingDialGuard::Allow => {}
                    OutgoingDialGuard::IgnoreDuplicate => return,
                    OutgoingDialGuard::BusyDialing => {
                        let toast = adw::Toast::new(&crate::i18n::tr(
                            "A call is already dialing — hang up first to call another number.",
                        ));
                        toast.set_timeout(2);
                        toast_trig.add_toast(toast);
                        return;
                    }
                    OutgoingDialGuard::AllLinesBusy => {
                        let toast = adw::Toast::new(&crate::i18n::tr(
                            "All 4 lines are busy — hang up a call first.",
                        ));
                        toast.set_timeout(3);
                        toast_trig.add_toast(toast);
                        return;
                    }
                }
            }
            *last_dial_trig.borrow_mut() = Some((number.clone(), std::time::Instant::now()));

            let cur_st = bridge_trig.load_or_init_data();
            let is_passive = cur_st.passive_mode || crate::is_demo_mode();

            // Pre-allocate Call-ID: all engine events (Ringing, Connected, Ended) share this ID,
            // and hanging up while ringing sends CANCEL.
            let call_id = crate::engine_bridge::EngineBridge::new_call_id();

            // If an active call is already on Line 1, place it on hold first (second call / consultation)
            let prev_to_hold = active_c_trig
                .borrow()
                .as_ref()
                .filter(|p| !p.is_held)
                .map(|p| p.id.clone());

            if is_passive {
                if !crate::is_demo_mode() {
                let toast = adw::Toast::new(&crate::i18n::trf(
                    "Passive mode active: call to {name} ({number}) simulated (no PBX traffic)",
                    &[("name", &name), ("number", &number)],
                ));
                toast.set_timeout(3);
                toast_trig.add_toast(toast);
                }
            } else {
                let eb = eb_trig.clone();
                let num_dial = number.clone();
                let cid_dial = call_id.clone();
                let toast_dial = toast_trig.clone();
                let hang_dial = do_hangup_trig.clone();
                let act_dial = active_c_trig_callid.clone();
                glib::MainContext::default().spawn_local(async move {
                    if let Some(pid) = prev_to_hold {
                        if let Err(e) = eb.hold(&pid).await {
                            tracing::warn!("Consultation hold({}) failed (local RTP isolated): {}", pid, e);
                        }
                    }
                    // Abort dialing if the user already hung up while hold() was in flight
                    let still_active_before_dial = act_dial
                        .borrow()
                        .as_ref()
                        .map(|c| c.id == cid_dial)
                        .unwrap_or(false);
                    if !still_active_before_dial {
                        return;
                    }
                    eb.set_mute(false).await;
                    if let Err(e) = eb.dial(&cid_dial, &num_dial).await {
                        let localized_err =
                            crate::engine_bridge::localize_error_message(&e.to_string());
                        let toast = adw::Toast::new(&crate::i18n::trf(
                            "Call failed: {error}",
                            &[("error", &localized_err)],
                        ));
                        toast.set_timeout(4);
                        toast_dial.add_toast(toast);
                        let still_active = act_dial
                            .borrow()
                            .as_ref()
                            .map(|c| c.id == cid_dial)
                            .unwrap_or(false);
                        if still_active {
                            hang_dial();
                        }
                    }
                });
            }

            let held_snapshot = {
                let mut act = active_c_trig.borrow_mut();
                let mut hld = held_c_trig.borrow_mut();

                if let Some(prev) = act.take() {
                    hld.retain(|x| x.id != prev.id);
                    hld.insert(0, HeldCall {
                        id: prev.id,
                        caller_name: prev.caller_name.clone(),
                        extension: prev.extension.clone(),
                        duration_secs: prev.duration_secs,
                    });
                }

                *act = Some(ActiveCall {
                    id: call_id.clone(),
                    caller_name: name.clone(),
                    extension: number.clone(),
                    full_number: number.clone(),
                    duration_secs: 0,
                    is_muted: false,
                    is_held: false,
                    is_connected: is_passive,
                });
                hld.clone()
            };
            sync_held_trig(&held_snapshot);
            set_ans_busy_trig(held_snapshot.len() >= MAX_HELD_CALLS && is_passive);

            let is_cti = cti_trig.borrow().is_cti();
            let incall_ext_txt = if crate::is_demo_mode() {
                number.clone()
            } else if is_cti {
                format!("{} • {}", number, crate::i18n::tr("CTI (Desk Phone)"))
            } else {
                format!("{} • {}", number, crate::i18n::tr("Dialing…"))
            };
            let bar_ext_txt = if is_passive {
                String::new()
            } else {
                crate::i18n::tr("Dialing…")
            };

            // Update Active Call Bar & show it
            s_caller_trig.set_text(&format_caller_display(&name, &number));
            s_ext_trig.set_text(&bar_ext_txt);
            s_timer_trig.set_text("00:00");
            s_dock_call.set_visible(true);

            // Reset mute indicators
            s_mute_trig.remove_css_class("call-btn-active-mute");
            s_mute_trig.set_icon_name("audio-input-microphone-symbolic");
            s_mute_trig.set_tooltip_text(Some(&crate::i18n::tr("Mute")));
            i_mute_trig.remove_css_class("call-btn-active-mute");
            i_mute_trig.set_icon_name("audio-input-microphone-symbolic");
            i_mute_trig.set_tooltip_text(Some(&crate::i18n::tr("Mute")));
            (i_reset_dtmf_trig)();

            // Update InCall View
            i_caller_trig.set_text(&name);
            i_ext_trig.set_text(&incall_ext_txt);
            i_timer_trig.set_text("00:00");
            on_sel_trig("incall");

            if let Some(ref h) = *h_trig.borrow() {
                let call_desc = format!("{} ({})", name, number);
                h.update(move |t| {
                    t.call_info = Some(call_desc);
                    t.has_incoming_call = false;
                    t.presence = PresenceState::Busy;
                });
            }
        };

        // Connect sidebar quick-dial callbacks to trigger_call
        let tc_shared = Rc::new(trigger_call.clone());
        *trigger_call_holder.borrow_mut() = Some(tc_shared);

        // Action when clicking/activating an entry in Journal or Contacts:
        // 1) Pre-fill sidebar dialer entry and focus it (safe: no accidental instant call)
        // 2) Copy number to system clipboard
        // 3) Show subtle GNOME Adwaita toast notification
        let s_entry_sel = sidebar_comps.search_entry.clone();
        let toast_sel = toast_overlay.clone();
        let auto_dismiss_num = auto_dismiss_holder.clone();
        let on_select_number = move |number: String| {
            if let Some(d) = auto_dismiss_num.borrow().as_ref() {
                d();
            }
            s_entry_sel.set_text(&number);
            s_entry_sel.grab_focus();
            s_entry_sel.set_position(-1);

            if let Some(display) = gtk::gdk::Display::default() {
                display.clipboard().set_text(&number);
            }

            let toast = adw::Toast::new(&format!("Nummer {} in Zwischenablage kopiert", number));
            toast.set_timeout(2);
            toast_sel.add_toast(toast);
        };
        *select_number_holder.borrow_mut() = Some(Rc::new(on_select_number.clone()));

        // 5. Build Content Pages
        // 5. Standalone Ephemeral Chat-Fenster (analog Swyx)
        let win_chat_parent = window.clone();
        let trig_for_chat = trigger_call.clone();
        let eb_for_chat = engine_bridge.clone();
        let open_chat_windows: Rc<RefCell<std::collections::HashMap<String, ChatWindowHandle>>> =
            Rc::new(RefCell::new(std::collections::HashMap::new()));

        let chat_wins_fn = open_chat_windows.clone();
        let parent_fn = win_chat_parent.clone();
        let trig_fn = trig_for_chat.clone();
        let eb_fn = eb_for_chat.clone();
        let launch_chat = Rc::new(move |contact: crate::models::Contact| {
            let ext_key = if !contact.extension.trim().is_empty() {
                contact.extension.trim().to_string()
            } else {
                contact.phone.trim().to_string()
            };
            let mut wins = chat_wins_fn.borrow_mut();
            if let Some(existing_handle) = wins.get(&ext_key) {
                if existing_handle.window.is_visible() {
                    existing_handle.window.present();
                    return;
                }
            }

            let new_handle = open_chat_window(
                &parent_fn,
                &contact,
                (*eb_fn).clone(),
                trig_fn.clone(),
            );

            let wins_cleanup = chat_wins_fn.clone();
            let ext_cleanup = ext_key.clone();
            new_handle.window.connect_destroy(move |_| {
                wins_cleanup.borrow_mut().remove(&ext_cleanup);
            });

            wins.insert(ext_key, new_handle);
        });

        let lc_for_sidebar = launch_chat.clone();
        let contacts_for_sidebar_chat = contacts_list.clone();
        *open_chat_holder.borrow_mut() = Some(Rc::new(move |name: String, number: String| {
            let contact = contacts_for_sidebar_chat
                .borrow()
                .iter()
                .find(|c| c.extension == number || c.phone == number || c.name == name)
                .cloned()
                .unwrap_or_else(|| crate::models::Contact {
                    id: format!("ext-{}", number),
                    name: if name.is_empty() { number.clone() } else { name },
                    extension: number.clone(),
                    department: crate::i18n::tr("Favorites"),
                    presence: crate::models::PresenceState::Available,
                    phone: number,
                    extra_phones: Vec::new(),
                    status_text: None,
                    forwarding_enabled: false,
                    avatar_file_id: None,
                    swyx_state_code: None,
                });
            lc_for_sidebar(contact);
        }));

        // 5.1 Page: Call Journal (with callback and chat actions)
        let launch_for_journal = launch_chat.clone();
        let contacts_for_journal = contacts_list.clone();

        let save_speed_dials = {
            let br_sd = bridge.clone();
            let sd_ref = speed_dials.clone();
            let eb_sd = engine_bridge.clone();
            Rc::new(move || {
                if is_demo {
                    return;
                }
                let current_sds = sd_ref.borrow().clone();
                let mut st = br_sd.load_or_init_data();
                st.speed_dials = current_sds.clone();
                br_sd.save_data(&st);
                let is_swyx = eb_sd.capabilities().pbx_presence;
                let own_ext = st.extension.trim().to_string();
                let targets: Vec<String> = current_sds
                    .iter()
                    .map(|sd| sd.number.trim().to_string())
                    .filter(|n| {
                        !n.is_empty()
                            && (!is_swyx
                                || (n != &own_ext && crate::models::is_internal_extension(n)))
                    })
                    .take(if is_swyx { 16 } else { 32 })
                    .collect();
                eb_sd.sync_blf_subscriptions(targets);
            })
        };

        let c_rel_cb = contacts_reload_holder.clone();
        let s_hk_rel1 = sidebar_reload_hotkeys_holder.clone();
        let save_sd1 = save_speed_dials.clone();
        let on_fav_in_journal = move || {
            save_sd1();
            if let Some(r) = c_rel_cb.borrow().as_ref() {
                r();
            }
            if let Some(r) = s_hk_rel1.borrow().as_ref() {
                r();
            }
        };

        let bridge_seen = bridge.clone();
        let on_seen_changed = move |seen_ids: Vec<String>| {
            if is_demo {
                return;
            }
            let mut st = bridge_seen.load_or_init_data();
            st.seen_call_ids = seen_ids;
            bridge_seen.save_data(&st);
        };

        let tc_j = transfer_call.clone();
        let win_add_c = window.clone();
        let toast_add_c = toast_overlay.clone();
        let resync_add_c = pending_contact_resync.clone();
        let on_add_contact = move |name: String, number: String| {
            let clean_num = number.trim();
            if clean_num.is_empty() {
                return;
            }
            let dir = glib::user_cache_dir().join("deskphone");
            let _ = std::fs::create_dir_all(&dir);
            let vcf_path = dir.join("add-contact.vcf");
            let vcard = crate::gnome_contacts::build_vcard_for_contact(&name, clean_num);
            if let Err(e) = std::fs::write(&vcf_path, vcard.as_bytes()) {
                tracing::warn!("Failed to write temporary vCard {}: {}", vcf_path.display(), e);
                let toast = adw::Toast::new(&crate::i18n::tr("Could not open default Contacts app"));
                toast.set_timeout(3);
                toast_add_c.add_toast(toast);
                return;
            }
            let file = gtk::gio::File::for_path(&vcf_path);
            let launcher = gtk::FileLauncher::new(Some(&file));
            let toast_err = toast_add_c.clone();
            let resync_ok = resync_add_c.clone();
            launcher.launch(Some(&win_add_c), gtk::gio::Cancellable::NONE, move |res| {
                match res {
                    Ok(()) => {
                        resync_ok.set(true);
                    }
                    Err(e) => {
                        if !e.matches(gtk::gio::IOErrorEnum::Cancelled) {
                            tracing::warn!("Failed to launch default Contacts app for vCard: {}", e);
                            let toast = adw::Toast::new(&crate::i18n::tr("Could not open default Contacts app"));
                            toast.set_timeout(3);
                            toast_err.add_toast(toast);
                        }
                    }
                }
            });
        };

        let journal_view_comps = create_journal_view(
            journal_entries.clone(),
            contacts_list.clone(),
            speed_dials.clone(),
            provider_caps.clone(),
            toast_overlay.clone(),
            store.seen_call_ids.clone(),
            can_transfer_call.clone(),
            trigger_call.clone(),
            move |name, num| tc_j(name, num),
            on_select_number.clone(),
            move |name: String, number: String| {
                let contact = contacts_for_journal
                    .borrow()
                    .iter()
                    .find(|c| c.extension == number || c.phone == number || c.name == name)
                    .cloned()
                    .unwrap_or_else(|| crate::models::Contact {
                        id: format!("ext-{}", number),
                        name: if name.is_empty() { number.clone() } else { name },
                        extension: number.clone(),
                        department: crate::i18n::tr("Call Journal"),
                        presence: crate::models::PresenceState::Available,
                        phone: number,
                        extra_phones: Vec::new(),
                        status_text: None,
                        forwarding_enabled: false,
                        avatar_file_id: None,
                        swyx_state_code: None,
                    });
                launch_for_journal(contact);
            },
            on_fav_in_journal,
            on_add_contact,
            on_seen_changed,
        );
        *journal_mark_seen_holder.borrow_mut() = Some(journal_view_comps.mark_all_seen.clone());
        *journal_search_bar_holder.borrow_mut() = Some(journal_view_comps.search_bar.clone());
        *journal_reload_holder.borrow_mut() = Some(journal_view_comps.reload.clone());
        journal_view_comps.search_bar.set_key_capture_widget(Some(&window));
        content_stack.add_named(&journal_view_comps.container, Some("journal"));

        // 5.2 Page: Contacts
        let launch_for_contacts = launch_chat.clone();
        let j_rel_cb = journal_reload_holder.clone();
        let s_hk_rel2 = sidebar_reload_hotkeys_holder.clone();
        let save_sd2 = save_speed_dials.clone();
        let on_fav_in_contacts = move || {
            save_sd2();
            if let Some(r) = j_rel_cb.borrow().as_ref() {
                r();
            }
            if let Some(r) = s_hk_rel2.borrow().as_ref() {
                r();
            }
        };

        let j_rel_sb = journal_reload_holder.clone();
        let c_rel_sb = contacts_reload_holder.clone();
        let save_sd3 = save_speed_dials.clone();
        *fav_changed_holder.borrow_mut() = Some(Rc::new(move || {
            save_sd3();
            if let Some(r) = j_rel_sb.borrow().as_ref() {
                r();
            }
            if let Some(r) = c_rel_sb.borrow().as_ref() {
                r();
            }
        }));

        let tc_c = transfer_call.clone();
        let contacts_view_comps = create_contacts_view(
            contacts_list.clone(),
            speed_dials.clone(),
            provider_caps.clone(),
            toast_overlay.clone(),
            can_transfer_call.clone(),
            trigger_call.clone(),
            move |name, num| tc_c(name, num),
            on_select_number,
            move |contact| {
                launch_for_contacts(contact);
            },
            on_fav_in_contacts,
        );
        *contacts_search_bar_holder.borrow_mut() = Some(contacts_view_comps.search_bar.clone());
        *contacts_reload_holder.borrow_mut() = Some(contacts_view_comps.reload.clone());
        content_stack.add_named(&contacts_view_comps.container, Some("contacts"));

        // Wire Search Button toggle to active search bar
        let cur_page_click = cur_page.clone();
        let j_sb_click = journal_search_bar_holder.clone();
        let c_sb_click = contacts_search_bar_holder.clone();

        search_button.connect_toggled(move |btn| {
            let page = cur_page_click.borrow().clone();
            let is_act = btn.is_active();
            if page == "journal" {
                if let Some(sbar) = j_sb_click.borrow().as_ref() {
                    if sbar.is_search_mode() != is_act {
                        sbar.set_search_mode(is_act);
                    }
                }
            } else if page == "contacts" {
                if let Some(sbar) = c_sb_click.borrow().as_ref() {
                    if sbar.is_search_mode() != is_act {
                        sbar.set_search_mode(is_act);
                    }
                }
            }
        });

        // Sync Search Bar search-mode changes back to header search button
        let sb_btn_sync1 = search_button.clone();
        let cp_sync1 = cur_page.clone();
        journal_view_comps.search_bar.connect_search_mode_enabled_notify(move |sb| {
            if *cp_sync1.borrow() == "journal" {
                if sb_btn_sync1.is_active() != sb.is_search_mode() {
                    sb_btn_sync1.set_active(sb.is_search_mode());
                }
            }
        });

        let sb_btn_sync2 = search_button.clone();
        let cp_sync2 = cur_page.clone();
        contacts_view_comps.search_bar.connect_search_mode_enabled_notify(move |sb| {
            if *cp_sync2.borrow() == "contacts" {
                if sb_btn_sync2.is_active() != sb.is_search_mode() {
                    sb_btn_sync2.set_active(sb.is_search_mode());
                }
            }
        });

        let act_search = gtk::gio::SimpleAction::new("search", None);
        let cur_page_search = cur_page.clone();
        let sv_search = split_view.clone();
        let j_sb_search = journal_search_bar_holder.clone();
        let c_sb_search = contacts_search_bar_holder.clone();
        act_search.connect_activate(move |_, _| {
            let page = cur_page_search.borrow().clone();
            let sbar_opt = if page == "journal" {
                j_sb_search.borrow().clone()
            } else if page == "contacts" {
                c_sb_search.borrow().clone()
            } else {
                None
            };
            if let Some(sbar) = sbar_opt {
                sv_search.set_show_content(true);
                sbar.set_search_mode(true);
                if let Some(entry) = sbar.child() {
                    entry.grab_focus();
                }
            }
        });
        window.add_action(&act_search);
        app.set_accels_for_action("win.search", &["<Primary>f"]);

        // 5.3 Page: Voice Box (Interaktive Swyx Voicemail & SIP MWI Ansicht)
        let vb_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .hexpand(true)
            .build();
        let vb_clamp = adw::Clamp::builder()
            .maximum_size(560)
            .margin_top(12)
            .margin_bottom(12)
            .margin_start(16)
            .margin_end(16)
            .build();

        let voicebox_view = gtk::Box::new(gtk::Orientation::Vertical, 16);
        voicebox_view.set_valign(gtk::Align::Center);
        voicebox_view.set_halign(gtk::Align::Fill);

        let vb_status = adw::StatusPage::builder()
            .icon_name("media-tape-symbolic")
            .title(&crate::i18n::tr("Voicemail"))
            .description(&if initial_caps.voicemail_list {
                crate::i18n::tr("Your voicemail inbox is currently empty.")
            } else {
                crate::i18n::tr("Call your voicemail box, or configure a custom voicemail number in Preferences → Advanced.")
            })
            .build();
        vb_status.add_css_class("compact");

        let vb_call_btn = gtk::Button::builder()
            .margin_top(4)
            .halign(gtk::Align::Center)
            .css_classes(["suggested-action", "pill"])
            .build();
        let vb_btn_content = adw::ButtonContent::builder()
            .icon_name("call-start-symbolic")
            .label(&crate::i18n::tr("Call Voicemail"))
            .build();
        vb_call_btn.set_child(Some(&vb_btn_content));

        let mwi_account_holder: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let mwi_acc_click = mwi_account_holder.clone();
        let bridge_vb_call = bridge.clone();
        let tc_vb = trigger_call.clone();
        vb_call_btn.connect_clicked(move |_| {
            let st = bridge_vb_call.load_or_init_data();
            let target = if !st.voicemail_number.trim().is_empty() {
                st.voicemail_number.trim().to_string()
            } else if let Some(acc) = mwi_acc_click.borrow().clone().filter(|s| !s.trim().is_empty()) {
                acc
            } else if !st.extension.trim().is_empty() {
                st.extension.trim().to_string()
            } else {
                "VoiceBox".to_string()
            };
            tc_vb(crate::i18n::tr("Voicemail"), target);
        });

        vb_status.set_child(Some(&vb_call_btn));
        voicebox_view.append(&vb_status);

        let vb_list_box = gtk::ListBox::new();
        vb_list_box.set_selection_mode(gtk::SelectionMode::None);
        vb_list_box.add_css_class("boxed-list");
        vb_list_box.set_visible(false);
        voicebox_view.append(&vb_list_box);

        vb_clamp.set_child(Some(&voicebox_view));
        vb_scroll.set_child(Some(&vb_clamp));
        content_stack.add_named(&vb_scroll, Some("voicebox"));

        let apply_provider_caps: Rc<dyn Fn(crate::swyx_bridge::ProviderCapabilities)> = {
            let caps_cell = provider_caps.clone();
            let sb_apply = sidebar_comps.apply_capabilities.clone();
            let c_rel = contacts_view_comps.reload.clone();
            let j_rel = journal_view_comps.reload.clone();
            let tray_h = tray_handle.clone();
            let vb_st = vb_status.clone();
            let vb_lb = vb_list_box.clone();
            Rc::new(move |caps| {
                caps_cell.set(caps);
                sb_apply(caps);
                if let Some(ref h) = *tray_h.borrow() {
                    let pbx_pres = caps.pbx_presence;
                    h.update(move |t| {
                        t.pbx_presence = pbx_pres;
                    });
                }
                if !caps.voicemail_list && !vb_lb.is_visible() {
                    vb_st.set_title(&crate::i18n::tr("Voicemail"));
                    vb_st.set_description(Some(&crate::i18n::tr(
                        "Call your voicemail box, or configure a custom voicemail number in Preferences → Advanced.",
                    )));
                }
                c_rel();
                j_rel();
            })
        };
        apply_provider_caps(initial_caps);

        // 5.4 Page: In-Call (Full Flush View)
        content_stack.add_named(&incall_comps.container, Some("incall"));

        content_box.append(&content_stack);

        // 6. NavigationSplitView Pages
        sidebar_toasts.set_child(Some(&sidebar_comps.root));
        let sidebar_nav_page = adw::NavigationPage::builder()
            .child(&sidebar_toasts)
            .title("Deskphone")
            .build();

        let content_click = gtk::GestureClick::new();
        content_click.set_propagation_phase(gtk::PropagationPhase::Capture);
        let auto_dismiss_content = auto_dismiss_holder.clone();
        content_click.connect_pressed(move |_, _, _, _| {
            if let Some(d) = auto_dismiss_content.borrow().as_ref() {
                d();
            }
        });
        content_box.add_controller(content_click);

        split_view.set_sidebar(Some(&sidebar_nav_page));
        split_view.set_content(Some(&content_nav_page));
        split_view.set_hexpand(true);
        split_view.set_vexpand(true);

        // 7. Live 1-Second Timer Tick (active Line 1 & up to MAX_HELD_CALLS held lines)
        let timer_lbl_i = incall_comps.timer_label.clone();
        let timer_lbl_s = active_call_bar.timer_label.clone();
        let update_held_timers_i = incall_comps.update_held_timers.clone();
        let act_timer = active_call.clone();
        let hld_timer = held_calls.clone();

        let mobile_ref_timer = mobile_strip_refresh_holder.clone();

        glib::timeout_add_local(Duration::from_secs(1), move || {
            let mut act_ticked = false;
            {
                let mut act = act_timer.borrow_mut();
                if let Some(call) = act.as_mut() {
                    act_ticked = true;
                    call.duration_secs += 1;
                    let mins = call.duration_secs / 60;
                    let secs = call.duration_secs % 60;
                    let t_str = format!("{:02}:{:02}", mins, secs);
                    timer_lbl_i.set_text(&t_str);
                    timer_lbl_s.set_text(&t_str);
                }
            }
            {
                let mut hld = hld_timer.borrow_mut();
                if !hld.is_empty() {
                    for held in hld.iter_mut() {
                        held.duration_secs += 1;
                    }
                    update_held_timers_i(&hld);
                    if !act_ticked {
                        if let Some(ref f) = *mobile_ref_timer.borrow() {
                            f();
                        }
                    }
                }
            }
            glib::ControlFlow::Continue
        });

        // Outer 3-pane container: NavigationSplitView (left + middle) plus a dedicated
        // right-hand Speed Dial utility pane shown on wide desktop windows (>= 850px)
        // whenever the user has Speed Dial favorites. Direct visibility toggle avoids
        // resize-drag jitter across the 850px breakpoint.
        let outer_box = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        outer_box.set_hexpand(true);
        outer_box.set_vexpand(true);
        outer_box.append(&split_view);

        sidebar_comps.speed_dial_pane.set_hexpand_set(true);
        sidebar_comps.speed_dial_pane.set_hexpand(false);

        let right_pane_wrap = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        right_pane_wrap.set_hexpand_set(true);
        right_pane_wrap.set_hexpand(false);
        right_pane_wrap.set_vexpand(true);
        right_pane_wrap.set_visible(false);
        right_pane_wrap.append(&sidebar_comps.speed_dial_pane);
        outer_box.append(&right_pane_wrap);

        // Keep the sidebar headerbar's window close button strictly in sync with collapsed mode
        // so it never disappears when dragging across multiple width breakpoints.
        split_view
            .bind_property("collapsed", &sidebar_comps.header_bar, "show-end-title-buttons")
            .sync_create()
            .build();

        // Avoid duplicate call controls: hide the top active-call bar while the in-call page is shown.
        {
            let refresh_dock: Rc<dyn Fn()> = {
                let cs = content_stack.clone();
                let rev = active_call_bar.revealer.clone();
                Rc::new(move || {
                    let on_incall_page = cs.visible_child_name().as_deref() == Some("incall");
                    rev.set_reveal_child(!on_incall_page);
                })
            };
            let r1 = refresh_dock.clone();
            content_stack.connect_visible_child_name_notify(move |_| r1());
            refresh_dock();
        }
        // Mobile floating call/pickup banner overlay (appears below the 48px HeaderBar in collapsed 1-pane mode
        // so incoming / waiting calls stay visible even on the root menu without shifting or clipping layout).
        let window_overlay = gtk::Overlay::new();
        window_overlay.set_hexpand(true);
        window_overlay.set_vexpand(true);
        window_overlay.set_child(Some(&outer_box));

        let mobile_banner_host = gtk::Box::new(gtk::Orientation::Vertical, 0);
        mobile_banner_host.add_css_class("mobile-banner-overlay");
        mobile_banner_host.set_valign(gtk::Align::Start);
        mobile_banner_host.set_halign(gtk::Align::Fill);
        mobile_banner_host.set_margin_top(48);
        mobile_banner_host.set_visible(false);
        window_overlay.add_overlay(&mobile_banner_host);

        let reparent_banner_box = |widget: &gtk::Widget, target: &gtk::Box| {
            let already_there = widget
                .parent()
                .is_some_and(|p| p == *target.upcast_ref::<gtk::Widget>());
            if !already_there {
                if let Some(prev_parent) = widget.parent().and_then(|p| p.downcast::<gtk::Box>().ok()) {
                    prev_parent.remove(widget);
                }
                target.append(widget);
            }
        };

        let sync_mobile_banner_visibility: Rc<dyn Fn()> = {
            let sv = split_view.clone();
            let host = mobile_banner_host.clone();
            let cb = call_banner.clone();
            let pr = pickup_revealer.clone();
            Rc::new(move || {
                // Read call_banner's own `visible` property rather than `is_visible()` because
                // GTK4 `is_visible()` returns `false` while parent `mobile_banner_host` is hidden.
                let call_want_visible = cb.property::<bool>("visible");
                let pickup_want_visible = pr.reveals_child() || pr.is_child_revealed();
                host.set_visible(sv.is_collapsed() && (call_want_visible || pickup_want_visible));
            })
        };

        let sync_banner_placement: Rc<dyn Fn(bool)> = {
            let desk_slot = desktop_banner_slot.clone();
            let mob_host = mobile_banner_host.clone();
            let cb = call_banner.clone();
            let pr = pickup_revealer.clone();
            let pb = pickup_banner.clone();
            let sync_vis = sync_mobile_banner_visibility.clone();
            Rc::new(move |collapsed: bool| {
                let target = if collapsed { &mob_host } else { &desk_slot };
                reparent_banner_box(cb.upcast_ref(), target);
                reparent_banner_box(pr.upcast_ref(), target);
                if collapsed {
                    cb.add_css_class("mobile-floating-banner");
                    pb.add_css_class("mobile-floating-banner");
                } else {
                    cb.remove_css_class("mobile-floating-banner");
                    pb.remove_css_class("mobile-floating-banner");
                }
                sync_vis();
            })
        };

        // Prevent desktop idle lock & system suspend while on an active/held call
        // (routes through org.freedesktop.portal.Inhibit automatically inside Flatpak).
        let call_inhibit_cookie: Rc<Cell<u32>> = Rc::new(Cell::new(0));
        let sync_call_inhibit: Rc<dyn Fn()> = {
            let app_inh = app.clone();
            let win_inh = window.clone();
            let act_inh = active_call.clone();
            let hld_inh = held_calls.clone();
            let cookie_inh = call_inhibit_cookie.clone();
            Rc::new(move || {
                let has_call = act_inh
                    .try_borrow()
                    .map(|a| a.is_some())
                    .unwrap_or(false)
                    || hld_inh
                        .try_borrow()
                        .map(|h| !h.is_empty())
                        .unwrap_or(false);
                let cur = cookie_inh.get();
                if has_call && cur == 0 {
                    let cookie = app_inh.inhibit(
                        Some(&win_inh),
                        gtk::ApplicationInhibitFlags::SUSPEND | gtk::ApplicationInhibitFlags::IDLE,
                        Some(&crate::i18n::tr("Active phone call")),
                    );
                    cookie_inh.set(cookie);
                } else if !has_call && cur != 0 {
                    app_inh.uninhibit(cur);
                    cookie_inh.set(0);
                }
            })
        };
        {
            let app_uninh = app.clone();
            let cookie_uninh = call_inhibit_cookie.clone();
            window.connect_destroy(move |_| {
                let c = cookie_uninh.replace(0);
                if c != 0 {
                    app_uninh.uninhibit(c);
                }
            });
        }

        // Switch held-call Swap/Merge pills to compact 34px icons in narrow / collapsed mobile mode
        // and keep the mobile-only sidebar active-call return strip & floating banners synced.
        let schedule_mobile_call_strip: Rc<dyn Fn()> = {
            let pending = Rc::new(std::cell::Cell::new(false));
            let sv = split_view.clone();
            let act_r = active_call.clone();
            let hld_r = held_calls.clone();
            let update_strip = sidebar_comps.update_mobile_call_strip.clone();
            let sync_inh = sync_call_inhibit.clone();
            Rc::new(move || {
                if pending.replace(true) {
                    return;
                }
                let p_flag = pending.clone();
                let sv = sv.clone();
                let act_r = act_r.clone();
                let hld_r = hld_r.clone();
                let update_strip = update_strip.clone();
                let sync_inh = sync_inh.clone();
                glib::idle_add_local_once(move || {
                    p_flag.set(false);
                    sync_inh();
                    let collapsed = sv.is_collapsed();
                    if let (Ok(act), Ok(hld)) = (act_r.try_borrow(), hld_r.try_borrow()) {
                        if let Some(call) = act.as_ref() {
                            let disp = if !call.caller_name.is_empty() {
                                call.caller_name.as_str()
                            } else {
                                call.extension.as_str()
                            };
                            let timer = format!("{:02}:{:02}", call.duration_secs / 60, call.duration_secs % 60);
                            (update_strip)(collapsed, Some((disp, &timer, call.is_held, hld.len())));
                        } else if let Some(held) = hld.first() {
                            let disp = if !held.caller_name.is_empty() {
                                held.caller_name.as_str()
                            } else {
                                held.extension.as_str()
                            };
                            let timer = format!("{:02}:{:02}", held.duration_secs / 60, held.duration_secs % 60);
                            (update_strip)(collapsed, Some((disp, &timer, true, hld.len().saturating_sub(1))));
                        } else {
                            (update_strip)(collapsed, None);
                        }
                    }
                });
            })
        };
        *mobile_strip_refresh_holder.borrow_mut() = Some(schedule_mobile_call_strip.clone());
        {
            let set_c1 = incall_comps.set_compact_held_actions.clone();
            let set_c2 = active_call_bar.set_compact_held_actions.clone();
            let sched_c = schedule_mobile_call_strip.clone();
            let sync_place = sync_banner_placement.clone();
            let sb_menu_btn = sidebar_comps.primary_menu_btn.clone();
            let ct_menu_btn = primary_menu_btn.clone();
            let sv_menu = split_view.clone();
            let sync_primary_menu = Rc::new(move || {
                let collapsed = sv_menu.is_collapsed();
                let on_sidebar = collapsed && !sv_menu.shows_content();
                sb_menu_btn.set_visible(collapsed);
                if on_sidebar {
                    ct_menu_btn.set_primary(false);
                    sb_menu_btn.set_primary(true);
                } else {
                    sb_menu_btn.set_primary(false);
                    ct_menu_btn.set_primary(true);
                }
            });
            let sync_menu_compact = sync_primary_menu.clone();
            let apply_compact = move |collapsed: bool| {
                set_c1(collapsed);
                set_c2(collapsed);
                sync_place(collapsed);
                sync_menu_compact();
                sched_c();
            };
            apply_compact(split_view.is_collapsed());
            split_view.connect_collapsed_notify(move |sv| {
                apply_compact(sv.is_collapsed());
            });
            let sync_menu_show = sync_primary_menu.clone();
            split_view.connect_show_content_notify(move |_| {
                sync_menu_show();
            });

            let s_vis = schedule_mobile_call_strip.clone();
            active_call_bar.container.connect_visible_notify(move |_| s_vis());
            let s_stack = schedule_mobile_call_strip.clone();
            content_stack.connect_visible_child_name_notify(move |_| s_stack());
            let s_caller = schedule_mobile_call_strip.clone();
            active_call_bar.caller_label.connect_label_notify(move |_| s_caller());
            let s_ext = schedule_mobile_call_strip.clone();
            active_call_bar.ext_label.connect_label_notify(move |_| s_ext());
            let s_timer = schedule_mobile_call_strip.clone();
            active_call_bar.timer_label.connect_label_notify(move |_| s_timer());

            let sv_cb_vis = sync_mobile_banner_visibility.clone();
            call_banner.connect_visible_notify(move |_| sv_cb_vis());
            let sv_pr_vis = sync_mobile_banner_visibility.clone();
            pickup_revealer.connect_reveal_child_notify(move |_| sv_pr_vis());
            let sv_pr_rev = sync_mobile_banner_visibility.clone();
            pickup_revealer.connect_child_revealed_notify(move |_| sv_pr_rev());
        }
        window.set_content(Some(&window_overlay));

        // 8. Responsive Breakpoints (3-Pane Wide / 2-Pane Standard / 1-Pane Mobile / Compact)
        // Breakpoint 0: Wide desktop window (>= 850px):
        // move Speed Dial out of the left sidebar into its own right-hand utility pane,
        // but only when the user actually has Speed Dial favorites (otherwise keep a clean 2-pane layout).
        let is_wide_window = Rc::new(std::cell::Cell::new(false));
        let refresh_wide_speed_dial: Rc<dyn Fn()> = {
            let is_wide = is_wide_window.clone();
            let sds = speed_dials.clone();
            let pane = right_pane_wrap.clone();
            let hdr = content_header.clone();
            let set_detached = sidebar_comps.set_speed_dial_detached.clone();
            Rc::new(move || {
                let show_right = is_wide.get() && !sds.borrow().is_empty();
                set_detached(show_right);
                pane.set_visible(show_right);
                hdr.set_show_end_title_buttons(!show_right);
            })
        };
        *refresh_wide_speed_dial_holder.borrow_mut() = Some(refresh_wide_speed_dial.clone());

        let bp_wide = adw::Breakpoint::new(adw::BreakpointCondition::parse("min-width: 850px").unwrap());
        let is_wide_on = is_wide_window.clone();
        let rw_on = refresh_wide_speed_dial.clone();
        bp_wide.connect_apply(move |_| {
            is_wide_on.set(true);
            rw_on();
        });
        let is_wide_off = is_wide_window.clone();
        let rw_off = refresh_wide_speed_dial.clone();
        bp_wide.connect_unapply(move |_| {
            is_wide_off.set(false);
            rw_off();
        });
        window.add_breakpoint(bp_wide);

        // Breakpoint 1: Below 590px collapse into single-pane mobile navigation so
        // the right content pane always stays >= 355px wide in dual-pane mode.
        let bp_mobile = adw::Breakpoint::new(adw::BreakpointCondition::parse("max-width: 590px").unwrap());
        bp_mobile.add_setter(&split_view, "collapsed", Some(&true.to_value()));
        bp_mobile.add_setter(&passive_badge, "visible", Some(&false.to_value()));
        window.add_breakpoint(bp_mobile);

        // Breakpoint 2: Very narrow / mobile window (<= 400px, including 360px phones & scaled views):
        // switch journal filter pills to crisp symbolic icons with tooltips so nothing ellipsizes.
        let bp_narrow = adw::Breakpoint::new(adw::BreakpointCondition::parse("max-width: 400px").unwrap());
        bp_narrow.add_setter(&split_view, "collapsed", Some(&true.to_value()));
        bp_narrow.add_setter(&passive_badge, "visible", Some(&false.to_value()));
        let set_compact_apply = journal_view_comps.set_compact_filters.clone();
        bp_narrow.connect_apply(move |_| set_compact_apply(true));
        let set_compact_unapply = journal_view_comps.set_compact_filters.clone();
        bp_narrow.connect_unapply(move |_| set_compact_unapply(false));
        window.add_breakpoint(bp_narrow);

        if is_demo
            && matches!(
                std::env::var("DESKPHONE_CAPTURE_VIEW").as_deref(),
                Ok("journal" | "mobile-journal" | "adaptive")
            )
        {
            split_view.set_show_content(true);
        }

        // Persist window size & maximized state (GNOME HIG) — debounced on live resize/maximize
        // and flushed immediately on close/hide. Never touches disk in `--demo` mode.
        let save_window_state: Rc<dyn Fn(&adw::ApplicationWindow)> = {
            let br_win = bridge.clone();
            Rc::new(move |w: &adw::ApplicationWindow| {
                if is_demo {
                    return;
                }
                let maximized = w.is_maximized();
                let (dw, dh) = w.default_size();
                let width = if dw > 0 { dw } else { w.width() };
                let height = if dh > 0 { dh } else { w.height() };

                let mut st = br_win.load_or_init_data();
                let mut changed = false;
                if st.window_maximized != maximized {
                    st.window_maximized = maximized;
                    changed = true;
                }
                if !maximized && width >= 360 && height >= 520 {
                    let clamped_w = width.clamp(360, 3840);
                    let clamped_h = height.clamp(520, 2160);
                    if st.window_width != clamped_w || st.window_height != clamped_h {
                        st.window_width = clamped_w;
                        st.window_height = clamped_h;
                        changed = true;
                    }
                }
                if changed {
                    br_win.save_data(&st);
                }
            })
        };

        if !is_demo {
            let debounce_id: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
            let schedule_save = {
                let db = debounce_id.clone();
                let save_fn = save_window_state.clone();
                Rc::new(move |w: &adw::ApplicationWindow| {
                    if let Some(id) = db.borrow_mut().take() {
                        id.remove();
                    }
                    let w_c = w.clone();
                    let db_c = db.clone();
                    let save_c = save_fn.clone();
                    let src = glib::timeout_add_local_once(
                        std::time::Duration::from_millis(350),
                        move || {
                            db_c.borrow_mut().take();
                            save_c(&w_c);
                        },
                    );
                    *db.borrow_mut() = Some(src);
                })
            };

            let s1 = schedule_save.clone();
            window.connect_default_width_notify(move |w| s1(w));
            let s2 = schedule_save.clone();
            window.connect_default_height_notify(move |w| s2(w));
            let s3 = schedule_save.clone();
            window.connect_maximized_notify(move |w| s3(w));
        }

        // Application Window Close Request (supports optional background mode)
        let ring_close = ringtone_player.clone();
        let bridge_close = bridge.clone();
        let fq_close = force_quit.clone();
        let save_close = save_window_state.clone();
        window.connect_close_request(move |w| {
            save_close(w);
            if !fq_close.get() && bridge_close.load_or_init_data().background_on_close {
                w.set_visible(false);
                println!("[Deskphone] Window hidden (background mode enabled).");
                return glib::Propagation::Stop;
            }
            ring_close.stop();
            println!("[Deskphone] Closing Deskphone application...");
            glib::Propagation::Proceed
        });

        let badge_journal = sidebar_comps.journal_badge.clone();

        // Calculate initial missed badge (count only genuinely unseen missed calls)
        let initial_missed = journal_entries
            .borrow()
            .iter()
            .filter(|e| e.direction == crate::models::CallDirection::Missed && !store.seen_call_ids.contains(&e.id))
            .count();
        if initial_missed > 0 {
            badge_journal.set_text(&initial_missed.to_string());
            badge_journal.set_visible(true);
        } else {
            badge_journal.set_visible(false);
        }

        // After 2 seconds on the Call Journal: mark unseen calls as seen & hide badge
        let j_timer = journal_view_comps.mark_all_seen.clone();
        let b_timer = badge_journal.clone();
        gtk::glib::timeout_add_local_once(std::time::Duration::from_secs(2), move || {
            j_timer();
            b_timer.set_visible(false);
        });


        // 9. Connect Native Softphone Engine Bridge & Event Loop (skipped in offline `--demo` or unconfigured mode)
        let (engine_tx, engine_rx) = async_channel::unbounded();
        {
            let eb_rc = engine_bridge.clone();
            let br_rc = bridge.clone();
            let tx_rc = engine_tx.clone();
            let banner_rc = conn_banner.clone();
            let spinner_rc = conn_spinner.clone();
            *reconnect_holder.borrow_mut() = Some(Rc::new(move || {
                if is_demo {
                    return;
                }
                let latest = br_rc.load_or_init_data();
                if latest.server_ip.trim().is_empty() || latest.user_name.trim().is_empty() {
                    return;
                }
                banner_rc.set_visible(true);
                banner_rc.set_button_label(None);
                banner_rc.set_title(&crate::i18n::tr("Connecting…"));
                banner_rc.remove_css_class("conn-banner-warning");
                banner_rc.remove_css_class("conn-banner-success");
                banner_rc.add_css_class("conn-banner-connecting");
                banner_rc.set_revealed(true);
                spinner_rc.set_visible(true);
                spinner_rc.start();
                eb_rc.connect(
                    crate::engine_bridge::ConnectionSettings::from_store(&latest),
                    tx_rc.clone(),
                );
            }));
        }
        if is_demo {
            // `--demo` showcase shortcuts only: simulate incoming call & colleague pickup banners
            // offline without any SIP/PBX traffic.
            let act_demo_in = gtk::gio::SimpleAction::new("demo-incoming-call", None);
            let b_av_demo = banner_avatar.clone();
            let b_name_demo = banner_name.clone();
            let b_details_demo = banner_details.clone();
            let b_banner_demo = call_banner.clone();
            let in_cid_demo = current_incoming_call_id.clone();
            let in_cname_demo = current_incoming_caller_name.clone();
            let in_cnum_demo = current_caller_number.clone();
            let act_call_demo = active_call.clone();
            let hld_calls_demo = held_calls.clone();
            let set_ans_busy_demo = set_answer_all_busy.clone();
            act_demo_in.connect_activate(move |_, _| {
                let act_info = act_call_demo
                    .borrow()
                    .as_ref()
                    .map(|c| (c.extension.clone(), c.is_connected));
                let (act_ext, act_connected) = act_info.clone().unwrap_or_default();
                let hld_exts: Vec<String> = hld_calls_demo
                    .borrow()
                    .iter()
                    .map(|h| h.extension.clone())
                    .collect();
                let (caller_name, caller_num) = [
                    ("Clara Weber", "201"),
                    ("Lukas Berger", "205"),
                    ("Maya Patel", "203"),
                    ("Jonas Lindner", "202"),
                    ("Sofia Rossi", "206"),
                ]
                .into_iter()
                .find(|(_, ext)| *ext != act_ext && !hld_exts.iter().any(|h| h == ext))
                .unwrap_or(("Sofia Rossi", "206"));
                b_av_demo.set_text(Some(&crate::ui::clean_name_for_avatar(caller_name)));
                b_av_demo.set_show_initials(true);
                b_av_demo.set_custom_image(None::<&gtk::gdk::Paintable>);
                b_name_demo.set_text(caller_name);
                let waiting = act_info.is_some();
                let prefix = if waiting {
                    crate::i18n::tr("Call waiting")
                } else {
                    crate::i18n::tr("Incoming call")
                };
                b_details_demo.set_text(&format!("{} • {}", prefix, caller_num));
                in_cid_demo.borrow_mut().clear();
                *in_cname_demo.borrow_mut() = caller_name.to_string();
                *in_cnum_demo.borrow_mut() = caller_num.to_string();
                set_ans_busy_demo(act_connected && hld_exts.len() >= MAX_HELD_CALLS);
                b_banner_demo.set_visible(true);
            });
            window.add_action(&act_demo_in);
            app.set_accels_for_action("win.demo-incoming-call", &["<Primary><Shift>i"]);

            let act_demo_pickup = gtk::gio::SimpleAction::new("demo-pickup-call", None);
            let p_av_demo = pickup_avatar.clone();
            let p_name_demo = pickup_name.clone();
            let p_details_demo = pickup_details.clone();
            let p_rev_demo = pickup_revealer.clone();
            let p_ext_demo = current_pickup_ext.clone();
            let p_cname_demo = current_pickup_name.clone();
            act_demo_pickup.connect_activate(move |_, _| {
                let colleague_name = "Clara Weber";
                let colleague_ext = "201";
                p_av_demo.set_text(Some(&crate::ui::clean_name_for_avatar(colleague_name)));
                p_av_demo.set_show_initials(true);
                p_av_demo.set_custom_image(None::<&gtk::gdk::Paintable>);
                p_name_demo.set_text(colleague_name);
                p_details_demo.set_text(&crate::i18n::trf(
                    "Ringing on {extension}{department}",
                    &[("extension", colleague_ext), ("department", " • Sales")],
                ));
                *p_ext_demo.borrow_mut() = colleague_ext.to_string();
                *p_cname_demo.borrow_mut() = colleague_name.to_string();
                p_rev_demo.set_reveal_child(!p_rev_demo.reveals_child());
            });
            window.add_action(&act_demo_pickup);
            app.set_accels_for_action("win.demo-pickup-call", &["<Primary><Shift>p"]);
        }

        if !is_demo {
            crate::portals::request_background_portal(
                engine_bridge.runtime(),
                &crate::i18n::tr("Stay reachable for incoming phone calls in the background"),
                store.autostart_on_login,
            );
            {
                let eb_auto = engine_bridge.clone();
                *autostart_toggle_holder.borrow_mut() =
                    Some(Rc::new(move |mode: crate::swyx_bridge::AutostartMode| {
                        crate::portals::set_autostart_on_login(
                            eb_auto.runtime(),
                            &crate::i18n::tr("Stay reachable for incoming phone calls in the background"),
                            mode,
                        );
                    }));
            }
            if !is_unconfigured {
                engine_bridge.connect(
                    crate::engine_bridge::ConnectionSettings::from_store(&store),
                    engine_tx.clone(),
                );
            }

            // Debounced auto-reconnect on network recovery or system wake from suspend
            let auto_rc_timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
            let schedule_auto_reconnect: Rc<dyn Fn(&'static str)> = {
                let timer_ref = auto_rc_timer.clone();
                let rc_holder = reconnect_holder.clone();
                let act_rc = active_call.clone();
                let hld_rc = held_calls.clone();
                Rc::new(move |reason: &'static str| {
                    if let Some(id) = timer_ref.borrow_mut().take() {
                        id.remove();
                    }
                    let timer_done = timer_ref.clone();
                    let rc_inner = rc_holder.clone();
                    let act_inner = act_rc.clone();
                    let hld_inner = hld_rc.clone();
                    let src = glib::timeout_add_local_once(Duration::from_millis(2500), move || {
                        timer_done.borrow_mut().take();
                        if act_inner.borrow().is_some() || !hld_inner.borrow().is_empty() {
                            return;
                        }
                        if let Some(ref rc) = *rc_inner.borrow() {
                            tracing::info!("Auto-reconnecting phone engine after {}…", reason);
                            rc();
                        }
                    });
                    *timer_ref.borrow_mut() = Some(src);
                })
            };

            let (wake_tx, wake_rx) = async_channel::unbounded::<&'static str>();
            let sched_loop = schedule_auto_reconnect.clone();
            glib::spawn_future_local(async move {
                while let Ok(reason) = wake_rx.recv().await {
                    sched_loop(reason);
                }
            });

            let net_mon = gtk::gio::NetworkMonitor::default();
            let net_was_available = Rc::new(std::cell::Cell::new(net_mon.is_network_available()));
            let net_tx = wake_tx.clone();
            net_mon.connect_network_changed(move |_, available| {
                let prev = net_was_available.replace(available);
                if available && !prev {
                    let _ = net_tx.try_send("network reconnect");
                }
            });

            let login1_proxy_holder: Rc<RefCell<Option<gtk::gio::DBusProxy>>> =
                Rc::new(RefCell::new(None));
            let login1_proxy_drop = login1_proxy_holder.clone();
            window.connect_destroy(move |_| {
                login1_proxy_drop.borrow_mut().take();
            });
            let wake_tx_clock = wake_tx.clone();
            let win_clock_weak = window.downgrade();
            glib::MainContext::default().spawn_local(async move {
                match gtk::gio::DBusProxy::for_bus_future(
                    gtk::gio::BusType::System,
                    gtk::gio::DBusProxyFlags::DO_NOT_LOAD_PROPERTIES
                        | gtk::gio::DBusProxyFlags::DO_NOT_AUTO_START,
                    None,
                    "org.freedesktop.login1",
                    "/org/freedesktop/login1",
                    "org.freedesktop.login1.Manager",
                )
                .await
                {
                    Ok(proxy) => {
                        proxy.connect_g_signal(move |_, _sender, signal_name, params| {
                            if signal_name == "PrepareForSleep"
                                && params.child_value(0).get::<bool>() == Some(false)
                            {
                                let _ = wake_tx.try_send("system resume");
                            }
                        });
                        *login1_proxy_holder.borrow_mut() = Some(proxy);
                    }
                    Err(e) => {
                        tracing::debug!("login1 PrepareForSleep monitor unavailable: {}", e);
                    }
                }
            });

            // Sandbox-safe suspend/resume detector: catches wall-clock jumps after sleep inside
            // Flatpak where the host system bus (`org.freedesktop.login1`) is unavailable.
            let prev_wall = Rc::new(Cell::new(std::time::SystemTime::now()));
            let prev_mono = Rc::new(Cell::new(std::time::Instant::now()));
            glib::timeout_add_local(Duration::from_secs(10), move || {
                if win_clock_weak.upgrade().is_none() {
                    return glib::ControlFlow::Break;
                }
                let now_wall = std::time::SystemTime::now();
                let now_mono = std::time::Instant::now();
                let old_wall = prev_wall.replace(now_wall);
                let old_mono = prev_mono.replace(now_mono);
                let wall_delta = now_wall
                    .duration_since(old_wall)
                    .map(|d| d.as_secs_f64())
                    .unwrap_or(0.0);
                let mono_delta = now_mono.saturating_duration_since(old_mono).as_secs_f64();
                if crate::models::detect_system_resume_jump(wall_delta, mono_delta) {
                    let _ = wake_tx_clock.try_send("system resume");
                }
                glib::ControlFlow::Continue
            });
        } else {
            window.remove_css_class("call-blocked");
            (sidebar_comps.set_backend_ready)(true);
            (sidebar_comps.refresh_dial_sensitivity)();
        }

        // Beim Beenden SIP-Registrierung sauber entfernen
        let eb_shutdown = engine_bridge.clone();
        app.connect_shutdown(move |_| {
            eb_shutdown.shutdown_blocking();
        });

        // GNOME "Do Not Disturb" (org.gnome.desktop.notifications::show-banners) <-> local SIP / PBX DND sync
        let dnd_settings: Rc<RefCell<Option<gtk::gio::Settings>>> = Rc::new(RefCell::new(
            gtk::gio::SettingsSchemaSource::default()
                .and_then(|src| src.lookup("org.gnome.desktop.notifications", true))
                .filter(|schema| schema.has_key("show-banners"))
                .map(|_| gtk::gio::Settings::new("org.gnome.desktop.notifications")),
        ));
        let dconf_monitor: Rc<RefCell<Option<gtk::gio::FileMonitor>>> = Rc::new(RefCell::new(None));
        {
            let dnd_drop = dnd_settings.clone();
            let mon_drop = dconf_monitor.clone();
            window.connect_destroy(move |_| {
                dnd_drop.borrow_mut().take();
                mon_drop.borrow_mut().take();
            });
        }
        let read_current_system_dnd: Rc<dyn Fn() -> Option<bool>> = {
            let dnd_s = dnd_settings.clone();
            Rc::new(move || {
                if crate::tray::is_sandboxed() {
                    crate::portals::read_system_dnd_from_dconf().or_else(|| {
                        dnd_s
                            .borrow()
                            .as_ref()
                            .map(|s| !s.boolean("show-banners"))
                    })
                } else {
                    dnd_s
                        .borrow()
                        .as_ref()
                        .map(|s| !s.boolean("show-banners"))
                        .or_else(crate::portals::read_system_dnd_from_dconf)
                }
            })
        };
        let apply_system_dnd: Rc<dyn Fn(bool)> = {
            let cur_pres = current_presence.clone();
            let pre_dnd = pre_system_dnd_presence.clone();
            let ready_ref = is_backend_ready.clone();
            let last_local = last_local_presence_change.clone();
            let sync_ui = sidebar_comps.sync_own_presence.clone();
            let tray_h = tray_handle.clone();
            let br_dnd = bridge.clone();
            let eb_dnd = engine_bridge.clone();
            Rc::new(move |dnd_active: bool| {
                if is_demo || !*ready_ref.borrow() {
                    return;
                }
                let cur = *cur_pres.borrow();
                let (next_pres_opt, next_saved) = crate::models::compute_system_dnd_transition(
                    dnd_active,
                    cur,
                    pre_dnd.get(),
                );
                pre_dnd.set(next_saved);
                if let Some(next_pres) = next_pres_opt {
                    last_local.set(Some(std::time::Instant::now()));
                    (sync_ui)(next_pres, None);
                    if let Some(ref h) = *tray_h.borrow() {
                        h.update(move |t| {
                            t.presence = next_pres;
                        });
                    }
                    let st = br_dnd.load_or_init_data();
                    if !st.passive_mode {
                        eb_dnd.set_user_presence(next_pres, st.status_text.clone());
                    }
                    tracing::info!(
                        "System Do Not Disturb {} -> presence {:?}",
                        if dnd_active { "ON" } else { "OFF" },
                        next_pres
                    );
                }
            })
        };
        if let Some(ref settings) = *dnd_settings.borrow() {
            if !crate::tray::is_sandboxed() {
                let apply_on_change = apply_system_dnd.clone();
                settings.connect_changed(Some("show-banners"), move |s, _| {
                    let dnd_active = !s.boolean("show-banners");
                    apply_on_change(dnd_active);
                });
            }
        }
        if crate::tray::is_sandboxed() || dnd_settings.borrow().is_none() {
            if let Some(dconf_path) = crate::portals::host_dconf_user_path() {
                let last_dconf_dnd =
                    Rc::new(Cell::new(crate::portals::read_system_dnd_from_dconf()));
                if let Some(dconf_dir) = dconf_path.parent() {
                    if let Ok(mon) = gtk::gio::File::for_path(dconf_dir).monitor_directory(
                        gtk::gio::FileMonitorFlags::NONE,
                        gtk::gio::Cancellable::NONE,
                    ) {
                        let last_mon = last_dconf_dnd.clone();
                        let apply_mon = apply_system_dnd.clone();
                        mon.connect_changed(move |_, file, _, event| {
                            let is_user_db = file
                                .basename()
                                .and_then(|n| n.to_str().map(|s| s == "user"))
                                .unwrap_or(true);
                            if !is_user_db
                                || !matches!(
                                    event,
                                    gtk::gio::FileMonitorEvent::Changed
                                        | gtk::gio::FileMonitorEvent::ChangesDoneHint
                                        | gtk::gio::FileMonitorEvent::Created
                                        | gtk::gio::FileMonitorEvent::MovedIn
                                        | gtk::gio::FileMonitorEvent::Renamed
                                )
                            {
                                return;
                            }
                            if let Some(dnd_active) = crate::portals::read_system_dnd_from_dconf() {
                                if last_mon.replace(Some(dnd_active)) != Some(dnd_active) {
                                    apply_mon(dnd_active);
                                }
                            }
                        });
                        *dconf_monitor.borrow_mut() = Some(mon);
                    }
                }
                let initial_meta = std::fs::metadata(&dconf_path)
                    .ok()
                    .map(|m| (m.modified().ok(), m.len()));
                let last_meta = Rc::new(RefCell::new(initial_meta));
                let last_poll_dnd = last_dconf_dnd.clone();
                let apply_poll = apply_system_dnd.clone();
                let win_weak = window.downgrade();
                glib::timeout_add_local(Duration::from_millis(1500), move || {
                    if win_weak.upgrade().is_none() {
                        return glib::ControlFlow::Break;
                    }
                    let cur_meta = std::fs::metadata(&dconf_path)
                        .ok()
                        .map(|m| (m.modified().ok(), m.len()));
                    let changed = {
                        let mut prev = last_meta.borrow_mut();
                        if *prev != cur_meta {
                            *prev = cur_meta;
                            true
                        } else {
                            false
                        }
                    };
                    if changed {
                        if let Some(dnd_active) = crate::portals::read_system_dnd_from_dconf() {
                            if last_poll_dnd.replace(Some(dnd_active)) != Some(dnd_active) {
                                apply_poll(dnd_active);
                            }
                        }
                    }
                    glib::ControlFlow::Continue
                });
            }
        }
        // Automatic Away when session screen is locked (via XDG Inhibit Portal)
        let apply_auto_away: Rc<dyn Fn(bool)> = {
            let cur_pres = current_presence.clone();
            let pre_away = pre_auto_away_presence.clone();
            let pre_dnd = pre_system_dnd_presence.clone();
            let ready_ref = is_backend_ready.clone();
            let eb_caps = engine_bridge.clone();
            let act_away = active_call.clone();
            let hld_away = held_calls.clone();
            let last_local = last_local_presence_change.clone();
            let sync_ui = sidebar_comps.sync_own_presence.clone();
            let tray_h = tray_handle.clone();
            let br_away = bridge.clone();
            let eb_away = engine_bridge.clone();
            Rc::new(move |locked: bool| {
                if is_demo || !*ready_ref.borrow() || !eb_caps.capabilities().pbx_presence {
                    return;
                }
                if locked && (act_away.borrow().is_some() || !hld_away.borrow().is_empty()) {
                    return;
                }
                let cur = *cur_pres.borrow();
                let (next_pres_opt, next_away_saved, next_dnd_saved) =
                    crate::models::compute_auto_away_transition(
                        locked,
                        cur,
                        pre_away.get(),
                        pre_dnd.get(),
                    );
                pre_away.set(next_away_saved);
                pre_dnd.set(next_dnd_saved);
                if let Some(next_pres) = next_pres_opt {
                    last_local.set(Some(std::time::Instant::now()));
                    (sync_ui)(next_pres, None);
                    if let Some(ref h) = *tray_h.borrow() {
                        h.update(move |t| {
                            t.presence = next_pres;
                        });
                    }
                    let st = br_away.load_or_init_data();
                    if !st.passive_mode {
                        eb_away.set_user_presence(next_pres, st.status_text.clone());
                    }
                    tracing::info!(
                        "Screen {} -> Auto-Away presence {:?}",
                        if locked { "locked" } else { "unlocked" },
                        next_pres
                    );
                }
            })
        };
        {
            let screensaver_rx = crate::portals::spawn_screensaver_monitor(engine_bridge.runtime());
            let locked_ref = screen_locked_state.clone();
            let apply_lock = apply_auto_away.clone();
            glib::spawn_future_local(async move {
                while let Ok(locked) = screensaver_rx.recv().await {
                    locked_ref.set(locked);
                    apply_lock(locked);
                }
            });
        }

        let is_backend_ready_eng = is_backend_ready.clone();
        let win_eng = window.clone();
        let set_br_eng = sidebar_comps.set_backend_ready.clone();
        let toast_eng = toast_overlay.clone();
        let in_cid_eng = current_incoming_call_id.clone();
        let dup_in_cids_eng = duplicate_incoming_call_ids.clone();
        let in_name_eng = current_incoming_caller_name.clone();
        let b_num_eng = current_caller_number.clone();
        let b_av_eng = banner_avatar.clone();
        let b_name_eng = banner_name.clone();
        let b_details_eng = banner_details.clone();
        let b_banner_eng = call_banner.clone();
        let app_eng = app.clone();
        let act_eng = active_call.clone();
        let hld_eng = held_calls.clone();
        let finish_ui_eng = finish_active_call_ui.clone();
        let rem_held_eng = remove_held_call_ui.clone();
        let ring_eng = ringtone_player.clone();
        let bridge_eng = bridge.clone();

        let eb_sync = engine_bridge.clone();
        let c_list_sync = contacts_list.clone();
        let c_rel_sync = contacts_view_comps.reload.clone();
        let c_pres_sync = contacts_view_comps.refresh_presence.clone();
        let j_list_sync = journal_entries.clone();
        let j_rel_sync = journal_view_comps.reload.clone();
        let j_pres_sync = journal_view_comps.refresh_presence.clone();
        let sb_dial_sens_sync = sidebar_comps.refresh_dial_sensitivity.clone();
        let chat_wins_sync = open_chat_windows.clone();
        let bridge_sync = bridge.clone();
        let b_holder_sync = badge_journal_holder.clone();

        let do_sync_voicemails = {
            let eb = eb_sync.clone();
            let vb_badge = sidebar_comps.voicemail_badge.clone();
            let vb_st = vb_status.clone();
            let vb_lb = vb_list_box.clone();
            let vb_v = voicebox_view.clone();
            let tc_vm_row = trigger_call.clone();

            Rc::new(move || {
                let eb = eb.clone();
                let vb_badge = vb_badge.clone();
                let vb_st = vb_st.clone();
                let vb_lb = vb_lb.clone();
                let vb_v = vb_v.clone();
                let tc_vm = tc_vm_row.clone();

                glib::MainContext::default().spawn_local(async move {
                    if let Ok(messages) = eb.fetch_voicemails().await {
                        if !messages.is_empty() {
                            let unread = messages.iter().filter(|m| m.is_new).count();
                            if unread > 0 {
                                vb_badge.set_text(&unread.to_string());
                                vb_badge.set_visible(true);
                                vb_st.set_title(&crate::i18n::trf("{count} new voicemail(s)", &[("count", &unread.to_string())]));
                            } else {
                                vb_badge.set_visible(false);
                                vb_st.set_title(&crate::i18n::trf("{count} saved voicemail(s)", &[("count", &messages.len().to_string())]));
                            }
                            vb_st.set_description(Some(&crate::i18n::tr("Messages stored in your voicemail inbox:")));
                            vb_v.set_valign(gtk::Align::Start);

                            while let Some(child) = vb_lb.first_child() {
                                vb_lb.remove(&child);
                            }
                            for msg in messages {
                                let caller = msg
                                    .caller_name
                                    .clone()
                                    .filter(|s| !s.is_empty())
                                    .unwrap_or_else(|| msg.caller_number.clone());
                                let formatted_ts = chrono::DateTime::parse_from_rfc3339(&msg.timestamp)
                                    .map(|dt| dt.with_timezone(&chrono::Local))
                                    .or_else(|_| {
                                        chrono::NaiveDateTime::parse_from_str(
                                            &msg.timestamp,
                                            "%Y-%m-%dT%H:%M:%S",
                                        )
                                        .or_else(|_| {
                                            chrono::NaiveDateTime::parse_from_str(
                                                &msg.timestamp,
                                                "%Y-%m-%d %H:%M:%S",
                                            )
                                        })
                                        .map(|ndt| {
                                            chrono::TimeZone::from_local_datetime(&chrono::Local, &ndt)
                                                .earliest()
                                                .unwrap_or_else(chrono::Local::now)
                                        })
                                    })
                                    .map(|dt| {
                                        format!(
                                            "{} {}",
                                            crate::models::format_locale_date(&dt),
                                            dt.format("%H:%M")
                                        )
                                    })
                                    .unwrap_or_else(|_| msg.timestamp.clone());
                                let sub = crate::i18n::trf(
                                    "{number} • {time} ({seconds}s)",
                                    &[
                                        ("number", &msg.caller_number),
                                        ("time", &formatted_ts),
                                        ("seconds", &msg.duration_seconds.to_string()),
                                    ],
                                );
                                let row = adw::ActionRow::builder()
                                    .title(&caller)
                                    .subtitle(&sub)
                                    .build();
                                let cb_btn = gtk::Button::from_icon_name("call-start-symbolic");
                                cb_btn.add_css_class("flat");
                                cb_btn.set_valign(gtk::Align::Center);
                                cb_btn.set_tooltip_text(Some(&crate::i18n::tr("Call Back")));
                                let num = msg.caller_number.clone();
                                let name = caller.clone();
                                let tc = tc_vm.clone();
                                cb_btn.connect_clicked(move |_| {
                                    if !num.is_empty() {
                                        tc(name.clone(), num.clone());
                                    }
                                });
                                row.add_suffix(&cb_btn);
                                vb_lb.append(&row);
                            }
                            vb_lb.set_visible(true);
                        }
                    }
                });
            })
        };

        let last_journal_sync = Rc::new(std::cell::Cell::new(std::time::Instant::now()));
        let last_contacts_sync = Rc::new(std::cell::Cell::new(std::time::Instant::now()));

        let do_sync_call_forwarding: Rc<dyn Fn()> = {
            let eb = eb_sync.clone();
            let br = bridge_sync.clone();
            let sync_fwd = sidebar_comps.sync_call_forwarding.clone();
            let last_fwd = last_local_fwd_change.clone();
            let fwd_in_flight = Rc::new(Cell::new(false));
            Rc::new(move || {
                if is_demo || fwd_in_flight.get() {
                    return;
                }
                fwd_in_flight.set(true);
                let in_flight_done = fwd_in_flight.clone();
                let eb = eb.clone();
                let br = br.clone();
                let sync_fwd = sync_fwd.clone();
                let last_fwd = last_fwd.clone();
                glib::MainContext::default().spawn_local(async move {
                    if let Ok(Some((enabled, target))) = eb.fetch_call_forwarding().await {
                        let recent_local = last_fwd
                            .get()
                            .is_some_and(|t| t.elapsed() < Duration::from_secs(8));
                        if !recent_local {
                            let target_arg = if !target.is_empty() || enabled {
                                Some(target.as_str())
                            } else {
                                None
                            };
                            (sync_fwd)(enabled, target_arg);
                            let mut st = br.load_or_init_data();
                            let mut dirty = false;
                            if st.forward_enabled != enabled {
                                st.forward_enabled = enabled;
                                dirty = true;
                            }
                            if !target.is_empty() && st.forward_number != target {
                                st.forward_number = target;
                                dirty = true;
                            }
                            if dirty {
                                br.save_data(&st);
                            }
                        }
                    }
                    in_flight_done.set(false);
                });
            })
        };

        let do_sync_journal = {
            let eb = eb_sync.clone();
            let j_list = j_list_sync.clone();
            let bridge = bridge_sync.clone();
            let j_rel = j_rel_sync.clone();
            let b_holder = b_holder_sync.clone();
            let last_j = last_journal_sync.clone();

            Rc::new(move || {
                last_j.set(std::time::Instant::now());
                let eb = eb.clone();
                let j_list = j_list.clone();
                let bridge = bridge.clone();
                let j_rel = j_rel.clone();
                let b_holder = b_holder.clone();

                glib::MainContext::default().spawn_local(async move {
                    if let Ok(journal) = eb.fetch_journal().await {
                        if !journal.is_empty() {
                            let changed = {
                                let cur = j_list.borrow();
                                *cur != journal
                            };
                            if changed {
                                *j_list.borrow_mut() = journal.clone();
                                let mut st = bridge.load_or_init_data();
                                st.journal = journal;
                                bridge.save_data(&st);
                                j_rel();

                                let missed = j_list
                                    .borrow()
                                    .iter()
                                    .filter(|e| e.direction == crate::models::CallDirection::Missed && !st.seen_call_ids.contains(&e.id))
                                    .count();
                                if let Some(b) = b_holder.borrow().as_ref() {
                                    if missed > 0 {
                                        b.set_text(&missed.to_string());
                                        b.set_visible(true);
                                    } else {
                                        b.set_visible(false);
                                    }
                                }
                            }
                        }
                    }
                });
            })
        };

        let do_sync_contacts = {
            let eb = eb_sync.clone();
            let c_list = c_list_sync.clone();
            let sd_sync = speed_dials.clone();
            let bridge = bridge_sync.clone();
            let c_rel = c_rel_sync.clone();
            let c_pres = c_pres_sync.clone();
            let j_rel = j_rel_sync.clone();
            let j_pres = j_pres_sync.clone();
            let hk_rel = sidebar_reload_hotkeys_holder.clone();
            let hk_pres = sidebar_comps.refresh_hotkeys_presence.clone();
            let sb_sens = sb_dial_sens_sync.clone();
            let chat_wins = chat_wins_sync.clone();
            let p_rev = pickup_revealer.clone();
            let p_av = pickup_avatar.clone();
            let p_name = pickup_name.clone();
            let p_details = pickup_details.clone();
            let p_ext = current_pickup_ext.clone();
            let p_cname = current_pickup_name.clone();
            let in_flight = Rc::new(std::cell::Cell::new(false));
            let last_c = last_contacts_sync.clone();
            let avatar_dl_attempted: Rc<RefCell<std::collections::HashSet<String>>> =
                Rc::new(RefCell::new(std::collections::HashSet::new()));
            let sync_own_pres_sc = sidebar_comps.sync_own_presence.clone();
            let sync_fwd_sc = sidebar_comps.sync_call_forwarding.clone();
            let do_sync_fwd_sc = do_sync_call_forwarding.clone();
            let cur_pres_sc = current_presence.clone();
            let tray_h_sc = tray_handle.clone();
            let reg_acc_sc = registered_account.clone();
            let act_sc = active_call.clone();
            let held_sc = held_calls.clone();
            let pre_dnd_sc = pre_system_dnd_presence.clone();
            let pre_away_sc = pre_auto_away_presence.clone();
            let last_pres_sc = last_local_presence_change.clone();
            let last_fwd_sc = last_local_fwd_change.clone();

            Rc::new(move || {
                if in_flight.get() {
                    return;
                }
                last_c.set(std::time::Instant::now());
                in_flight.set(true);
                let in_flight_done = in_flight.clone();
                let av_attempted = avatar_dl_attempted.clone();
                let eb = eb.clone();
                let c_list = c_list.clone();
                let sd_sync = sd_sync.clone();
                let bridge = bridge.clone();
                let c_rel = c_rel.clone();
                let c_pres = c_pres.clone();
                let j_rel = j_rel.clone();
                let j_pres = j_pres.clone();
                let hk_rel = hk_rel.clone();
                let hk_pres = hk_pres.clone();
                let sb_sens = sb_sens.clone();
                let chat_wins = chat_wins.clone();
                let p_rev = p_rev.clone();
                let p_av = p_av.clone();
                let p_name = p_name.clone();
                let p_details = p_details.clone();
                let p_ext = p_ext.clone();
                let p_cname = p_cname.clone();
                let sync_own_pres_sc = sync_own_pres_sc.clone();
                let sync_fwd_sc = sync_fwd_sc.clone();
                let do_sync_fwd_sc = do_sync_fwd_sc.clone();
                let cur_pres_sc = cur_pres_sc.clone();
                let tray_h_sc = tray_h_sc.clone();
                let reg_acc_sc = reg_acc_sc.clone();
                let act_sc = act_sc.clone();
                let held_sc = held_sc.clone();
                let pre_dnd_sc = pre_dnd_sc.clone();
                let pre_away_sc = pre_away_sc.clone();
                let last_pres_sc = last_pres_sc.clone();
                let last_fwd_sc = last_fwd_sc.clone();

                glib::MainContext::default().spawn_local(async move {
                    if let Ok(phonebook) = eb.fetch_phonebook().await {
                        if !phonebook.is_empty() {
                            let prev_len = c_list.borrow().len();
                            let mut current = c_list.borrow().clone();
                            let mut seen_ids = std::collections::HashSet::new();
                            current.retain(|c| {
                                let keep = !c.name.starts_with("My Extention")
                                    && !c.name.starts_with("My Extension")
                                    && c.id != "1"
                                    && c.id != "2"
                                    && c.id != "3"
                                    && c.id != "4"
                                    && c.id != "5"
                                    && !c.id.starts_with("core-pb-");
                                if !keep {
                                    return false;
                                }
                                if c.id.starts_with("swyx-") {
                                    seen_ids.insert(c.id.clone())
                                } else {
                                    true
                                }
                            });
                            let mut structure_changed = current.len() != prev_len;
                            let mut presence_changed = false;
                            for nc in phonebook {
                                let is_live_employee = nc.id.starts_with("swyx-");
                                if is_live_employee {
                                    let existing_pos = current
                                        .iter()
                                        .position(|c| c.id == nc.id)
                                        .or_else(|| {
                                            if !nc.extension.is_empty() {
                                                current.iter().position(|c| c.extension == nc.extension)
                                            } else {
                                                None
                                            }
                                        });
                                    if let Some(pos) = existing_pos {
                                        let existing = &mut current[pos];
                                        if existing.id != nc.id
                                            || existing.name != nc.name
                                            || (!nc.department.is_empty() && existing.department != nc.department)
                                            || (!nc.phone.is_empty() && existing.phone != nc.phone)
                                            || existing.avatar_file_id != nc.avatar_file_id
                                        {
                                            existing.id = nc.id;
                                            existing.name = nc.name;
                                            if !nc.phone.is_empty() {
                                                existing.phone = nc.phone;
                                            }
                                            if !nc.department.is_empty() {
                                                existing.department = nc.department;
                                            }
                                            existing.avatar_file_id = nc.avatar_file_id;
                                            structure_changed = true;
                                        }
                                        if existing.presence != nc.presence
                                            || existing.status_text != nc.status_text
                                            || existing.forwarding_enabled != nc.forwarding_enabled
                                        {
                                            existing.presence = nc.presence;
                                            existing.status_text = nc.status_text;
                                            existing.forwarding_enabled = nc.forwarding_enabled;
                                            presence_changed = true;
                                        }
                                        existing.swyx_state_code = nc.swyx_state_code;
                                    } else {
                                        current.push(nc);
                                        structure_changed = true;
                                    }
                                } else {
                                    // Static phonebook entries (pb-*) must never overwrite live Swyx employees or their presence
                                    let matches_employee = !nc.extension.is_empty()
                                        && current.iter().any(|c| c.id.starts_with("swyx-") && c.extension == nc.extension);
                                    if matches_employee {
                                        continue;
                                    }
                                    if let Some(existing) = current.iter_mut().find(|c| {
                                        !c.id.starts_with("swyx-")
                                            && (c.id == nc.id
                                                || (!nc.extension.is_empty() && c.extension == nc.extension))
                                    }) {
                                        if existing.name != nc.name
                                            || (!nc.phone.is_empty() && existing.phone != nc.phone)
                                        {
                                            existing.name = nc.name;
                                            if !nc.phone.is_empty() {
                                                existing.phone = nc.phone;
                                            }
                                            structure_changed = true;
                                        }
                                    } else {
                                        current.push(nc);
                                        structure_changed = true;
                                    }
                                }
                            }
                            if structure_changed || presence_changed {
                                current.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
                                *c_list.borrow_mut() = current.clone();

                                // Keep SpeedDial states synced so restarts do not display stale presence
                                {
                                    let mut sds = sd_sync.borrow_mut();
                                    for sd in sds.iter_mut() {
                                        let tid = format!("swyx-{}", sd.entity_id);
                                        if let Some(c) = current.iter().find(|c| {
                                            (sd.entity_id > 0 && c.id == tid)
                                                || (!sd.number.is_empty() && c.extension == sd.number)
                                        }) {
                                            sd.state = c.presence.to_swyx_clmgr_state();
                                        }
                                    }
                                }

                                let mut st = bridge.load_or_init_data();
                                st.contacts = current
                                    .iter()
                                    .filter(|c| !c.id.starts_with(crate::gnome_contacts::EDS_ID_PREFIX))
                                    .cloned()
                                    .collect();
                                st.speed_dials = sd_sync.borrow().clone();
                                bridge.save_data(&st);

                                if structure_changed {
                                    c_rel();
                                    j_rel();
                                    if let Some(ref r) = *hk_rel.borrow() {
                                        r();
                                    }
                                } else {
                                    c_pres();
                                    j_pres();
                                    hk_pres();
                                }
                                sb_sens();

                                // Live-update open chat windows as well
                                let wins = chat_wins.borrow();
                                for c in &current {
                                    let ext_key = if !c.extension.trim().is_empty() {
                                        c.extension.trim()
                                    } else {
                                        c.phone.trim()
                                    };
                                    if let Some(handle) = wins.get(ext_key) {
                                        (handle.update_presence)(c.presence);
                                    }
                                }
                            }

                            // Bidirectional sync of own presence, status note & call forwarding from Swyx server
                            if !is_demo {
                                let mut st = bridge.load_or_init_data();
                                let own_ext = {
                                    let r = reg_acc_sc.borrow();
                                    if !r.trim().is_empty() {
                                        r.trim().to_string()
                                    } else {
                                        st.extension.trim().to_string()
                                    }
                                };
                                let own_id = if st.user_id > 0 {
                                    Some(format!("swyx-{}", st.user_id))
                                } else {
                                    None
                                };
                                if let Some(own) = current.iter().find(|c| {
                                    c.id.starts_with("swyx-")
                                        && (own_id.as_deref() == Some(c.id.as_str())
                                            || (!own_ext.is_empty() && c.extension == own_ext))
                                }) {
                                    let recent_pres_local = last_pres_sc
                                        .get()
                                        .is_some_and(|t| t.elapsed() < Duration::from_secs(8));
                                    let in_call =
                                        act_sc.borrow().is_some() || !held_sc.borrow().is_empty();
                                    if !recent_pres_local
                                        && !in_call
                                        && pre_dnd_sc.get().is_none()
                                        && pre_away_sc.get().is_none()
                                    {
                                        let cur_pres = *cur_pres_sc.borrow();
                                        let server_pres = own
                                            .swyx_state_code
                                            .and_then(crate::models::PresenceState::swyx_state_code_to_manual_presence);
                                        let target_pres = server_pres.unwrap_or(cur_pres);
                                        let server_note =
                                            own.status_text.as_deref().unwrap_or("").trim();
                                        let pres_differs = target_pres != cur_pres;
                                        let note_differs = server_note != st.status_text.trim();
                                        if pres_differs || note_differs {
                                            (sync_own_pres_sc)(target_pres, Some(server_note));
                                            if pres_differs {
                                                if let Some(ref h) = *tray_h_sc.borrow() {
                                                    h.update(move |t| {
                                                        t.presence = target_pres;
                                                    });
                                                }
                                                let eb_dnd_sync = eb.clone();
                                                let dnd_flag = target_pres == PresenceState::Busy;
                                                glib::MainContext::default().spawn_local(async move {
                                                    eb_dnd_sync.set_dnd(dnd_flag).await;
                                                });
                                            }
                                            if note_differs {
                                                st.status_text = server_note.to_string();
                                                bridge.save_data(&st);
                                            }
                                        }
                                    }

                                    let recent_fwd_local = last_fwd_sc
                                        .get()
                                        .is_some_and(|t| t.elapsed() < Duration::from_secs(8));
                                    if !recent_fwd_local
                                        && own.forwarding_enabled != st.forward_enabled
                                    {
                                        let enabled = own.forwarding_enabled;
                                        st.forward_enabled = enabled;
                                        bridge.save_data(&st);
                                        (sync_fwd_sc)(enabled, None);
                                        if enabled {
                                            do_sync_fwd_sc();
                                        }
                                    }
                                }
                            }

                            // Asynchronously fetch and cache missing Swyx profile photos (Bitmap.FileId) in background
                            let mut pending_avatars: Vec<(crate::models::Contact, String)> = Vec::new();
                            let mut preloaded_any = false;
                            for c in &current {
                                if let Some(ref fid) = c.avatar_file_id {
                                    if crate::ui::get_contact_photo(&c.name).is_some() {
                                        continue;
                                    }
                                    if crate::ui::has_avatar_file_on_disk(fid) {
                                        if crate::ui::preload_cached_contact_photo(c) {
                                            preloaded_any = true;
                                        }
                                    } else if av_attempted.borrow_mut().insert(fid.clone()) {
                                        pending_avatars.push((c.clone(), fid.clone()));
                                    }
                                }
                            }
                            if preloaded_any {
                                c_rel();
                                j_rel();
                            }
                            if !pending_avatars.is_empty() {
                                let eb_av = eb.clone();
                                let c_rel_av = c_rel.clone();
                                let j_rel_av = j_rel.clone();
                                glib::MainContext::default().spawn_local(async move {
                                    let mut downloaded = 0usize;
                                    for (contact, fid) in pending_avatars {
                                        if let Ok(Some(bytes)) = eb_av.fetch_avatar_bytes(&fid).await {
                                            if crate::ui::store_contact_photo_bytes(&contact, &fid, &bytes).is_some() {
                                                downloaded += 1;
                                            }
                                        }
                                    }
                                    if downloaded > 0 {
                                        println!(
                                            "[Deskphone] Loaded {} colleague avatar(s) from Swyx server.",
                                            downloaded
                                        );
                                        c_rel_av();
                                        j_rel_av();
                                    }
                                });
                            }

                            // Group colleague call pickup banner signaling
                            let own_ext = bridge.load_or_init_data().extension;
                            let sds_now = sd_sync.borrow();
                            // Prioritize colleagues from speed dials / favorites
                            let ringing_fav = sds_now.iter().find_map(|sd| {
                                current.iter().find(|c| {
                                    c.presence == crate::models::PresenceState::Ringing
                                        && !c.extension.is_empty()
                                        && c.extension != own_ext
                                        && c.extension == sd.number
                                })
                            });
                            let ringing = ringing_fav.or_else(|| {
                                current.iter().find(|c| {
                                    c.presence == crate::models::PresenceState::Ringing
                                        && !c.extension.is_empty()
                                        && c.extension != own_ext
                                })
                            });

                            if let Some(colleague) = ringing {
                                let clean_colleague = crate::ui::sidebar::format_hotkey_display_name(
                                    &colleague.name,
                                );
                                let short_name = crate::ui::clean_name_for_avatar(&clean_colleague);
                                p_av.set_text(Some(&short_name));
                                p_av.set_custom_image(
                                    crate::ui::get_contact_photo(&colleague.name)
                                        .or_else(|| crate::ui::get_contact_photo(&colleague.extension))
                                        .as_ref(),
                                );
                                p_name.set_text(&clean_colleague);
                                let internal_lbl = crate::i18n::tr("Internal");
                                let dept = if !colleague.department.is_empty()
                                    && colleague.department != "Swyx Intern"
                                    && colleague.department != internal_lbl
                                {
                                    format!(" • {}", colleague.department)
                                } else {
                                    String::new()
                                };
                                p_details.set_text(&crate::i18n::trf(
                                    "Ringing on {extension}{department}",
                                    &[("extension", &colleague.extension), ("department", &dept)],
                                ));
                                *p_ext.borrow_mut() = colleague.extension.clone();
                                *p_cname.borrow_mut() = clean_colleague;
                                p_rev.set_reveal_child(true);
                            } else if p_rev.reveals_child() {
                                p_rev.set_reveal_child(false);
                                p_ext.borrow_mut().clear();
                                p_cname.borrow_mut().clear();
                            }
                        }
                    }
                    in_flight_done.set(false);
                });
            })
        };

        if !is_demo {
            // Adaptive background sync: SIP BLF handles sub-second Busy/Ringing LED updates on
            // speed dials, so REST polling adapts to window visibility (10s/20s/45s for contacts,
            // 45s/90s for journal; call-end & focus still sync immediately).
            let sync_j_tick = do_sync_journal.clone();
            let sync_c_tick = do_sync_contacts.clone();
            let last_j_tick = last_journal_sync.clone();
            let last_c_tick = last_contacts_sync.clone();
            let win_poll = window.clone();
            glib::timeout_add_local(Duration::from_secs(5), move || {
                let visible = win_poll.is_visible();
                let active = win_poll.is_active();
                let contacts_interval = if visible && active {
                    Duration::from_secs(10)
                } else if visible {
                    Duration::from_secs(20)
                } else {
                    Duration::from_secs(45)
                };
                let journal_interval = if visible {
                    Duration::from_secs(45)
                } else {
                    Duration::from_secs(90)
                };
                if last_c_tick.get().elapsed() >= contacts_interval {
                    sync_c_tick();
                }
                if last_j_tick.get().elapsed() >= journal_interval {
                    sync_j_tick();
                }
                glib::ControlFlow::Continue
            });

            // Instant background sync on window focus
            let sync_j_win = do_sync_journal.clone();
            let sync_c_win = do_sync_contacts.clone();
            window.connect_is_active_notify(move |w| {
                if w.is_active() {
                    sync_j_win();
                    sync_c_win();
                }
            });
        }

        let conn_banner_eng = conn_banner.clone();
        let conn_spinner_eng = conn_spinner.clone();
        let u_id_eng = sidebar_comps.update_user_identity.clone();
        let u_avatar_eng = sidebar_comps.user_avatar.clone();
        let cfg_user_name = store.user_name.clone();
        let do_sync_j_loop = do_sync_journal.clone();
        let do_sync_c_loop = do_sync_contacts.clone();
        let do_sync_vm_loop = do_sync_voicemails.clone();
        let do_sync_fwd_eng = do_sync_call_forwarding.clone();
        let apply_dnd_eng = apply_system_dnd.clone();
        let read_dnd_eng = read_current_system_dnd.clone();
        let apply_away_eng = apply_auto_away.clone();
        let locked_eng = screen_locked_state.clone();
        let sync_own_pres_eng = sidebar_comps.sync_own_presence.clone();
        let eb_own_eng = engine_bridge.clone();
        let p_rev_eng = pickup_revealer.clone();
        let vb_badge_eng = sidebar_comps.voicemail_badge.clone();
        let vb_status_eng = vb_status.clone();
        let mwi_acc_eng = mwi_account_holder.clone();
        let chat_wins_eng = open_chat_windows.clone();
        let launch_chat_eng = launch_chat.clone();
        let contacts_eng = contacts_list.clone();
        let speed_dials_eng = speed_dials.clone();
        let registered_account_eng = registered_account.clone();
        let tray_h_eng = tray_handle.clone();
        let cur_pres_eng = current_presence.clone();
        let i_ext_eng = incall_comps.caller_ext_label.clone();
        let i_timer_eng = incall_comps.timer_label.clone();
        let s_ext_eng = active_call_bar.ext_label.clone();
        let s_timer_eng = active_call_bar.timer_label.clone();
        let apply_caps_eng = apply_provider_caps.clone();
        let hk_pres_eng = sidebar_comps.refresh_hotkeys_presence.clone();
        let c_pres_eng = contacts_view_comps.refresh_presence.clone();
        let j_pres_eng = journal_view_comps.refresh_presence.clone();
        let p_av_eng = pickup_avatar.clone();
        let p_name_eng = pickup_name.clone();
        let p_details_eng = pickup_details.clone();
        let p_ext_eng = current_pickup_ext.clone();
        let p_cname_eng = current_pickup_name.clone();
        let set_ans_busy_eng = set_answer_all_busy.clone();
        let incoming_is_colleague_or_group: Rc<RefCell<Option<(String, bool)>>> =
            Rc::new(RefCell::new(None));

        glib::spawn_future_local(async move {
            while let Ok(event) = engine_rx.recv().await {
                match event {
                    SoftphoneEvent::RegistrationState { registered, account, message, .. } => {
                        println!(
                            "[EngineBridge] RegistrationState: registered={}, account={}, message={}",
                            registered, account, message
                        );
                        if registered {
                            let resolved_caps = eb_own_eng.capabilities();
                            apply_caps_eng(resolved_caps);

                            *is_backend_ready_eng.borrow_mut() = true;
                            if !account.trim().is_empty() {
                                *registered_account_eng.borrow_mut() = account.trim().to_string();
                            }
                            win_eng.remove_css_class("call-blocked");
                            (set_br_eng)(true);

                            // Banner & Spinner aktualisieren
                            conn_spinner_eng.stop();
                            conn_spinner_eng.set_visible(false);
                            conn_banner_eng.set_button_label(None);
                            conn_banner_eng.remove_css_class("conn-banner-connecting");
                            conn_banner_eng.remove_css_class("conn-banner-warning");
                            conn_banner_eng.add_css_class("conn-banner-success");
                            conn_banner_eng.set_title(&crate::i18n::trf("Connected ({account})", &[("account", &account)]));
                            conn_banner_eng.set_visible(true);
                            conn_banner_eng.set_revealed(true);

                            let cb_hide = conn_banner_eng.clone();
                            glib::timeout_add_local_once(Duration::from_millis(2000), move || {
                                cb_hide.set_revealed(false);
                                let cb_cleanup = cb_hide.clone();
                                glib::timeout_add_local_once(Duration::from_millis(350), move || {
                                    cb_cleanup.remove_css_class("conn-banner-success");
                                    cb_cleanup.remove_css_class("conn-banner-connecting");
                                    cb_cleanup.remove_css_class("conn-banner-warning");
                                    cb_cleanup.set_visible(false);
                                });
                            });

                            // Benutzerprofil in Sidebar aktualisieren (Name im Header, Durchwahl im Hover-Tooltip)
                            (u_id_eng)(None, Some(&account));
                            let cur_p = *cur_pres_eng.borrow();
                            (sync_own_pres_eng)(cur_p, None);

                            if let Some(ref h) = *tray_h_eng.borrow() {
                                h.update(move |t| {
                                    t.presence = cur_p;
                                });
                            }
                            if read_dnd_eng().unwrap_or(false) {
                                apply_dnd_eng(true);
                            }
                            if locked_eng.get() {
                                apply_away_eng(true);
                            }
                            crate::portals::set_background_status(
                                eb_own_eng.runtime(),
                                &crate::i18n::tr("Ready for incoming calls"),
                            );

                            // Native CDS Contacts, Journal, Call Forwarding & Voicemail Initial-Synchronisation
                            do_sync_j_loop();
                            do_sync_c_loop();
                            if resolved_caps.call_forwarding {
                                do_sync_fwd_eng();
                            }
                            if resolved_caps.voicemail_list {
                                do_sync_vm_loop();
                            }

                            // Subscribe standard SIP RFC 4235 BLF for speed dials (all targets on
                            // Asterisk/Generic SIP; pinned internal extensions on Swyx for fast
                            // Busy/Ringing LED updates complementing REST presence).
                            let blf_targets: Vec<String> = {
                                let own_ext = account.trim().to_string();
                                let mut sds = speed_dials_eng.borrow_mut();
                                if !resolved_caps.pbx_presence {
                                    for sd in sds.iter_mut() {
                                        sd.state = 0;
                                    }
                                }
                                sds.iter()
                                    .map(|sd| sd.number.trim().to_string())
                                    .filter(|n| {
                                        !n.is_empty()
                                            && (!resolved_caps.pbx_presence
                                                || (n != &own_ext
                                                    && crate::models::is_internal_extension(n)))
                                    })
                                    .take(if resolved_caps.pbx_presence { 16 } else { 32 })
                                    .collect()
                            };
                            if !resolved_caps.pbx_presence {
                                (hk_pres_eng)();
                            }
                            if !blf_targets.is_empty() {
                                eb_own_eng.sync_blf_subscriptions(blf_targets);
                            }

                            // Fetch own profile picture from server (only for providers supporting server avatars)
                            if resolved_caps.server_avatar {
                                let eb_own_av = eb_own_eng.clone();
                                let av_widget = u_avatar_eng.clone();
                                let own_name_alias = cfg_user_name.clone();
                                let own_ext_alias = account.clone();
                                glib::MainContext::default().spawn_local(async move {
                                    let mut aliases = Vec::new();
                                    if !own_name_alias.trim().is_empty() {
                                        aliases.push(own_name_alias);
                                    }
                                    if !own_ext_alias.trim().is_empty() {
                                        aliases.push(own_ext_alias);
                                    }
                                    match eb_own_av.fetch_own_avatar_bytes().await {
                                        Ok(Some(bytes)) => {
                                            if let Some(tex) = crate::ui::store_own_avatar_bytes(&bytes, &aliases) {
                                                av_widget.set_custom_image(Some(&tex));
                                            }
                                        }
                                        Ok(None) => {
                                            crate::ui::clear_own_avatar_cache(&aliases);
                                            av_widget.set_custom_image(None::<&gtk::gdk::Texture>);
                                        }
                                        Err(_) => {}
                                    }
                                });
                            }
                        } else {
                            let is_connecting = message.contains("Connecting")
                                || message.contains("Verbinde")
                                || message.ends_with('…');
                            if is_connecting {
                                conn_banner_eng.set_button_label(None);
                                conn_banner_eng.set_title(&message);
                            } else if !message.is_empty() {
                                *is_backend_ready_eng.borrow_mut() = false;
                                win_eng.add_css_class("call-blocked");
                                (set_br_eng)(false);

                                conn_banner_eng.set_visible(true);
                                conn_banner_eng.remove_css_class("conn-banner-connecting");
                                conn_banner_eng.remove_css_class("conn-banner-success");
                                conn_banner_eng.add_css_class("conn-banner-warning");
                                let clean_msg = message
                                    .trim_start_matches("Warning: ")
                                    .trim_start_matches("Warnung: ")
                                    .trim_start_matches("⚠️ ");
                                conn_banner_eng.set_title(clean_msg);
                                conn_banner_eng.set_button_label(Some(&crate::i18n::tr("Preferences")));
                                conn_banner_eng.set_revealed(true);
                                conn_spinner_eng.stop();
                                conn_spinner_eng.set_visible(false);
                            }
                        }
                    }
                    SoftphoneEvent::VoicemailUpdate { new_messages, old_messages, account, .. } => {
                        if let Some(acc) = account {
                            *mwi_acc_eng.borrow_mut() = Some(acc);
                        }
                        if new_messages > 0 {
                            vb_badge_eng.set_text(&new_messages.to_string());
                            vb_badge_eng.set_visible(true);
                            vb_status_eng.set_title(&crate::i18n::trf("{count} new voicemail(s)", &[("count", &new_messages.to_string())]));
                            vb_status_eng.set_description(Some(&crate::i18n::trf(
                                "{new} new and {old} saved voicemail(s) in your inbox.",
                                &[("new", &new_messages.to_string()), ("old", &old_messages.to_string())],
                            )));
                        } else {
                            vb_badge_eng.set_visible(false);
                            vb_status_eng.set_title(&crate::i18n::tr("No New Voicemails"));
                            if old_messages > 0 {
                                vb_status_eng.set_description(Some(&crate::i18n::trf(
                                    "{count} saved voicemail(s) in your inbox.",
                                    &[("count", &old_messages.to_string())],
                                )));
                            } else {
                                vb_status_eng.set_description(Some(&crate::i18n::tr("Your voicemail inbox is currently empty.")));
                            }
                        }
                        do_sync_vm_loop();
                    }
                    SoftphoneEvent::IncomingCall {
                        call_id,
                        caller_number,
                        caller_name,
                        called_number,
                        called_name,
                    } => {
                        let resolved_caller = caller_name
                            .filter(|n| !n.trim().is_empty() && n.trim() != caller_number.trim())
                            .or_else(|| {
                                contacts_eng
                                    .borrow()
                                    .iter()
                                    .find(|c| {
                                        (!c.extension.is_empty() && c.extension == caller_number)
                                            || (!c.phone.is_empty() && c.phone == caller_number)
                                    })
                                    .map(|c| {
                                        crate::ui::sidebar::format_hotkey_display_name(&c.name)
                                    })
                            });

                        let display_name = resolved_caller.unwrap_or_else(|| {
                            if !caller_number.is_empty() {
                                caller_number.clone()
                            } else {
                                crate::i18n::tr("Unknown Caller")
                            }
                        });

                        let st_in = bridge_eng.load_or_init_data();
                        let own_ext = if !st_in.extension.trim().is_empty() {
                            st_in.extension.trim().to_string()
                        } else {
                            registered_account_eng.borrow().clone()
                        };
                        let target_num = called_number.unwrap_or_default().trim().to_string();
                        let target_name = called_name.unwrap_or_default();
                        let in_active_call = act_eng.borrow().is_some();

                        let prev_in_cid = in_cid_eng.borrow().clone();
                        let prev_in_num = b_num_eng.borrow().clone();
                        if !prev_in_cid.is_empty()
                            && prev_in_cid != call_id
                            && prev_in_num == caller_number
                        {
                            let mut dups = dup_in_cids_eng.borrow_mut();
                            if !dups.contains(&prev_in_cid) {
                                dups.push(prev_in_cid);
                            }
                        }

                        *in_cid_eng.borrow_mut() = call_id.clone();
                        *in_name_eng.borrow_mut() = display_name.clone();
                        *b_num_eng.borrow_mut() = caller_number.clone();
                        let avatar_label = crate::ui::clean_name_for_avatar(&display_name);
                        b_av_eng.set_text(Some(&avatar_label));
                        b_av_eng.set_custom_image(
                            crate::ui::get_contact_photo(&display_name)
                                .or_else(|| crate::ui::get_contact_photo(&caller_number))
                                .as_ref(),
                        );
                        b_name_eng.set_text(&display_name);

                        let is_other_target = !target_num.is_empty() && !own_ext.is_empty() && target_num != own_ext;
                        let matched_colleague = if is_other_target {
                            resolve_called_colleague_name(
                                &target_num,
                                &contacts_eng.borrow(),
                                &speed_dials_eng.borrow(),
                            )
                        } else {
                            None
                        };

                        let target_name_lower = target_name.to_lowercase();
                        let has_group_keyword = [
                            "gruppe",
                            "group",
                            "abteilung",
                            "vertrieb",
                            "support",
                            "zentrale",
                            "empfang",
                            "edv",
                            "service",
                        ]
                        .iter()
                        .any(|kw| target_name_lower.contains(kw));

                        let is_group_call = matched_colleague.is_none()
                            && (has_group_keyword || is_other_target);

                        *incoming_is_colleague_or_group.borrow_mut() =
                            Some((call_id.clone(), matched_colleague.is_some() || is_group_call));

                        let num_suffix = if !caller_number.is_empty() && caller_number != display_name {
                            format!(" • {}", caller_number)
                        } else {
                            String::new()
                        };

                        let (notif_title, notif_body) = if let Some(ref colleague_name) = matched_colleague {
                            // Call is targeting a specific colleague in the same group -> show clearly & concisely
                            let detail_txt = if in_active_call {
                                crate::i18n::trf(
                                    "For {name} ({target}) • Call waiting",
                                    &[("name", colleague_name), ("target", &target_num)],
                                )
                            } else {
                                crate::i18n::trf(
                                    "For {name} ({target}){suffix}",
                                    &[("name", colleague_name), ("target", &target_num), ("suffix", &num_suffix)],
                                )
                            };
                            b_details_eng.set_text(&detail_txt);

                            let title = crate::i18n::trf(
                                "Call for {name} ({target})",
                                &[("name", colleague_name), ("target", &target_num)],
                            );
                            let body = if display_name != caller_number && !caller_number.is_empty() {
                                crate::i18n::trf(
                                    "From: {name} ({number})",
                                    &[("name", &display_name), ("number", &caller_number)],
                                )
                            } else {
                                crate::i18n::trf("From: {name}", &[("name", &display_name)])
                            };
                            (title, body)
                        } else if is_group_call {
                            let tgt_label = if !target_name.trim().is_empty() && !target_num.is_empty() {
                                format!("{} ({})", target_name.trim(), target_num)
                            } else if !target_num.is_empty() {
                                crate::i18n::trf("Group {target}", &[("target", &target_num)])
                            } else {
                                crate::i18n::tr("Group Call")
                            };
                            let detail_txt = crate::i18n::trf(
                                "For {target}{suffix}",
                                &[("target", &tgt_label), ("suffix", &num_suffix)],
                            );
                            b_details_eng.set_text(&detail_txt);

                            let title = if !target_name.trim().is_empty() && !target_num.is_empty() {
                                crate::i18n::trf(
                                    "Group Call {group} ({target}): {caller}",
                                    &[("group", target_name.trim()), ("target", &target_num), ("caller", &display_name)],
                                )
                            } else if !target_num.is_empty() {
                                crate::i18n::trf(
                                    "Group Call ({target}): {caller}",
                                    &[("target", &target_num), ("caller", &display_name)],
                                )
                            } else {
                                crate::i18n::trf("Group Call: {caller}", &[("caller", &display_name)])
                            };
                            let body = crate::i18n::trf("Number: {number}", &[("number", &caller_number)]);
                            (title, body)
                        } else {
                            let detail_txt = if in_active_call {
                                format!("{}{}", crate::i18n::tr("Call waiting"), num_suffix)
                            } else {
                                format!("{}{}", crate::i18n::tr("Incoming call"), num_suffix)
                            };
                            b_details_eng.set_text(&detail_txt);

                            let title = if in_active_call {
                                crate::i18n::trf("Call waiting: {caller}", &[("caller", &display_name)])
                            } else {
                                crate::i18n::trf("Incoming call: {caller}", &[("caller", &display_name)])
                            };
                            let body = if in_active_call {
                                crate::i18n::trf("Number: {number} • Line 1 on hold", &[("number", &caller_number)])
                            } else {
                                crate::i18n::trf("Number: {number}", &[("number", &caller_number)])
                            };
                            (title, body)
                        };

                        let all_busy = act_eng
                            .borrow()
                            .as_ref()
                            .is_some_and(|c| c.is_connected)
                            && hld_eng.borrow().len() >= MAX_HELD_CALLS;
                        set_ans_busy_eng(all_busy);
                        b_banner_eng.set_visible(true);

                        // Ringtone control: NEVER ring loudly during an active call!
                        // - Group / colleague call while on a call: silent (notification only)
                        // - Direct second incoming call (call waiting): single quiet alert tone (10%)
                        let ring_dev = st_in.audio_ring_device;
                        if in_active_call {
                            if matched_colleague.is_none() && !is_group_call {
                                ring_eng.play_call_waiting_beep(&ring_dev, st_in.ringtone_muted);
                            }
                        } else {
                            ring_eng.start(&ring_dev, st_in.ringtone_volume, st_in.ringtone_muted);
                        }

                        let notif = gtk::gio::Notification::new(&notif_title);
                        notif.set_body(Some(&notif_body));
                        notif.set_priority(gtk::gio::NotificationPriority::Urgent);
                        notif.set_icon(&gtk::gio::ThemedIcon::new("call-start-symbolic"));
                        notif.set_default_action("app.show-window");
                        notif.add_button(&crate::i18n::tr("Answer"), "app.answer-incoming-call");
                        notif.add_button(&crate::i18n::tr("Reject"), "app.reject-incoming-call");
                        app_eng.send_notification(Some("incoming-call"), &notif);

                        if let Some(ref h) = *tray_h_eng.borrow() {
                            let caller_d = display_name.clone();
                            h.update(move |t| {
                                t.has_incoming_call = true;
                                t.call_info = Some(caller_d);
                            });
                        }
                    }
                    SoftphoneEvent::CallRinging { call_id } => {
                        let ext = act_eng
                            .borrow()
                            .as_ref()
                            .filter(|c| c.id == call_id)
                            .map(|c| c.extension.clone());
                        if let Some(ext) = ext {
                            i_ext_eng.set_text(&format!("{} • {}", ext, crate::i18n::tr("Ringing…")));
                            s_ext_eng.set_text(&crate::i18n::tr("Ringing…"));
                        }
                    }
                    SoftphoneEvent::CallConnected { call_id, target_number } => {
                        ring_eng.stop();
                        b_banner_eng.set_visible(false);
                        p_rev_eng.set_reveal_child(false);
                        app_eng.withdraw_notification("incoming-call");

                        // Start counting call duration once answered
                        let ext = {
                            let mut act = act_eng.borrow_mut();
                            match act.as_mut() {
                                Some(c) if c.id == call_id => {
                                    c.duration_secs = 0;
                                    c.is_connected = true;
                                    Some(c.extension.clone())
                                }
                                _ => None,
                            }
                        };
                        if let Some(ext) = ext {
                            i_ext_eng.set_text(&ext);
                            i_timer_eng.set_text("00:00");
                            s_ext_eng.set_text("");
                            s_timer_eng.set_text("00:00");
                            set_ans_busy_eng(hld_eng.borrow().len() >= MAX_HELD_CALLS);
                        }

                        if !target_number.trim().is_empty() {
                            let toast = adw::Toast::new(&crate::i18n::trf("Call connected: {target}", &[("target", &target_number)]));
                            toast.set_timeout(2);
                            toast_eng.add_toast(toast);
                        }

                        if let Some(ref h) = *tray_h_eng.borrow() {
                            let t_num = target_number.clone();
                            h.update(move |t| {
                                t.has_incoming_call = false;
                                t.call_info = Some(t_num);
                                t.presence = PresenceState::Busy;
                            });
                        }
                    }
                    SoftphoneEvent::CallEnded { call_id, reason } => {
                        dup_in_cids_eng.borrow_mut().retain(|c| c != &call_id);
                        // Only dismiss the ringing banner if this exact call (or none) was ringing -
                        // an ending call must never hide a parallel ringing call.
                        let ringing_cid = in_cid_eng.borrow().clone();
                        if ringing_cid.is_empty() || ringing_cid == call_id {
                            ring_eng.stop();
                            b_banner_eng.set_visible(false);
                            app_eng.withdraw_notification("incoming-call");
                        }
                        p_rev_eng.set_reveal_child(false);
                        println!("[EngineBridge] CallEnded {}: {}", call_id, reason);
                        let is_colleague_or_group = {
                            let mut slot = incoming_is_colleague_or_group.borrow_mut();
                            if slot.as_ref().is_some_and(|(cid, _)| cid == &call_id) {
                                slot.take().map(|(_, flag)| flag).unwrap_or(false)
                            } else {
                                false
                            }
                        };
                        let matching = {
                            let cur = act_eng.borrow();
                            cur.as_ref().map(|c| c.id == call_id).unwrap_or(false)
                        };
                        let matching_held_name = {
                            let cur_h = hld_eng.borrow();
                            cur_h
                                .iter()
                                .find(|h| h.id == call_id)
                                .map(|h| h.caller_name.clone())
                        };
                        if matching {
                            let normal_end = reason == "User hangup"
                                || reason.starts_with("Transferred")
                                || reason.starts_with("Attended")
                                || reason.starts_with("Deflected");
                            let msg = if reason == "Remote party hung up" {
                                Some(crate::i18n::tr("Remote party hung up"))
                            } else if !normal_end {
                                Some(reason.clone())
                            } else {
                                None
                            };
                            if let Some(m) = msg {
                                let toast = adw::Toast::new(&m);
                                toast.set_timeout(4);
                                toast_eng.add_toast(toast);
                            }
                            finish_ui_eng();
                        } else if let Some(h_name) = matching_held_name {
                            rem_held_eng(&call_id);
                            if !reason.starts_with("Attended") && !reason.starts_with("Transferred") {
                                let toast = adw::Toast::new(&crate::i18n::trf(
                                    "Held call ({name}) ended",
                                    &[("name", &h_name)],
                                ));
                                toast.set_timeout(3);
                                toast_eng.add_toast(toast);
                            }
                        } else {
                            let is_ringing_call = *in_cid_eng.borrow() == call_id;
                            let missed_name = in_name_eng.borrow().clone();
                            if is_ringing_call && !missed_name.is_empty() {
                                in_name_eng.borrow_mut().clear();
                                in_cid_eng.borrow_mut().clear();
                                if !is_colleague_or_group {
                                    let text = if reason == "Answered elsewhere" {
                                        crate::i18n::trf(
                                            "Call from {caller} was answered elsewhere",
                                            &[("caller", &missed_name)],
                                        )
                                    } else {
                                        crate::i18n::trf(
                                            "Missed call from {caller}",
                                            &[("caller", &missed_name)],
                                        )
                                    };
                                    let toast = adw::Toast::new(&text);
                                    toast.set_timeout(3);
                                    toast_eng.add_toast(toast);
                                }
                            }
                        }

                        if act_eng.borrow().is_none() && hld_eng.borrow().is_empty() {
                            if let Some(ref h) = *tray_h_eng.borrow() {
                                let p = *cur_pres_eng.borrow();
                                h.update(move |t| {
                                    t.has_incoming_call = false;
                                    t.call_info = None;
                                    t.presence = p;
                                });
                            }
                        }

                        let sync_j_end = do_sync_j_loop.clone();
                        let sync_vm_end = do_sync_vm_loop.clone();
                        glib::timeout_add_local_once(Duration::from_millis(1500), move || {
                            sync_j_end();
                            sync_vm_end();
                        });
                    }
                    SoftphoneEvent::Dtmf { digit, .. } => {
                        println!("[EngineBridge] DTMF-Ton '{}' gesendet/empfangen", digit);
                    }
                    SoftphoneEvent::ChatMessageReceived { from, message, .. } => {
                        let trimmed_msg = message.trim();
                        if trimmed_msg.is_empty()
                            || trimmed_msg.starts_with("<?xml")
                            || trimmed_msg.starts_with("<messages")
                        {
                            continue;
                        }
                        let (parsed_name, parsed_ext) = if let Some(idx) = from.rfind('(') {
                            let name_part = from[..idx].trim().to_string();
                            let ext_part = from[idx + 1..].trim_end_matches(')').trim().to_string();
                            (name_part, ext_part)
                        } else {
                            let trimmed = from.trim().to_string();
                            (trimmed.clone(), trimmed)
                        };

                        let contact = contacts_eng
                            .borrow()
                            .iter()
                            .find(|c| {
                                (!parsed_ext.is_empty()
                                    && (c.extension == parsed_ext
                                        || c.phone == parsed_ext
                                        || c.id == parsed_ext
                                        || c.id == format!("swyx-{}", parsed_ext)))
                                    || (!parsed_name.is_empty()
                                        && (c.name == parsed_name
                                            || c.id == parsed_name
                                            || c.id == format!("swyx-{}", parsed_name)))
                            })
                            .cloned()
                            .unwrap_or_else(|| {
                                let fallback_id = if parsed_name.starts_with("swyx-") {
                                    parsed_name.clone()
                                } else if parsed_ext.starts_with("swyx-") {
                                    parsed_ext.clone()
                                } else {
                                    format!("chat-{}", parsed_ext)
                                };
                                crate::models::Contact {
                                    id: fallback_id,
                                    name: if parsed_name.is_empty() || parsed_name.starts_with("swyx-") {
                                        parsed_ext.clone()
                                    } else {
                                        parsed_name
                                    },
                                    extension: parsed_ext.clone(),
                                    department: "Swyx Messenger".into(),
                                    presence: crate::models::PresenceState::Available,
                                    phone: parsed_ext.clone(),
                                    extra_phones: Vec::new(),
                                    status_text: None,
                                    forwarding_enabled: false,
                                    avatar_file_id: None,
                                    swyx_state_code: None,
                                }
                            });

                        let ext_key = if !contact.extension.trim().is_empty() {
                            contact.extension.trim().to_string()
                        } else {
                            contact.phone.trim().to_string()
                        };

                        launch_chat_eng(contact.clone());

                        if let Some(handle) = chat_wins_eng.borrow().get(&ext_key) {
                            (handle.receive_message)(contact.name.clone(), message.clone());
                        }

                        let notif = gtk::gio::Notification::new(&crate::i18n::trf("Message from {name}", &[("name", &contact.name)]));
                        notif.set_body(Some(&message));
                        notif.set_icon(&gtk::gio::ThemedIcon::new("user-available-symbolic"));
                        notif.set_default_action("app.show-window");
                        app_eng.send_notification(Some("incoming-chat"), &notif);
                    }
                    SoftphoneEvent::BlfUpdate {
                        extension,
                        status,
                        remote_caller,
                    } => {
                        let new_pres = match status.as_str() {
                            "Available" => PresenceState::Available,
                            "Busy" => PresenceState::Busy,
                            "Ringing" => PresenceState::Ringing,
                            "Away" => PresenceState::Away,
                            _ => PresenceState::LoggedOut,
                        };
                        if eb_own_eng.capabilities().pbx_presence {
                            let ext_trimmed = extension.trim();
                            let mut changed = false;
                            let mut contact_pres: Option<PresenceState> = None;
                            {
                                let mut contacts = contacts_eng.borrow_mut();
                                for c in contacts.iter_mut() {
                                    if c.extension.trim() == ext_trimmed
                                        || c.phone.trim() == ext_trimmed
                                    {
                                        let merged = merge_swyx_blf_presence(c.presence, new_pres);
                                        if merged != c.presence {
                                            c.presence = merged;
                                            changed = true;
                                        }
                                        if contact_pres.is_none() {
                                            contact_pres = Some(c.presence);
                                        }
                                    }
                                }
                            }
                            {
                                let mut sds = speed_dials_eng.borrow_mut();
                                for sd in sds.iter_mut() {
                                    if sd.number.trim() == ext_trimmed {
                                        let cur_pres = if sd.state >= 2 {
                                            PresenceState::from_swyx_clmgr_state(sd.state)
                                        } else {
                                            contact_pres.unwrap_or(PresenceState::LoggedOut)
                                        };
                                        let merged = merge_swyx_blf_presence(cur_pres, new_pres);
                                        let next_state = match merged {
                                            PresenceState::LoggedOut => 0,
                                            other => other.to_swyx_clmgr_state(),
                                        };
                                        if sd.state != next_state {
                                            sd.state = next_state;
                                            changed = true;
                                        }
                                    }
                                }
                            }
                            if changed {
                                (hk_pres_eng)();
                                (c_pres_eng)();
                                (j_pres_eng)();
                            }
                            continue;
                        }
                        let new_sd_state = match new_pres {
                            PresenceState::LoggedOut => 0,
                            other => other.to_swyx_clmgr_state(),
                        };

                        let mut colleague_name: Option<String> = None;
                        {
                            let mut sds = speed_dials_eng.borrow_mut();
                            for sd in sds.iter_mut() {
                                if sd.number.trim() == extension.trim() {
                                    sd.state = new_sd_state;
                                    if colleague_name.is_none() && !sd.name.trim().is_empty() {
                                        colleague_name = Some(sd.name.clone());
                                    }
                                }
                            }
                        }
                        {
                            let mut contacts = contacts_eng.borrow_mut();
                            for c in contacts.iter_mut() {
                                if c.extension.trim() == extension.trim()
                                    || c.phone.trim() == extension.trim()
                                {
                                    c.presence = new_pres;
                                    if colleague_name.is_none() && !c.name.trim().is_empty() {
                                        colleague_name = Some(c.name.clone());
                                    }
                                }
                            }
                        }

                        (hk_pres_eng)();
                        (c_pres_eng)();
                        (j_pres_eng)();

                        // Show 1-click Call Pickup banner when a monitored colleague rings via RFC 4235 BLF
                        let own_ext = registered_account_eng.borrow().clone();
                        if new_pres == PresenceState::Ringing
                            && !extension.is_empty()
                            && extension != own_ext
                        {
                            let display_colleague = colleague_name
                                .as_deref()
                                .map(crate::ui::sidebar::format_hotkey_display_name)
                                .unwrap_or_else(|| extension.clone());
                            let short_name = crate::ui::clean_name_for_avatar(&display_colleague);
                            p_av_eng.set_text(Some(&short_name));
                            p_av_eng.set_custom_image(
                                crate::ui::get_contact_photo(&display_colleague)
                                    .or_else(|| crate::ui::get_contact_photo(&extension))
                                    .as_ref(),
                            );
                            p_name_eng.set_text(&display_colleague);
                            let caller_suffix = remote_caller
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(|s| format!(" • {}", s))
                                .unwrap_or_default();
                            p_details_eng.set_text(&crate::i18n::trf(
                                "Ringing on {extension}{department}",
                                &[("extension", &extension), ("department", &caller_suffix)],
                            ));
                            *p_ext_eng.borrow_mut() = extension.clone();
                            *p_cname_eng.borrow_mut() = display_colleague;
                            p_rev_eng.set_reveal_child(true);
                        } else if p_rev_eng.reveals_child() && *p_ext_eng.borrow() == extension {
                            p_rev_eng.set_reveal_child(false);
                            p_ext_eng.borrow_mut().clear();
                            p_cname_eng.borrow_mut().clear();
                        }
                    }
                    _ => {}
                }
            }
        });

        // GNOME Contacts / GNOME Online Accounts (Evolution Data Server) live read-only sync
        let do_sync_gnome_contacts: Rc<dyn Fn(bool)> = {
            let eb_gc = engine_bridge.clone();
            let c_list_gc = contacts_list.clone();
            let c_rel_gc = contacts_view_comps.reload.clone();
            let j_rel_gc = journal_view_comps.reload.clone();
            let sb_sens_gc = sidebar_comps.refresh_dial_sensitivity.clone();
            Rc::new(move |enabled: bool| {
                let eb = eb_gc.clone();
                let c_list = c_list_gc.clone();
                let c_rel = c_rel_gc.clone();
                let j_rel = j_rel_gc.clone();
                let sb_sens = sb_sens_gc.clone();
                if !enabled {
                    for c in c_list.borrow().iter() {
                        if c.id.starts_with(crate::gnome_contacts::EDS_ID_PREFIX)
                            || c.avatar_file_id
                                .as_deref()
                                .is_some_and(|fid| fid.starts_with(crate::gnome_contacts::EDS_PHOTO_PREFIX))
                        {
                            crate::ui::clear_contact_photo_cache(c);
                        }
                    }
                    let changed = crate::gnome_contacts::merge_eds_contacts(
                        &mut c_list.borrow_mut(),
                        Vec::new(),
                    );
                    if changed {
                        c_rel();
                        j_rel();
                        sb_sens();
                    }
                    return;
                }
                glib::MainContext::default().spawn_local(async move {
                    let eds_list = eb.fetch_gnome_contacts().await;
                    let changed = crate::gnome_contacts::merge_eds_contacts(
                        &mut c_list.borrow_mut(),
                        eds_list,
                    );
                    let mut photos_loaded = false;
                    for c in c_list.borrow().iter() {
                        if c.avatar_file_id
                            .as_deref()
                            .is_some_and(|fid| fid.starts_with(crate::gnome_contacts::EDS_PHOTO_PREFIX))
                            && crate::ui::preload_cached_contact_photo(c)
                        {
                            photos_loaded = true;
                        }
                    }
                    if changed || photos_loaded {
                        c_rel();
                        j_rel();
                        sb_sens();
                    }
                });
            })
        };
        *gnome_contacts_sync_holder.borrow_mut() = Some(do_sync_gnome_contacts.clone());
        if !is_demo && store.sync_gnome_contacts {
            do_sync_gnome_contacts(true);
        }

        let resync_focus = pending_contact_resync.clone();
        let do_sync_focus = do_sync_gnome_contacts.clone();
        let bridge_focus = bridge.clone();
        window.connect_is_active_notify(move |win| {
            if win.is_active() && resync_focus.replace(false) {
                if !is_demo && bridge_focus.load_or_init_data().sync_gnome_contacts {
                    let sync_fn = do_sync_focus.clone();
                    glib::timeout_add_local_once(Duration::from_millis(600), move || {
                        sync_fn(true);
                    });
                }
            }
        });

        let show_demo_journal: Rc<dyn Fn()> = {
            let sel = on_select.clone();
            let lb = sidebar_comps.list_box.clone();
            Rc::new(move || {
                if let Some(row) = lb.row_at_index(0) {
                    lb.select_row(Some(&row));
                }
                sel("journal");
            })
        };

        let populate_demo_call_state: Rc<dyn Fn(bool)> = {
            let act_c = active_call.clone();
            let hld_c = held_calls.clone();
            let sync_h = sync_held_ui.clone();
            let bar_dock = active_call_bar.container.clone();
            let bar_caller = active_call_bar.caller_label.clone();
            let bar_ext = active_call_bar.ext_label.clone();
            let bar_timer = active_call_bar.timer_label.clone();
            let name_lbl = incall_comps.caller_name_label.clone();
            let ext_lbl = incall_comps.caller_ext_label.clone();
            let timer_lbl = incall_comps.timer_label.clone();
            let sel = on_select.clone();
            Rc::new(move |with_held: bool| {
                let init_secs = if with_held { 252 } else { 1 };
                let init_timer = if with_held { "04:12" } else { "00:01" };
                *act_c.borrow_mut() = Some(ActiveCall {
                    id: "demo-call-1".into(),
                    caller_name: "Clara Weber".into(),
                    extension: "201".into(),
                    full_number: "201".into(),
                    duration_secs: init_secs,
                    is_muted: false,
                    is_held: false,
                    is_connected: true,
                });
                let held_list = if with_held {
                    vec![HeldCall {
                        id: "demo-call-2".into(),
                        caller_name: "Lukas Berger".into(),
                        extension: "205".into(),
                        duration_secs: 88,
                    }]
                } else {
                    Vec::new()
                };
                *hld_c.borrow_mut() = held_list.clone();
                sync_h(&held_list);
                bar_caller.set_text("Clara Weber (201)");
                bar_ext.set_text("");
                bar_timer.set_text(init_timer);
                bar_dock.set_visible(true);
                name_lbl.set_text("Clara Weber");
                ext_lbl.set_text("201");
                timer_lbl.set_text(init_timer);
                sel("incall");
            })
        };

        let show_demo_call: Rc<dyn Fn()> = {
            let pop = populate_demo_call_state.clone();
            Rc::new(move || pop(false))
        };

        let show_demo_multicall: Rc<dyn Fn()> = {
            let pop = populate_demo_call_state;
            Rc::new(move || pop(true))
        };

        let trigger_demo_incoming: Rc<dyn Fn()> = {
            let win_d = window.clone();
            Rc::new(move || {
                gtk::prelude::ActionGroupExt::activate_action(
                    &win_d,
                    "demo-incoming-call",
                    None,
                );
            })
        };

        let trigger_demo_answer: Rc<dyn Fn()> = {
            let ans_d = answer_btn.clone();
            Rc::new(move || {
                ans_d.emit_clicked();
            })
        };

        let trigger_demo_swap: Rc<dyn Fn()> = {
            let sw_d = do_swap;
            Rc::new(move || {
                sw_d(None);
            })
        };

        let trigger_demo_merge: Rc<dyn Fn()> = {
            let mh_d = merge_held_holder;
            Rc::new(move || {
                if let Some(ref f) = *mh_d.borrow() {
                    f(None);
                }
            })
        };

        let trigger_demo_hangup: Rc<dyn Fn()> = {
            let hb_d = active_call_bar.hangup_btn.clone();
            Rc::new(move || {
                hb_d.emit_clicked();
            })
        };

        let set_demo_call_timer: Rc<dyn Fn(&str)> = {
            let timer_lbl = incall_comps.timer_label.clone();
            let bar_timer_lbl = active_call_bar.timer_label.clone();
            Rc::new(move |text: &str| {
                timer_lbl.set_text(text);
                bar_timer_lbl.set_text(text);
            })
        };

        let show_demo_contacts: Rc<dyn Fn()> = {
            let sel = on_select.clone();
            let lb = sidebar_comps.list_box.clone();
            Rc::new(move || {
                if let Some(row) = lb.row_at_index(1) {
                    lb.select_row(Some(&row));
                }
                sel("contacts");
            })
        };

        MainWindow {
            window,
            dial_entry: sidebar_comps.search_entry.clone(),
            is_unconfigured,
            type_demo_dial: sidebar_comps.type_demo_dial.clone(),
            dismiss_demo_autocomplete: sidebar_comps.dismiss_autocomplete.clone(),
            show_demo_journal,
            show_demo_call,
            show_demo_multicall,
            trigger_demo_incoming,
            trigger_demo_answer,
            trigger_demo_swap,
            trigger_demo_merge,
            trigger_demo_hangup,
            set_demo_call_timer,
            show_demo_contacts,
        }
    }
}
