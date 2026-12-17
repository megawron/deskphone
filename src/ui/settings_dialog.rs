use gtk4 as gtk;
use gtk::prelude::*;
use libadwaita as adw;
use adw::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;

use crate::engine_bridge::EngineBridge;
use crate::swyx_bridge::{SwyxBridge, SwyxDataStore};
use crate::ui::clean_name_for_avatar;

fn sync_combo_subtitle(row: &adw::ComboRow) {
    let text = row
        .selected_item()
        .and_then(|it| it.downcast::<gtk::StringObject>().ok())
        .map(|s| s.string().to_string())
        .unwrap_or_default();
    row.set_subtitle(&text);
}

/// Configures an `adw::ComboRow` so neither the currently selected value nor any entry
/// inside its dropdown popover is truncated with an ellipsis.
pub(crate) fn configure_combo_row_no_truncation(row: &adw::ComboRow, use_subtitle: bool) {
    row.set_subtitle_lines(0);
    if use_subtitle {
        row.set_use_markup(false);
        row.set_use_subtitle(true);
        sync_combo_subtitle(row);
    } else {
        let selected_factory = gtk::SignalListItemFactory::new();
        selected_factory.connect_setup(|_, obj| {
            let Some(list_item) = obj.downcast_ref::<gtk::ListItem>() else {
                return;
            };
            let lbl = gtk::Label::new(None);
            lbl.set_xalign(1.0);
            lbl.set_valign(gtk::Align::Center);
            lbl.set_ellipsize(gtk::pango::EllipsizeMode::None);
            list_item.set_child(Some(&lbl));
        });
        selected_factory.connect_bind(|_, obj| {
            let Some(list_item) = obj.downcast_ref::<gtk::ListItem>() else {
                return;
            };
            let Some(lbl) = list_item.child().and_then(|w| w.downcast::<gtk::Label>().ok()) else {
                return;
            };
            if let Some(s) = list_item
                .item()
                .and_then(|it| it.downcast::<gtk::StringObject>().ok())
            {
                lbl.set_text(&s.string());
            }
        });
        row.set_factory(Some(&selected_factory));
    }

    type BoundListItems = Rc<
        RefCell<
            Vec<(
                gtk::glib::WeakRef<gtk::ListItem>,
                gtk::glib::WeakRef<gtk::Image>,
            )>,
        >,
    >;
    let bound_items: BoundListItems = Rc::new(RefCell::new(Vec::new()));
    let list_factory = gtk::SignalListItemFactory::new();
    list_factory.connect_setup(|_, obj| {
        let Some(list_item) = obj.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let box_row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        let lbl = gtk::Label::new(None);
        lbl.set_xalign(0.0);
        lbl.set_hexpand(true);
        lbl.set_wrap(true);
        lbl.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        lbl.set_ellipsize(gtk::pango::EllipsizeMode::None);
        lbl.set_max_width_chars(46);

        let check = gtk::Image::from_icon_name("object-select-symbolic");
        check.set_valign(gtk::Align::Center);
        box_row.append(&lbl);
        box_row.append(&check);
        list_item.set_child(Some(&box_row));
    });
    {
        let row_weak = row.downgrade();
        let items_bind = bound_items.clone();
        list_factory.connect_bind(move |_, obj| {
            let Some(list_item) = obj.downcast_ref::<gtk::ListItem>() else {
                return;
            };
            let Some(box_row) = list_item.child().and_then(|w| w.downcast::<gtk::Box>().ok())
            else {
                return;
            };
            let Some(lbl) = box_row
                .first_child()
                .and_then(|w| w.downcast::<gtk::Label>().ok())
            else {
                return;
            };
            let Some(check) = box_row
                .last_child()
                .and_then(|w| w.downcast::<gtk::Image>().ok())
            else {
                return;
            };
            if let Some(s) = list_item
                .item()
                .and_then(|it| it.downcast::<gtk::StringObject>().ok())
            {
                lbl.set_text(&s.string());
            }
            let selected = row_weak
                .upgrade()
                .map(|r| r.selected())
                .unwrap_or(gtk::INVALID_LIST_POSITION);
            check.set_opacity(if list_item.position() == selected {
                1.0
            } else {
                0.0
            });
            let mut items = items_bind.borrow_mut();
            items.retain(|(li_w, ch_w)| {
                li_w.upgrade().is_some_and(|li| li != *list_item) && ch_w.upgrade().is_some()
            });
            items.push((list_item.downgrade(), check.downgrade()));
        });
    }
    row.set_list_factory(Some(&list_factory));

    let items_notify = bound_items;
    row.connect_selected_notify(move |r| {
        if use_subtitle {
            sync_combo_subtitle(r);
        }
        let selected = r.selected();
        let mut items = items_notify.borrow_mut();
        items.retain(|(li_w, ch_w)| {
            let (Some(li), Some(ch)) = (li_w.upgrade(), ch_w.upgrade()) else {
                return false;
            };
            ch.set_opacity(if li.position() == selected { 1.0 } else { 0.0 });
            true
        });
    });
}

pub fn open_settings_dialog(
    parent: &adw::ApplicationWindow,
    bridge: Rc<SwyxBridge>,
    engine_bridge: Rc<EngineBridge>,
    store_ref: Rc<RefCell<SwyxDataStore>>,
    toast_overlay: crate::ui::Toaster,
    user_avatar: adw::Avatar,
    on_user_identity_changed: Rc<dyn Fn(Option<&str>, Option<&str>)>,
    on_avatar_updated: Rc<dyn Fn()>,
    on_gnome_contacts_toggled: Rc<dyn Fn(bool)>,
    on_autostart_changed: Rc<dyn Fn(crate::swyx_bridge::AutostartMode)>,
    on_reconnect: Rc<dyn Fn()>,
    on_ringtone_changed: Rc<dyn Fn(bool, u8)>,
) {
    use crate::i18n::{tr, trf};
    let dialog = adw::PreferencesDialog::builder()
        .title(&tr("Preferences"))
        .build();

    let page = adw::PreferencesPage::new();
    let current_store = store_ref.borrow().clone();

    // 0. Profile Picture (Swyx server avatar)
    let profile_group = adw::PreferencesGroup::builder()
        .title(&tr("Profile"))
        .build();

    let initial_short = if !current_store.user_name.is_empty() {
        clean_name_for_avatar(&current_store.user_name)
    } else {
        "Deskphone".to_string()
    };

    let preview_avatar = adw::Avatar::builder()
        .size(48)
        .text(&initial_short)
        .show_initials(true)
        .build();
    preview_avatar.set_valign(gtk::Align::Center);
    preview_avatar.set_margin_top(6);
    preview_avatar.set_margin_bottom(6);
    let has_initial_avatar = if let Some(own_tex) = crate::ui::load_own_avatar_texture() {
        preview_avatar.set_custom_image(Some(&own_tex));
        true
    } else if let Some(tex) = crate::ui::get_contact_photo(&current_store.user_name) {
        preview_avatar.set_custom_image(Some(&tex));
        true
    } else {
        false
    };

    let row_avatar = adw::ActionRow::builder()
        .title(&tr("Profile Picture"))
        .subtitle(&if has_initial_avatar {
            tr("Stored on server")
        } else {
            tr("Not set")
        })
        .build();
    row_avatar.add_prefix(&preview_avatar);

    let upload_spinner = gtk::Spinner::new();
    upload_spinner.set_valign(gtk::Align::Center);
    upload_spinner.set_visible(false);

    let pick_avatar_btn = gtk::Button::with_label(&tr("Change…"));
    pick_avatar_btn.set_valign(gtk::Align::Center);

    let remove_avatar_btn = gtk::Button::from_icon_name("user-trash-symbolic");
    remove_avatar_btn.add_css_class("flat");
    remove_avatar_btn.add_css_class("circular");
    remove_avatar_btn.set_valign(gtk::Align::Center);
    remove_avatar_btn.set_tooltip_text(Some(&tr("Remove Profile Picture")));
    remove_avatar_btn.set_visible(has_initial_avatar);

    let avatar_suffix_box = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    avatar_suffix_box.set_valign(gtk::Align::Center);
    avatar_suffix_box.append(&upload_spinner);
    avatar_suffix_box.append(&pick_avatar_btn);
    avatar_suffix_box.append(&remove_avatar_btn);
    row_avatar.add_suffix(&avatar_suffix_box);

    {
        let parent_pick = parent.clone();
        let eb_pick = engine_bridge.clone();
        let store_pick = store_ref.clone();
        let toast_pick = toast_overlay.clone();
        let prev_av = preview_avatar.clone();
        let side_av = user_avatar.clone();
        let spin_pick = upload_spinner.clone();
        let btn_pick = pick_avatar_btn.clone();
        let btn_rem = remove_avatar_btn.clone();
        let row_av_pick = row_avatar.clone();
        let on_av_upd = on_avatar_updated.clone();

        pick_avatar_btn.connect_clicked(move |_| {
            let filter = gtk::FileFilter::new();
            filter.set_name(Some(&tr("Images (PNG, JPEG, WebP, BMP)")));
            filter.add_mime_type("image/png");
            filter.add_mime_type("image/jpeg");
            filter.add_mime_type("image/webp");
            filter.add_mime_type("image/bmp");

            let filters = gtk::gio::ListStore::new::<gtk::FileFilter>();
            filters.append(&filter);

            let file_dialog = gtk::FileDialog::builder()
                .title(&tr("Choose Profile Picture"))
                .filters(&filters)
                .default_filter(&filter)
                .modal(true)
                .build();

            let eb_open = eb_pick.clone();
            let store_open = store_pick.clone();
            let toast_open = toast_pick.clone();
            let prev_open = prev_av.clone();
            let side_open = side_av.clone();
            let spin_open = spin_pick.clone();
            let btn_open = btn_pick.clone();
            let btn_rem_open = btn_rem.clone();
            let row_open = row_av_pick.clone();
            let on_upd_open = on_av_upd.clone();

            file_dialog.open(Some(&parent_pick), gtk::gio::Cancellable::NONE, move |res| {
                let Ok(file) = res else {
                    return;
                };
                let Some(path) = file.path() else {
                    return;
                };

                let jpeg_bytes = match crate::ui::prepare_avatar_jpeg_bytes(&path) {
                    Ok(bytes) => bytes,
                    Err(e) => {
                        let err_s = e.to_string();
                        let toast = adw::Toast::new(&trf("Could not process image: {error}", &[("error", &err_s)]));
                        toast.set_timeout(4);
                        toast_open.add_toast(toast);
                        return;
                    }
                };

                btn_open.set_sensitive(false);
                btn_rem_open.set_sensitive(false);
                spin_open.set_visible(true);
                spin_open.start();
                row_open.set_subtitle(&tr("Uploading to Swyx server…"));

                let own_aliases = {
                    let st = store_open.borrow();
                    let mut v = Vec::new();
                    if !st.user_name.trim().is_empty() {
                        v.push(st.user_name.clone());
                    }
                    if !st.extension.trim().is_empty() {
                        v.push(st.extension.clone());
                    }
                    v
                };

                gtk::glib::MainContext::default().spawn_local(async move {
                    let upload_res = eb_open.upload_own_avatar_bytes(jpeg_bytes.clone()).await;
                    spin_open.stop();
                    spin_open.set_visible(false);
                    btn_open.set_sensitive(true);
                    btn_rem_open.set_sensitive(true);

                    match upload_res {
                        Ok(_file_id) => {
                            if let Some(tex) = crate::ui::store_own_avatar_bytes(&jpeg_bytes, &own_aliases) {
                                prev_open.set_custom_image(Some(&tex));
                                side_open.set_custom_image(Some(&tex));
                            }
                            btn_rem_open.set_visible(true);
                            row_open.set_subtitle(&tr("Stored on server"));
                            on_upd_open();
                            let toast = adw::Toast::new(&tr("Profile picture updated"));
                            toast.set_timeout(3);
                            toast_open.add_toast(toast);
                        }
                        Err(e) => {
                            row_open.set_subtitle(&tr("Stored on server"));
                            let err_s = e.to_string();
                            let toast = adw::Toast::new(&trf("Upload failed: {error}", &[("error", &err_s)]));
                            toast.set_timeout(4);
                            toast_open.add_toast(toast);
                        }
                    }
                });
            });
        });
    }

    {
        let eb_del = engine_bridge.clone();
        let store_del = store_ref.clone();
        let toast_del = toast_overlay.clone();
        let prev_del = preview_avatar.clone();
        let side_del = user_avatar.clone();
        let spin_del = upload_spinner.clone();
        let btn_pick_del = pick_avatar_btn.clone();
        let btn_rem_del = remove_avatar_btn.clone();
        let row_del = row_avatar.clone();
        let on_upd_del = on_avatar_updated.clone();

        remove_avatar_btn.connect_clicked(move |_| {
            btn_pick_del.set_sensitive(false);
            btn_rem_del.set_sensitive(false);
            spin_del.set_visible(true);
            spin_del.start();
            row_del.set_subtitle(&tr("Removing profile picture…"));

            let own_aliases = {
                let st = store_del.borrow();
                let mut v = Vec::new();
                if !st.user_name.trim().is_empty() {
                    v.push(st.user_name.clone());
                }
                if !st.extension.trim().is_empty() {
                    v.push(st.extension.clone());
                }
                v
            };

            let eb_run = eb_del.clone();
            let toast_run = toast_del.clone();
            let prev_run = prev_del.clone();
            let side_run = side_del.clone();
            let spin_run = spin_del.clone();
            let btn_pick_run = btn_pick_del.clone();
            let btn_rem_run = btn_rem_del.clone();
            let row_run = row_del.clone();
            let on_upd_run = on_upd_del.clone();

            gtk::glib::MainContext::default().spawn_local(async move {
                let res = eb_run.delete_own_avatar().await;
                spin_run.stop();
                spin_run.set_visible(false);
                btn_pick_run.set_sensitive(true);
                btn_rem_run.set_sensitive(true);

                match res {
                    Ok(()) => {
                        crate::ui::clear_own_avatar_cache(&own_aliases);
                        prev_run.set_custom_image(None::<&gtk::gdk::Texture>);
                        side_run.set_custom_image(None::<&gtk::gdk::Texture>);
                        btn_rem_run.set_visible(false);
                        row_run.set_subtitle(&tr("Not set"));
                        on_upd_run();
                        let toast = adw::Toast::new(&tr("Profile picture removed"));
                        toast.set_timeout(3);
                        toast_run.add_toast(toast);
                    }
                    Err(e) => {
                        row_run.set_subtitle(&tr("Stored on server"));
                        let err_s = e.to_string();
                        let toast = adw::Toast::new(&trf("Remove failed: {error}", &[("error", &err_s)]));
                        toast.set_timeout(4);
                        toast_run.add_toast(toast);
                    }
                }
            });
        });
    }

    profile_group.add(&row_avatar);
    let initially_swyx = current_store.provider.supports_server_avatar()
        || engine_bridge.resolved_provider().supports_server_avatar();
    profile_group.set_visible(initially_swyx);

    // 1. Account & Server (3 simple fields by default; optional provider/port/realm under Advanced)
    let conn_group = adw::PreferencesGroup::builder()
        .title(&tr("Account & Server"))
        .build();

    let row_server = adw::EntryRow::builder()
        .title(&tr("Server / Hostname"))
        .text(&current_store.server_ip)
        .build();

    let row_user = adw::EntryRow::builder()
        .title(&tr("Username"))
        .text(&current_store.user_name)
        .build();

    let row_password = adw::PasswordEntryRow::builder()
        .title(&tr("Password"))
        .text(&current_store.password)
        .build();

    let prov_auto_lbl = tr("Automatic");
    let prov_sip_lbl = tr("Standard SIP (FRITZ!Box, Sipgate, 3CX, …)");
    let provider_labels = gtk::StringList::new(&[
        prov_auto_lbl.as_str(),
        prov_sip_lbl.as_str(),
        "SwyxWare",
        "Asterisk / FreePBX",
    ]);
    let row_provider = adw::ComboRow::builder()
        .title(&tr("Phone System"))
        .model(&provider_labels)
        .selected(current_store.provider.index())
        .build();
    configure_combo_row_no_truncation(&row_provider, true);

    let tr_auto_lbl = tr("Automatic");
    let tr_tls_lbl = tr("TLS (Encrypted)");
    let transport_labels = gtk::StringList::new(&[
        tr_auto_lbl.as_str(),
        "UDP",
        "TCP",
        tr_tls_lbl.as_str(),
    ]);
    let row_transport = adw::ComboRow::builder()
        .title(&tr("Transport"))
        .subtitle(&tr("TLS encrypts signaling; Automatic supports DNS-SRV"))
        .model(&transport_labels)
        .selected(current_store.sip_transport.index())
        .build();
    configure_combo_row_no_truncation(&row_transport, false);

    let srtp_auto_lbl = tr("Automatic (when using TLS)");
    let srtp_off_lbl = tr("Off");
    let srtp_req_lbl = tr("Required");
    let srtp_labels = gtk::StringList::new(&[
        srtp_auto_lbl.as_str(),
        srtp_off_lbl.as_str(),
        srtp_req_lbl.as_str(),
    ]);
    let row_srtp = adw::ComboRow::builder()
        .title(&tr("Call Encryption (SRTP)"))
        .model(&srtp_labels)
        .selected(current_store.srtp_mode.index())
        .build();
    configure_combo_row_no_truncation(&row_srtp, true);

    let row_sip_port = adw::EntryRow::builder()
        .title(&tr("SIP Port"))
        .text(&current_store.sip_port.to_string())
        .visible(current_store.provider != crate::swyx_bridge::ProviderKind::Swyx)
        .build();

    let row_sip_realm = adw::EntryRow::builder()
        .title(&tr("SIP Domain / Realm (optional)"))
        .text(&current_store.sip_realm)
        .visible(matches!(
            current_store.provider,
            crate::swyx_bridge::ProviderKind::Auto | crate::swyx_bridge::ProviderKind::GenericSip
        ))
        .build();

    let row_auth_user = adw::EntryRow::builder()
        .title(&tr("Auth Username (optional)"))
        .text(&current_store.auth_username)
        .visible(current_store.provider != crate::swyx_bridge::ProviderKind::Swyx)
        .build();

    let row_outbound_proxy = adw::EntryRow::builder()
        .title(&tr("Outbound Proxy (optional)"))
        .text(&current_store.outbound_proxy)
        .visible(current_store.provider != crate::swyx_bridge::ProviderKind::Swyx)
        .build();

    let row_stun_server = adw::EntryRow::builder()
        .title(&tr("STUN Server (optional)"))
        .text(&current_store.stun_server)
        .build();

    let row_voicemail_number = adw::EntryRow::builder()
        .title(&tr("Voicemail Number (optional)"))
        .text(&current_store.voicemail_number)
        .build();

    let advanced_expander = adw::ExpanderRow::builder()
        .title(&tr("Advanced"))
        .subtitle(&tr("Phone system, transport, encryption, and voicemail"))
        .expanded(false)
        .build();
    advanced_expander.add_row(&row_provider);
    advanced_expander.add_row(&row_transport);
    advanced_expander.add_row(&row_srtp);
    advanced_expander.add_row(&row_sip_port);
    advanced_expander.add_row(&row_sip_realm);
    advanced_expander.add_row(&row_auth_user);
    advanced_expander.add_row(&row_outbound_proxy);
    advanced_expander.add_row(&row_stun_server);
    advanced_expander.add_row(&row_voicemail_number);

    conn_group.add(&row_server);
    conn_group.add(&row_user);
    conn_group.add(&row_password);
    conn_group.add(&advanced_expander);

    // 2. Audio
    let audio_group = adw::PreferencesGroup::builder()
        .title(&tr("Audio"))
        .build();

    let output_devices = crate::engine_bridge::EngineBridge::list_output_devices();
    let input_devices = crate::engine_bridge::EngineBridge::list_input_devices();

    let default_dev_lbl = tr("System Default");
    let out_labels: Vec<&str> = output_devices
        .iter()
        .map(|d| {
            if d.id == "default" {
                default_dev_lbl.as_str()
            } else {
                d.description.as_str()
            }
        })
        .collect();
    let in_labels: Vec<&str> = input_devices
        .iter()
        .map(|d| {
            if d.id == "default" {
                default_dev_lbl.as_str()
            } else {
                d.description.as_str()
            }
        })
        .collect();

    let out_list_call = gtk::StringList::new(&out_labels);
    let out_list_ring = gtk::StringList::new(&out_labels);
    let in_list = gtk::StringList::new(&in_labels);

    let selected_out_idx = output_devices
        .iter()
        .position(|d| d.id == current_store.audio_output_device)
        .unwrap_or(0) as u32;
    let selected_ring_idx = output_devices
        .iter()
        .position(|d| d.id == current_store.audio_ring_device)
        .unwrap_or(0) as u32;
    let selected_in_idx = input_devices
        .iter()
        .position(|d| d.id == current_store.audio_input_device)
        .unwrap_or(0) as u32;

    let row_audio_out = adw::ComboRow::builder()
        .title(&tr("Headphones / Speakers"))
        .model(&out_list_call)
        .selected(selected_out_idx)
        .build();
    configure_combo_row_no_truncation(&row_audio_out, true);

    let row_audio_in = adw::ComboRow::builder()
        .title(&tr("Microphone"))
        .model(&in_list)
        .selected(selected_in_idx)
        .build();
    configure_combo_row_no_truncation(&row_audio_in, true);

    let row_audio_ring = adw::ComboRow::builder()
        .title(&tr("Ringtone"))
        .model(&out_list_ring)
        .selected(selected_ring_idx)
        .build();
    configure_combo_row_no_truncation(&row_audio_ring, true);

    let initial_ring_vol = current_store.ringtone_volume.min(100);
    let row_ring_vol = adw::ActionRow::builder()
        .title(&tr("Ringtone Volume"))
        .title_lines(0)
        .build();
    let ring_vol_box = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    ring_vol_box.set_valign(gtk::Align::Center);
    let ring_vol_scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 100.0, 5.0);
    ring_vol_scale.set_value(initial_ring_vol as f64);
    ring_vol_scale.set_draw_value(false);
    ring_vol_scale.set_size_request(110, -1);
    ring_vol_scale.set_valign(gtk::Align::Center);
    let ring_vol_lbl = gtk::Label::new(Some(&format!("{}%", initial_ring_vol)));
    ring_vol_lbl.add_css_class("dim-label");
    ring_vol_lbl.add_css_class("numeric");
    ring_vol_lbl.set_width_chars(4);
    ring_vol_lbl.set_xalign(1.0);
    ring_vol_box.append(&ring_vol_scale);
    ring_vol_box.append(&ring_vol_lbl);
    row_ring_vol.add_suffix(&ring_vol_box);

    let test_ring_btn = gtk::Button::from_icon_name("audio-volume-high-symbolic");
    test_ring_btn.add_css_class("flat");
    test_ring_btn.set_valign(gtk::Align::Center);
    test_ring_btn.set_tooltip_text(Some(&tr("Test Ringtone")));
    let out_devs_for_test = output_devices.clone();
    let ring_row_for_test = row_audio_ring.clone();
    let ring_vol_for_test = ring_vol_scale.clone();
    test_ring_btn.connect_clicked(move |_| {
        let idx = ring_row_for_test.selected() as usize;
        let dev_id = out_devs_for_test
            .get(idx)
            .map(|d| d.id.clone())
            .unwrap_or_else(|| "default".to_string());
        let vol_pct = ring_vol_for_test.value().round().clamp(0.0, 100.0) as u8;
        std::thread::spawn(move || {
            crate::ui::window::play_ringtone_once(&dev_id, vol_pct, None);
        });
    });
    row_audio_ring.add_suffix(&test_ring_btn);

    audio_group.add(&row_audio_out);
    audio_group.add(&row_audio_in);
    audio_group.add(&row_audio_ring);
    audio_group.add(&row_ring_vol);

    // 3. General (GNOME Contacts & Background Operation)
    let general_group = adw::PreferencesGroup::builder()
        .title(&tr("General"))
        .build();

    let row_gnome_contacts = adw::SwitchRow::builder()
        .title(&tr("Sync GNOME Contacts"))
        .subtitle(&tr("Local address books and online accounts"))
        .active(current_store.sync_gnome_contacts)
        .build();

    let row_background = adw::SwitchRow::builder()
        .title(&tr("Run in Background"))
        .subtitle(&tr("Stay reachable for incoming calls when closed"))
        .active(current_store.background_on_close)
        .build();

    let autostart_labels = gtk::StringList::new(&[
        &tr("Off"),
        &tr("In Background"),
        &tr("Open Window"),
    ]);
    let row_autostart = adw::ComboRow::builder()
        .title(&tr("Start on Login"))
        .subtitle(&tr("Launch automatically when you sign in"))
        .model(&autostart_labels)
        .selected(current_store.autostart_on_login.index())
        .build();
    configure_combo_row_no_truncation(&row_autostart, true);

    general_group.add(&row_gnome_contacts);
    general_group.add(&row_background);
    general_group.add(&row_autostart);

    // Save changes automatically in real time (GNOME / Libadwaita convention)
    let out_devs_save = output_devices.clone();
    let in_devs_save = input_devices.clone();
    let save_changes = {
        let prov_row = row_provider.clone();
        let tr_row = row_transport.clone();
        let srtp_row = row_srtp.clone();
        let prof_grp = profile_group.clone();
        let port_row = row_sip_port.clone();
        let realm_row = row_sip_realm.clone();
        let auth_row = row_auth_user.clone();
        let proxy_row = row_outbound_proxy.clone();
        let stun_row = row_stun_server.clone();
        let vm_row = row_voicemail_number.clone();
        let s_row = row_server.clone();
        let u_row = row_user.clone();
        let p_row = row_password.clone();
        let ao_row = row_audio_out.clone();
        let ai_row = row_audio_in.clone();
        let ar_row = row_audio_ring.clone();
        let rv_scale = ring_vol_scale.clone();
        let gc_row = row_gnome_contacts.clone();
        let bg_row = row_background.clone();
        let autostart_row = row_autostart.clone();
        let store_save = store_ref.clone();
        let bridge_save = bridge.clone();
        let on_id_save = on_user_identity_changed.clone();
        let eb_save = engine_bridge.clone();

        Rc::new(move || {
            let new_provider = crate::swyx_bridge::ProviderKind::from_index(prov_row.selected());
            let new_transport = crate::swyx_bridge::SipTransportPref::from_index(tr_row.selected());
            let new_srtp = crate::swyx_bridge::SrtpPref::from_index(srtp_row.selected());
            let not_swyx = new_provider != crate::swyx_bridge::ProviderKind::Swyx;

            prof_grp.set_visible(
                new_provider.supports_server_avatar()
                    || (new_provider == crate::swyx_bridge::ProviderKind::Auto
                        && eb_save.resolved_provider().supports_server_avatar()),
            );
            port_row.set_visible(not_swyx);
            realm_row.set_visible(matches!(
                new_provider,
                crate::swyx_bridge::ProviderKind::Auto | crate::swyx_bridge::ProviderKind::GenericSip
            ));
            auth_row.set_visible(not_swyx);
            proxy_row.set_visible(not_swyx);

            let new_server = s_row.text().trim().to_string();
            let default_port = if new_transport == crate::swyx_bridge::SipTransportPref::Tls {
                5061
            } else {
                5060
            };
            let new_port = port_row.text().trim().parse::<u16>().unwrap_or(default_port);
            let new_realm = realm_row.text().trim().to_string();
            let new_auth_user = auth_row.text().trim().to_string();
            let new_proxy = proxy_row.text().trim().to_string();
            let new_stun = stun_row.text().trim().to_string();
            let new_vm = vm_row.text().trim().to_string();
            let new_user = u_row.text().trim().to_string();
            let new_pass = p_row.text().to_string();

            let out_id = out_devs_save
                .get(ao_row.selected() as usize)
                .map(|d| d.id.clone())
                .unwrap_or_else(|| "default".to_string());
            let in_id = in_devs_save
                .get(ai_row.selected() as usize)
                .map(|d| d.id.clone())
                .unwrap_or_else(|| "default".to_string());
            let ring_id = out_devs_save
                .get(ar_row.selected() as usize)
                .map(|d| d.id.clone())
                .unwrap_or_else(|| "default".to_string());

            crate::engine_bridge::EngineBridge::set_audio_devices(&out_id, &in_id);

            let new_ext = {
                let candidate = new_user.split_whitespace().last().unwrap_or("").to_string();
                if candidate.chars().all(|c| c.is_ascii_digit()) && !candidate.is_empty() {
                    candidate
                } else if new_provider == crate::swyx_bridge::ProviderKind::Swyx {
                    store_save.borrow().extension.clone()
                } else {
                    String::new()
                }
            };

            {
                let mut store = store_save.borrow_mut();
                store.provider = new_provider;
                store.sip_transport = new_transport;
                store.srtp_mode = new_srtp;
                store.sip_port = new_port;
                store.sip_realm = new_realm;
                store.auth_username = new_auth_user;
                store.outbound_proxy = new_proxy;
                store.stun_server = new_stun;
                store.voicemail_number = new_vm;
                store.server_ip = new_server.clone();
                store.user_name = new_user.clone();
                store.extension = new_ext.clone();
                store.password = new_pass;
                if store.pickup_prefix.trim().is_empty() {
                    store.pickup_prefix = "*8".to_string();
                }
                store.passive_mode = false;
                store.background_on_close = bg_row.is_active();
                store.audio_output_device = out_id;
                store.audio_input_device = in_id;
                store.audio_ring_device = ring_id;
                store.ringtone_volume = rv_scale.value().round().clamp(0.0, 100.0) as u8;
                store.sync_gnome_contacts = gc_row.is_active();
                store.autostart_on_login =
                    crate::swyx_bridge::AutostartMode::from_index(autostart_row.selected());
                bridge_save.save_data(&store);
            }

            // Sidebar Widgets aktualisieren (Name im Header, Durchwahl im Hover-Tooltip)
            (on_id_save)(Some(&new_user), Some(&new_ext));
        })
    };

    let sc_prov = save_changes.clone();
    row_provider.connect_selected_notify(move |_| sc_prov());

    {
        let sc_tr = save_changes.clone();
        let port_for_tr = row_sip_port.clone();
        row_transport.connect_selected_notify(move |row| {
            let pref = crate::swyx_bridge::SipTransportPref::from_index(row.selected());
            let cur_port = port_for_tr.text().trim().to_string();
            if pref == crate::swyx_bridge::SipTransportPref::Tls && cur_port == "5060" {
                port_for_tr.set_text("5061");
            } else if matches!(
                pref,
                crate::swyx_bridge::SipTransportPref::Udp
                    | crate::swyx_bridge::SipTransportPref::Tcp
                    | crate::swyx_bridge::SipTransportPref::Auto
            ) && cur_port == "5061"
            {
                port_for_tr.set_text("5060");
            }
            sc_tr();
        });
    }

    let sc_srtp = save_changes.clone();
    row_srtp.connect_selected_notify(move |_| sc_srtp());

    let sc1 = save_changes.clone();
    row_server.connect_changed(move |_| sc1());

    let sc_port = save_changes.clone();
    row_sip_port.connect_changed(move |_| sc_port());

    let sc_realm = save_changes.clone();
    row_sip_realm.connect_changed(move |_| sc_realm());

    let sc_auth = save_changes.clone();
    row_auth_user.connect_changed(move |_| sc_auth());

    let sc_proxy = save_changes.clone();
    row_outbound_proxy.connect_changed(move |_| sc_proxy());

    let sc_stun = save_changes.clone();
    row_stun_server.connect_changed(move |_| sc_stun());

    let sc_vm = save_changes.clone();
    row_voicemail_number.connect_changed(move |_| sc_vm());

    let sc2 = save_changes.clone();
    row_user.connect_changed(move |_| sc2());

    let sc4 = save_changes.clone();
    row_password.connect_changed(move |_| sc4());

    let sc_ao = save_changes.clone();
    row_audio_out.connect_selected_notify(move |_| sc_ao());

    let sc_ai = save_changes.clone();
    row_audio_in.connect_selected_notify(move |_| sc_ai());

    let sc_ar = save_changes.clone();
    row_audio_ring.connect_selected_notify(move |_| sc_ar());

    {
        let sc_rv = save_changes.clone();
        let lbl_rv = ring_vol_lbl.clone();
        let st_rv = store_ref.clone();
        let on_rt = on_ringtone_changed.clone();
        ring_vol_scale.connect_value_changed(move |scale| {
            let vol = scale.value().round().clamp(0.0, 100.0) as u8;
            lbl_rv.set_text(&format!("{}%", vol));
            sc_rv();
            let muted = st_rv.borrow().ringtone_muted;
            (on_rt)(muted, vol);
        });
    }

    let sc_gc = save_changes.clone();
    row_gnome_contacts.connect_active_notify(move |row| {
        sc_gc();
        on_gnome_contacts_toggled(row.is_active());
    });

    let sc_bg = save_changes.clone();
    row_background.connect_active_notify(move |_| sc_bg());

    let sc_auto = save_changes.clone();
    row_autostart.connect_selected_notify(move |row| {
        sc_auto();
        on_autostart_changed(crate::swyx_bridge::AutostartMode::from_index(row.selected()));
    });

    let initial_conn_sig = (
        current_store.provider,
        current_store.sip_transport,
        current_store.srtp_mode,
        current_store.server_ip.clone(),
        current_store.sip_port,
        current_store.sip_realm.clone(),
        current_store.auth_username.clone(),
        current_store.outbound_proxy.clone(),
        current_store.stun_server.clone(),
        current_store.user_name.clone(),
        current_store.password.clone(),
    );
    let store_on_close = store_ref.clone();
    dialog.connect_closed(move |_| {
        let st = store_on_close.borrow();
        let current_sig = (
            st.provider,
            st.sip_transport,
            st.srtp_mode,
            st.server_ip.clone(),
            st.sip_port,
            st.sip_realm.clone(),
            st.auth_username.clone(),
            st.outbound_proxy.clone(),
            st.stun_server.clone(),
            st.user_name.clone(),
            st.password.clone(),
        );
        if current_sig != initial_conn_sig
            && !st.server_ip.trim().is_empty()
            && !st.user_name.trim().is_empty()
        {
            on_reconnect();
        }
    });

    page.add(&profile_group);
    page.add(&conn_group);
    page.add(&audio_group);
    page.add(&general_group);
    dialog.add(&page);

    crate::ui::present_adaptive_dialog(&dialog, parent);
}
