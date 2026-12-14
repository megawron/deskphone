use gtk4 as gtk;
use gtk::prelude::*;
use libadwaita as adw;
use adw::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use crate::models::{AudioMode, Contact, PresenceState, TelephonyMode};

#[allow(dead_code)]
pub struct SidebarComponents {
    pub root: adw::BreakpointBin,
    pub container: gtk::Box,
    pub header_bar: adw::HeaderBar,
    pub mobile_call_btn: gtk::Button,
    pub update_mobile_call_strip: Rc<dyn Fn(bool, Option<(&str, &str, bool, usize)>)>,
    pub list_box: gtk::ListBox,
    pub journal_badge: gtk::Label,
    pub voicemail_badge: gtk::Label,
    pub device_button: gtk::Button,
    pub ringtone_mute_btn: gtk::ToggleButton,
    pub primary_menu_btn: gtk::MenuButton,
    pub update_ringtone_indicator: Rc<dyn Fn(bool, u8)>,
    pub search_entry: gtk::SearchEntry,
    pub call_btn: gtk::Button,
    pub user_label: gtk::Label,
    pub user_avatar: adw::Avatar,
    pub user_dot: gtk::Box,
    pub update_user_identity: Rc<dyn Fn(Option<&str>, Option<&str>)>,
    pub sync_own_presence: Rc<dyn Fn(PresenceState, Option<&str>)>,
    pub sync_call_forwarding: Rc<dyn Fn(bool, Option<&str>)>,
    pub autocomplete_card: gtk::Box,
    pub dismiss_autocomplete: Rc<dyn Fn()>,
    pub type_demo_dial: Rc<dyn Fn(&str)>,
    pub hotkeys_revealer: gtk::Revealer,
    pub hotkeys_toggle_btn: gtk::ToggleButton,
    pub speed_dial_pane: adw::ToolbarView,
    pub set_speed_dial_detached: Rc<dyn Fn(bool)>,
    pub reload_hotkeys: Rc<dyn Fn()>,
    pub refresh_hotkeys_presence: Rc<dyn Fn()>,
    pub set_backend_ready: Rc<dyn Fn(bool)>,
    pub refresh_dial_sensitivity: Rc<dyn Fn()>,
    pub apply_capabilities: Rc<dyn Fn(crate::swyx_bridge::ProviderCapabilities)>,
}

/// Extracts ASCII digits from a phone number or search token for format-agnostic matching.
pub(crate) fn normalize_digits_str(raw: &str) -> String {
    raw.chars().filter(|c| c.is_ascii_digit()).collect()
}

/// Scores a contact against a quick-dial search query using multi-word AND matching,
/// prefix/word-boundary ranking, digit normalization, and a favorite tiebreaker.
pub(crate) fn score_dial_search_match(
    query: &str,
    name_lower: &str,
    name_words: &[String],
    extension: &str,
    digits_all: &str,
    dept_lower: &str,
    is_favorite: bool,
) -> Option<u32> {
    let tokens: Vec<&str> = query.split_whitespace().collect();
    if tokens.is_empty() {
        return None;
    }

    let mut total_score = 0u32;
    for tok in tokens {
        let tok_digits = normalize_digits_str(tok);
        let has_digit_chunk = |chunk: &str| -> bool { chunk == tok || chunk == tok_digits };
        let starts_digit_chunk = |chunk: &str| -> bool {
            chunk.starts_with(tok) || (!tok_digits.is_empty() && chunk.starts_with(&tok_digits))
        };

        let tok_score = if extension == tok
            || (!tok_digits.is_empty() && digits_all.split_whitespace().any(has_digit_chunk))
        {
            100
        } else if (!extension.is_empty() && extension.starts_with(tok))
            || name_words.first().is_some_and(|w| w.starts_with(tok))
        {
            80
        } else if name_words.iter().any(|w| w.starts_with(tok)) {
            70
        } else if !tok_digits.is_empty()
            && digits_all.split_whitespace().any(starts_digit_chunk)
        {
            60
        } else if name_lower.contains(tok)
            || (!tok_digits.is_empty() && digits_all.contains(&tok_digits))
        {
            35
        } else if !dept_lower.is_empty() && dept_lower.contains(tok) {
            20
        } else {
            return None;
        };
        total_score += tok_score;
    }

    if is_favorite {
        total_score += 10;
    }
    Some(total_score)
}

/// Multi-word AND search with phone-digit normalization shared across Contacts and Call Journal.
/// `query` and all `text_fields` should be lowercased; `digits_field` holds whitespace-separated
/// normalized digit strings for the entry's numbers.
pub(crate) fn matches_smart_search(query: &str, text_fields: &[&str], digits_field: &str) -> bool {
    for tok in query.split_whitespace() {
        let tok_digits = normalize_digits_str(tok);
        let text_hit = text_fields.iter().any(|f| !f.is_empty() && f.contains(tok));
        let digit_hit = !tok_digits.is_empty() && digits_field.contains(&tok_digits);
        if !text_hit && !digit_hit {
            return false;
        }
    }
    true
}

/// Validates input in the quick-dial box and resolves a known contact (from phonebook or
/// speed dials) to `(display_name, target_number)`, or validates a direct phone number /
/// extension / PBX feature code. Returns `None` if a typed name is not found (call button stays disabled).
pub fn resolve_dial_input(
    raw: &str,
    contacts: &[Contact],
    speed_dials: &[crate::models::SpeedDialEntry],
) -> Option<(String, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let q = trimmed.to_lowercase();

    // 1. Exact match in phonebook (name, formatted display name, extension, or phone numbers)
    let clean_dial = |raw_num: &str| -> String {
        raw_num
            .trim()
            .chars()
            .filter(|ch| !matches!(ch, ' ' | '-' | '/' | '(' | ')' | '.'))
            .collect()
    };
    if let Some(c) = contacts.iter().find(|c| {
        let disp_lower = format_hotkey_display_name(&c.name).trim().to_lowercase();
        let clean_lower = crate::ui::clean_name_for_avatar(&c.name).trim().to_lowercase();
        c.name.trim().to_lowercase() == q
            || disp_lower == q
            || clean_lower == q
            || (!c.extension.trim().is_empty() && c.extension.trim().to_lowercase() == q)
            || (!c.phone.trim().is_empty() && c.phone.trim().to_lowercase() == q)
            || c.extra_phones
                .iter()
                .any(|ep| !ep.number.trim().is_empty() && ep.number.trim().to_lowercase() == q)
    }) {
        let matched_extra = c
            .extra_phones
            .iter()
            .find(|ep| !ep.number.trim().is_empty() && ep.number.trim().to_lowercase() == q)
            .map(|ep| ep.number.trim());
        let raw_num = if let Some(extra) = matched_extra {
            extra
        } else if !c.extension.trim().is_empty() {
            c.extension.trim()
        } else {
            c.phone.trim()
        };
        let dial_num = clean_dial(raw_num);
        if !dial_num.is_empty() {
            let disp_name = format_hotkey_display_name(&c.name);
            return Some((disp_name, dial_num));
        }
    }

    // 2. Exact match in speed-dial favorites
    if let Some(sd) = speed_dials.iter().find(|sd| {
        !sd.number.trim().is_empty()
            && (sd.name.trim().to_lowercase() == q
                || format_hotkey_display_name(&sd.name).trim().to_lowercase() == q
                || sd.number.trim().to_lowercase() == q)
    }) {
        let disp_name = if sd.name.trim().is_empty() {
            sd.number.trim().to_string()
        } else {
            format_hotkey_display_name(&sd.name)
        };
        return Some((disp_name, sd.number.trim().to_string()));
    }

    // 3. Pure phone number / extension / PBX feature code (no letters allowed)
    if trimmed.chars().any(|c| c.is_alphabetic()) {
        return None;
    }

    let mut normalized = String::with_capacity(trimmed.len());
    let mut digit_count = 0usize;
    for (idx, ch) in trimmed.chars().enumerate() {
        if ch.is_ascii_digit() {
            digit_count += 1;
            normalized.push(ch);
        } else if ch == '*' || ch == '#' {
            normalized.push(ch);
        } else if ch == '+' && idx == 0 && normalized.is_empty() {
            normalized.push(ch);
        } else if matches!(ch, ' ' | '-' | '/' | '(' | ')' | '.') {
            continue;
        } else {
            return None;
        }
    }

    let min_digits = if normalized.starts_with('+') { 4 } else { 1 };
    if digit_count >= min_digits && normalized.len() >= 2 {
        Some((trimmed.to_string(), normalized))
    } else {
        None
    }
}

pub fn format_hotkey_display_name(name: &str) -> String {
    let parts: Vec<&str> = name.split_whitespace().collect();
    if parts.is_empty() {
        return name.to_string();
    }
    let has_initial_dot = parts.iter().any(|p| p.ends_with('.'));
    if has_initial_dot {
        crate::ui::clean_name_for_avatar(name)
    } else {
        let filtered: Vec<&str> = parts
            .into_iter()
            .filter(|part| part.chars().any(|c| c.is_alphabetic()))
            .collect();
        if filtered.is_empty() {
            name.to_string()
        } else {
            filtered.join(" ")
        }
    }
}

/// Formats the sidebar header display name (clean short name without extension)
/// and hover tooltip text (including the user's extension and forwarding state).
#[allow(dead_code)]
pub fn format_user_header(
    raw_name: &str,
    extension: &str,
    call_forwarding_supported: bool,
    forwarding_active: bool,
    forward_number: &str,
) -> (String, String) {
    format_user_header_with_status(
        raw_name,
        extension,
        call_forwarding_supported,
        forwarding_active,
        forward_number,
        "",
    )
}

/// Formats the sidebar header display name and hover tooltip including an optional status note.
pub fn format_user_header_with_status(
    raw_name: &str,
    extension: &str,
    call_forwarding_supported: bool,
    forwarding_active: bool,
    forward_number: &str,
    status_text: &str,
) -> (String, String) {
    let trimmed_name = raw_name.trim();
    let trimmed_ext = extension.trim();
    let short_name = if !trimmed_name.is_empty() {
        crate::ui::clean_name_for_avatar(trimmed_name)
    } else if !trimmed_ext.is_empty() {
        crate::i18n::trf("Extension {ext}", &[("ext", trimmed_ext)])
    } else {
        "Deskphone".to_string()
    };

    let identity = if !trimmed_ext.is_empty() && !short_name.contains(trimmed_ext) {
        format!("{} ({})", short_name, trimmed_ext)
    } else {
        short_name.clone()
    };

    let action_hint = if call_forwarding_supported && forwarding_active {
        let display_num = if forward_number.trim().is_empty() {
            crate::i18n::tr("Mobile")
        } else {
            forward_number.trim().to_string()
        };
        crate::i18n::trf(
            "Call forwarding active to: {number}",
            &[("number", &display_num)],
        )
    } else if call_forwarding_supported {
        crate::i18n::tr("Presence status & call forwarding (click to change)")
    } else {
        crate::i18n::tr("Change availability status (click to select)")
    };

    let clean_status = status_text.trim();
    let tooltip = if clean_status.is_empty() {
        format!("{} • {}", identity, action_hint)
    } else {
        format!("{} • {} • {}", identity, clean_status, action_hint)
    };
    (short_name, tooltip)
}

fn update_status_clear_icon(entry: &gtk::Entry) {
    if entry.text().trim().is_empty() {
        entry.set_icon_from_icon_name(gtk::EntryIconPosition::Secondary, None);
        entry.set_icon_tooltip_text(gtk::EntryIconPosition::Secondary, None);
    } else {
        entry.set_icon_from_icon_name(
            gtk::EntryIconPosition::Secondary,
            Some("edit-clear-symbolic"),
        );
        entry.set_icon_tooltip_text(
            gtk::EntryIconPosition::Secondary,
            Some(&crate::i18n::tr("Clear status note")),
        );
    }
}

pub fn create_sidebar<FCall, FSelect, FToggleCti, FForward, FPresence, FHotkey, FTransfer, FCopy, FFav, FChat, FDialpad>(
    contacts: Rc<RefCell<Vec<Contact>>>,
    speed_dials: Rc<RefCell<Vec<crate::models::SpeedDialEntry>>>,
    toast_overlay: crate::ui::Toaster,
    _current_audio: Rc<RefCell<AudioMode>>,
    current_presence: Rc<RefCell<PresenceState>>,
    current_telephony_mode: Rc<RefCell<TelephonyMode>>,
    initial_user_name: String,
    initial_extension: String,
    initial_status_text: String,
    initial_forward_number: String,
    initial_forward_enabled: bool,
    initial_dialpad_visible: bool,
    can_transfer: Rc<dyn Fn() -> bool>,
    on_trigger_call: FCall,
    on_select_page: FSelect,
    on_toggle_cti: FToggleCti,
    on_forward_changed: FForward,
    on_presence_changed: FPresence,
    on_hotkey_click: FHotkey,
    on_transfer_call: FTransfer,
    on_copy_number: FCopy,
    on_fav_changed: FFav,
    on_open_chat: FChat,
    on_dialpad_toggle: FDialpad,
) -> SidebarComponents
where
    FCall: Fn(String, String) + 'static + Clone,
    FSelect: Fn(&str) + 'static + Clone,
    FToggleCti: Fn(TelephonyMode) + 'static + Clone,
    FForward: Fn(bool, String) + 'static + Clone,
    FPresence: Fn(PresenceState, String) + 'static + Clone,
    FHotkey: Fn(String, String, PresenceState) + 'static + Clone,
    FTransfer: Fn(String, String) + 'static + Clone,
    FCopy: Fn(String) + 'static + Clone,
    FFav: Fn() + 'static + Clone,
    FChat: Fn(String, String) + 'static + Clone,
    FDialpad: Fn(bool) + 'static + Clone,
{
    let container = gtk::Box::new(gtk::Orientation::Vertical, 0);
    container.add_css_class("sidebar-container");
    container.set_size_request(200, -1);

    let is_user_typing = Rc::new(Cell::new(false));
    let dismiss_autocomplete_holder: Rc<RefCell<Option<Rc<dyn Fn()>>>> =
        Rc::new(RefCell::new(None));
    let sidebar_caps = Rc::new(Cell::new(
        crate::swyx_bridge::ProviderKind::Swyx.capabilities(),
    ));
    let user_name_state = Rc::new(RefCell::new(initial_user_name.clone()));
    let user_ext_state = Rc::new(RefCell::new(initial_extension.clone()));
    let current_status_text = Rc::new(RefCell::new(initial_status_text.trim().to_string()));

    // 1. Sidebar HeaderBar: exact same height and divider as the rest of the window
    let header_bar = adw::HeaderBar::new();
    header_bar.add_css_class("sidebar-header");
    header_bar.set_show_start_title_buttons(false);
    header_bar.set_show_end_title_buttons(false);
    header_bar.set_show_title(false);

    let (initial_short, initial_tooltip) = format_user_header_with_status(
        &initial_user_name,
        &initial_extension,
        sidebar_caps.get().call_forwarding,
        initial_forward_enabled,
        &initial_forward_number,
        &initial_status_text,
    );

    let status_pill = gtk::Button::new();
    status_pill.add_css_class("flat");
    status_pill.set_valign(gtk::Align::Center);
    status_pill.set_tooltip_text(Some(&initial_tooltip));

    let status_box = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    status_box.set_valign(gtk::Align::Center);

    // Native Libadwaita avatar showing user initials with badge dot overlay
    let avatar = adw::Avatar::builder()
        .size(24)
        .text(&initial_short)
        .show_initials(true)
        .build();
    if let Some(own_tex) = crate::ui::load_own_avatar_texture() {
        avatar.set_custom_image(Some(&own_tex));
    }
    avatar.set_size_request(24, 24);
    avatar.set_valign(gtk::Align::Center);
    avatar.set_halign(gtk::Align::Center);

    let overlay = gtk::Overlay::new();
    let overlay_size = 26;
    overlay.set_size_request(overlay_size, overlay_size);
    overlay.set_valign(gtk::Align::Center);
    overlay.set_halign(gtk::Align::Center);
    overlay.set_overflow(gtk::Overflow::Visible);
    overlay.set_child(Some(&avatar));

    let dot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    dot.add_css_class("presence-badge-dot");
    dot.add_css_class(current_presence.borrow().css_class());
    dot.set_halign(gtk::Align::End);
    dot.set_valign(gtk::Align::End);
    overlay.add_overlay(&dot);

    let label = gtk::Label::new(Some(&initial_short));
    label.add_css_class("heading");
    label.set_valign(gtk::Align::Center);
    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    label.set_max_width_chars(22);

    let fwd_icon = gtk::Image::from_icon_name("go-jump-symbolic");
    fwd_icon.add_css_class("fwd-active-icon");
    fwd_icon.set_pixel_size(14);
    fwd_icon.set_valign(gtk::Align::Center);
    fwd_icon.set_tooltip_text(Some(&crate::i18n::tr("Call forwarding active")));
    fwd_icon.set_visible(false);

    status_box.append(&overlay);
    status_box.append(&label);
    status_box.append(&fwd_icon);
    status_pill.set_child(Some(&status_box));

    // Popover menu for presence states
    let popover = gtk::Popover::new();
    popover.set_parent(&status_pill);
    popover.set_position(gtk::PositionType::Bottom);
    popover.add_css_class("menu");
    popover.add_css_class("presence-popover");
    let pop_unparent = popover.clone();
    status_pill.connect_destroy(move |_| {
        pop_unparent.unparent();
    });
    let pop_box = gtk::Box::new(gtk::Orientation::Vertical, 1);
    pop_box.set_size_request(248, -1);

    let states = [
        PresenceState::Available,
        PresenceState::Busy,
        PresenceState::Away,
        PresenceState::LoggedOut,
    ];

    let pres_checks: Rc<RefCell<Vec<(PresenceState, gtk::Image)>>> =
        Rc::new(RefCell::new(Vec::new()));
    let pbx_only_pres_btns: Rc<RefCell<Vec<gtk::Button>>> = Rc::new(RefCell::new(Vec::new()));
    let initial_pres = *current_presence.borrow();

    let entry_status = gtk::Entry::new();
    entry_status.add_css_class("popover-status-entry");
    entry_status.set_placeholder_text(Some(&crate::i18n::tr("Status note")));
    entry_status.set_text(initial_status_text.trim());
    update_status_clear_icon(&entry_status);
    let suppress_status_events = Rc::new(Cell::new(false));
    let suppress_fwd_events = Rc::new(Cell::new(false));

    for state in states {
        let btn_box = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        let s_dot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        s_dot.add_css_class("presence-dot-menu");
        s_dot.add_css_class(state.css_class());
        s_dot.set_valign(gtk::Align::Center);
        // 3px + 10px dot + 3px = 16px column, aligned with 16px symbolic icons below
        s_dot.set_margin_start(3);
        s_dot.set_margin_end(3);

        let own_status_label = match state {
            PresenceState::Busy => crate::i18n::tr("Do Not Disturb"),
            other => other.label(),
        };
        let s_lbl = gtk::Label::new(Some(&own_status_label));
        s_lbl.set_halign(gtk::Align::Start);

        let s_check = gtk::Image::from_icon_name("object-select-symbolic");
        s_check.set_hexpand(true);
        s_check.set_halign(gtk::Align::End);
        s_check.set_margin_start(8);
        s_check.set_pixel_size(14);
        s_check.set_opacity(if state == initial_pres { 1.0 } else { 0.0 });
        pres_checks.borrow_mut().push((state, s_check.clone()));

        btn_box.append(&s_dot);
        btn_box.append(&s_lbl);
        btn_box.append(&s_check);

        let item_btn = gtk::Button::new();
        item_btn.set_child(Some(&btn_box));
        item_btn.add_css_class("flat");
        item_btn.add_css_class("popover-menu-item");
        if matches!(state, PresenceState::Away | PresenceState::LoggedOut) {
            pbx_only_pres_btns.borrow_mut().push(item_btn.clone());
        }

        let p_ref = current_presence.clone();
        let dot_clone = dot.clone();
        let pop_clone = popover.clone();
        let on_pres = on_presence_changed.clone();
        let checks_click = pres_checks.clone();
        let e_status_click = entry_status.clone();
        let st_txt_click = current_status_text.clone();
        item_btn.connect_clicked(move |_| {
            let note = e_status_click.text().trim().to_string();
            *st_txt_click.borrow_mut() = note.clone();
            *p_ref.borrow_mut() = state;
            dot_clone.remove_css_class("presence-available");
            dot_clone.remove_css_class("presence-busy");
            dot_clone.remove_css_class("presence-away");
            dot_clone.remove_css_class("presence-offline");
            dot_clone.remove_css_class("presence-ringing");
            dot_clone.add_css_class(state.css_class());
            for (st, img) in checks_click.borrow().iter() {
                img.set_opacity(if *st == state { 1.0 } else { 0.0 });
            }
            on_pres(state, note);
            pop_clone.popdown();
        });

        pop_box.append(&item_btn);
    }

    pop_box.append(&entry_status);

    // Keep checkmarks synced with external presence changes (e.g. tray) without changing layout geometry
    let p_show = current_presence.clone();
    let checks_show = pres_checks.clone();
    popover.connect_show(move |_| {
        let cur = *p_show.borrow();
        for (st, img) in checks_show.borrow().iter() {
            img.set_opacity(if *st == cur { 1.0 } else { 0.0 });
        }
    });

    // --- SECTION 2: Call Forwarding (shown only for providers supporting server-side forwarding) ---
    let fwd_section_box = gtk::Box::new(gtk::Orientation::Vertical, 1);

    let sep = gtk::Separator::new(gtk::Orientation::Horizontal);
    fwd_section_box.append(&sep);

    let sec2_lbl = gtk::Label::new(Some(&crate::i18n::tr("CALL FORWARDING")));
    sec2_lbl.add_css_class("popover-section-title");
    sec2_lbl.set_halign(gtk::Align::Start);
    fwd_section_box.append(&sec2_lbl);

    let initial_num = initial_forward_number;
    let initial_mode = if initial_forward_enabled { 1 } else { 0 };

    let forward_state = Rc::new(RefCell::new(initial_mode)); // 0 = Aus, 1 = Aktiv an Zielnummer
    let forward_number = Rc::new(RefCell::new(initial_num.clone()));
    let committed_fwd_number = Rc::new(RefCell::new(initial_num.clone()));

    // 1) Aus (Keine Umleitung)
    let btn_fwd_off = gtk::Button::new();
    btn_fwd_off.add_css_class("flat");
    btn_fwd_off.add_css_class("popover-menu-item");
    let box_fwd_off = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let icon_fwd_off = gtk::Image::from_icon_name("action-unavailable-symbolic");
    icon_fwd_off.set_pixel_size(16);
    let lbl_fwd_off = gtk::Label::new(Some(&crate::i18n::tr("Off")));
    box_fwd_off.append(&icon_fwd_off);
    box_fwd_off.append(&lbl_fwd_off);
    let check_off = gtk::Image::from_icon_name("object-select-symbolic");
    check_off.set_hexpand(true);
    check_off.set_halign(gtk::Align::End);
    check_off.set_margin_start(8);
    check_off.set_pixel_size(14);
    check_off.set_opacity(if !initial_forward_enabled { 1.0 } else { 0.0 });
    box_fwd_off.append(&check_off);
    btn_fwd_off.set_child(Some(&box_fwd_off));
    fwd_section_box.append(&btn_fwd_off);

    // 2) Forward to number (1-click toggle)
    let btn_fwd_on = gtk::Button::new();
    btn_fwd_on.add_css_class("flat");
    btn_fwd_on.add_css_class("popover-menu-item");
    let box_fwd_on = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let icon_fwd_on = gtk::Image::from_icon_name("go-jump-symbolic");
    icon_fwd_on.add_css_class("fwd-active-icon");
    icon_fwd_on.set_pixel_size(16);
    let lbl_fwd_on = gtk::Label::new(Some(&crate::i18n::tr("Forward to")));
    box_fwd_on.append(&icon_fwd_on);
    box_fwd_on.append(&lbl_fwd_on);
    let check_on = gtk::Image::from_icon_name("object-select-symbolic");
    check_on.set_hexpand(true);
    check_on.set_halign(gtk::Align::End);
    check_on.set_margin_start(8);
    check_on.set_pixel_size(14);
    check_on.set_opacity(if initial_forward_enabled { 1.0 } else { 0.0 });
    box_fwd_on.append(&check_on);
    btn_fwd_on.set_child(Some(&box_fwd_on));
    fwd_section_box.append(&btn_fwd_on);

    // 3) Edit forwarding number (direct entry; auto-applies when closing popover)
    let entry_fwd = gtk::Entry::new();
    entry_fwd.add_css_class("popover-fwd-entry");
    entry_fwd.set_placeholder_text(Some(&crate::i18n::tr("Phone number")));
    entry_fwd.set_text(&initial_num);
    fwd_section_box.append(&entry_fwd);

    pop_box.append(&fwd_section_box);

    // Popover-Inhalt setzen
    popover.set_child(Some(&pop_box));

    let refresh_user_header: Rc<dyn Fn()> = {
        let u_name = user_name_state.clone();
        let u_ext = user_ext_state.clone();
        let caps_ref = sidebar_caps.clone();
        let f_state = forward_state.clone();
        let f_num = forward_number.clone();
        let s_txt = current_status_text.clone();
        let u_label = label.clone();
        let u_avatar = avatar.clone();
        let s_pill = status_pill.clone();
        let f_icon = fwd_icon.clone();
        Rc::new(move || {
            let caps = caps_ref.get();
            let fwd_active = *f_state.borrow() == 1;
            let (short_name, tooltip) = format_user_header_with_status(
                &u_name.borrow(),
                &u_ext.borrow(),
                caps.call_forwarding,
                fwd_active,
                &f_num.borrow(),
                &s_txt.borrow(),
            );
            u_label.set_text(&short_name);
            u_avatar.set_text(Some(&short_name));
            s_pill.set_tooltip_text(Some(&tooltip));
            f_icon.set_visible(caps.call_forwarding && fwd_active);
        })
    };

    {
        let refresh_on_close = refresh_user_header.clone();
        let e_status_close = entry_status.clone();
        let st_txt_close = current_status_text.clone();
        let p_close = current_presence.clone();
        let on_pres_close = on_presence_changed.clone();

        let e_fwd_close = entry_fwd.clone();
        let f_state_close = forward_state.clone();
        let f_num_close = forward_number.clone();
        let committed_fwd_close = committed_fwd_number.clone();
        let c_off_close = check_off.clone();
        let c_on_close = check_on.clone();
        let on_fwd_close = on_forward_changed.clone();

        popover.connect_closed(move |_| {
            let note = e_status_close.text().trim().to_string();
            if note != *st_txt_close.borrow() {
                *st_txt_close.borrow_mut() = note.clone();
                on_pres_close(*p_close.borrow(), note);
            }

            let fwd_text = e_fwd_close.text().trim().to_string();
            if fwd_text != *committed_fwd_close.borrow() {
                *f_num_close.borrow_mut() = fwd_text.clone();
                *committed_fwd_close.borrow_mut() = fwd_text.clone();
                if !fwd_text.is_empty() {
                    *f_state_close.borrow_mut() = 1;
                    c_off_close.set_opacity(0.0);
                    c_on_close.set_opacity(1.0);
                    on_fwd_close(true, fwd_text);
                } else if *f_state_close.borrow() == 1 {
                    *f_state_close.borrow_mut() = 0;
                    c_off_close.set_opacity(1.0);
                    c_on_close.set_opacity(0.0);
                    on_fwd_close(false, String::new());
                }
            }

            refresh_on_close();
        });
    }

    {
        let sup_status = suppress_status_events.clone();
        entry_status.connect_changed(move |e| {
            update_status_clear_icon(e);
            if sup_status.get() {
                return;
            }
        });
    }
    {
        let st_txt_act = current_status_text.clone();
        let p_act = current_presence.clone();
        let on_pres_act = on_presence_changed.clone();
        let refresh_act = refresh_user_header.clone();
        let pop_act = popover.clone();
        entry_status.connect_activate(move |e| {
            let note = e.text().trim().to_string();
            *st_txt_act.borrow_mut() = note.clone();
            refresh_act();
            on_pres_act(*p_act.borrow(), note);
            pop_act.popdown();
        });
    }
    {
        let st_txt_clr = current_status_text.clone();
        let p_clr = current_presence.clone();
        let on_pres_clr = on_presence_changed.clone();
        let refresh_clr = refresh_user_header.clone();
        entry_status.connect_icon_release(move |e, pos| {
            if pos == gtk::EntryIconPosition::Secondary {
                e.set_text("");
                *st_txt_clr.borrow_mut() = String::new();
                refresh_clr();
                on_pres_clr(*p_clr.borrow(), String::new());
            }
        });
    }

    let sync_own_presence: Rc<dyn Fn(PresenceState, Option<&str>)> = {
        let p_ref = current_presence.clone();
        let dot_ref = dot.clone();
        let checks_ref = pres_checks.clone();
        let e_status = entry_status.clone();
        let st_txt = current_status_text.clone();
        let sup_status = suppress_status_events.clone();
        let refresh_hdr = refresh_user_header.clone();
        Rc::new(move |new_state, new_status_text| {
            *p_ref.borrow_mut() = new_state;
            dot_ref.remove_css_class("presence-available");
            dot_ref.remove_css_class("presence-busy");
            dot_ref.remove_css_class("presence-away");
            dot_ref.remove_css_class("presence-offline");
            dot_ref.remove_css_class("presence-ringing");
            dot_ref.add_css_class(new_state.css_class());
            for (st, img) in checks_ref.borrow().iter() {
                img.set_opacity(if *st == new_state { 1.0 } else { 0.0 });
            }
            if let Some(txt) = new_status_text {
                let trimmed = txt.trim();
                *st_txt.borrow_mut() = trimmed.to_string();
                if !e_status.has_focus() && e_status.text().as_str() != trimmed {
                    sup_status.set(true);
                    e_status.set_text(trimmed);
                    update_status_clear_icon(&e_status);
                    sup_status.set(false);
                }
            }
            refresh_hdr();
        })
    };

    let sync_call_forwarding: Rc<dyn Fn(bool, Option<&str>)> = {
        let f_state = forward_state.clone();
        let f_num = forward_number.clone();
        let c_fwd = committed_fwd_number.clone();
        let c_off = check_off.clone();
        let c_on = check_on.clone();
        let e_fwd = entry_fwd.clone();
        let sup_fwd = suppress_fwd_events.clone();
        let refresh_hdr = refresh_user_header.clone();
        Rc::new(move |enabled, target| {
            let mode = if enabled { 1 } else { 0 };
            *f_state.borrow_mut() = mode;
            c_off.set_opacity(if mode == 0 { 1.0 } else { 0.0 });
            c_on.set_opacity(if mode == 1 { 1.0 } else { 0.0 });
            if let Some(num) = target {
                let trimmed = num.trim();
                *f_num.borrow_mut() = trimmed.to_string();
                *c_fwd.borrow_mut() = trimmed.to_string();
                if !e_fwd.has_focus() && e_fwd.text().as_str() != trimmed {
                    sup_fwd.set(true);
                    e_fwd.set_text(trimmed);
                    sup_fwd.set(false);
                }
            }
            refresh_hdr();
        })
    };

    let update_user_identity: Rc<dyn Fn(Option<&str>, Option<&str>)> = {
        let u_name = user_name_state.clone();
        let u_ext = user_ext_state.clone();
        let refresh = refresh_user_header.clone();
        Rc::new(move |new_name, new_ext| {
            if let Some(name) = new_name {
                *u_name.borrow_mut() = name.to_string();
            }
            if let Some(ext) = new_ext {
                *u_ext.borrow_mut() = ext.to_string();
            }
            refresh();
        })
    };

    // Umschalt-Logik
    let cb_fwd = on_forward_changed.clone();
    let update_fwd_ui = {
        let f_state = forward_state.clone();
        let f_num = forward_number.clone();
        let c_fwd = committed_fwd_number.clone();
        let c_off = check_off.clone();
        let c_on = check_on.clone();
        let p_pop = popover.clone();
        let on_change = cb_fwd.clone();
        let refresh_hdr = refresh_user_header.clone();

        Rc::new(move |new_mode: i32| {
            *f_state.borrow_mut() = new_mode;
            c_off.set_opacity(if new_mode == 0 { 1.0 } else { 0.0 });
            c_on.set_opacity(if new_mode == 1 { 1.0 } else { 0.0 });
            refresh_hdr();
            let num = f_num.borrow().clone();
            *c_fwd.borrow_mut() = num.clone();
            on_change(new_mode == 1, num);
            p_pop.popdown();
        })
    };

    // Apply initial saved forwarding/identity state to header label, icon, and hover tooltip
    refresh_user_header();

    let u1 = update_fwd_ui.clone();
    btn_fwd_off.connect_clicked(move |_| u1(0));

    let u2 = update_fwd_ui.clone();
    btn_fwd_on.connect_clicked(move |_| u2(1));

    let u_entry = update_fwd_ui.clone();
    let e_clone1 = entry_fwd.clone();
    let fn_ref1 = forward_number.clone();
    entry_fwd.connect_activate(move |_| {
        let text = e_clone1.text().trim().to_string();
        *fn_ref1.borrow_mut() = text.clone();
        if text.is_empty() {
            u_entry(0);
        } else {
            u_entry(1);
        }
    });

    let fn_change = forward_number.clone();
    let refresh_hdr_entry = refresh_user_header.clone();
    let sup_fwd_entry = suppress_fwd_events.clone();
    entry_fwd.connect_changed(move |e| {
        if sup_fwd_entry.get() {
            return;
        }
        let text = e.text().trim().to_string();
        *fn_change.borrow_mut() = text;
        refresh_hdr_entry();
    });

    let pop_clone = popover.clone();
    status_pill.connect_clicked(move |_| {
        pop_clone.popup();
    });

    header_bar.pack_start(&status_pill);

    // Unified Telephony Mode Switcher (reserved for future hardware CTI support; hidden until implemented)
    let cur_t = *current_telephony_mode.borrow();
    let device_button = gtk::Button::from_icon_name(cur_t.icon_name());
    device_button.add_css_class("flat");
    device_button.add_css_class("circular");
    device_button.set_valign(gtk::Align::Center);
    device_button.set_tooltip_text(Some(&cur_t.tooltip()));
    device_button.set_visible(false);

    let tm = current_telephony_mode.clone();
    let dev_btn = device_button.clone();
    let on_cti = on_toggle_cti.clone();

    device_button.connect_clicked(move |_| {
        let new_mode = match *tm.borrow() {
            TelephonyMode::Softphone => TelephonyMode::Cti,
            TelephonyMode::Cti => TelephonyMode::Softphone,
        };
        *tm.borrow_mut() = new_mode;

        dev_btn.set_icon_name(new_mode.icon_name());
        dev_btn.set_tooltip_text(Some(&new_mode.tooltip()));

        on_cti(new_mode);
    });

    let d_hdr = dismiss_autocomplete_holder.clone();
    let hdr_click = gtk::GestureClick::new();
    hdr_click.connect_pressed(move |_, _, _, _| {
        if let Some(d) = d_hdr.borrow().as_ref() {
            d();
        }
    });
    header_bar.add_controller(hdr_click);

    let ringtone_mute_btn = gtk::ToggleButton::new();
    ringtone_mute_btn.set_icon_name("audio-volume-high-symbolic");
    ringtone_mute_btn.add_css_class("flat");
    ringtone_mute_btn.add_css_class("circular");
    ringtone_mute_btn.add_css_class("sidebar-ringtone-btn");
    ringtone_mute_btn.set_valign(gtk::Align::Center);
    ringtone_mute_btn.set_tooltip_text(Some(&crate::i18n::tr("Mute Ringtone")));

    let update_ringtone_indicator: Rc<dyn Fn(bool, u8)> = {
        let btn = ringtone_mute_btn.clone();
        Rc::new(move |muted: bool, volume: u8| {
            let vol = volume.min(100);
            let effectively_muted = muted || vol == 0;
            let icon = if effectively_muted {
                "audio-volume-muted-symbolic"
            } else if vol <= 33 {
                "audio-volume-low-symbolic"
            } else if vol <= 66 {
                "audio-volume-medium-symbolic"
            } else {
                "audio-volume-high-symbolic"
            };
            btn.set_icon_name(icon);
            if effectively_muted {
                btn.add_css_class("ringtone-muted");
            } else {
                btn.remove_css_class("ringtone-muted");
            }
            let tip = if muted {
                crate::i18n::tr("Unmute Ringtone")
            } else if vol == 0 {
                crate::i18n::tr("Ringtone volume is 0%")
            } else {
                crate::i18n::trf(
                    "Mute Ringtone ({percent}%)",
                    &[("percent", &vol.to_string())],
                )
            };
            btn.set_tooltip_text(Some(&tip));
            btn.update_property(&[gtk::accessible::Property::Label(&tip)]);
        })
    };

    let primary_menu_btn = gtk::MenuButton::new();
    primary_menu_btn.set_icon_name("open-menu-symbolic");
    primary_menu_btn.add_css_class("flat");
    primary_menu_btn.set_valign(gtk::Align::Center);
    primary_menu_btn.set_tooltip_text(Some(&crate::i18n::tr("Main Menu")));
    primary_menu_btn.update_property(&[gtk::accessible::Property::Label(&crate::i18n::tr("Main Menu"))]);
    primary_menu_btn.set_visible(false);

    header_bar.pack_end(&primary_menu_btn);
    header_bar.pack_end(&ringtone_mute_btn);
    header_bar.pack_end(&device_button);
    container.append(&header_bar);

    let upper_overlay = gtk::Overlay::new();
    upper_overlay.set_vexpand(true);
    upper_overlay.set_hexpand(true);

    let upper_sidebar_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    upper_sidebar_box.set_vexpand(true);
    upper_sidebar_box.set_hexpand(true);
    upper_overlay.set_child(Some(&upper_sidebar_box));
    container.append(&upper_overlay);

    // 1b. Mobile-only single-line active-call return strip (collapsed 1-pane root menu)
    let mobile_call_btn = gtk::Button::new();
    mobile_call_btn.add_css_class("flat");
    mobile_call_btn.add_css_class("mobile-active-call-strip");
    mobile_call_btn.set_visible(false);
    mobile_call_btn.set_tooltip_text(Some(&crate::i18n::tr("Show Active Call")));
    mobile_call_btn.update_property(&[gtk::accessible::Property::Label(&crate::i18n::tr("Active Call"))]);

    let mobile_call_box = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    mobile_call_box.set_valign(gtk::Align::Center);

    let mobile_call_icon = gtk::Image::from_icon_name("call-start-symbolic");
    mobile_call_icon.set_pixel_size(16);
    mobile_call_icon.add_css_class("icon-call-incoming");
    mobile_call_box.append(&mobile_call_icon);

    let mobile_call_name = gtk::Label::new(None);
    mobile_call_name.add_css_class("heading");
    mobile_call_name.set_ellipsize(gtk::pango::EllipsizeMode::End);
    mobile_call_name.set_hexpand(true);
    mobile_call_name.set_halign(gtk::Align::Start);
    mobile_call_box.append(&mobile_call_name);

    let mobile_call_extra = gtk::Label::new(None);
    mobile_call_extra.add_css_class("sidebar-badge");
    mobile_call_extra.add_css_class("caption");
    mobile_call_extra.add_css_class("numeric");
    mobile_call_extra.set_visible(false);
    mobile_call_box.append(&mobile_call_extra);

    let mobile_call_timer = gtk::Label::new(None);
    mobile_call_timer.add_css_class("caption");
    mobile_call_timer.add_css_class("numeric");
    mobile_call_timer.add_css_class("dim-label");
    mobile_call_box.append(&mobile_call_timer);

    let mobile_call_chevron = gtk::Image::from_icon_name("go-next-symbolic");
    mobile_call_chevron.set_pixel_size(16);
    mobile_call_chevron.add_css_class("dim-label");
    mobile_call_box.append(&mobile_call_chevron);

    mobile_call_btn.set_child(Some(&mobile_call_box));
    {
        let on_sel_mobile = on_select_page.clone();
        let d_mobile = dismiss_autocomplete_holder.clone();
        mobile_call_btn.connect_clicked(move |_| {
            if let Some(d) = d_mobile.borrow().as_ref() {
                d();
            }
            on_sel_mobile("incall");
        });
    }
    upper_sidebar_box.append(&mobile_call_btn);

    let update_mobile_call_strip: Rc<dyn Fn(bool, Option<(&str, &str, bool, usize)>)> = {
        let btn = mobile_call_btn.clone();
        let icon = mobile_call_icon.clone();
        let name_lbl = mobile_call_name.clone();
        let extra_lbl = mobile_call_extra.clone();
        let timer_lbl = mobile_call_timer.clone();
        Rc::new(move |is_collapsed, call_info| {
            let Some((name, timer, is_held, extra_held)) = call_info.filter(|_| is_collapsed) else {
                btn.set_visible(false);
                return;
            };
            name_lbl.set_text(name);
            timer_lbl.set_text(timer);
            if extra_held > 0 {
                extra_lbl.set_text(&format!("+{}", extra_held));
                extra_lbl.set_visible(true);
            } else {
                extra_lbl.set_visible(false);
            }
            if is_held {
                icon.set_icon_name(Some("media-playback-pause-symbolic"));
                icon.remove_css_class("icon-call-incoming");
                icon.add_css_class("held-pause-icon");
                btn.add_css_class("is-held");
            } else {
                icon.set_icon_name(Some("call-start-symbolic"));
                icon.remove_css_class("held-pause-icon");
                icon.add_css_class("icon-call-incoming");
                btn.remove_css_class("is-held");
            }
            btn.set_visible(true);
        })
    };

    // 2. Navigation ListBox
    let list_box = gtk::ListBox::new();
    list_box.add_css_class("navigation-sidebar");
    list_box.set_selection_mode(gtk::SelectionMode::Single);
    list_box.set_margin_bottom(4);

    // Row 1: Call Journal (Badge 9+)
    let row_journal = gtk::ListBoxRow::new();
    let box_j = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    box_j.set_margin_top(4);
    box_j.set_margin_bottom(4);
    box_j.set_margin_start(4);
    box_j.set_margin_end(4);

    let icon_j = gtk::Image::from_icon_name("document-open-recent-symbolic");
    let lbl_j = gtk::Label::new(Some(&crate::i18n::tr("Call Journal")));
    let sp_j = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    sp_j.set_hexpand(true);

    let badge_j = gtk::Label::new(Some("9+"));
    badge_j.add_css_class("sidebar-badge");

    box_j.append(&icon_j);
    box_j.append(&lbl_j);
    box_j.append(&sp_j);
    box_j.append(&badge_j);
    row_journal.set_child(Some(&box_j));
    list_box.append(&row_journal);

    // Row 2: Contacts
    let row_contacts = gtk::ListBoxRow::new();
    let box_c = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    box_c.set_margin_top(4);
    box_c.set_margin_bottom(4);
    box_c.set_margin_start(4);
    box_c.set_margin_end(4);

    let icon_c = gtk::Image::from_icon_name("system-users-symbolic");
    let lbl_c = gtk::Label::new(Some(&crate::i18n::tr("Contacts")));

    box_c.append(&icon_c);
    box_c.append(&lbl_c);
    row_contacts.set_child(Some(&box_c));
    list_box.append(&row_contacts);

    // Row 3: Voicemail
    let row_vb = gtk::ListBoxRow::new();
    let box_v = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    box_v.set_margin_top(4);
    box_v.set_margin_bottom(4);
    box_v.set_margin_start(4);
    box_v.set_margin_end(4);

    let icon_v = gtk::Image::from_icon_name("media-tape-symbolic");
    let lbl_v = gtk::Label::new(Some(&crate::i18n::tr("Voicemail")));
    let sp_v = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    sp_v.set_hexpand(true);

    let badge_vb = gtk::Label::new(Some("0"));
    badge_vb.add_css_class("sidebar-badge");
    badge_vb.set_visible(false);

    box_v.append(&icon_v);
    box_v.append(&lbl_v);
    box_v.append(&sp_v);
    box_v.append(&badge_vb);
    row_vb.set_child(Some(&box_v));
    list_box.append(&row_vb);

    let b_gesture = badge_j.clone();
    let gesture_j = gtk::GestureClick::new();
    let d_gj = dismiss_autocomplete_holder.clone();
    gesture_j.connect_released(move |_, _, _, _| {
        if let Some(d) = d_gj.borrow().as_ref() {
            d();
        }
        b_gesture.set_visible(false);
    });
    row_journal.add_controller(gesture_j);

    let on_sel_clone = on_select_page.clone();
    let b_act = badge_j.clone();
    let d_list = dismiss_autocomplete_holder.clone();
    list_box.connect_row_activated(move |_, row| {
        if let Some(d) = d_list.borrow().as_ref() {
            d();
        }
        let idx = row.index();
        match idx {
            0 => {
                b_act.set_visible(false);
                on_sel_clone("journal");
            }
            1 => {
                on_sel_clone("contacts");
            }
            2 => {
                on_sel_clone("voicebox");
            }
            _ => (),
        }
    });

    let list_click = gtk::GestureClick::new();
    let d_lc = dismiss_autocomplete_holder.clone();
    list_click.connect_pressed(move |_, _, _, _| {
        if let Some(d) = d_lc.borrow().as_ref() {
            d();
        }
    });
    list_box.add_controller(list_click);

    list_box.select_row(Some(&row_journal));
    upper_sidebar_box.append(&list_box);

    // Middle area between pinned navigation and pinned bottom Dialer:
    // holds inline Speed Dial (in 1- and 2-pane modes) or an expanding spacer
    // (when Speed Dial detaches into its own right-hand utility pane on wide windows).
    let middle_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    middle_box.set_vexpand(true);
    middle_box.set_hexpand(true);
    upper_sidebar_box.append(&middle_box);

    let inline_speed_dial_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    inline_speed_dial_box.set_vexpand(true);
    inline_speed_dial_box.set_hexpand(true);

    // 2b. Inline Speed Dial / Team BLF inside the left sidebar (1- & 2-column layouts)
    let hk_section_header = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    hk_section_header.add_css_class("sidebar-section-header");
    hk_section_header.set_margin_start(12);
    hk_section_header.set_margin_end(12);
    hk_section_header.set_margin_top(4);
    hk_section_header.set_margin_bottom(2);

    let hk_title_lbl = gtk::Label::new(Some(&crate::i18n::tr("Favorites")));
    hk_title_lbl.add_css_class("caption-heading");
    hk_title_lbl.add_css_class("dim-label");
    hk_title_lbl.set_hexpand(true);
    hk_title_lbl.set_halign(gtk::Align::Start);
    hk_title_lbl.set_valign(gtk::Align::Center);
    hk_section_header.append(&hk_title_lbl);

    let initial_hotkeys_open = !initial_dialpad_visible;
    let speed_dial_was_open_before_dialpad = Rc::new(Cell::new(initial_dialpad_visible));

    let hotkeys_toggle_btn = gtk::ToggleButton::new();
    hotkeys_toggle_btn.set_icon_name(if initial_hotkeys_open {
        "pan-down-symbolic"
    } else {
        "pan-end-symbolic"
    });
    hotkeys_toggle_btn.add_css_class("flat");
    hotkeys_toggle_btn.add_css_class("circular");
    hotkeys_toggle_btn.add_css_class("sidebar-section-toggle");
    hotkeys_toggle_btn.set_valign(gtk::Align::Center);
    hotkeys_toggle_btn.set_active(initial_hotkeys_open);
    hotkeys_toggle_btn.set_tooltip_text(Some(&crate::i18n::tr(if initial_hotkeys_open {
        "Hide Favorites"
    } else {
        "Show Favorites"
    })));
    hotkeys_toggle_btn.update_property(&[gtk::accessible::Property::Label(&crate::i18n::tr("Favorites"))]);
    hk_section_header.append(&hotkeys_toggle_btn);
    inline_speed_dial_box.append(&hk_section_header);

    let hotkeys_revealer = gtk::Revealer::builder()
        .transition_type(gtk::RevealerTransitionType::SlideDown)
        .transition_duration(180)
        .reveal_child(initial_hotkeys_open)
        .vexpand(true)
        .hexpand(true)
        .build();

    let rev_hk_toggle = hotkeys_revealer.clone();
    hotkeys_toggle_btn.connect_toggled(move |btn| {
        let active = btn.is_active();
        rev_hk_toggle.set_reveal_child(active);
        btn.set_icon_name(if active {
            "pan-down-symbolic"
        } else {
            "pan-end-symbolic"
        });
        btn.set_tooltip_text(Some(&crate::i18n::tr(if active {
            "Hide Favorites"
        } else {
            "Show Favorites"
        })));
    });

    // Only the Speed Dial items list scrolls (and only when items actually overflow),
    // never the main navigation rows above it.
    let inline_hotkeys_scroll = gtk::ScrolledWindow::builder()
        .vexpand(true)
        .hexpand(true)
        .min_content_height(0)
        .propagate_natural_height(false)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .overlay_scrolling(true)
        .has_frame(false)
        .build();
    inline_hotkeys_scroll.add_css_class("hotkeys-scroller");

    let hotkey_list_box = gtk::Box::new(gtk::Orientation::Vertical, 2);
    hotkey_list_box.set_margin_start(6);
    hotkey_list_box.set_margin_end(6);
    hotkey_list_box.set_margin_top(2);
    hotkey_list_box.set_margin_bottom(6);
    hotkey_list_box.set_valign(gtk::Align::Start);
    hotkey_list_box.set_hexpand(true);

    let d_space = dismiss_autocomplete_holder.clone();
    let space_click = gtk::GestureClick::new();
    space_click.connect_pressed(move |_, _, _, _| {
        if let Some(d) = d_space.borrow().as_ref() {
            d();
        }
    });
    inline_hotkeys_scroll.add_controller(space_click);

    inline_hotkeys_scroll.set_child(Some(&hotkey_list_box));
    hotkeys_revealer.set_child(Some(&inline_hotkeys_scroll));
    inline_speed_dial_box.append(&hotkeys_revealer);
    middle_box.append(&inline_speed_dial_box);

    let detached_spacer = gtk::Box::new(gtk::Orientation::Vertical, 0);
    detached_spacer.set_vexpand(true);
    detached_spacer.set_visible(false);
    let d_detached = dismiss_autocomplete_holder.clone();
    let detached_click = gtk::GestureClick::new();
    detached_click.connect_pressed(move |_, _, _, _| {
        if let Some(d) = d_detached.borrow().as_ref() {
            d();
        }
    });
    detached_spacer.add_controller(detached_click);
    middle_box.append(&detached_spacer);

    // 2c. Dedicated right-hand Speed Dial utility pane (shown on wide windows >= 850px)
    let speed_dial_pane = adw::ToolbarView::new();
    speed_dial_pane.add_css_class("sidebar-pane");
    speed_dial_pane.add_css_class("end");
    speed_dial_pane.add_css_class("speed-dial-pane");
    speed_dial_pane.set_width_request(235);
    let right_header = adw::HeaderBar::new();
    right_header.set_show_start_title_buttons(false);
    right_header.set_show_end_title_buttons(true);
    let right_title = adw::WindowTitle::new(&crate::i18n::tr("Favorites"), "");
    right_header.set_title_widget(Some(&right_title));
    speed_dial_pane.add_top_bar(&right_header);

    let right_hotkeys_scroll = gtk::ScrolledWindow::builder()
        .vexpand(true)
        .hexpand(true)
        .min_content_height(0)
        .propagate_natural_height(false)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .overlay_scrolling(true)
        .has_frame(false)
        .build();
    right_hotkeys_scroll.add_css_class("hotkeys-scroller");
    let d_space_r = dismiss_autocomplete_holder.clone();
    let space_click_r = gtk::GestureClick::new();
    space_click_r.connect_pressed(move |_, _, _, _| {
        if let Some(d) = d_space_r.borrow().as_ref() {
            d();
        }
    });
    right_hotkeys_scroll.add_controller(space_click_r);
    speed_dial_pane.set_content(Some(&right_hotkeys_scroll));

    let is_speed_dial_detached = Rc::new(Cell::new(false));
    let is_short_height = Rc::new(Cell::new(false));
    let dialpad_toggle_holder: Rc<RefCell<Option<gtk::ToggleButton>>> = Rc::new(RefCell::new(None));
    let set_speed_dial_detached: Rc<dyn Fn(bool)> = {
        let is_detached = is_speed_dial_detached.clone();
        let is_short = is_short_height.clone();
        let dp_holder = dialpad_toggle_holder.clone();
        let hk_btn = hotkeys_toggle_btn.clone();
        let hk_rev = hotkeys_revealer.clone();
        let was_open = speed_dial_was_open_before_dialpad.clone();
        let inline_box = inline_speed_dial_box.clone();
        let spacer = detached_spacer.clone();
        let inline_scroll = inline_hotkeys_scroll.clone();
        let right_scroll = right_hotkeys_scroll.clone();
        let list = hotkey_list_box.clone();
        Rc::new(move |detached: bool| {
            if is_detached.get() == detached {
                return;
            }
            is_detached.set(detached);
            if detached {
                inline_box.set_visible(false);
                spacer.set_visible(true);
                inline_scroll.set_child(gtk::Widget::NONE);
                list.set_margin_top(6);
                list.set_margin_bottom(6);
                right_scroll.set_child(Some(&list));
            } else {
                // If returning to inline mode on a short window while the dialpad is open,
                // fold inline Speed Dial immediately (without animation lag) so the Call button
                // can never be pushed off-screen.
                let dp_open = dp_holder
                    .borrow()
                    .as_ref()
                    .is_some_and(|b| b.is_active());
                if dp_open && is_short.get() && hk_btn.is_active() {
                    was_open.set(true);
                    hk_rev.set_transition_duration(0);
                    hk_btn.set_active(false);
                    hk_rev.set_reveal_child(false);
                    hk_rev.set_transition_duration(180);
                }
                right_scroll.set_child(gtk::Widget::NONE);
                list.set_margin_top(2);
                list.set_margin_bottom(6);
                inline_scroll.set_child(Some(&list));
                spacer.set_visible(false);
                inline_box.set_visible(true);
            }
        })
    };

    struct HotkeyItemRef {
        entity_id: i64,
        number: String,
        raw_name: String,
        display_name: String,
        led: gtk::Box,
        row: gtk::Box,
        btn: gtk::Button,
        live_presence: Rc<Cell<PresenceState>>,
        live_visible: Rc<Cell<Option<PresenceState>>>,
        live_status_text: Rc<RefCell<Option<String>>>,
        live_forwarding: Rc<Cell<bool>>,
    }

    fn apply_hotkey_presence(
        led: &gtk::Box,
        row_wrap: &gtk::Box,
        hk_btn: &gtk::Button,
        display_name: &str,
        number: &str,
        presence: Option<PresenceState>,
        status_text: Option<&str>,
        forwarding_enabled: bool,
    ) {
        crate::ui::update_presence_dot(led, presence);
        row_wrap.remove_css_class("hotkey-chip-busy");
        row_wrap.remove_css_class("hotkey-chip-ringing");
        hk_btn.remove_css_class("hotkey-chip-busy");
        hk_btn.remove_css_class("hotkey-chip-ringing");
        if let Some(p) = presence {
            match p {
                PresenceState::Busy => row_wrap.add_css_class("hotkey-chip-busy"),
                PresenceState::Ringing => row_wrap.add_css_class("hotkey-chip-ringing"),
                _ => {}
            }
            let action_hint = if p == PresenceState::Ringing {
                crate::i18n::tr("Ringing • Drag active call here to transfer")
            } else {
                crate::i18n::tr("Drag active call here to transfer")
            };
            let status_details =
                crate::ui::format_presence_tooltip_details(p, status_text, forwarding_enabled);
            let tip = format!(
                "<b>{}</b> ({})\n{}\n<span size=\"small\" alpha=\"75%\">{}</span>",
                gtk::glib::markup_escape_text(display_name),
                gtk::glib::markup_escape_text(number),
                status_details,
                action_hint
            );
            hk_btn.set_tooltip_markup(Some(&tip));
        } else {
            let action_hint = crate::i18n::tr("Drag active call here to transfer");
            let tip = format!(
                "<b>{}</b> ({})\n<span size=\"small\" alpha=\"75%\">{}</span>",
                gtk::glib::markup_escape_text(display_name),
                gtk::glib::markup_escape_text(number),
                action_hint
            );
            hk_btn.set_tooltip_markup(Some(&tip));
        }
    }

    let hk_list_pop = hotkey_list_box.clone();
    let sd_pop = speed_dials.clone();
    let contacts_hk = contacts.clone();
    let caps_hk = sidebar_caps.clone();
    let toast_hk = toast_overlay.clone();
    let on_hk_click = on_hotkey_click.clone();
    let can_hk_transfer = can_transfer.clone();
    let on_hk_transfer = on_transfer_call.clone();
    let on_hk_copy = on_copy_number.clone();
    let on_hk_fav = on_fav_changed.clone();
    let on_hk_chat = on_open_chat.clone();
    let hk_reload_holder: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));
    let hk_reload_self = hk_reload_holder.clone();
    let hotkey_items: Rc<RefCell<Vec<HotkeyItemRef>>> = Rc::new(RefCell::new(Vec::new()));
    let hk_items_pop = hotkey_items.clone();

    let populate_hotkeys: Rc<dyn Fn()> = Rc::new(move || {
        while let Some(child) = hk_list_pop.first_child() {
            hk_list_pop.remove(&child);
        }
        hk_items_pop.borrow_mut().clear();

        let sds = sd_pop.borrow().clone();
        let c_list = contacts_hk.borrow();
        let caps = caps_hk.get();

        if sds.is_empty() {
            let empty_lbl = gtk::Label::new(Some(&crate::i18n::tr(
                "Favorite contacts to see them here",
            )));
            empty_lbl.add_css_class("caption");
            empty_lbl.add_css_class("dim-label");
            empty_lbl.set_wrap(true);
            empty_lbl.set_justify(gtk::Justification::Center);
            empty_lbl.set_margin_top(24);
            empty_lbl.set_margin_start(8);
            empty_lbl.set_margin_end(8);
            hk_list_pop.append(&empty_lbl);
            return;
        }

        for sd in sds.iter() {
            let target_id = format!("swyx-{}", sd.entity_id);
            let matched = c_list.iter().find(|c| {
                (sd.entity_id > 0 && c.id == target_id)
                    || (!sd.number.is_empty() && c.extension == sd.number)
                    || (!sd.name.is_empty() && c.name == sd.name)
            });

            let blf_presence = (sd.state >= 2).then(|| PresenceState::from_swyx_clmgr_state(sd.state));
            let presence = if caps.pbx_presence {
                matched
                    .map(|c| c.presence)
                    .unwrap_or_else(|| PresenceState::from_swyx_clmgr_state(sd.state))
            } else {
                blf_presence.unwrap_or(PresenceState::LoggedOut)
            };
            let visible_presence = if caps.pbx_presence {
                matched
                    .map(|c| c.has_pbx_presence())
                    .unwrap_or(true)
                    .then_some(presence)
            } else {
                // Standard SIP / Asterisk RFC 4235 BLF: show live status once the PBX reports it,
                // staying cleanly hidden on servers without BLF (e.g. FRITZ!Box / Sipgate).
                blf_presence
            };

            let raw_name = if !sd.name.is_empty() {
                &sd.name
            } else if let Some(c) = matched {
                &c.name
            } else {
                &sd.number
            };
            let display_name = format_hotkey_display_name(raw_name);
            let number = sd.number.clone();

            let row_wrap = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            row_wrap.add_css_class("hotkey-row");
            row_wrap.set_hexpand(true);

            let chip_box = gtk::Box::new(gtk::Orientation::Horizontal, 10);
            chip_box.set_valign(gtk::Align::Center);
            chip_box.set_hexpand(true);

            let led = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            led.add_css_class("hotkey-led");
            led.set_valign(gtk::Align::Center);
            chip_box.append(&led);

            let name_lbl = gtk::Label::new(Some(&display_name));
            name_lbl.add_css_class("hotkey-name");
            name_lbl.set_hexpand(true);
            name_lbl.set_halign(gtk::Align::Start);
            name_lbl.set_ellipsize(gtk::pango::EllipsizeMode::End);
            chip_box.append(&name_lbl);

            let hk_btn = gtk::Button::new();
            hk_btn.set_child(Some(&chip_box));
            hk_btn.add_css_class("flat");
            hk_btn.add_css_class("hotkey-chip");
            hk_btn.set_hexpand(true);

            let init_status_text = matched.and_then(|c| c.status_text.clone());
            let init_forwarding = matched.map(|c| c.forwarding_enabled).unwrap_or(false);
            apply_hotkey_presence(
                &led,
                &row_wrap,
                &hk_btn,
                &display_name,
                &number,
                visible_presence,
                init_status_text.as_deref(),
                init_forwarding,
            );
            let live_presence = Rc::new(Cell::new(presence));
            let live_visible = Rc::new(Cell::new(visible_presence));
            let live_status_text = Rc::new(RefCell::new(init_status_text));
            let live_forwarding = Rc::new(Cell::new(init_forwarding));

            // Left-click: call colleague (or pick up call if currently ringing)
            let on_click = on_hk_click.clone();
            let c_name_click = display_name.clone();
            let c_num_click = number.clone();
            let lp_click = live_presence.clone();
            hk_btn.connect_clicked(move |_| {
                if !c_num_click.is_empty() {
                    on_click(c_name_click.clone(), c_num_click.clone(), lp_click.get());
                }
            });

            hk_items_pop.borrow_mut().push(HotkeyItemRef {
                entity_id: sd.entity_id,
                number: number.clone(),
                raw_name: sd.name.clone(),
                display_name: display_name.clone(),
                led: led.clone(),
                row: row_wrap.clone(),
                btn: hk_btn.clone(),
                live_presence,
                live_visible,
                live_status_text,
                live_forwarding,
            });

            // Drag & drop target: drop a call line directly onto speed dial to transfer
            crate::ui::attach_call_drop_target(
                &hk_btn,
                display_name.clone(),
                number.clone(),
                on_hk_transfer.clone(),
            );

            // Context actions popover (right-click at cursor, touch long-press, or Menu/Shift+F10)
            let pop = gtk::Popover::new();
            pop.set_has_arrow(true);
            pop.set_parent(&hk_btn);
            let pop_destroy = pop.clone();
            hk_btn.connect_destroy(move |_| {
                pop_destroy.unparent();
            });

            let m_box = gtk::Box::new(gtk::Orientation::Horizontal, 4);
            m_box.set_margin_top(4);
            m_box.set_margin_bottom(4);
            m_box.set_margin_start(4);
            m_box.set_margin_end(4);

            let trans_btn = gtk::Button::from_icon_name("mail-forward-symbolic");
            trans_btn.add_css_class("flat");
            trans_btn.add_css_class("circular");
            trans_btn.add_css_class("transfer-context-btn");
            let trans_tip = crate::i18n::trf(
                "Transfer Call to {name}",
                &[("name", &display_name)],
            );
            trans_btn.set_tooltip_text(Some(&trans_tip));
            trans_btn.update_property(&[gtk::accessible::Property::Label(&trans_tip)]);
            let p_tr = pop.clone();
            let on_tr = on_hk_transfer.clone();
            let n_tr = display_name.clone();
            let num_tr = number.clone();
            trans_btn.connect_clicked(move |_| {
                p_tr.popdown();
                on_tr(n_tr.clone(), num_tr.clone());
            });
            m_box.append(&trans_btn);

            // Instant message / chat (only when provider supports chat and contact is internal)
            let is_swyx_internal = crate::models::is_internal_extension(&number)
                || matched.as_ref().map(|c| c.is_internal()).unwrap_or(false);

            if caps.chat && is_swyx_internal {
                let chat_btn = gtk::Button::from_icon_name("chat-message-new-symbolic");
                chat_btn.add_css_class("flat");
                chat_btn.add_css_class("circular");
                let chat_tip = crate::i18n::trf("Chat with {name}", &[("name", &display_name)]);
                chat_btn.set_tooltip_text(Some(&chat_tip));
                chat_btn.update_property(&[gtk::accessible::Property::Label(&chat_tip)]);

                let p_ch = pop.clone();
                let on_ch = on_hk_chat.clone();
                let n_ch = display_name.clone();
                let num_ch = number.clone();
                chat_btn.connect_clicked(move |_| {
                    p_ch.popdown();
                    on_ch(n_ch.clone(), num_ch.clone());
                });
                m_box.append(&chat_btn);
            }

            let copy_btn = gtk::Button::from_icon_name("edit-copy-symbolic");
            copy_btn.add_css_class("flat");
            copy_btn.add_css_class("circular");
            copy_btn.set_tooltip_text(Some(&crate::i18n::tr("Copy Number")));
            copy_btn.update_property(&[gtk::accessible::Property::Label(&crate::i18n::tr("Copy Number"))]);
            let p_cp = pop.clone();
            let on_cp = on_hk_copy.clone();
            let num_cp = number.clone();
            copy_btn.connect_clicked(move |_| {
                p_cp.popdown();
                on_cp(num_cp.clone());
            });
            m_box.append(&copy_btn);

            let rem_btn = gtk::Button::from_icon_name("starred-symbolic");
            rem_btn.add_css_class("flat");
            rem_btn.add_css_class("circular");
            rem_btn.add_css_class("favorite-star-gold");
            rem_btn.set_tooltip_text(Some(&crate::i18n::tr("Remove from Favorites")));
            rem_btn.update_property(&[gtk::accessible::Property::Label(&crate::i18n::tr("Remove from Favorites"))]);
            let p_rm = pop.clone();
            let sd_rm = sd_pop.clone();
            let toast_rm = toast_hk.clone();
            let on_fav_rm = on_hk_fav.clone();
            let rl_self = hk_reload_self.clone();
            let n_rm = display_name.clone();
            let raw_rm = sd.name.clone();
            let num_rm = number.clone();
            rem_btn.connect_clicked(move |_| {
                p_rm.popdown();
                sd_rm.borrow_mut().retain(|item| {
                    let num_m = !item.number.is_empty() && item.number == num_rm;
                    let name_m = !item.name.is_empty() && (item.name == raw_rm || item.name == n_rm);
                    !(num_m || name_m)
                });
                let t = adw::Toast::new(&crate::i18n::trf("{name} removed from favorites", &[("name", &n_rm)]));
                t.set_timeout(2);
                toast_rm.add_toast(t);
                if let Some(r) = rl_self.borrow().as_ref() {
                    r();
                }
                on_fav_rm();
            });
            m_box.append(&rem_btn);

            pop.set_child(Some(&m_box));

            let show_pop: Rc<dyn Fn(Option<gtk::gdk::Rectangle>)> = {
                let pop_vis = pop.clone();
                let trans_vis = trans_btn.clone();
                let can_trans_vis = can_hk_transfer.clone();
                Rc::new(move |rect| {
                    trans_vis.set_visible((can_trans_vis)());
                    pop_vis.set_pointing_to(rect.as_ref());
                    pop_vis.popup();
                })
            };

            let show_rc = show_pop.clone();
            let rc = gtk::GestureClick::new();
            rc.set_button(3);
            rc.connect_pressed(move |gesture, _, x, y| {
                gesture.set_state(gtk::EventSequenceState::Claimed);
                show_rc(Some(gtk::gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
            });
            hk_btn.add_controller(rc);

            let show_lp = show_pop.clone();
            let lp = gtk::GestureLongPress::new();
            lp.set_touch_only(true);
            lp.connect_pressed(move |gesture, x, y| {
                gesture.set_state(gtk::EventSequenceState::Claimed);
                show_lp(Some(gtk::gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
            });
            hk_btn.add_controller(lp);

            let show_key = show_pop.clone();
            let key_ctrl = gtk::EventControllerKey::new();
            key_ctrl.connect_key_pressed(move |_, keyval, _, state| {
                let is_menu_key = keyval == gtk::gdk::Key::Menu
                    || (keyval == gtk::gdk::Key::F10 && state.contains(gtk::gdk::ModifierType::SHIFT_MASK));
                if is_menu_key {
                    show_key(None);
                    gtk::glib::Propagation::Stop
                } else {
                    gtk::glib::Propagation::Proceed
                }
            });
            hk_btn.add_controller(key_ctrl);

            row_wrap.append(&hk_btn);
            hk_list_pop.append(&row_wrap);
        }
    });

    *hk_reload_holder.borrow_mut() = Some(populate_hotkeys.clone());
    populate_hotkeys();

    let hk_items_pres = hotkey_items.clone();
    let contacts_hk_pres = contacts.clone();
    let sd_hk_pres = speed_dials.clone();
    let caps_hk_pres = sidebar_caps.clone();
    let refresh_hotkeys_presence: Rc<dyn Fn()> = Rc::new(move || {
        let show_pbx = caps_hk_pres.get().pbx_presence;
        let c_list = contacts_hk_pres.borrow();
        let sds = sd_hk_pres.borrow();
        for item in hk_items_pres.borrow().iter() {
            let target_id = format!("swyx-{}", item.entity_id);
            let matched = c_list.iter().find(|c| {
                (item.entity_id > 0 && c.id == target_id)
                    || (!item.number.is_empty() && c.extension == item.number)
                    || (!item.raw_name.is_empty() && c.name == item.raw_name)
            });
            let sd_entry = sds.iter().find(|sd| {
                (item.entity_id > 0 && sd.entity_id == item.entity_id)
                    || (!item.number.is_empty() && sd.number == item.number)
            });
            let blf_presence = sd_entry
                .filter(|sd| sd.state >= 2)
                .map(|sd| PresenceState::from_swyx_clmgr_state(sd.state));
            let new_pres = if show_pbx {
                matched
                    .map(|c| c.presence)
                    .or_else(|| sd_entry.map(|sd| PresenceState::from_swyx_clmgr_state(sd.state)))
                    .unwrap_or(PresenceState::LoggedOut)
            } else {
                blf_presence.unwrap_or(PresenceState::LoggedOut)
            };
            let visible_pres = if show_pbx {
                matched
                    .map(|c| c.has_pbx_presence())
                    .unwrap_or(true)
                    .then_some(new_pres)
            } else {
                blf_presence
            };
            let new_status_text = matched.and_then(|c| c.status_text.clone());
            let new_forwarding = matched.map(|c| c.forwarding_enabled).unwrap_or(false);
            let meta_changed = *item.live_status_text.borrow() != new_status_text
                || item.live_forwarding.get() != new_forwarding;
            if item.live_presence.get() != new_pres
                || item.live_visible.get() != visible_pres
                || meta_changed
            {
                item.live_presence.set(new_pres);
                item.live_visible.set(visible_pres);
                *item.live_status_text.borrow_mut() = new_status_text.clone();
                item.live_forwarding.set(new_forwarding);
                apply_hotkey_presence(
                    &item.led,
                    &item.row,
                    &item.btn,
                    &item.display_name,
                    &item.number,
                    visible_pres,
                    new_status_text.as_deref(),
                    new_forwarding,
                );
            }
        }
    });

    let apply_capabilities: Rc<dyn Fn(crate::swyx_bridge::ProviderCapabilities)> = {
        let caps_cell = sidebar_caps.clone();
        let fwd_sec = fwd_section_box.clone();
        let pbx_btns = pbx_only_pres_btns.clone();
        let e_status_cap = entry_status.clone();
        let refresh_hdr_cap = refresh_user_header.clone();
        let reload_hk_cap = populate_hotkeys.clone();
        Rc::new(move |caps| {
            caps_cell.set(caps);
            fwd_sec.set_visible(caps.call_forwarding);
            e_status_cap.set_visible(caps.pbx_presence);
            for btn in pbx_btns.borrow().iter() {
                btn.set_visible(caps.pbx_presence);
            }
            refresh_hdr_cap();
            reload_hk_cap();
        })
    };

    // 3. Universal quick dialer (compact, anchored at bottom)
    let dial_sep = gtk::Separator::new(gtk::Orientation::Horizontal);
    upper_sidebar_box.append(&dial_sep);

    // A. "Dial" header with expandable keypad toggle (lives inside upper_sidebar_box so the
    // floating autocomplete card overlays cleanly directly above search_entry)
    let dial_header = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    dial_header.set_margin_start(12);
    dial_header.set_margin_end(12);
    dial_header.set_margin_top(8);
    dial_header.set_margin_bottom(6);

    let dial_title = gtk::Label::new(Some(&crate::i18n::tr("Dial")));
    dial_title.add_css_class("caption-heading");
    dial_title.add_css_class("dim-label");
    dial_title.set_hexpand(true);
    dial_title.set_halign(gtk::Align::Start);
    dial_title.set_valign(gtk::Align::Center);

    let dialpad_toggle = gtk::ToggleButton::new();
    dialpad_toggle.set_icon_name("input-dialpad-symbolic");
    dialpad_toggle.add_css_class("flat");
    dialpad_toggle.add_css_class("circular");
    dialpad_toggle.add_css_class("sidebar-dialpad-toggle");
    dialpad_toggle.set_valign(gtk::Align::Center);
    dialpad_toggle.set_tooltip_text(Some(&crate::i18n::tr(if initial_dialpad_visible {
        "Hide Dialpad"
    } else {
        "Show Dialpad"
    })));
    dialpad_toggle.update_property(&[gtk::accessible::Property::Label(&crate::i18n::tr("Keypad"))]);

    dial_header.append(&dial_title);
    dial_header.append(&dialpad_toggle);
    upper_sidebar_box.append(&dial_header);

    let dial_box = gtk::Box::new(gtk::Orientation::Vertical, 6);
    dial_box.set_margin_start(12);
    dial_box.set_margin_end(12);
    dial_box.set_margin_top(0);
    dial_box.set_margin_bottom(12);

    // B. Input field "Number or name"
    let search_entry = gtk::SearchEntry::new();
    search_entry.set_placeholder_text(Some(&crate::i18n::tr("Number or name")));
    search_entry.set_width_chars(10);
    search_entry.set_hexpand(true);
    search_entry.set_halign(gtk::Align::Fill);
    search_entry.add_css_class("search-dial-entry");

    // Autocomplete Floating Card (in-window overlay pinned above search_entry so the
    // bottom edge stays stationary and only the top edge morphs smoothly without OS popup bounce)
    let autocomplete_card = gtk::Box::new(gtk::Orientation::Vertical, 0);
    autocomplete_card.add_css_class("autocomplete-card");
    autocomplete_card.set_valign(gtk::Align::End);
    autocomplete_card.set_halign(gtk::Align::Fill);
    autocomplete_card.set_margin_start(12);
    autocomplete_card.set_margin_end(12);
    autocomplete_card.set_margin_top(6);
    autocomplete_card.set_margin_bottom(6);
    autocomplete_card.set_focusable(false);
    autocomplete_card.set_focus_on_click(false);
    autocomplete_card.set_visible(false);

    let pop_list = gtk::Box::new(gtk::Orientation::Vertical, 0);
    pop_list.add_css_class("autocomplete-list");
    pop_list.set_valign(gtk::Align::Start);
    pop_list.set_focusable(false);
    pop_list.set_focus_on_click(false);

    let pop_clip = gtk::ScrolledWindow::builder()
        .child(&pop_list)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::External)
        .min_content_width(0)
        .min_content_height(0)
        .propagate_natural_height(false)
        .has_frame(false)
        .hexpand(true)
        .build();
    pop_clip.add_css_class("autocomplete-clip");
    pop_clip.set_focusable(false);
    pop_clip.set_focus_on_click(false);
    autocomplete_card.append(&pop_clip);
    upper_overlay.add_overlay(&autocomplete_card);

    let pop_current_h: Rc<Cell<f64>> = Rc::new(Cell::new(0.0));
    let pop_height_anim: Rc<RefCell<Option<adw::TimedAnimation>>> = Rc::new(RefCell::new(None));
    let anim_gen: Rc<Cell<u64>> = Rc::new(Cell::new(0));
    let shown_slot_count: Rc<Cell<usize>> = Rc::new(Cell::new(0));
    let debounce_source: Rc<RefCell<Option<gtk::glib::SourceId>>> = Rc::new(RefCell::new(None));

    // Pre-allocated slot pool (up to 4 items) for 0ms lag-free updates; pop_clip morphs the box height
    struct AutocompleteSlot {
        btn: gtk::Button,
        title_lbl: gtk::Label,
        sub_lbl: gtk::Label,
        avatar: adw::Avatar,
        dot: gtk::Box,
        ext_target: Rc<RefCell<String>>,
    }

    struct CachedSearchEntry {
        name: String,
        name_lower: String,
        name_words: Vec<String>,
        extension: String,
        phone: String,
        extra_count: usize,
        digits_all: String,
        dept_lower: String,
        department: String,
        presence: crate::models::PresenceState,
    }

    let build_digits_all = |c: &Contact| -> String {
        let mut parts: Vec<String> = Vec::new();
        for raw in std::iter::once(c.extension.as_str())
            .chain(std::iter::once(c.phone.as_str()))
            .chain(c.extra_phones.iter().map(|ep| ep.number.as_str()))
        {
            let d = normalize_digits_str(raw);
            if !d.is_empty() {
                parts.push(d);
            }
        }
        parts.join(" ")
    };

    let build_name_words = |name_lower: &str| -> Vec<String> {
        name_lower
            .split(|ch: char| ch.is_whitespace() || matches!(ch, ',' | '-' | '/' | '(' | ')'))
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .collect()
    };

    let mut slots = Vec::new();
    for _ in 0..4 {
        let ext_target = Rc::new(RefCell::new(String::new()));
        let btn = gtk::Button::new();
        btn.add_css_class("flat");
        btn.add_css_class("autocomplete-item");
        btn.set_focusable(false);
        btn.set_focus_on_click(false);
        btn.set_hexpand(true);

        let row_box = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        row_box.set_valign(gtk::Align::Center);
        row_box.set_hexpand(true);

        let avatar = adw::Avatar::new(30, Some(""), true);
        avatar.set_size_request(30, 30);
        avatar.set_valign(gtk::Align::Center);
        avatar.set_halign(gtk::Align::Center);

        let overlay = gtk::Overlay::new();
        overlay.set_size_request(32, 32);
        overlay.set_valign(gtk::Align::Center);
        overlay.set_halign(gtk::Align::Center);
        overlay.set_overflow(gtk::Overflow::Visible);
        overlay.set_child(Some(&avatar));

        let dot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        dot.add_css_class("presence-badge-dot");
        dot.set_halign(gtk::Align::End);
        dot.set_valign(gtk::Align::End);
        overlay.add_overlay(&dot);

        row_box.append(&overlay);

        let text_box = gtk::Box::new(gtk::Orientation::Vertical, 1);
        text_box.set_valign(gtk::Align::Center);
        text_box.set_hexpand(true);

        let title_lbl = gtk::Label::new(None);
        title_lbl.add_css_class("autocomplete-title");
        title_lbl.set_halign(gtk::Align::Start);
        title_lbl.set_xalign(0.0);
        title_lbl.set_ellipsize(gtk::pango::EllipsizeMode::End);
        title_lbl.set_single_line_mode(true);
        text_box.append(&title_lbl);

        let sub_lbl = gtk::Label::new(None);
        sub_lbl.add_css_class("caption");
        sub_lbl.add_css_class("dim-label");
        sub_lbl.set_halign(gtk::Align::Start);
        sub_lbl.set_xalign(0.0);
        sub_lbl.set_ellipsize(gtk::pango::EllipsizeMode::End);
        sub_lbl.set_single_line_mode(true);
        text_box.append(&sub_lbl);

        row_box.append(&text_box);
        btn.set_child(Some(&row_box));

        let se_clone = search_entry.clone();
        let d_slot = dismiss_autocomplete_holder.clone();
        let ext_ref = ext_target.clone();
        btn.connect_clicked(move |_| {
            let num = ext_ref.borrow().clone();
            if !num.is_empty() {
                if let Some(d) = d_slot.borrow().as_ref() {
                    d();
                }
                se_clone.set_text(&num);
                se_clone.grab_focus();
                se_clone.set_position(-1);
            }
        });

        btn.set_visible(false);
        pop_list.append(&btn);
        slots.push(AutocompleteSlot {
            btn,
            title_lbl,
            sub_lbl,
            avatar,
            dot,
            ext_target,
        });
    }

    let slots_ref = Rc::new(slots);
    let selected_idx: Rc<Cell<Option<usize>>> = Rc::new(Cell::new(None));
    let visible_count: Rc<Cell<usize>> = Rc::new(Cell::new(0));

    let apply_selection: Rc<dyn Fn(Option<usize>)> = {
        let sel = selected_idx.clone();
        let sr = slots_ref.clone();
        Rc::new(move |next_idx| {
            sel.set(next_idx);
            for (i, slot) in sr.iter().enumerate() {
                if next_idx == Some(i) {
                    slot.btn.add_css_class("autocomplete-row-selected");
                } else {
                    slot.btn.remove_css_class("autocomplete-row-selected");
                }
            }
        })
    };

    let hide_autocomplete_card: Rc<dyn Fn()> = {
        let anim_gen_h = anim_gen.clone();
        let anim_h = pop_height_anim.clone();
        let apply_sel_h = apply_selection.clone();
        let vis_h = visible_count.clone();
        let shown_h = shown_slot_count.clone();
        let cur_h = pop_current_h.clone();
        let card_h = autocomplete_card.clone();
        let sr_h = slots_ref.clone();
        Rc::new(move || {
            anim_gen_h.set(anim_gen_h.get().wrapping_add(1));
            if let Some(a) = anim_h.borrow_mut().take() {
                a.pause();
            }
            apply_sel_h(None);
            vis_h.set(0);
            shown_h.set(0);
            cur_h.set(0.0);
            card_h.set_visible(false);
            for s in sr_h.iter() {
                s.btn.set_visible(false);
                s.btn.set_can_target(true);
            }
        })
    };

    let dismiss_autocomplete: Rc<dyn Fn()> = {
        let is_typing_d = is_user_typing.clone();
        let db_d = debounce_source.clone();
        let hide_d = hide_autocomplete_card.clone();
        Rc::new(move || {
            is_typing_d.set(false);
            if let Some(src) = db_d.borrow_mut().take() {
                src.remove();
            }
            hide_d();
        })
    };
    *dismiss_autocomplete_holder.borrow_mut() = Some(dismiss_autocomplete.clone());

    let type_demo_dial: Rc<dyn Fn(&str)> = {
        let is_typing_td = is_user_typing.clone();
        let se_td = search_entry.clone();
        let dismiss_td = dismiss_autocomplete.clone();
        Rc::new(move |text: &str| {
            if text.is_empty() {
                dismiss_td();
                se_td.set_text("");
            } else {
                is_typing_td.set(true);
                if !se_td.has_focus() {
                    se_td.grab_focus();
                }
                let cur = se_td.text().to_string();
                if let Some(suffix) = text.strip_prefix(&cur) {
                    if !suffix.is_empty() {
                        let mut pos = -1;
                        se_td.insert_text(suffix, &mut pos);
                    }
                } else {
                    se_td.set_text(text);
                }
                se_td.set_position(-1);
            }
        })
    };

    // A. Key Controller (Capture phase so events arrive before GtkSearchEntry's internal GtkText)
    let key_ctrl = gtk::EventControllerKey::new();
    key_ctrl.set_propagation_phase(gtk::PropagationPhase::Capture);
    let is_typing_key = is_user_typing.clone();
    let card_nav = autocomplete_card.clone();
    let dismiss_nav = dismiss_autocomplete.clone();
    let sel_nav = selected_idx.clone();
    let vis_nav = visible_count.clone();
    let apply_sel_nav = apply_selection.clone();
    let sr_nav = slots_ref.clone();
    let se_nav = search_entry.clone();
    key_ctrl.connect_key_pressed(move |_, keyval, _keycode, _state| {
        let count = vis_nav.get();
        if card_nav.is_visible() && count > 0 {
            match keyval {
                gtk::gdk::Key::Down | gtk::gdk::Key::KP_Down => {
                    let next = match sel_nav.get() {
                        Some(i) => (i + 1) % count,
                        None => 0,
                    };
                    apply_sel_nav(Some(next));
                    return gtk::glib::Propagation::Stop;
                }
                gtk::gdk::Key::Up | gtk::gdk::Key::KP_Up => {
                    let prev = match sel_nav.get() {
                        Some(i) => (i + count - 1) % count,
                        None => count - 1,
                    };
                    apply_sel_nav(Some(prev));
                    return gtk::glib::Propagation::Stop;
                }
                gtk::gdk::Key::Return | gtk::gdk::Key::KP_Enter => {
                    if let Some(idx) = sel_nav.get().filter(|&i| i < count) {
                        let num = sr_nav[idx].ext_target.borrow().clone();
                        dismiss_nav();
                        if !num.is_empty() {
                            se_nav.set_text(&num);
                            se_nav.set_position(-1);
                        }
                        return gtk::glib::Propagation::Stop;
                    }
                }
                gtk::gdk::Key::Escape => {
                    dismiss_nav();
                    return gtk::glib::Propagation::Stop;
                }
                _ => {}
            }
        }
        let is_non_typing = matches!(
            keyval,
            gtk::gdk::Key::Shift_L
                | gtk::gdk::Key::Shift_R
                | gtk::gdk::Key::Control_L
                | gtk::gdk::Key::Control_R
                | gtk::gdk::Key::Alt_L
                | gtk::gdk::Key::Alt_R
                | gtk::gdk::Key::Super_L
                | gtk::gdk::Key::Super_R
                | gtk::gdk::Key::Meta_L
                | gtk::gdk::Key::Meta_R
                | gtk::gdk::Key::ISO_Level3_Shift
                | gtk::gdk::Key::Tab
                | gtk::gdk::Key::ISO_Left_Tab
                | gtk::gdk::Key::Escape
                | gtk::gdk::Key::Return
                | gtk::gdk::Key::KP_Enter
        );
        if !is_non_typing {
            is_typing_key.set(true);
        }
        gtk::glib::Propagation::Proceed
    });
    search_entry.add_controller(key_ctrl);

    // B. Focus Controller: Dismiss card when focus leaves search entry
    let focus_ctrl = gtk::EventControllerFocus::new();
    let dismiss_focus = dismiss_autocomplete.clone();
    focus_ctrl.connect_leave(move |_| {
        dismiss_focus();
    });

    // C. Contains-focus notify on FocusController
    let dismiss_cf = dismiss_autocomplete.clone();
    focus_ctrl.connect_contains_focus_notify(move |ctrl| {
        if !ctrl.contains_focus() {
            dismiss_cf();
        }
    });
    search_entry.add_controller(focus_ctrl);

    // D. Escape key / stop search cancels autocomplete
    let dismiss_esc = dismiss_autocomplete.clone();
    search_entry.connect_stop_search(move |_| {
        dismiss_esc();
    });

    let contacts_search = contacts.clone();
    let speed_dials_search = speed_dials.clone();
    let search_cache: Rc<RefCell<Vec<CachedSearchEntry>>> = Rc::new(RefCell::new(Vec::new()));
    let db_ref = debounce_source.clone();
    let is_typing_sc = is_user_typing.clone();
    let vis_sc = visible_count.clone();
    let shown_sc = shown_slot_count.clone();
    let apply_sel_sc = apply_selection.clone();
    let card_ref = autocomplete_card.clone();
    let hide_card_ref = hide_autocomplete_card.clone();
    let overlay_ref = upper_overlay.clone();
    let pop_list_ref = pop_list.clone();
    let pop_clip_ref = pop_clip.clone();
    let pop_cur_h_ref = pop_current_h.clone();
    let pop_anim_ref = pop_height_anim.clone();
    let anim_gen_ref = anim_gen.clone();

    search_entry.connect_search_changed(move |entry| {
        if let Some(src) = db_ref.borrow_mut().take() {
            src.remove();
        }

        let query = entry.text().trim().to_lowercase();
        let entry_sc = entry.clone();
        let s_slots = slots_ref.clone();
        let c_search = contacts_search.clone();
        let sd_search = speed_dials_search.clone();
        let s_cache = search_cache.clone();
        let db_inner = db_ref.clone();
        let is_typing_inner = is_typing_sc.clone();
        let vis_inner = vis_sc.clone();
        let shown_inner = shown_sc.clone();
        let apply_sel_inner = apply_sel_sc.clone();
        let card_sc = card_ref.clone();
        let hide_card_sc = hide_card_ref.clone();
        let upper_overlay_sc = overlay_ref.clone();
        let pop_list_sc = pop_list_ref.clone();
        let pop_clip_sc = pop_clip_ref.clone();
        let pop_current_h_sc = pop_cur_h_ref.clone();
        let pop_height_anim_sc = pop_anim_ref.clone();
        let anim_gen_sc = anim_gen_ref.clone();

        let src = gtk::glib::timeout_add_local_once(std::time::Duration::from_millis(30), move || {
            db_inner.borrow_mut().take();

            let live_query = entry_sc.text().trim().to_lowercase();
            let query = if !live_query.is_empty() {
                live_query
            } else {
                query
            };
            if query.is_empty() || !is_typing_inner.get() {
                hide_card_sc();
                return;
            }

            // Zero-allocation steady-state cache sync (rebuilds only changed contact entries)
            let mut cache = s_cache.borrow_mut();
            let c_borrow = c_search.borrow();
            if cache.len() != c_borrow.len() {
                cache.clear();
                for c in c_borrow.iter() {
                    let name_lower = c.name.to_lowercase();
                    let name_words = build_name_words(&name_lower);
                    cache.push(CachedSearchEntry {
                        name: c.name.clone(),
                        name_lower,
                        name_words,
                        extension: c.extension.clone(),
                        phone: c.phone.clone(),
                        extra_count: c.extra_phones.len(),
                        digits_all: build_digits_all(c),
                        dept_lower: c.department.to_lowercase(),
                        department: c.department.clone(),
                        presence: c.presence,
                    });
                }
            } else {
                for (ce, c) in cache.iter_mut().zip(c_borrow.iter()) {
                    ce.presence = c.presence;
                    let name_changed = ce.name != c.name;
                    if name_changed {
                        ce.name = c.name.clone();
                        ce.name_lower = c.name.to_lowercase();
                        ce.name_words = build_name_words(&ce.name_lower);
                    }
                    let num_changed = ce.extension != c.extension
                        || ce.phone != c.phone
                        || ce.extra_count != c.extra_phones.len();
                    if num_changed {
                        ce.extension = c.extension.clone();
                        ce.phone = c.phone.clone();
                        ce.extra_count = c.extra_phones.len();
                        ce.digits_all = build_digits_all(c);
                    }
                    if ce.department != c.department {
                        ce.department = c.department.clone();
                        ce.dept_lower = c.department.to_lowercase();
                    }
                }
            }
            drop(c_borrow);

            let sd_borrow = sd_search.borrow();
            let mut ranked: Vec<(u32, usize)> = Vec::new();
            for (idx, c) in cache.iter().enumerate() {
                let is_fav = sd_borrow.iter().any(|sd| {
                    (!c.extension.is_empty() && sd.number == c.extension)
                        || (!c.phone.is_empty() && sd.number == c.phone)
                        || (!sd.name.is_empty() && sd.name == c.name)
                });
                if let Some(score) = score_dial_search_match(
                    &query,
                    &c.name_lower,
                    &c.name_words,
                    &c.extension,
                    &c.digits_all,
                    &c.dept_lower,
                    is_fav,
                ) {
                    ranked.push((score, idx));
                }
            }
            drop(sd_borrow);

            ranked.sort_by(|(sa, ia), (sb, ib)| {
                sb.cmp(sa)
                    .then_with(|| cache[*ia].name_lower.cmp(&cache[*ib].name_lower))
            });

            let count = ranked.len().min(4);
            if count == 0 {
                hide_card_sc();
                return;
            }

            apply_sel_inner(None);
            let prev_shown = shown_inner.get();
            vis_inner.set(count);
            for (slot_idx, (_, cache_idx)) in ranked.into_iter().take(4).enumerate() {
                let c = &cache[cache_idx];
                let slot = &s_slots[slot_idx];
                slot.title_lbl.set_text(&c.name);
                let primary_num = if !c.extension.is_empty() {
                    &c.extension
                } else {
                    &c.phone
                };
                let subtitle = if c.department.trim().is_empty() {
                    primary_num.to_string()
                } else {
                    format!("{} • {}", primary_num, c.department.trim())
                };
                slot.sub_lbl.set_text(&subtitle);

                let clean = crate::ui::clean_name_for_avatar(&c.name);
                slot.avatar.set_text(Some(&clean));
                if let Some(texture) = crate::ui::get_contact_photo(&c.name) {
                    slot.avatar.set_custom_image(Some(&texture));
                } else {
                    slot.avatar.set_custom_image(None::<&gtk::gdk::Texture>);
                }

                slot.dot.remove_css_class("presence-available");
                slot.dot.remove_css_class("presence-busy");
                slot.dot.remove_css_class("presence-away");
                slot.dot.remove_css_class("presence-offline");
                slot.dot.remove_css_class("presence-empty");
                slot.dot.remove_css_class("presence-ringing");
                slot.dot.add_css_class(c.presence.css_class());

                *slot.ext_target.borrow_mut() = if !c.extension.is_empty() {
                    c.extension.clone()
                } else {
                    c.phone.clone()
                };
            }

            // Measure target height synchronously before returning to the GTK loop (zero frame flash)
            for (i, slot) in s_slots.iter().enumerate() {
                slot.btn.set_visible(i < count);
                slot.btn.set_can_target(i < count);
            }
            let avail_w = (upper_overlay_sc.width() - 34).max(160);
            let (_, nat_h, _, _) = pop_list_sc.measure(gtk::Orientation::Vertical, avail_w);
            let max_h = if upper_overlay_sc.height() > 80 {
                (upper_overlay_sc.height() - 16).clamp(52, 260)
            } else {
                260
            };
            let target_h = nat_h.clamp(46, max_h) as f64;

            let my_gen = anim_gen_sc.get().wrapping_add(1);
            anim_gen_sc.set(my_gen);
            if let Some(a) = pop_height_anim_sc.borrow_mut().take() {
                a.pause();
            }

            if !card_sc.is_visible() {
                shown_inner.set(count);
                pop_clip_sc.vadjustment().set_value(0.0);
                pop_clip_sc.set_size_request(-1, target_h.round() as i32);
                pop_current_h_sc.set(target_h);
                card_sc.set_visible(true);
            } else {
                let from_h = pop_current_h_sc.get().max(46.0);
                if (from_h - target_h).abs() > 1.0 {
                    if target_h < from_h && prev_shown > count {
                        // Keep trailing old slots visible while clipping downward so zero blank gap flashes
                        for slot in s_slots.iter().take(prev_shown.min(s_slots.len())).skip(count) {
                            slot.btn.set_visible(true);
                            slot.btn.set_can_target(false);
                        }
                        shown_inner.set(prev_shown);
                    } else {
                        shown_inner.set(count);
                    }
                    pop_clip_sc.vadjustment().set_value(0.0);

                    let h_cell = pop_current_h_sc.clone();
                    let clip_anim = pop_clip_sc.clone();
                    let target = adw::CallbackAnimationTarget::new(move |val| {
                        h_cell.set(val);
                        clip_anim.set_size_request(-1, val.round() as i32);
                    });
                    let anim = adw::TimedAnimation::new(
                        &pop_clip_sc,
                        from_h,
                        target_h,
                        140,
                        target,
                    );
                    anim.set_easing(adw::Easing::EaseOutCubic);
                    let anim_gen_done = anim_gen_sc.clone();
                    let h_done = pop_current_h_sc.clone();
                    let clip_done = pop_clip_sc.clone();
                    let slots_done = s_slots.clone();
                    let shown_done = shown_inner.clone();
                    anim.connect_done(move |_| {
                        if anim_gen_done.get() != my_gen {
                            return;
                        }
                        h_done.set(target_h);
                        clip_done.set_size_request(-1, target_h.round() as i32);
                        for (i, slot) in slots_done.iter().enumerate() {
                            slot.btn.set_visible(i < count);
                            slot.btn.set_can_target(i < count);
                        }
                        shown_done.set(count);
                    });
                    anim.play();
                    *pop_height_anim_sc.borrow_mut() = Some(anim);
                } else {
                    shown_inner.set(count);
                    pop_clip_sc.set_size_request(-1, target_h.round() as i32);
                    pop_current_h_sc.set(target_h);
                }
            }
        });

        *db_ref.borrow_mut() = Some(src);
    });

    dial_box.append(&search_entry);

    // B2. Expandable dialpad (3x4 grid)
    let dialpad_revealer = gtk::Revealer::new();
    dialpad_revealer.set_transition_type(gtk::RevealerTransitionType::SlideDown);
    dialpad_revealer.set_transition_duration(200);
    dialpad_revealer.set_reveal_child(initial_dialpad_visible);
    dialpad_toggle.set_active(initial_dialpad_visible);

    *dialpad_toggle_holder.borrow_mut() = Some(dialpad_toggle.clone());

    let rev_toggle = dialpad_revealer.clone();
    let on_dp_tgl = on_dialpad_toggle.clone();
    let hk_btn_for_dp = hotkeys_toggle_btn.clone();
    let was_open_dp = speed_dial_was_open_before_dialpad.clone();
    let detached_dp = is_speed_dial_detached.clone();
    let short_dp = is_short_height.clone();
    let container_dp = container.clone();
    dialpad_toggle.connect_toggled(move |btn| {
        let is_active = btn.is_active();
        // Fold inline Speed Dial smoothly when opening the keypad on short windows
        // so the sidebar stays compact and nothing overflows.
        let need_fold = short_dp.get()
            || (container_dp.height() > 0 && container_dp.height() <= 595);
        if is_active {
            if !detached_dp.get() && need_fold && hk_btn_for_dp.is_active() {
                was_open_dp.set(true);
                hk_btn_for_dp.set_active(false);
            }
        } else if was_open_dp.replace(false) && !detached_dp.get() && !hk_btn_for_dp.is_active() {
            hk_btn_for_dp.set_active(true);
        }
        rev_toggle.set_reveal_child(is_active);
        btn.set_tooltip_text(Some(&crate::i18n::tr(if is_active {
            "Hide Dialpad"
        } else {
            "Show Dialpad"
        })));
        on_dp_tgl(is_active);
    });

    // Reverse accordion: manually expanding inline Speed Dial on a short window folds the keypad.
    let dp_btn_for_hk = dialpad_toggle.clone();
    let was_open_hk = speed_dial_was_open_before_dialpad.clone();
    let detached_hk = is_speed_dial_detached.clone();
    let short_hk = is_short_height.clone();
    let container_hk = container.clone();
    hotkeys_toggle_btn.connect_toggled(move |btn| {
        let need_fold_dp = short_hk.get()
            || (container_hk.height() > 0 && container_hk.height() <= 595);
        if btn.is_active() && !detached_hk.get() && need_fold_dp && dp_btn_for_hk.is_active() {
            was_open_hk.set(false);
            dp_btn_for_hk.set_active(false);
        }
    });

    let dial_grid = gtk::Grid::new();
    dial_grid.set_row_spacing(4);
    dial_grid.set_column_spacing(5);
    dial_grid.set_column_homogeneous(true);
    dial_grid.set_halign(gtk::Align::Fill);
    dial_grid.set_hexpand(true);
    dial_grid.set_margin_top(2);
    dial_grid.set_margin_bottom(2);

    let keys: [(&str, &str); 12] = [
        ("1", ""), ("2", "ABC"), ("3", "DEF"),
        ("4", "GHI"), ("5", "JKL"), ("6", "MNO"),
        ("7", "PQRS"), ("8", "TUV"), ("9", "WXYZ"),
        ("*", ""), ("0", "+"), ("#", ""),
    ];

    for (index, (digit, sub)) in keys.iter().enumerate() {
        let col = (index % 3) as i32;
        let row = (index / 3) as i32;

        let btn_box = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        btn_box.set_valign(gtk::Align::Center);
        btn_box.set_halign(gtk::Align::Center);

        let d_lbl = gtk::Label::new(Some(digit));
        d_lbl.add_css_class("sidebar-dialpad-digit");
        btn_box.append(&d_lbl);

        if !sub.is_empty() {
            let s_lbl = gtk::Label::new(Some(sub));
            s_lbl.add_css_class("sidebar-dialpad-sub");
            btn_box.append(&s_lbl);
        }

        let key_btn = gtk::Button::new();
        key_btn.set_child(Some(&btn_box));
        key_btn.set_hexpand(true);
        key_btn.set_size_request(-1, 30);
        key_btn.add_css_class("flat");
        key_btn.add_css_class("sidebar-dialpad-key");

        let digit_str = digit.to_string();
        let entry_for_key = search_entry.clone();
        key_btn.connect_clicked(move |_| {
            let cur = entry_for_key.text();
            let new_text = format!("{}{}", cur, digit_str);
            entry_for_key.set_text(&new_text);
            entry_for_key.set_position(-1);
        });

        dial_grid.attach(&key_btn, col, row, 1, 1);
    }

    dialpad_revealer.set_child(Some(&dial_grid));
    dial_box.append(&dialpad_revealer);

    // C. Green call button with centered handset icon (active only for valid number or contact)
    let call_btn = gtk::Button::from_icon_name("call-start-symbolic");
    call_btn.set_hexpand(true);
    call_btn.set_halign(gtk::Align::Fill);
    call_btn.add_css_class("call-btn-full-green");
    call_btn.set_sensitive(false);
    call_btn.set_tooltip_text(Some(&crate::i18n::tr("Enter a number or name")));

    let backend_ready = Rc::new(Cell::new(true));
    let refresh_dial_sensitivity: Rc<dyn Fn()> = {
        let br = backend_ready.clone();
        let se = search_entry.clone();
        let cb = call_btn.clone();
        let cs = contacts.clone();
        let sds = speed_dials.clone();
        Rc::new(move || {
            let text = se.text();
            let resolved = resolve_dial_input(&text, &cs.borrow(), &sds.borrow());
            let is_ready = br.get();
            let enabled = is_ready && resolved.is_some();
            cb.set_sensitive(enabled);

            if !is_ready {
                cb.set_cursor_from_name(Some("not-allowed"));
                cb.set_tooltip_text(Some(&crate::i18n::tr("Connecting…")));
            } else if let Some((disp, num)) = resolved {
                cb.set_cursor_from_name(None);
                if disp != num {
                    cb.set_tooltip_text(Some(&crate::i18n::trf("Call {name} ({number})", &[("name", &disp), ("number", &num)])));
                } else {
                    cb.set_tooltip_text(Some(&crate::i18n::trf("Call {number}", &[("number", &num)])));
                }
            } else if text.trim().is_empty() {
                cb.set_cursor_from_name(None);
                cb.set_tooltip_text(Some(&crate::i18n::tr("Enter a number or name")));
            } else {
                cb.set_cursor_from_name(Some("not-allowed"));
                cb.set_tooltip_text(Some(&crate::i18n::tr(
                    "Contact not found or invalid phone number",
                )));
            }
        })
    };

    let set_backend_ready: Rc<dyn Fn(bool)> = {
        let br = backend_ready.clone();
        let refresh = refresh_dial_sensitivity.clone();
        Rc::new(move |ready: bool| {
            br.set(ready);
            refresh();
        })
    };

    {
        let refresh = refresh_dial_sensitivity.clone();
        search_entry.connect_changed(move |_| {
            refresh();
        });
    }
    refresh_dial_sensitivity();

    let call_clone = on_trigger_call.clone();
    let entry_clone = search_entry.clone();
    let contacts_call = contacts.clone();
    let sds_call = speed_dials.clone();
    let br_call = backend_ready.clone();
    let dismiss_call = dismiss_autocomplete.clone();
    call_btn.connect_clicked(move |_| {
        dismiss_call();
        if !br_call.get() {
            return;
        }
        let text = entry_clone.text().to_string();
        if let Some((disp_name, dial_num)) =
            resolve_dial_input(&text, &contacts_call.borrow(), &sds_call.borrow())
        {
            call_clone(disp_name, dial_num);
        }
    });

    let enter_call = on_trigger_call.clone();
    let enter_entry = search_entry.clone();
    let contacts_enter = contacts.clone();
    let sds_enter = speed_dials.clone();
    let br_enter = backend_ready.clone();
    let dismiss_enter = dismiss_autocomplete.clone();
    search_entry.connect_activate(move |_| {
        dismiss_enter();
        if !br_enter.get() {
            return;
        }
        let text = enter_entry.text().to_string();
        if let Some((disp_name, dial_num)) =
            resolve_dial_input(&text, &contacts_enter.borrow(), &sds_enter.borrow())
        {
            enter_call(disp_name, dial_num);
        }
    });
    dial_box.append(&call_btn);

    // Pin dial_box at the bottom of the sidebar outside upper_overlay so the entry,
    // keypad, and Call button stay permanently anchored below the floating autocomplete card.
    container.append(&dial_box);

    // Independent height BreakpointBin: automatically folds inline Speed Dial whenever
    // the window is resized below 595px height with the dialpad open (and restores it
    // once the window grows taller again), without competing with window width breakpoints.
    let root = adw::BreakpointBin::new();
    root.set_size_request(215, 480);
    root.set_hexpand(true);
    root.set_vexpand(true);
    root.set_child(Some(&container));

    let bp_short = adw::Breakpoint::new(
        adw::BreakpointCondition::parse("max-height: 595px").unwrap(),
    );
    {
        let short_on = is_short_height.clone();
        let detached_on = is_speed_dial_detached.clone();
        let dp_on = dialpad_toggle.clone();
        let hk_btn_on = hotkeys_toggle_btn.clone();
        let hk_rev_on = hotkeys_revealer.clone();
        let was_open_on = speed_dial_was_open_before_dialpad.clone();
        bp_short.connect_apply(move |_| {
            short_on.set(true);
            if !detached_on.get() && dp_on.is_active() && hk_btn_on.is_active() {
                was_open_on.set(true);
                hk_rev_on.set_transition_duration(0);
                hk_btn_on.set_active(false);
                hk_rev_on.set_reveal_child(false);
                hk_rev_on.set_transition_duration(180);
            }
        });
    }
    {
        let short_off = is_short_height.clone();
        let detached_off = is_speed_dial_detached.clone();
        let hk_btn_off = hotkeys_toggle_btn.clone();
        let was_open_off = speed_dial_was_open_before_dialpad.clone();
        bp_short.connect_unapply(move |_| {
            short_off.set(false);
            if !detached_off.get() && was_open_off.replace(false) && !hk_btn_off.is_active() {
                hk_btn_off.set_active(true);
            }
        });
    }
    root.add_breakpoint(bp_short);

    SidebarComponents {
        root,
        container,
        header_bar,
        mobile_call_btn,
        update_mobile_call_strip,
        list_box,
        journal_badge: badge_j,
        voicemail_badge: badge_vb,
        device_button,
        ringtone_mute_btn,
        primary_menu_btn,
        update_ringtone_indicator,
        search_entry,
        call_btn,
        user_label: label,
        user_avatar: avatar,
        user_dot: dot,
        update_user_identity,
        sync_own_presence,
        sync_call_forwarding,
        autocomplete_card,
        dismiss_autocomplete,
        type_demo_dial,
        hotkeys_revealer,
        hotkeys_toggle_btn,
        speed_dial_pane,
        set_speed_dial_detached,
        reload_hotkeys: populate_hotkeys,
        refresh_hotkeys_presence,
        set_backend_ready,
        refresh_dial_sensitivity,
        apply_capabilities,
    }
}
