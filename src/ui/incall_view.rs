use gtk4 as gtk;
use gtk::prelude::*;
use libadwaita as adw;
use adw::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

fn clear_box_children(container: &gtk::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

fn apply_held_action_style(swap_btn: &gtk::Button, merge_btn: &gtk::Button, compact: bool) {
    if compact {
        swap_btn.set_icon_name("object-flip-vertical-symbolic");
        swap_btn.add_css_class("circular");
        swap_btn.add_css_class("held-action-icon");

        merge_btn.set_icon_name("mail-forward-symbolic");
        merge_btn.add_css_class("circular");
        merge_btn.add_css_class("held-action-icon");
    } else {
        swap_btn.remove_css_class("circular");
        swap_btn.remove_css_class("held-action-icon");
        swap_btn.set_label(&crate::i18n::tr("Swap"));

        merge_btn.remove_css_class("circular");
        merge_btn.remove_css_class("held-action-icon");
        merge_btn.set_label(&crate::i18n::tr("Merge"));
    }
}

#[allow(dead_code)]
pub struct InCallComponents {
    pub container: gtk::Box,
    pub held_list_box: gtk::Box,
    pub sync_held_calls: Rc<dyn Fn(&[crate::models::HeldCall])>,
    pub update_held_timers: Rc<dyn Fn(&[crate::models::HeldCall])>,
    pub set_compact_held_actions: Rc<dyn Fn(bool)>,
    pub caller_name_label: gtk::Label,
    pub caller_ext_label: gtk::Label,
    pub caller_ext_button: gtk::Button,
    pub timer_label: gtk::Label,
    pub mute_button: gtk::Button,
    pub hold_button: gtk::Button,
    pub transfer_button: gtk::Button,
    pub keypad_button: gtk::Button,
    pub hangup_button: gtk::Button,
    pub waveform_box: gtk::Box,
    pub dtmf_digits_label: gtk::Label,
    pub dtmf_revealer: gtk::Revealer,
    pub reset_dtmf: Rc<dyn Fn()>,
}

/// Builds a circular in-call action button with tooltip and accessible label.
fn call_action_button(icon: &str, tooltip: &str, a11y_label: &str) -> gtk::Button {
    let button = gtk::Button::from_icon_name(icon);
    button.add_css_class("call-btn-circular");
    button.set_valign(gtk::Align::Center);
    button.set_tooltip_text(Some(tooltip));
    button.update_property(&[gtk::accessible::Property::Label(a11y_label)]);
    button
}

pub fn create_incall_view<FSendDtmf, FSwap, FMerge>(
    on_send_dtmf: FSendDtmf,
    on_swap_held: FSwap,
    on_merge_held: FMerge,
) -> InCallComponents
where
    FSendDtmf: Fn(char) + 'static + Clone,
    FSwap: Fn(String) + 'static + Clone,
    FMerge: Fn(String) + 'static + Clone,
{
    use crate::i18n::tr;

    // Root page: dynamic held-calls stack on top, scrollable centered call content below
    let container = gtk::Box::new(gtk::Orientation::Vertical, 0);
    container.set_hexpand(true);
    container.set_vexpand(true);

    // 1. Dynamic held calls container (placed inside unified scroller below; hidden when 0 held calls)
    let held_list_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    held_list_box.set_hexpand(true);
    held_list_box.set_visible(false);

    let held_timer_labels: Rc<RefCell<Vec<(String, gtk::Label)>>> = Rc::new(RefCell::new(Vec::new()));
    let held_action_btns: Rc<RefCell<Vec<(gtk::Button, gtk::Button)>>> =
        Rc::new(RefCell::new(Vec::new()));
    let is_compact_held = Rc::new(Cell::new(false));

    let sync_held_calls: Rc<dyn Fn(&[crate::models::HeldCall])> = {
        let list_box = held_list_box.clone();
        let timer_labels = held_timer_labels.clone();
        let action_btns = held_action_btns.clone();
        let compact_flag = is_compact_held.clone();
        let cb_swap = on_swap_held.clone();
        let cb_merge = on_merge_held.clone();
        Rc::new(move |held_calls: &[crate::models::HeldCall]| {
            clear_box_children(&list_box);
            timer_labels.borrow_mut().clear();
            action_btns.borrow_mut().clear();

            if held_calls.is_empty() {
                list_box.set_visible(false);
                return;
            }

            list_box.set_visible(true);
            let compact = compact_flag.get();
            let mut timers = timer_labels.borrow_mut();
            let mut btns = action_btns.borrow_mut();
            for held in held_calls {
                let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
                row.add_css_class("flush-held-banner");
                row.set_hexpand(true);

                let held_icon = gtk::Image::from_icon_name("media-playback-pause-symbolic");
                held_icon.set_pixel_size(16);
                held_icon.add_css_class("held-pause-icon");
                held_icon.set_valign(gtk::Align::Center);
                row.append(&held_icon);

                let text_col = gtk::Box::new(gtk::Orientation::Vertical, 1);
                text_col.set_hexpand(true);
                text_col.set_valign(gtk::Align::Center);

                let disp = crate::ui::format_caller_display(&held.caller_name, &held.extension);
                let title_lbl = gtk::Label::new(Some(&disp));
                title_lbl.add_css_class("heading");
                title_lbl.set_ellipsize(gtk::pango::EllipsizeMode::End);
                title_lbl.set_hexpand(true);
                title_lbl.set_xalign(0.0);
                text_col.append(&title_lbl);

                let sub_lbl = gtk::Label::new(Some(&format!(
                    "{} • {:02}:{:02}",
                    crate::i18n::tr("On hold"),
                    held.duration_secs / 60,
                    held.duration_secs % 60
                )));
                sub_lbl.add_css_class("caption");
                sub_lbl.add_css_class("dim-label");
                sub_lbl.add_css_class("numeric");
                sub_lbl.set_ellipsize(gtk::pango::EllipsizeMode::End);
                sub_lbl.set_hexpand(true);
                sub_lbl.set_xalign(0.0);
                text_col.append(&sub_lbl);
                timers.push((held.id.clone(), sub_lbl));

                row.append(&text_col);

                let swap_btn = gtk::Button::with_label(&crate::i18n::tr("Swap"));
                swap_btn.add_css_class("swap-btn-minimal");
                swap_btn.set_valign(gtk::Align::Center);
                swap_btn.set_tooltip_text(Some(&crate::i18n::tr("Swap Calls")));
                swap_btn.update_property(&[gtk::accessible::Property::Label(&crate::i18n::tr("Swap"))]);
                let id_swap = held.id.clone();
                let fn_swap = cb_swap.clone();
                swap_btn.connect_clicked(move |_| {
                    fn_swap(id_swap.clone());
                });
                row.append(&swap_btn);

                let merge_btn = gtk::Button::with_label(&crate::i18n::tr("Merge"));
                merge_btn.add_css_class("connect-transfer-btn");
                merge_btn.set_valign(gtk::Align::Center);
                merge_btn.set_tooltip_text(Some(&crate::i18n::tr("Merge Calls")));
                merge_btn.update_property(&[gtk::accessible::Property::Label(&crate::i18n::tr("Merge"))]);
                let id_merge = held.id.clone();
                let fn_merge = cb_merge.clone();
                merge_btn.connect_clicked(move |_| {
                    fn_merge(id_merge.clone());
                });
                row.append(&merge_btn);

                apply_held_action_style(&swap_btn, &merge_btn, compact);
                btns.push((swap_btn, merge_btn));

                crate::ui::attach_call_drag_source_with_tag(
                    &row,
                    format!("CALL_TRANSFER_HELD:{}", held.id),
                    || true,
                );
                let id_drop = held.id.clone();
                let fn_drop = cb_merge.clone();
                crate::ui::attach_line_connect_drop_target(&row, "CALL_TRANSFER", move || {
                    fn_drop(id_drop.clone());
                });

                list_box.append(&row);
            }
        })
    };

    let update_held_timers: Rc<dyn Fn(&[crate::models::HeldCall])> = {
        let timer_labels = held_timer_labels.clone();
        Rc::new(move |held_calls: &[crate::models::HeldCall]| {
            let on_hold_txt = crate::i18n::tr("On hold");
            for (cid, lbl) in timer_labels.borrow().iter() {
                if let Some(held) = held_calls.iter().find(|h| &h.id == cid) {
                    lbl.set_text(&format!(
                        "{} • {:02}:{:02}",
                        on_hold_txt,
                        held.duration_secs / 60,
                        held.duration_secs % 60
                    ));
                }
            }
        })
    };

    let set_compact_held_actions: Rc<dyn Fn(bool)> = {
        let compact_flag = is_compact_held;
        let action_btns = held_action_btns;
        Rc::new(move |compact: bool| {
            if compact_flag.get() == compact {
                return;
            }
            compact_flag.set(compact);
            for (swap_btn, merge_btn) in action_btns.borrow().iter() {
                apply_held_action_style(swap_btn, merge_btn, compact);
            }
        })
    };

    // 2. Unified scrollable call page (held stack + width-clamped call content)
    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .propagate_natural_height(false)
        .vexpand(true)
        .hexpand(true)
        .build();

    let clamp = adw::Clamp::builder()
        .maximum_size(420)
        .tightening_threshold(320)
        .build();

    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.set_valign(gtk::Align::Center);
    content.set_vexpand(true);
    content.set_margin_top(24);
    content.set_margin_bottom(24);
    content.set_margin_start(12);
    content.set_margin_end(12);
    crate::ui::attach_call_drag_source(&content);

    // Caller identity: avatar (AdwAvatar for contacts/photos, calm neutral circle for unknown numbers)
    let avatar_stack = gtk::Stack::new();
    avatar_stack.set_halign(gtk::Align::Center);
    avatar_stack.set_margin_bottom(14);

    let avatar = adw::Avatar::builder()
        .size(88)
        .show_initials(true)
        .halign(gtk::Align::Center)
        .build();
    avatar_stack.add_named(&avatar, Some("contact"));

    let neutral_avatar = adw::Bin::new();
    neutral_avatar.add_css_class("avatar-neutral-number");
    neutral_avatar.set_size_request(88, 88);
    neutral_avatar.set_halign(gtk::Align::Center);
    neutral_avatar.set_valign(gtk::Align::Center);
    let neutral_icon = gtk::Image::from_icon_name("avatar-default-symbolic");
    neutral_icon.set_pixel_size(40);
    neutral_icon.set_halign(gtk::Align::Center);
    neutral_icon.set_valign(gtk::Align::Center);
    neutral_avatar.set_child(Some(&neutral_icon));
    avatar_stack.add_named(&neutral_avatar, Some("number"));
    avatar_stack.set_visible_child_name("number");
    content.append(&avatar_stack);

    let caller_name_label = gtk::Label::new(None);
    caller_name_label.add_css_class("title-2");
    caller_name_label.set_justify(gtk::Justification::Center);
    caller_name_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    caller_name_label.set_max_width_chars(28);
    caller_name_label.set_selectable(false);
    content.append(&caller_name_label);

    let caller_ext_label = gtk::Label::new(None);
    caller_ext_label.add_css_class("dim-label");
    caller_ext_label.set_justify(gtk::Justification::Center);
    caller_ext_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    caller_ext_label.set_max_width_chars(36);

    let caller_ext_button = gtk::Button::new();
    caller_ext_button.add_css_class("flat");
    caller_ext_button.add_css_class("incall-number-copy-btn");
    caller_ext_button.set_halign(gtk::Align::Center);
    caller_ext_button.set_margin_top(2);
    caller_ext_button.set_tooltip_text(Some(&tr("Copy Number")));
    caller_ext_button.update_property(&[gtk::accessible::Property::Label(&tr("Copy Number"))]);
    caller_ext_button.set_child(Some(&caller_ext_label));
    content.append(&caller_ext_button);

    // Call duration with a subtle audio activity indicator
    let timer_row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    timer_row.set_halign(gtk::Align::Center);
    timer_row.set_margin_top(14);

    let timer_label = gtk::Label::new(Some("00:00"));
    timer_label.add_css_class("title-3");
    timer_label.add_css_class("numeric");
    timer_row.append(&timer_label);

    let waveform_box = gtk::Box::new(gtk::Orientation::Horizontal, 2);
    waveform_box.set_valign(gtk::Align::Center);
    for h in [6, 11, 16, 12, 18, 13, 8] {
        let bar = gtk::Box::new(gtk::Orientation::Vertical, 0);
        bar.add_css_class("audio-waveform-bar");
        bar.set_valign(gtk::Align::Center);
        bar.set_size_request(3, h);
        waveform_box.append(&bar);
    }
    timer_row.append(&waveform_box);
    content.append(&timer_row);

    // Call actions: Mute | Keypad | Transfer | Hold, then Hang Up slightly set apart
    let actions_box = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    actions_box.set_halign(gtk::Align::Center);
    actions_box.set_margin_top(24);

    let mute_button = call_action_button("audio-input-microphone-symbolic", &tr("Mute"), &tr("Mute"));
    actions_box.append(&mute_button);

    let keypad_button = call_action_button(
        "input-dialpad-symbolic",
        &tr("Show or hide keypad (DTMF for voice menus)"),
        &tr("Keypad"),
    );
    actions_box.append(&keypad_button);

    let transfer_button = call_action_button(
        "edit-redo-symbolic",
        &tr("Transfer (Opens contacts or drag line onto contact)"),
        &tr("Transfer Call"),
    );
    actions_box.append(&transfer_button);

    let hold_button = call_action_button("media-playback-pause-symbolic", &tr("Hold"), &tr("Hold"));
    actions_box.append(&hold_button);

    let hangup_button = gtk::Button::from_icon_name("call-stop-symbolic");
    hangup_button.add_css_class("call-btn-destructive");
    hangup_button.set_valign(gtk::Align::Center);
    hangup_button.set_margin_start(10);
    hangup_button.set_tooltip_text(Some(&tr("Hang Up")));
    hangup_button.update_property(&[gtk::accessible::Property::Label(&tr("Hang Up"))]);
    actions_box.append(&hangup_button);

    content.append(&actions_box);

    // 3. DTMF keypad for voice menus (collapsed by default, digits can also be typed)
    let dtmf_digits_buffer = Rc::new(RefCell::new(String::new()));

    let keypad_area = gtk::Box::new(gtk::Orientation::Vertical, 8);
    keypad_area.set_margin_top(16);
    keypad_area.set_halign(gtk::Align::Center);

    let dtmf_display_box = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    dtmf_display_box.add_css_class("card");
    dtmf_display_box.set_size_request(232, 36);

    let dtmf_digits_label = gtk::Label::new(None);
    dtmf_digits_label.set_hexpand(true);
    dtmf_digits_label.set_margin_start(12);
    dtmf_digits_label.set_margin_end(12);
    dtmf_digits_label.set_ellipsize(gtk::pango::EllipsizeMode::Start);
    dtmf_digits_label.add_css_class("heading");
    dtmf_display_box.append(&dtmf_digits_label);

    let dtmf_clear_btn = gtk::Button::from_icon_name("edit-clear-symbolic");
    dtmf_clear_btn.add_css_class("flat");
    dtmf_clear_btn.add_css_class("circular");
    dtmf_clear_btn.set_valign(gtk::Align::Center);
    dtmf_clear_btn.set_margin_end(2);
    dtmf_clear_btn.set_visible(false);
    dtmf_clear_btn.set_tooltip_text(Some(&tr("Clear")));

    let sync_dtmf_display: Rc<dyn Fn(&str)> = {
        let lbl = dtmf_digits_label.clone();
        let clr = dtmf_clear_btn.clone();
        Rc::new(move |text: &str| {
            let has_text = !text.is_empty();
            lbl.set_text(text);
            lbl.set_margin_start(if has_text { 36 } else { 12 });
            lbl.set_margin_end(if has_text { 0 } else { 12 });
            clr.set_visible(has_text);
        })
    };

    let buf_clear = dtmf_digits_buffer.clone();
    let sync_clear = sync_dtmf_display.clone();
    dtmf_clear_btn.connect_clicked(move |_| {
        buf_clear.borrow_mut().clear();
        sync_clear("");
    });
    dtmf_display_box.append(&dtmf_clear_btn);
    keypad_area.append(&dtmf_display_box);

    let dtmf_grid = gtk::Grid::new();
    dtmf_grid.set_row_spacing(4);
    dtmf_grid.set_column_spacing(12);
    dtmf_grid.set_column_homogeneous(true);
    dtmf_grid.set_halign(gtk::Align::Center);

    let dtmf_keys = [
        ("1", "", 0, 0), ("2", "ABC", 1, 0), ("3", "DEF", 2, 0),
        ("4", "GHI", 0, 1), ("5", "JKL", 1, 1), ("6", "MNO", 2, 1),
        ("7", "PQRS", 0, 2), ("8", "TUV", 1, 2), ("9", "WXYZ", 2, 2),
        ("*", "", 0, 3), ("0", "+", 1, 3), ("#", "", 2, 3),
    ];

    for (k, sub, col, row) in dtmf_keys {
        let btn_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        btn_box.set_valign(gtk::Align::Center);
        btn_box.set_halign(gtk::Align::Center);

        let d_lbl = gtk::Label::new(Some(k));
        d_lbl.add_css_class("title-3");
        btn_box.append(&d_lbl);

        let s_lbl = gtk::Label::new(Some(if sub.is_empty() { " " } else { sub }));
        s_lbl.add_css_class("caption");
        s_lbl.add_css_class("dim-label");
        btn_box.append(&s_lbl);

        let btn = gtk::Button::new();
        btn.set_child(Some(&btn_box));
        btn.add_css_class("flat");
        btn.set_size_request(64, 44);
        btn.update_property(&[gtk::accessible::Property::Label(k)]);

        let ch = k.chars().next().unwrap_or(' ');
        let on_dtmf_c = on_send_dtmf.clone();
        let buf_c = dtmf_digits_buffer.clone();
        let sync_c = sync_dtmf_display.clone();
        btn.connect_clicked(move |_| {
            let mut b = buf_c.borrow_mut();
            b.push(ch);
            sync_c(&b);
            on_dtmf_c(ch);
        });

        dtmf_grid.attach(&btn, col, row, 1, 1);
    }
    keypad_area.append(&dtmf_grid);

    let dtmf_revealer = gtk::Revealer::builder()
        .transition_type(gtk::RevealerTransitionType::SlideDown)
        .reveal_child(false)
        .child(&keypad_area)
        .build();
    content.append(&dtmf_revealer);

    clamp.set_vexpand(true);
    clamp.set_child(Some(&content));
    let scroll_body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    scroll_body.set_vexpand(true);
    scroll_body.set_hexpand(true);
    scroll_body.append(&held_list_box);
    scroll_body.append(&clamp);
    scroller.set_child(Some(&scroll_body));
    container.append(&scroller);

    let apply_keypad_visible: Rc<dyn Fn(bool)> = {
        let rev = dtmf_revealer.clone();
        let kp_btn = keypad_button.clone();
        let av = avatar_stack.clone();
        let cont = content.clone();
        let trow = timer_row.clone();
        let acts = actions_box.clone();
        Rc::new(move |show: bool| {
            rev.set_reveal_child(show);
            av.set_visible(!show);
            let (outer, gap) = if show { (12, 16) } else { (24, 24) };
            cont.set_margin_top(outer);
            cont.set_margin_bottom(outer);
            trow.set_margin_top(if show { 8 } else { 14 });
            acts.set_margin_top(gap);
            if show {
                kp_btn.add_css_class("suggested-action");
            } else {
                kp_btn.remove_css_class("suggested-action");
            }
        })
    };

    // Keypad toggle: like GNOME Calls, the large avatar makes room for the keypad and the
    // spacing tightens, so everything fits the default window size without scrolling.
    let rev_toggle = dtmf_revealer.clone();
    let apply_kp_toggle = apply_keypad_visible.clone();
    keypad_button.connect_clicked(move |_| {
        apply_kp_toggle(!rev_toggle.reveals_child());
    });

    let reset_dtmf: Rc<dyn Fn()> = {
        let buf = dtmf_digits_buffer.clone();
        let sync = sync_dtmf_display.clone();
        let apply_kp_reset = apply_keypad_visible;
        Rc::new(move || {
            buf.borrow_mut().clear();
            sync("");
            apply_kp_reset(false);
        })
    };

    // Avatar follows the caller: contact photo / initials for named contacts, calm neutral
    // circle for unknown phone numbers. Also drop the leading number from the details line
    // when it has the same digits as the title (e.g. "+49 30 23125-17" vs "+49302312517").
    let refresh_identity: Rc<dyn Fn()> = {
        let av = avatar.clone();
        let av_stack = avatar_stack.clone();
        let name_lbl = caller_name_label.clone();
        let ext_lbl = caller_ext_label.clone();
        Rc::new(move || {
            let name = name_lbl.text().to_string();
            let is_number = crate::ui::is_phone_number(&name);
            let photo = crate::ui::get_contact_photo(&name);
            if is_number && photo.is_none() {
                av_stack.set_visible_child_name("number");
            } else {
                av.set_text(Some(&crate::ui::clean_name_for_avatar(&name)));
                av.set_show_initials(!is_number);
                match photo {
                    Some(tex) => av.set_custom_image(Some(&tex)),
                    None => av.set_custom_image(None::<&gtk::gdk::Paintable>),
                }
                av_stack.set_visible_child_name("contact");
            }

            let details = ext_lbl.text().to_string();
            if let Some((first_part, rest)) = details.split_once(" • ") {
                let n_digits = crate::gnome_contacts::normalize_phone_digits(&name);
                let p_digits = crate::gnome_contacts::normalize_phone_digits(first_part);
                let same_raw = !name.trim().is_empty() && first_part.trim() == name.trim();
                let same_digits = !n_digits.is_empty() && n_digits == p_digits;
                if same_raw || same_digits {
                    ext_lbl.set_text(rest);
                }
            }
        })
    };
    let ri_name = refresh_identity.clone();
    caller_name_label.connect_label_notify(move |_| ri_name());
    let ri_ext = refresh_identity.clone();
    caller_ext_label.connect_label_notify(move |_| ri_ext());

    // Keyboard: type DTMF digits directly
    let key_controller = gtk::EventControllerKey::new();
    let on_dtmf_key = on_send_dtmf;
    let buf_key = dtmf_digits_buffer.clone();
    let sync_key = sync_dtmf_display.clone();
    key_controller.connect_key_pressed(move |_, keyval, _, _| {
        let opt_char = match keyval.to_unicode() {
            Some(c) if c.is_ascii_digit() || c == '*' || c == '#' => Some(c),
            _ => None,
        };

        if let Some(ch) = opt_char {
            let mut b = buf_key.borrow_mut();
            b.push(ch);
            sync_key(&b);
            on_dtmf_key(ch);
            gtk::glib::Propagation::Stop
        } else {
            gtk::glib::Propagation::Proceed
        }
    });
    container.add_controller(key_controller);

    InCallComponents {
        container,
        held_list_box,
        sync_held_calls,
        update_held_timers,
        set_compact_held_actions,
        caller_name_label,
        caller_ext_label,
        caller_ext_button,
        timer_label,
        mute_button,
        hold_button,
        transfer_button,
        keypad_button,
        hangup_button,
        waveform_box,
        dtmf_digits_label,
        dtmf_revealer,
        reset_dtmf,
    }
}

#[allow(dead_code)]
pub struct ActiveCallBarComponents {
    pub revealer: gtk::Revealer,
    pub container: gtk::Box,
    pub held_section: gtk::Box,
    pub sync_held_calls: Rc<dyn Fn(&[crate::models::HeldCall])>,
    pub set_compact_held_actions: Rc<dyn Fn(bool)>,
    pub caller_label: gtk::Label,
    pub ext_label: gtk::Label,
    pub timer_label: gtk::Label,
    pub mute_btn: gtk::Button,
    pub hangup_btn: gtk::Button,
}

fn build_compact_held_row<FSwap, FMerge>(
    held: &crate::models::HeldCall,
    on_swap_held: &FSwap,
    on_merge_held: &FMerge,
    compact: bool,
) -> (gtk::Box, gtk::Button, gtk::Button)
where
    FSwap: Fn(String) + 'static + Clone,
    FMerge: Fn(String) + 'static + Clone,
{
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    row.add_css_class("docked-held-banner");

    let held_icon = gtk::Image::from_icon_name("media-playback-pause-symbolic");
    held_icon.set_pixel_size(14);
    held_icon.add_css_class("held-pause-icon");
    held_icon.set_valign(gtk::Align::Center);
    row.append(&held_icon);

    let disp = crate::ui::format_caller_display(&held.caller_name, &held.extension);
    let held_label = gtk::Label::new(Some(&disp));
    held_label.add_css_class("caption");
    held_label.add_css_class("heading");
    held_label.set_hexpand(true);
    held_label.set_halign(gtk::Align::Start);
    held_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    row.append(&held_label);

    let held_actions = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    held_actions.set_valign(gtk::Align::Center);

    let swap_btn = gtk::Button::with_label(&crate::i18n::tr("Swap"));
    swap_btn.add_css_class("swap-btn-minimal");
    swap_btn.set_tooltip_text(Some(&crate::i18n::tr("Swap Calls")));
    swap_btn.update_property(&[gtk::accessible::Property::Label(&crate::i18n::tr("Swap"))]);
    let id_swap = held.id.clone();
    let cb_swap = on_swap_held.clone();
    swap_btn.connect_clicked(move |_| {
        cb_swap(id_swap.clone());
    });
    held_actions.append(&swap_btn);

    let transfer_held_btn = gtk::Button::with_label(&crate::i18n::tr("Merge"));
    transfer_held_btn.add_css_class("connect-transfer-btn");
    transfer_held_btn.set_tooltip_text(Some(&crate::i18n::tr("Merge Calls")));
    transfer_held_btn.update_property(&[gtk::accessible::Property::Label(&crate::i18n::tr("Merge"))]);
    let id_merge = held.id.clone();
    let cb_merge = on_merge_held.clone();
    transfer_held_btn.connect_clicked(move |_| {
        cb_merge(id_merge.clone());
    });
    held_actions.append(&transfer_held_btn);

    apply_held_action_style(&swap_btn, &transfer_held_btn, compact);

    row.append(&held_actions);

    crate::ui::attach_call_drag_source_with_tag(
        &row,
        format!("CALL_TRANSFER_HELD:{}", held.id),
        || true,
    );
    let id_drop = held.id.clone();
    let cb_drop = on_merge_held.clone();
    crate::ui::attach_line_connect_drop_target(&row, "CALL_TRANSFER", move || {
        cb_drop(id_drop.clone());
    });

    (row, swap_btn, transfer_held_btn)
}

/// Builds the top content-pane active-call bar shown whenever a call is active and
/// the user navigates away from the dedicated Active Call view.
pub fn create_active_call_bar<FSelect, FSwap, FMerge>(
    active_call: Rc<RefCell<Option<crate::models::ActiveCall>>>,
    on_select_incall: FSelect,
    on_swap_held: FSwap,
    on_merge_held: FMerge,
) -> ActiveCallBarComponents
where
    FSelect: Fn() + 'static + Clone,
    FSwap: Fn(String) + 'static + Clone,
    FMerge: Fn(String) + 'static + Clone,
{
    let container = gtk::Box::new(gtk::Orientation::Vertical, 6);
    container.add_css_class("active-call-bar");
    container.set_visible(false);
    let act_drag = active_call.clone();
    crate::ui::attach_call_drag_source_with_tag(&container, "CALL_TRANSFER", move || {
        act_drag.borrow().is_some()
    });

    // Row 1: Primary active call (clickable info area + compact quick controls)
    let active_row = gtk::Box::new(gtk::Orientation::Horizontal, 10);

    let info_box = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    info_box.add_css_class("active-call-bar-info");
    info_box.set_hexpand(true);
    info_box.set_tooltip_text(Some(&crate::i18n::tr("Show Active Call")));

    let avatar = adw::Avatar::new(34, None, true);
    avatar.set_valign(gtk::Align::Center);
    info_box.append(&avatar);

    let text_col = gtk::Box::new(gtk::Orientation::Vertical, 1);
    text_col.set_hexpand(true);
    text_col.set_valign(gtk::Align::Center);

    let caller_label = gtk::Label::new(Some("Max Mustermann (101)"));
    caller_label.add_css_class("heading");
    caller_label.set_halign(gtk::Align::Fill);
    caller_label.set_xalign(0.0);
    caller_label.set_hexpand(true);
    caller_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    text_col.append(&caller_label);

    let av_sync = avatar.clone();
    caller_label.connect_label_notify(move |lbl| {
        let txt = lbl.text().to_string();
        let is_num = crate::ui::is_phone_number(&txt);
        av_sync.set_text(Some(&crate::ui::clean_name_for_avatar(&txt)));
        av_sync.set_show_initials(!is_num);
        let tex = crate::ui::get_contact_photo(&txt);
        av_sync.set_custom_image(tex.as_ref());
    });

    let meta_row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    meta_row.set_hexpand(true);

    let timer_label = gtk::Label::new(Some("00:00"));
    timer_label.add_css_class("caption");
    timer_label.add_css_class("dim-label");
    timer_label.add_css_class("numeric");
    meta_row.append(&timer_label);

    let meta_sep = gtk::Label::new(Some("•"));
    meta_sep.add_css_class("caption");
    meta_sep.add_css_class("dim-label");
    meta_sep.set_visible(false);
    meta_row.append(&meta_sep);

    let ext_label = gtk::Label::new(Some(""));
    ext_label.add_css_class("caption");
    ext_label.add_css_class("dim-label");
    ext_label.set_halign(gtk::Align::Fill);
    ext_label.set_xalign(0.0);
    ext_label.set_hexpand(true);
    ext_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    ext_label.set_visible(false);
    let meta_sep_sync = meta_sep.clone();
    ext_label.connect_label_notify(move |lbl| {
        let show = !lbl.text().trim().is_empty();
        meta_sep_sync.set_visible(show);
        lbl.set_visible(show);
    });
    meta_row.append(&ext_label);

    text_col.append(&meta_row);
    info_box.append(&text_col);

    let info_click = gtk::GestureClick::new();
    let on_sel = on_select_incall;
    info_click.connect_released(move |_, _, _, _| {
        on_sel();
    });
    info_box.add_controller(info_click);

    let btns_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    btns_row.set_valign(gtk::Align::Center);

    let mute_btn = gtk::Button::from_icon_name("audio-input-microphone-symbolic");
    mute_btn.add_css_class("flat");
    mute_btn.add_css_class("circular");
    mute_btn.add_css_class("docked-call-btn");
    mute_btn.set_tooltip_text(Some(&crate::i18n::tr("Mute")));
    mute_btn.update_property(&[gtk::accessible::Property::Label(&crate::i18n::tr("Mute"))]);
    btns_row.append(&mute_btn);

    let hangup_btn = gtk::Button::from_icon_name("call-stop-symbolic");
    hangup_btn.add_css_class("circular");
    hangup_btn.add_css_class("docked-call-hangup");
    hangup_btn.set_tooltip_text(Some(&crate::i18n::tr("Hang Up")));
    hangup_btn.update_property(&[gtk::accessible::Property::Label(&crate::i18n::tr("Hang Up"))]);
    btns_row.append(&hangup_btn);

    active_row.append(&info_box);
    active_row.append(&btns_row);
    container.append(&active_row);

    // Row 2: Held calls section (hidden at 0; 1–3 stacked compact rows when calls are parked)
    let held_section = gtk::Box::new(gtk::Orientation::Vertical, 4);
    held_section.set_visible(false);
    container.append(&held_section);

    let on_merge_drop = on_merge_held.clone();
    crate::ui::attach_line_connect_drop_target_with_tag(
        &container,
        "CALL_TRANSFER_HELD",
        move |tag| {
            let id = tag
                .strip_prefix("CALL_TRANSFER_HELD:")
                .unwrap_or("")
                .to_string();
            on_merge_drop(id);
        },
    );

    let bar_action_btns: Rc<RefCell<Vec<(gtk::Button, gtk::Button)>>> =
        Rc::new(RefCell::new(Vec::new()));
    let bar_is_compact = Rc::new(Cell::new(false));

    let sync_held_calls: Rc<dyn Fn(&[crate::models::HeldCall])> = {
        let section = held_section.clone();
        let action_btns = bar_action_btns.clone();
        let compact_flag = bar_is_compact.clone();
        let cb_swap = on_swap_held;
        let cb_merge = on_merge_held;
        Rc::new(move |held_calls: &[crate::models::HeldCall]| {
            clear_box_children(&section);
            action_btns.borrow_mut().clear();
            if held_calls.is_empty() {
                section.set_visible(false);
                return;
            }
            section.set_visible(true);
            let compact = compact_flag.get();
            let mut btns = action_btns.borrow_mut();
            for held in held_calls {
                let (row, s_btn, m_btn) =
                    build_compact_held_row(held, &cb_swap, &cb_merge, compact);
                btns.push((s_btn, m_btn));
                section.append(&row);
            }
        })
    };

    let set_compact_held_actions: Rc<dyn Fn(bool)> = {
        let compact_flag = bar_is_compact;
        let action_btns = bar_action_btns;
        Rc::new(move |compact: bool| {
            if compact_flag.get() == compact {
                return;
            }
            compact_flag.set(compact);
            for (swap_btn, merge_btn) in action_btns.borrow().iter() {
                apply_held_action_style(swap_btn, merge_btn, compact);
            }
        })
    };

    let revealer = gtk::Revealer::builder()
        .transition_type(gtk::RevealerTransitionType::SlideDown)
        .transition_duration(180)
        .reveal_child(false)
        .child(&container)
        .build();

    ActiveCallBarComponents {
        revealer,
        container,
        held_section,
        sync_held_calls,
        set_compact_held_actions,
        caller_label,
        ext_label,
        timer_label,
        mute_btn,
        hangup_btn,
    }
}
