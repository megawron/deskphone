use gtk4 as gtk;
use gtk::prelude::*;
use libadwaita as adw;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use crate::models::Contact;
use crate::swyx_bridge::ProviderCapabilities;

#[derive(Clone)]
pub struct ContactsViewComponents {
    pub container: gtk::Box,
    pub reload: Rc<dyn Fn()>,
    pub refresh_presence: Rc<dyn Fn()>,
    pub search_bar: gtk::SearchBar,
}

fn format_contact_tooltip_markup(
    c: &Contact,
    show_presence: bool,
    is_fav: bool,
    dial_target: &str,
) -> String {
    let fav_text = if is_fav {
        format!(" • {}", crate::i18n::tr("Favorite"))
    } else {
        String::new()
    };
    let mut extra_lines = String::new();
    for ep in &c.extra_phones {
        extra_lines.push_str(&format!(
            "\n{}: {}",
            gtk::glib::markup_escape_text(&ep.label),
            gtk::glib::markup_escape_text(&ep.number),
        ));
    }
    if show_presence {
        let status_details = crate::ui::format_presence_tooltip_details(
            c.presence,
            c.status_text.as_deref(),
            c.forwarding_enabled,
        );
        format!(
            "<b>{}</b> • {}{}\n\
             {}: {} • {}: {}{}\n\
             {}\n\
             <span size=\"small\" alpha=\"75%\">{}</span>",
            gtk::glib::markup_escape_text(&c.name),
            gtk::glib::markup_escape_text(&c.department),
            fav_text,
            crate::i18n::tr("Extension"),
            gtk::glib::markup_escape_text(&c.extension),
            crate::i18n::tr("Direct"),
            gtk::glib::markup_escape_text(&c.phone),
            extra_lines,
            status_details,
            crate::i18n::tr("Drag active call here to transfer"),
        )
    } else {
        format!(
            "<b>{}</b> • {}{}\n{}: {}{}",
            gtk::glib::markup_escape_text(&c.name),
            gtk::glib::markup_escape_text(&c.department),
            fav_text,
            crate::i18n::tr("Number"),
            gtk::glib::markup_escape_text(dial_target),
            extra_lines,
        )
    }
}

pub fn create_contacts_view<FCall, FTransfer, FSelectNum, FChat, FFavToggle>(
    contacts: Rc<RefCell<Vec<Contact>>>,
    speed_dials: Rc<RefCell<Vec<crate::models::SpeedDialEntry>>>,
    provider_caps: Rc<Cell<ProviderCapabilities>>,
    toast_overlay: crate::ui::Toaster,
    can_transfer: Rc<dyn Fn() -> bool>,
    on_trigger_call: FCall,
    on_transfer_call: FTransfer,
    on_select_number: FSelectNum,
    on_open_chat: FChat,
    on_fav_toggle: FFavToggle,
) -> ContactsViewComponents
where
    FCall: Fn(String, String) + 'static + Clone,
    FTransfer: Fn(String, String) + 'static + Clone,
    FSelectNum: Fn(String) + 'static + Clone,
    FChat: Fn(Contact) + 'static + Clone,
    FFavToggle: Fn() + 'static + Clone,
{
    let container = gtk::Box::new(gtk::Orientation::Vertical, 0);

    // 1. Sliding Search Bar (GNOME HIG Standard)
    let search_bar = gtk::SearchBar::new();
    search_bar.add_css_class("inline");
    let search_entry = gtk::SearchEntry::new();
    search_entry.set_placeholder_text(Some(&crate::i18n::tr("Search contacts")));
    search_entry.set_width_chars(10);
    search_entry.add_css_class("search-dial-entry");
    search_entry.set_hexpand(true);
    search_entry.set_margin_start(6);
    search_entry.set_margin_end(6);

    let search_clamp = adw::Clamp::builder()
        .maximum_size(420)
        .child(&search_entry)
        .build();
    search_bar.set_child(Some(&search_clamp));
    search_bar.connect_entry(&search_entry);
    search_bar.set_search_mode(false);
    search_bar.set_show_close_button(false);
    container.append(&search_bar);

    // 2. Contacts Direct List (Edge-to-edge, minimal & kompakt)
    let list_box = gtk::ListBox::new();
    list_box.add_css_class("direct-list");
    list_box.set_selection_mode(gtk::SelectionMode::None);
    list_box.set_valign(gtk::Align::Start);
    list_box.set_show_separators(false);

    struct ContactRowItem {
        id: String,
        extension: String,
        name_lower: String,
        ext_lower: String,
        dept_lower: String,
        digits_all: String,
        dot: gtk::Box,
        row: gtk::ListBoxRow,
        on_activate: Rc<dyn Fn()>,
        is_fav: bool,
    }

    let row_items: Rc<RefCell<Vec<ContactRowItem>>> = Rc::new(RefCell::new(Vec::new()));
    {
        let items_act = row_items.clone();
        list_box.connect_row_activated(move |_, row| {
            let cb_opt = usize::try_from(row.index())
                .ok()
                .and_then(|idx| items_act.borrow().get(idx).map(|item| item.on_activate.clone()));
            if let Some(cb) = cb_opt {
                cb();
            }
        });
    }

    let lb_pop = list_box.clone();
    let contacts_pop = contacts.clone();
    let speed_dials_pop = speed_dials.clone();
    let caps_pop = provider_caps.clone();
    let toast_pop = toast_overlay.clone();
    let on_fav_toggle_pop = on_fav_toggle.clone();
    let can_transfer_pop = can_transfer.clone();
    let on_call_pop = on_trigger_call.clone();
    let on_transfer_pop = on_transfer_call.clone();
    let on_sel_num_pop = on_select_number.clone();
    let on_chat_pop = on_open_chat.clone();
    let row_items_pop = row_items.clone();
    let pop_reload_holder: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));
    let pop_reload_for_row = pop_reload_holder.clone();

    let empty_contacts_status = adw::StatusPage::builder()
        .icon_name("system-users-symbolic")
        .title(&crate::i18n::tr("No Contacts"))
        .description(&crate::i18n::tr("Contacts appear here once connected to your phone system."))
        .vexpand(true)
        .visible(false)
        .build();
    let empty_contacts_pop = empty_contacts_status.clone();

    let populate_rows = move || {
        while let Some(child) = lb_pop.first_child() {
            lb_pop.remove(&child);
        }
        row_items_pop.borrow_mut().clear();

        let prefix_size_group = gtk::SizeGroup::new(gtk::SizeGroupMode::Horizontal);
        let caps = caps_pop.get();
        let mut count = 0usize;

        for c in contacts_pop.borrow().iter() {
            let dial_target = if !c.extension.is_empty() {
                c.extension.clone()
            } else {
                c.phone.clone()
            };

            let is_fav = speed_dials_pop.borrow().iter().any(|sd| {
                (!sd.number.is_empty() && sd.number == dial_target)
                    || (!sd.name.is_empty() && sd.name == c.name)
            });

            let row = gtk::ListBoxRow::new();
            row.set_activatable(true);

            let dial_numbers = c.all_dial_numbers();
            let extra_count = dial_numbers.len().saturating_sub(1);
            let extra_suffix = if extra_count > 0 {
                format!(" (+{})", extra_count)
            } else {
                String::new()
            };
            let subtitle = if !c.extension.is_empty() {
                format!(
                    "{}{}",
                    crate::i18n::trf("Extension {ext}", &[("ext", &c.extension)]),
                    extra_suffix
                )
            } else if !c.department.is_empty() {
                format!("{}{} • {}", c.phone, extra_suffix, c.department)
            } else {
                format!("{}{}", c.phone, extra_suffix)
            };

            let show_presence = caps.pbx_presence && c.has_pbx_presence();
            let tooltip_markup = format_contact_tooltip_markup(c, show_presence, is_fav, &dial_target);
            row.set_tooltip_markup(Some(&tooltip_markup));

            // Drag & drop target: drop a call line directly onto this contact to transfer
            crate::ui::attach_call_drop_target(
                &row,
                c.name.clone(),
                dial_target.clone(),
                on_transfer_pop.clone(),
            );

            // Profile photo / initials avatar with round live-status badge (when PBX supports presence)
            let dot_presence = show_presence.then_some(c.presence);
            let (avatar, dot) = crate::ui::create_presence_avatar_with_dot(&c.name, dot_presence, 32);
            prefix_size_group.add_widget(&avatar);

            let title_box = crate::ui::build_starred_row_title_box(&c.name, &subtitle, is_fav);
            row.update_property(&[gtk::accessible::Property::Label(&c.name)]);

            let suffix_box = gtk::Box::new(gtk::Orientation::Horizontal, 4);
            suffix_box.set_valign(gtk::Align::Center);
            suffix_box.set_halign(gtk::Align::End);

            // Chat button (only when provider supports chat and contact has internal extension)
            if caps.chat && c.is_internal() {
                let chat_btn = gtk::Button::from_icon_name("chat-message-new-symbolic");
                chat_btn.add_css_class("flat");
                chat_btn.add_css_class("circular");
                let chat_tip = crate::i18n::trf("Chat with {name}", &[("name", &c.name)]);
                chat_btn.set_tooltip_text(Some(&chat_tip));
                chat_btn.update_property(&[gtk::accessible::Property::Label(&chat_tip)]);

                let c_chat = c.clone();
                let on_c = on_chat_pop.clone();
                chat_btn.connect_clicked(move |_| {
                    on_c(c_chat.clone());
                });
                suffix_box.append(&chat_btn);
            }

            // Call button (direct call for 1 number, compact chooser popover for multiple numbers)
            let call_btn = gtk::Button::from_icon_name("call-start-symbolic");
            call_btn.add_css_class("flat");
            call_btn.add_css_class("circular");
            call_btn.add_css_class("contact-call-btn");
            call_btn.update_property(&[gtk::accessible::Property::Label(&crate::i18n::trf("Call {name}", &[("name", &c.name)]))]);

            if dial_numbers.len() > 1 {
                call_btn.set_tooltip_text(Some(&crate::i18n::trf(
                    "Choose number for {name}",
                    &[("name", &c.name)],
                )));
                let call_popover = gtk::Popover::new();
                call_popover.set_has_arrow(true);
                call_popover.set_position(gtk::PositionType::Bottom);
                call_popover.add_css_class("menu");
                call_popover.set_parent(&call_btn);
                let call_pop_unparent = call_popover.clone();
                call_btn.connect_destroy(move |_| {
                    call_pop_unparent.unparent();
                });

                let num_list_box = gtk::Box::new(gtk::Orientation::Vertical, 2);
                num_list_box.set_margin_top(4);
                num_list_box.set_margin_bottom(4);
                num_list_box.set_margin_start(4);
                num_list_box.set_margin_end(4);

                for dp in &dial_numbers {
                    let item_btn = gtk::Button::new();
                    item_btn.add_css_class("flat");
                    item_btn.add_css_class("popover-menu-item");
                    let hbox = gtk::Box::new(gtk::Orientation::Horizontal, 10);
                    let ic = gtk::Image::from_icon_name("call-start-symbolic");
                    ic.set_pixel_size(14);
                    ic.set_valign(gtk::Align::Center);
                    let num_lbl = gtk::Label::new(Some(&dp.number));
                    num_lbl.set_halign(gtk::Align::Start);
                    num_lbl.set_hexpand(true);
                    let kind_lbl = gtk::Label::new(Some(&dp.label));
                    kind_lbl.add_css_class("dim-label");
                    kind_lbl.add_css_class("caption");
                    kind_lbl.set_halign(gtk::Align::End);
                    kind_lbl.set_margin_start(12);
                    hbox.append(&ic);
                    hbox.append(&num_lbl);
                    hbox.append(&kind_lbl);
                    item_btn.set_child(Some(&hbox));

                    let pop_item = call_popover.clone();
                    let trigger_item = on_call_pop.clone();
                    let name_item = c.name.clone();
                    let number_item = dp.number.clone();
                    item_btn.connect_clicked(move |_| {
                        pop_item.popdown();
                        trigger_item(name_item.clone(), number_item.clone());
                    });
                    num_list_box.append(&item_btn);
                }

                call_popover.set_child(Some(&num_list_box));
                let pop_open = call_popover.clone();
                call_btn.connect_clicked(move |_| {
                    pop_open.popup();
                });
            } else {
                call_btn.set_tooltip_text(Some(&crate::i18n::trf("Call {name} ({number})", &[("name", &c.name), ("number", &dial_target)])));
                let name = c.name.clone();
                let ext = dial_target.clone();
                let trigger = on_call_pop.clone();
                call_btn.connect_clicked(move |_| {
                    trigger(name.clone(), ext.clone());
                });
            }
            suffix_box.append(&call_btn);

            let row_box = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            row_box.set_hexpand(true);
            row_box.set_margin_start(6);
            row_box.set_margin_end(2);
            row_box.set_margin_top(2);
            row_box.set_margin_bottom(2);
            row_box.append(&avatar);
            row_box.append(&title_box);
            row_box.append(&suffix_box);
            row.set_child(Some(&row_box));

            // Context actions menu (right-click at cursor, touch long-press, or Menu/Shift+F10)
            let popover = gtk::Popover::new();
            popover.set_has_arrow(true);
            popover.set_position(gtk::PositionType::Bottom);
            popover.set_parent(&row);
            let pop_destroy = popover.clone();
            row.connect_destroy(move |_| {
                pop_destroy.unparent();
            });

            let menu_box = gtk::Box::new(gtk::Orientation::Horizontal, 4);
            menu_box.set_margin_top(4);
            menu_box.set_margin_bottom(4);
            menu_box.set_margin_start(4);
            menu_box.set_margin_end(4);

            // 0. Transfer / deflect call directly (icon-only; shown only while in a call or ringing)
            let transfer_menu_btn = gtk::Button::from_icon_name("mail-forward-symbolic");
            transfer_menu_btn.add_css_class("flat");
            transfer_menu_btn.add_css_class("circular");
            transfer_menu_btn.add_css_class("transfer-context-btn");
            let trans_tip = crate::i18n::trf("Transfer Call to {name}", &[("name", &c.name)]);
            transfer_menu_btn.set_tooltip_text(Some(&trans_tip));
            transfer_menu_btn.update_property(&[gtk::accessible::Property::Label(&trans_tip)]);

            let pop_trans = popover.clone();
            let on_trans_m = on_transfer_pop.clone();
            let c_name_trans = c.name.clone();
            let c_ext_trans = dial_target.clone();
            transfer_menu_btn.connect_clicked(move |_| {
                pop_trans.popdown();
                on_trans_m(c_name_trans.clone(), c_ext_trans.clone());
            });
            menu_box.append(&transfer_menu_btn);

            // 1. Toggle favorite (compact star icon button)
            let fav_btn = gtk::Button::from_icon_name(if is_fav { "starred-symbolic" } else { "non-starred-symbolic" });
            fav_btn.add_css_class("flat");
            fav_btn.add_css_class("circular");
            if is_fav {
                fav_btn.add_css_class("favorite-star-gold");
            }
            let fav_tip = if is_fav {
                crate::i18n::tr("Remove from Favorites")
            } else {
                crate::i18n::tr("Add to Favorites")
            };
            fav_btn.set_tooltip_text(Some(&fav_tip));

            let pop_fav = popover.clone();
            let sd_fav = speed_dials_pop.clone();
            let toast_fav = toast_pop.clone();
            let on_fav_cb = on_fav_toggle_pop.clone();
            let pop_self = pop_reload_for_row.clone();
            let c_name_fav = c.name.clone();
            let c_ext_fav = dial_target.clone();

            fav_btn.connect_clicked(move |_| {
                pop_fav.popdown();
                if is_fav {
                    sd_fav.borrow_mut().retain(|sd| {
                        let num_match = !sd.number.is_empty() && (sd.number == c_ext_fav);
                        let name_match = !sd.name.is_empty() && (sd.name == c_name_fav);
                        !(num_match || name_match)
                    });
                    let toast = adw::Toast::new(&crate::i18n::trf("{name} removed from favorites", &[("name", &c_name_fav)]));
                    toast.set_timeout(2);
                    toast_fav.add_toast(toast);
                } else {
                    sd_fav.borrow_mut().push(crate::models::SpeedDialEntry {
                        id: chrono::Local::now().timestamp_millis(),
                        name: c_name_fav.clone(),
                        number: c_ext_fav.clone(),
                        state: 0,
                        entity_id: 0,
                    });
                    let toast = adw::Toast::new(&crate::i18n::trf("{name} added to favorites", &[("name", &c_name_fav)]));
                    toast.set_timeout(2);
                    toast_fav.add_toast(toast);
                }
                if let Some(r) = pop_self.borrow().as_ref() {
                    r();
                }
                on_fav_cb();
            });
            menu_box.append(&fav_btn);

            // 2. Chat (only when provider supports chat and contact has internal extension)
            if caps.chat && c.is_internal() {
                let chat_menu_btn = gtk::Button::from_icon_name("chat-message-new-symbolic");
                chat_menu_btn.add_css_class("flat");
                chat_menu_btn.add_css_class("circular");
                let chat_tip = crate::i18n::trf("Chat with {name}", &[("name", &c.name)]);
                chat_menu_btn.set_tooltip_text(Some(&chat_tip));
                chat_menu_btn.update_property(&[gtk::accessible::Property::Label(&chat_tip)]);

                let pop_chat = popover.clone();
                let on_chat_m = on_chat_pop.clone();
                let c_copy = c.clone();
                chat_menu_btn.connect_clicked(move |_| {
                    pop_chat.popdown();
                    on_chat_m(c_copy.clone());
                });
                menu_box.append(&chat_menu_btn);
            }

            // 3. Copy number
            let copy_menu_btn = gtk::Button::from_icon_name("edit-copy-symbolic");
            copy_menu_btn.add_css_class("flat");
            copy_menu_btn.add_css_class("circular");
            copy_menu_btn.set_tooltip_text(Some(&crate::i18n::tr("Copy Number")));
            copy_menu_btn.update_property(&[gtk::accessible::Property::Label(&crate::i18n::tr("Copy Number"))]);

            let pop_copy = popover.clone();
            let on_sel_m = on_sel_num_pop.clone();
            let num_copy = dial_target.clone();
            copy_menu_btn.connect_clicked(move |_| {
                pop_copy.popdown();
                on_sel_m(num_copy.clone());
            });
            menu_box.append(&copy_menu_btn);

            popover.set_child(Some(&menu_box));

            let show_popover: Rc<dyn Fn(Option<gtk::gdk::Rectangle>)> = {
                let pop_vis = popover.clone();
                let trans_vis = transfer_menu_btn.clone();
                let can_trans_vis = can_transfer_pop.clone();
                Rc::new(move |rect| {
                    trans_vis.set_visible((can_trans_vis)());
                    pop_vis.set_pointing_to(rect.as_ref());
                    pop_vis.popup();
                })
            };

            let show_act = show_popover.clone();
            let on_activate: Rc<dyn Fn()> = Rc::new(move || {
                show_act(None);
            });

            let show_click = show_popover.clone();
            let right_click = gtk::GestureClick::new();
            right_click.set_button(3); // Secondary mouse button = right-click
            right_click.connect_pressed(move |gesture, _, x, y| {
                gesture.set_state(gtk::EventSequenceState::Claimed);
                show_click(Some(gtk::gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
            });
            row.add_controller(right_click);

            let show_lp = show_popover.clone();
            let long_press = gtk::GestureLongPress::new();
            long_press.set_touch_only(true);
            long_press.connect_pressed(move |gesture, x, y| {
                gesture.set_state(gtk::EventSequenceState::Claimed);
                show_lp(Some(gtk::gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
            });
            row.add_controller(long_press);

            let show_key = show_popover.clone();
            let row_key_ctrl = gtk::EventControllerKey::new();
            row_key_ctrl.connect_key_pressed(move |_, keyval, _, state| {
                let is_menu_key = keyval == gtk::gdk::Key::Menu
                    || (keyval == gtk::gdk::Key::F10 && state.contains(gtk::gdk::ModifierType::SHIFT_MASK));
                if is_menu_key {
                    show_key(None);
                    gtk::glib::Propagation::Stop
                } else {
                    gtk::glib::Propagation::Proceed
                }
            });
            row.add_controller(row_key_ctrl);

            lb_pop.append(&row);

            let mut searchable_nums = dial_target.to_lowercase();
            let mut digits_all = format!(
                "{} {} {}",
                crate::ui::sidebar::normalize_digits_str(&c.extension),
                crate::ui::sidebar::normalize_digits_str(&c.phone),
                crate::ui::sidebar::normalize_digits_str(&dial_target),
            );
            for ep in &c.extra_phones {
                searchable_nums.push(' ');
                searchable_nums.push_str(&ep.number.to_lowercase());
                let ep_digits = crate::ui::sidebar::normalize_digits_str(&ep.number);
                if !ep_digits.is_empty() {
                    digits_all.push(' ');
                    digits_all.push_str(&ep_digits);
                }
            }
            row_items_pop.borrow_mut().push(ContactRowItem {
                id: c.id.clone(),
                extension: c.extension.clone(),
                name_lower: c.name.to_lowercase(),
                ext_lower: searchable_nums,
                dept_lower: c.department.to_lowercase(),
                digits_all,
                dot,
                row,
                on_activate,
                is_fav,
            });
            count += 1;
        }
        empty_contacts_pop.set_visible(count == 0);
        lb_pop.set_visible(count > 0);
    };

    *pop_reload_holder.borrow_mut() = Some(Rc::new(populate_rows.clone()));
    populate_rows();

    let cur_query = Rc::new(RefCell::new(String::new()));
    let row_items_filter = row_items.clone();
    let cur_query_filter = cur_query.clone();

    list_box.set_filter_func(move |list_row| -> bool {
        let idx = list_row.index();
        if idx < 0 {
            return true;
        }
        let items = row_items_filter.borrow();
        if let Some(item) = items.get(idx as usize) {
            let q = cur_query_filter.borrow();
            if !q.is_empty() {
                return crate::ui::sidebar::matches_smart_search(
                    &q,
                    &[&item.name_lower, &item.ext_lower, &item.dept_lower],
                    &item.digits_all,
                );
            }
            true
        } else {
            true
        }
    });

    let lb_filter = list_box.clone();
    let cq_filter = cur_query.clone();
    let debounce_source: Rc<RefCell<Option<gtk::glib::SourceId>>> = Rc::new(RefCell::new(None));
    let db_ref = debounce_source.clone();

    search_entry.connect_search_changed(move |entry| {
        if let Some(src) = db_ref.borrow_mut().take() {
            src.remove();
        }
        let text = entry.text().trim().to_lowercase();
        let lb = lb_filter.clone();
        let cq = cq_filter.clone();
        let db = db_ref.clone();

        let src = gtk::glib::timeout_add_local_once(std::time::Duration::from_millis(30), move || {
            db.borrow_mut().take();
            *cq.borrow_mut() = text;
            lb.invalidate_filter();
        });
        *db_ref.borrow_mut() = Some(src);
    });

    let list_stack_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    list_stack_box.append(&list_box);
    list_stack_box.append(&empty_contacts_status);

    let scrolled = gtk::ScrolledWindow::builder()
        .child(&list_stack_box)
        .vexpand(true)
        .hexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_width(false)
        .min_content_width(200)
        .build();

    container.append(&scrolled);

    let lb_sm = list_box.clone();
    let cq_sm = cur_query.clone();
    let se_sm = search_entry.clone();
    search_bar.connect_search_mode_enabled_notify(move |sb| {
        let is_search = sb.is_search_mode();
        if !is_search {
            se_sm.set_text("");
            *cq_sm.borrow_mut() = String::new();
        }
        lb_sm.invalidate_filter();
    });

    // Down Arrow: jump directly into the top visible search result
    let key_ctrl = gtk::EventControllerKey::new();
    let lb_key = list_box.clone();
    key_ctrl.connect_key_pressed(move |_, keyval, _, _| {
        if keyval == gtk::gdk::Key::Down {
            let mut curr = lb_key.first_child();
            while let Some(widget) = curr {
                if widget.is_visible() {
                    widget.grab_focus();
                    return gtk::glib::Propagation::Stop;
                }
                curr = widget.next_sibling();
            }
        }
        gtk::glib::Propagation::Proceed
    });
    search_entry.add_controller(key_ctrl);

    let refresh_presence: Rc<dyn Fn()> = {
        let items_ref = row_items.clone();
        let contacts_ref = contacts.clone();
        let caps_ref = provider_caps.clone();
        Rc::new(move || {
            let show_pbx = caps_ref.get().pbx_presence;
            let cs = contacts_ref.borrow();
            for item in items_ref.borrow().iter() {
                if let Some(c) = cs.iter().find(|c| {
                    (!item.extension.is_empty() && c.extension == item.extension) || c.id == item.id
                }) {
                    let show_dot = show_pbx && c.has_pbx_presence();
                    crate::ui::update_presence_dot(&item.dot, show_dot.then_some(c.presence));
                    let dial_target = if !c.extension.is_empty() {
                        c.extension.as_str()
                    } else {
                        c.phone.as_str()
                    };
                    let tooltip_markup = format_contact_tooltip_markup(c, show_dot, item.is_fav, dial_target);
                    item.row.set_tooltip_markup(Some(&tooltip_markup));
                }
            }
        })
    };

    let pop_reload = populate_rows.clone();
    let se_reload = search_entry.clone();
    let cq_reload = cur_query.clone();
    let lb_reload = list_box.clone();
    let reload = Rc::new(move || {
        pop_reload();
        *cq_reload.borrow_mut() = se_reload.text().trim().to_lowercase();
        lb_reload.invalidate_filter();
    });

    ContactsViewComponents {
        container,
        reload,
        refresh_presence,
        search_bar,
    }
}

