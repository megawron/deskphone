pub mod chat_window;
pub mod contacts_view;
pub mod incall_view;
pub mod journal_view;
pub mod settings_dialog;
pub mod sidebar;
pub mod window;

use gtk4 as gtk;
use gtk::glib::object::ObjectExt;
use libadwaita as adw;
use std::cell::RefCell;
use std::rc::Rc;

/// Shows toasts centered over the content page (Adwaita pattern). Two fixed overlays are used
/// (content page and sidebar page) so that toasts stay visible in the collapsed single-page
/// layout, without ever re-parenting widgets while the window is being resized.
#[derive(Clone)]
pub struct Toaster {
    content: adw::ToastOverlay,
    sidebar: adw::ToastOverlay,
    split: adw::NavigationSplitView,
    active_content_toast: Rc<RefCell<Option<adw::Toast>>>,
    active_sidebar_toast: Rc<RefCell<Option<adw::Toast>>>,
}

impl Toaster {
    pub fn new(
        content: adw::ToastOverlay,
        sidebar: adw::ToastOverlay,
        split: adw::NavigationSplitView,
    ) -> Self {
        Self {
            content,
            sidebar,
            split,
            active_content_toast: Rc::new(RefCell::new(None)),
            active_sidebar_toast: Rc::new(RefCell::new(None)),
        }
    }

    fn is_plain_status_toast(toast: &adw::Toast) -> bool {
        toast.button_label().is_none()
            && toast.action_name().is_none()
            && toast.custom_title().is_none()
    }

    pub fn add_toast(&self, toast: adw::Toast) {
        let (overlay, active_slot) = if self.split.is_collapsed() && !self.split.shows_content() {
            (&self.sidebar, &self.active_sidebar_toast)
        } else {
            (&self.content, &self.active_content_toast)
        };

        let existing_opt = active_slot.borrow().clone();
        if let Some(existing) = existing_opt {
            if Self::is_plain_status_toast(&existing) && Self::is_plain_status_toast(&toast) {
                existing.set_title(toast.title().as_deref().unwrap_or(""));
                existing.set_timeout(toast.timeout());
                existing.set_priority(toast.priority());
                overlay.add_toast(existing);
                return;
            }
            existing.dismiss();
        }

        let slot_dismiss = active_slot.clone();
        let weak = toast.downgrade();
        toast.connect_dismissed(move |_| {
            if let Some(t) = weak.upgrade() {
                let mut guard = slot_dismiss.borrow_mut();
                if guard.as_ref() == Some(&t) {
                    *guard = None;
                }
            }
        });
        *active_slot.borrow_mut() = Some(toast.clone());
        overlay.add_toast(toast);
    }
}

use std::collections::HashMap;
use std::path::{Path, PathBuf};

thread_local! {
    static PHOTO_CACHE: RefCell<HashMap<String, gtk::gdk::Texture>> = RefCell::new(HashMap::new());
}

pub fn avatar_cache_dir() -> PathBuf {
    let dir = gtk::glib::user_cache_dir().join("deskphone").join("avatars");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn sanitize_file_id(file_id: &str) -> String {
    file_id
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect()
}

fn avatar_file_path(file_id: &str) -> Option<PathBuf> {
    let clean = sanitize_file_id(file_id);
    if clean.is_empty() {
        return None;
    }
    Some(avatar_cache_dir().join(format!("{}.img", clean)))
}

fn own_avatar_cache_path() -> PathBuf {
    avatar_cache_dir().join("self.img")
}

fn normalize_photo_key(s: &str) -> String {
    s.trim().to_lowercase()
}

fn decode_texture_from_bytes(bytes: &[u8]) -> Option<gtk::gdk::Texture> {
    if bytes.is_empty() {
        return None;
    }
    let gbytes = gtk::glib::Bytes::from(bytes);
    gtk::gdk::Texture::from_bytes(&gbytes).ok()
}

fn register_texture_aliases(names: &[String], texture: &gtk::gdk::Texture) {
    PHOTO_CACHE.with(|cache| {
        let mut map = cache.borrow_mut();
        for name in names {
            let trimmed = name.trim();
            if trimmed.is_empty() {
                continue;
            }
            map.insert(normalize_photo_key(trimmed), texture.clone());
            let clean = clean_name_for_avatar(trimmed);
            if !clean.trim().is_empty() {
                map.insert(normalize_photo_key(&clean), texture.clone());
            }
            let hk = sidebar::format_hotkey_display_name(trimmed);
            if !hk.trim().is_empty() {
                map.insert(normalize_photo_key(&hk), texture.clone());
            }
        }
    });
}

fn contact_aliases(contact: &crate::models::Contact) -> Vec<String> {
    let mut keys = Vec::new();
    if !contact.name.trim().is_empty() {
        keys.push(contact.name.clone());
    }
    if !contact.extension.trim().is_empty() {
        keys.push(contact.extension.clone());
    }
    if !contact.phone.trim().is_empty() {
        keys.push(contact.phone.clone());
    }
    keys
}

pub fn has_avatar_file_on_disk(file_id: &str) -> bool {
    avatar_file_path(file_id)
        .map(|p| p.exists())
        .unwrap_or(false)
}

/// Loads a previously cached colleague profile photo from disk into the in-memory texture cache.
pub fn preload_cached_contact_photo(contact: &crate::models::Contact) -> bool {
    let Some(ref fid) = contact.avatar_file_id else {
        return false;
    };
    let Some(path) = avatar_file_path(fid) else {
        return false;
    };
    if let Ok(bytes) = std::fs::read(&path) {
        if let Some(tex) = decode_texture_from_bytes(&bytes) {
            register_texture_aliases(&contact_aliases(contact), &tex);
            return true;
        }
    }
    false
}

/// Saves downloaded Swyx profile photo bytes to the local disk cache and exposes them to the UI.
pub fn store_contact_photo_bytes(
    contact: &crate::models::Contact,
    file_id: &str,
    bytes: &[u8],
) -> Option<gtk::gdk::Texture> {
    let tex = decode_texture_from_bytes(bytes)?;
    if !crate::is_demo_mode() {
        if let Some(path) = avatar_file_path(file_id) {
            let _ = std::fs::write(&path, bytes);
        }
    }
    register_texture_aliases(&contact_aliases(contact), &tex);
    Some(tex)
}

/// Removes cached contact avatar textures from memory (e.g. on EDS opt-out).
pub fn clear_contact_photo_cache(contact: &crate::models::Contact) {
    let aliases = contact_aliases(contact);
    PHOTO_CACHE.with(|cache| {
        let mut map = cache.borrow_mut();
        for name in aliases {
            let trimmed = name.trim();
            if trimmed.is_empty() {
                continue;
            }
            map.remove(&normalize_photo_key(trimmed));
            let clean = clean_name_for_avatar(trimmed);
            if !clean.trim().is_empty() {
                map.remove(&normalize_photo_key(&clean));
            }
            let hk = sidebar::format_hotkey_display_name(trimmed);
            if !hk.trim().is_empty() {
                map.remove(&normalize_photo_key(&hk));
            }
        }
    });
}

/// Loads the user's own cached profile photo, if present.
pub fn load_own_avatar_texture() -> Option<gtk::gdk::Texture> {
    if crate::is_demo_mode() {
        return None;
    }
    let path = own_avatar_cache_path();
    let bytes = std::fs::read(&path).ok()?;
    decode_texture_from_bytes(&bytes)
}

/// Saves the user's own profile photo to the local cache and registers it under their own aliases.
pub fn store_own_avatar_bytes(bytes: &[u8], own_aliases: &[String]) -> Option<gtk::gdk::Texture> {
    let tex = decode_texture_from_bytes(bytes)?;
    if !crate::is_demo_mode() {
        let _ = std::fs::write(own_avatar_cache_path(), bytes);
    }
    if !own_aliases.is_empty() {
        register_texture_aliases(own_aliases, &tex);
    }
    Some(tex)
}

/// Deletes the user's cached own profile photo locally (e.g. after clearing/removing the avatar).
pub fn clear_own_avatar_cache(own_aliases: &[String]) {
    if !crate::is_demo_mode() {
        let _ = std::fs::remove_file(own_avatar_cache_path());
    }
    PHOTO_CACHE.with(|cache| {
        let mut map = cache.borrow_mut();
        for name in own_aliases {
            let trimmed = name.trim();
            if trimmed.is_empty() {
                continue;
            }
            map.remove(&normalize_photo_key(trimmed));
            let clean = clean_name_for_avatar(trimmed);
            if !clean.trim().is_empty() {
                map.remove(&normalize_photo_key(&clean));
            }
            let hk = sidebar::format_hotkey_display_name(trimmed);
            if !hk.trim().is_empty() {
                map.remove(&normalize_photo_key(&hk));
            }
        }
    });
}

/// Converts a chosen image file (JPEG/PNG/WebP/BMP) into a square 256x256 JPEG
/// (applying EXIF orientation) accepted directly by SwyxWare `PUT /user/{id}/image`.
pub fn prepare_avatar_jpeg_bytes(path: &Path) -> anyhow::Result<Vec<u8>> {
    let raw = gtk::gdk_pixbuf::Pixbuf::from_file(path)
        .map_err(|e| anyhow::anyhow!("Could not load image: {}", e))?;
    let oriented = raw.apply_embedded_orientation().unwrap_or(raw);
    let w = oriented.width();
    let h = oriented.height();
    if w <= 0 || h <= 0 {
        return Err(anyhow::anyhow!("Invalid image dimensions"));
    }

    let side = w.min(h);
    let offset_x = (w - side) / 2;
    let offset_y = (h - side) / 2;
    let cropped = oriented.new_subpixbuf(offset_x, offset_y, side, side);

    let target_size = side.min(256);
    let scaled = if side > target_size {
        cropped
            .scale_simple(
                target_size,
                target_size,
                gtk::gdk_pixbuf::InterpType::Bilinear,
            )
            .unwrap_or(cropped)
    } else {
        cropped
    };

    let bytes = scaled
        .save_to_bufferv("jpeg", &[("quality", "88")])
        .map_err(|e| anyhow::anyhow!("JPEG encoding failed: {}", e))?;
    Ok(bytes)
}

pub fn get_contact_photo(name: &str) -> Option<gtk::gdk::Texture> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return None;
    }

    PHOTO_CACHE.with(|cache| {
        let map = cache.borrow();
        if let Some(tex) = map.get(&normalize_photo_key(trimmed)) {
            return Some(tex.clone());
        }
        let clean = clean_name_for_avatar(trimmed);
        if let Some(tex) = map.get(&normalize_photo_key(&clean)) {
            return Some(tex.clone());
        }
        let hk = sidebar::format_hotkey_display_name(trimmed);
        if let Some(tex) = map.get(&normalize_photo_key(&hk)) {
            return Some(tex.clone());
        }
        None
    })
}

/// Returns true if `text` is a bare phone number without a contact name (e.g. "+49...", "089...", "0171...")
pub fn is_phone_number(text: &str) -> bool {
    let clean = text.trim();
    if clean.is_empty() {
        return true;
    }
    // Without any alphabetic characters (only digits, +, spaces, parens, etc.) this is a raw number
    !clean.chars().any(|c| c.is_alphabetic())
}

/// Normalizes a contact name for avatar rendering:
/// 1. Strips trailing numeric extension tokens (e.g. `"Mustermann M. 100"` -> `"M. Mustermann"`).
/// 2. Reorders explicit `"Last, First"` or abbreviated `"Last F."` formats to `"First Last"`,
///    while preserving standard `"First Last"` names (e.g. `"Clara Weber"` stays `"Clara Weber"`).
pub fn clean_name_for_avatar(name: &str) -> String {
    let has_comma = name.contains(',');
    let parts: Vec<&str> = name.split_whitespace().collect();
    if parts.is_empty() {
        return name.to_string();
    }
    // Filter out trailing pure numeric blocks / extensions
    let mut filtered: Vec<String> = parts
        .into_iter()
        .filter(|part| part.chars().any(|c| c.is_alphabetic()))
        .map(|part| part.trim_matches(',').to_string())
        .filter(|part| !part.is_empty())
        .collect();

    if filtered.is_empty() {
        name.to_string()
    } else if filtered.len() >= 2 {
        let last_trimmed = filtered.last().map(|s| s.trim_end_matches('.')).unwrap_or("");
        let is_abbreviated_first = last_trimmed.chars().count() == 1
            && last_trimmed.chars().all(|c| c.is_alphabetic());
        if has_comma || is_abbreviated_first {
            filtered.reverse();
        }
        filtered.join(" ")
    } else {
        filtered.join(" ")
    }
}

pub fn update_presence_dot(dot: &gtk::Box, presence: Option<crate::models::PresenceState>) {
    use gtk4::prelude::*;

    dot.remove_css_class("presence-available");
    dot.remove_css_class("presence-busy");
    dot.remove_css_class("presence-away");
    dot.remove_css_class("presence-offline");
    dot.remove_css_class("presence-ringing");
    dot.remove_css_class("presence-empty");

    if let Some(p) = presence {
        dot.add_css_class(p.css_class());
        dot.set_visible(true);
    } else {
        dot.add_css_class("presence-empty");
        dot.set_visible(false);
    }
}

pub fn create_presence_avatar_with_dot(
    name: &str,
    presence: Option<crate::models::PresenceState>,
    size: i32,
) -> (gtk::Widget, gtk::Box) {
    use gtk4::prelude::*;
    use libadwaita as adw;
    use adw::prelude::BinExt;

    let is_number = is_phone_number(name);

    let avatar: gtk::Widget = if is_number {
        // Plain phone number: calm neutral-gray circle with person silhouette (no random AdwAvatar colors).
        // IMPORTANT: never set hexpand/vexpand because GTK 4 propagates expand upward into AdwActionRow prefixes!
        let neutral = adw::Bin::new();
        neutral.add_css_class("avatar-neutral-number");
        neutral.set_size_request(size, size);
        neutral.set_halign(gtk::Align::Center);
        neutral.set_valign(gtk::Align::Center);
        neutral.set_hexpand(false);
        neutral.set_vexpand(false);

        let icon = gtk::Image::from_icon_name("avatar-default-symbolic");
        icon.set_pixel_size((size / 2).max(14));
        icon.set_halign(gtk::Align::Center);
        icon.set_valign(gtk::Align::Center);
        neutral.set_child(Some(&icon));
        neutral.upcast()
    } else {
        let clean = clean_name_for_avatar(name);
        let av = adw::Avatar::builder()
            .size(size)
            .text(&clean)
            .show_initials(true)
            .build();
        if let Some(texture) = get_contact_photo(name) {
            av.set_custom_image(Some(&texture));
        }
        av.upcast()
    };

    let overlay = gtk::Overlay::new();
    // Give 2px extra space (size + 2) so the badge sits cleanly on the outer circle boundary
    let overlay_size = size + 2;
    overlay.set_size_request(overlay_size, overlay_size);
    overlay.set_valign(gtk::Align::Center);
    overlay.set_halign(gtk::Align::Center);
    overlay.set_hexpand(false);
    overlay.set_vexpand(false);
    overlay.set_overflow(gtk::Overflow::Visible);
    overlay.set_child(Some(&avatar));

    let dot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    dot.add_css_class("presence-badge-dot");
    dot.set_halign(gtk::Align::End);
    dot.set_valign(gtk::Align::End);
    update_presence_dot(&dot, presence);
    overlay.add_overlay(&dot);

    (overlay.upcast(), dot)
}

#[allow(dead_code)]
pub fn create_presence_avatar(
    name: &str,
    presence: Option<crate::models::PresenceState>,
    size: i32,
) -> gtk::Widget {
    create_presence_avatar_with_dot(name, presence, size).0
}

thread_local! {
    static LAST_DROPPED_CALL_TAG: RefCell<String> = const { RefCell::new(String::new()) };
}

pub fn take_last_dropped_call_tag() -> String {
    LAST_DROPPED_CALL_TAG.with(|t| std::mem::take(&mut *t.borrow_mut()))
}

/// Makes a call line or active call card draggable (drag & drop) so calls can be dropped
/// onto contacts, journal rows, or speed-dial entries for direct transfer.
pub fn attach_call_drag_source<W>(widget: &W)
where
    W: gtk::prelude::IsA<gtk::Widget> + Clone + 'static,
{
    attach_call_drag_source_with_tag(widget, "CALL_TRANSFER", || true);
}

/// Formats a caller label without repeating the phone number when name and number
/// represent the same digits (e.g. `"+49 30 23125-17"` and `"+49302312517"`).
pub fn format_caller_display(name: &str, number: &str) -> String {
    let n = name.trim();
    let num = number.trim();
    if num.is_empty() || n == num {
        return n.to_string();
    }
    let n_digits = crate::gnome_contacts::normalize_phone_digits(n);
    let num_digits = crate::gnome_contacts::normalize_phone_digits(num);
    if !n_digits.is_empty() && n_digits == num_digits {
        return n.to_string();
    }
    if n.is_empty() {
        num.to_string()
    } else {
        format!("{} ({})", n, num)
    }
}

pub fn attach_call_drag_source_with_tag<W, FCanDrag>(
    widget: &W,
    payload_tag: impl Into<String>,
    can_drag: FCanDrag,
) where
    W: gtk::prelude::IsA<gtk::Widget> + Clone + 'static,
    FCanDrag: Fn() -> bool + 'static,
{
    use gtk4::prelude::*;

    let tag: String = payload_tag.into();
    let drag_source = gtk::DragSource::new();
    drag_source.set_actions(gtk::gdk::DragAction::MOVE | gtk::gdk::DragAction::COPY);
    drag_source.set_propagation_phase(gtk::PropagationPhase::Bubble);

    drag_source.connect_prepare(move |_, _, _| {
        if can_drag() {
            Some(gtk::gdk::ContentProvider::for_value(&tag.to_value()))
        } else {
            None
        }
    });

    let w_begin = widget.clone();
    drag_source.connect_drag_begin(move |src, _| {
        w_begin.add_css_class("dragging-call");
        w_begin.set_cursor_from_name(Some("grabbing"));
        let paintable = gtk::WidgetPaintable::new(Some(&w_begin));
        src.set_icon(Some(&paintable), 16, 16);
    });

    let w_end = widget.clone();
    drag_source.connect_drag_end(move |_, _, _| {
        w_end.remove_css_class("dragging-call");
        w_end.set_cursor_from_name(None);
    });

    widget.add_controller(drag_source);
}

/// Configures a contact, journal row, or speed-dial item as a drop target for dragged call transfers.
pub fn attach_call_drop_target<W, FTransfer>(
    widget: &W,
    target_name: String,
    target_number: String,
    on_transfer: FTransfer,
) where
    W: gtk::prelude::IsA<gtk::Widget> + Clone + 'static,
    FTransfer: Fn(String, String) + 'static + Clone,
{
    use gtk4::prelude::*;

    let drop_target = gtk::DropTarget::new(
        gtk::glib::types::Type::STRING,
        gtk::gdk::DragAction::MOVE | gtk::gdk::DragAction::COPY,
    );

    let w_enter = widget.clone();
    drop_target.connect_enter(move |_, _, _| {
        w_enter.add_css_class("drop-target-transfer");
        gtk::gdk::DragAction::MOVE
    });

    let w_leave = widget.clone();
    drop_target.connect_leave(move |_| {
        w_leave.remove_css_class("drop-target-transfer");
    });

    let w_drop = widget.clone();
    drop_target.connect_drop(move |_, val, _, _| {
        w_drop.remove_css_class("drop-target-transfer");
        let tag = val.get::<String>().unwrap_or_default();
        let is_transfer = tag == "CALL_TRANSFER"
            || tag == "CALL_TRANSFER_HELD"
            || tag.starts_with("CALL_TRANSFER_HELD:");
        if is_transfer && !target_number.is_empty() {
            LAST_DROPPED_CALL_TAG.with(|t| *t.borrow_mut() = tag);
            on_transfer(target_name.clone(), target_number.clone());
            true
        } else {
            false
        }
    });

    widget.add_controller(drop_target);
}

/// Allows dragging Line 1 onto a held line (or vice versa) to trigger an attended transfer.
pub fn attach_line_connect_drop_target<W, FConnect>(
    widget: &W,
    accepted_tag: &'static str,
    on_connect: FConnect,
) where
    W: gtk::prelude::IsA<gtk::Widget> + Clone + 'static,
    FConnect: Fn() + 'static + Clone,
{
    attach_line_connect_drop_target_with_tag(widget, accepted_tag, move |_| {
        on_connect();
    });
}

/// Variant of [`attach_line_connect_drop_target`] that accepts both exact `accepted_prefix`
/// and `<accepted_prefix>:<id>` payloads and passes the full dropped tag to `on_connect`.
pub fn attach_line_connect_drop_target_with_tag<W, FConnect>(
    widget: &W,
    accepted_prefix: &'static str,
    on_connect: FConnect,
) where
    W: gtk::prelude::IsA<gtk::Widget> + Clone + 'static,
    FConnect: Fn(String) + 'static + Clone,
{
    use gtk4::prelude::*;

    let drop_target = gtk::DropTarget::new(
        gtk::glib::types::Type::STRING,
        gtk::gdk::DragAction::MOVE | gtk::gdk::DragAction::COPY,
    );

    let w_enter = widget.clone();
    drop_target.connect_enter(move |_, _, _| {
        w_enter.add_css_class("drop-target-transfer");
        gtk::gdk::DragAction::MOVE
    });

    let w_leave = widget.clone();
    drop_target.connect_leave(move |_| {
        w_leave.remove_css_class("drop-target-transfer");
    });

    let prefix_colon = format!("{}:", accepted_prefix);
    let w_drop = widget.clone();
    drop_target.connect_drop(move |_, val, _, _| {
        w_drop.remove_css_class("drop-target-transfer");
        let tag = val.get::<String>().unwrap_or_default();
        if tag == accepted_prefix || tag.starts_with(&prefix_colon) {
            on_connect(tag);
            true
        } else {
            false
        }
    });

    widget.add_controller(drop_target);
}

/// Formats presence status, optional custom PBX status note, and active call-forwarding hint
/// as Pango markup for contact and speed-dial hover tooltips.
pub fn format_presence_tooltip_details(
    presence: crate::models::PresenceState,
    status_text: Option<&str>,
    forwarding_enabled: bool,
) -> String {
    let label = presence.label();
    let mut out = format!(
        "{}: <b>{}</b>",
        crate::i18n::tr("Status"),
        gtk4::glib::markup_escape_text(&label),
    );
    if let Some(raw) = status_text {
        let trimmed = raw.trim();
        let is_redundant = trimmed.is_empty()
            || trimmed.eq_ignore_ascii_case(&label)
            || matches!(
                trimmed.to_ascii_lowercase().as_str(),
                "available" | "away" | "busy" | "offline" | "verfügbar" | "abwesend"
            );
        if !is_redundant {
            out.push_str(&format!(
                " • <i>{}</i>",
                gtk4::glib::markup_escape_text(trimmed)
            ));
        }
    }
    if forwarding_enabled {
        out.push_str(&format!(
            "\n<span size=\"small\">↪ {}</span>",
            gtk4::glib::markup_escape_text(&crate::i18n::tr("Call forwarding active"))
        ));
    }
    out
}

/// Builds a compact AdwActionRow-compatible title + subtitle VBox with an optional
/// native `starred-symbolic` favorite indicator directly behind the title text.
pub fn build_starred_row_title_box(title: &str, subtitle: &str, is_fav: bool) -> gtk::Box {
    use gtk4::prelude::*;

    let vbox = gtk::Box::new(gtk::Orientation::Vertical, 2);
    vbox.set_valign(gtk::Align::Center);
    vbox.set_hexpand(true);
    vbox.set_margin_top(6);
    vbox.set_margin_bottom(6);

    let title_line = gtk::Box::new(gtk::Orientation::Horizontal, 5);
    title_line.set_halign(gtk::Align::Start);

    let title_lbl = gtk::Label::new(Some(title));
    title_lbl.set_halign(gtk::Align::Start);
    title_lbl.set_xalign(0.0);
    title_lbl.set_ellipsize(gtk::pango::EllipsizeMode::End);
    title_lbl.set_single_line_mode(true);
    title_line.append(&title_lbl);

    if is_fav {
        let star_icon = gtk::Image::from_icon_name("starred-symbolic");
        star_icon.set_pixel_size(12);
        star_icon.add_css_class("favorite-star-gold");
        star_icon.set_valign(gtk::Align::Center);
        title_line.append(&star_icon);
    }

    vbox.append(&title_line);

    if !subtitle.is_empty() {
        let sub_lbl = gtk::Label::new(Some(subtitle));
        sub_lbl.add_css_class("subtitle");
        sub_lbl.set_halign(gtk::Align::Start);
        sub_lbl.set_xalign(0.0);
        sub_lbl.set_ellipsize(gtk::pango::EllipsizeMode::End);
        sub_lbl.set_single_line_mode(true);
        vbox.append(&sub_lbl);
    }

    vbox
}

/// Presents a Libadwaita dialog attached to `parent` whenever the parent meets
/// Libadwaita's 360px minimum sheet width; falls back to an unattached dialog
/// window if a narrow viewport forces `parent` below 360px so sheets (About,
/// Preferences, Shortcuts) never clip horizontally.
pub fn present_adaptive_dialog<D: adw::prelude::AdwDialogExt>(
    dialog: &D,
    parent: &adw::ApplicationWindow,
) {
    use gtk4::prelude::WidgetExt;
    if parent.width() >= 360 || parent.width() == 0 {
        dialog.present(Some(parent));
    } else {
        dialog.present(gtk::Widget::NONE);
    }
}



