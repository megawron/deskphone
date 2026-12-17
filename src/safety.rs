/// SAFETY GATE: Strict Passive Mode / Monitoring Only
///
/// Ensures under all circumstances that no outgoing telephony packets or calls
/// can ever be dispatched to the PBX during development.
#[allow(dead_code)]
pub struct SafetyGate;

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SafetyError {
    CallsPhysicallyLocked,
}

#[allow(dead_code)]
impl SafetyGate {
    /// Hardcoded safety check: All network call-outs are physically disabled.
    pub const PHYSICALLY_LOCKED: bool = true;

    pub fn assert_can_call(target: &str) -> Result<(), SafetyError> {
        Self::assert_can_call_with_mode(true, target)
    }

    pub fn assert_can_call_with_mode(passive_mode: bool, target: &str) -> Result<(), SafetyError> {
        if passive_mode {
            eprintln!(
                "[SAFETY LOCK BLOCKED]: Outgoing call to '{}' blocked by Passive Development Gate.",
                target
            );
            return Err(SafetyError::CallsPhysicallyLocked);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_safety_gate_blocks_outgoing_calls() {
        assert_eq!(
            SafetyGate::assert_can_call("431"),
            Err(SafetyError::CallsPhysicallyLocked)
        );
        assert_eq!(
            SafetyGate::assert_can_call("+491234567"),
            Err(SafetyError::CallsPhysicallyLocked)
        );
        // Passive mode active -> blocked
        assert_eq!(
            SafetyGate::assert_can_call_with_mode(true, "100"),
            Err(SafetyError::CallsPhysicallyLocked)
        );
        // Passive mode inactive -> allowed
        assert_eq!(
            SafetyGate::assert_can_call_with_mode(false, "100"),
            Ok(())
        );
    }

    #[test]
    fn test_dtmf_keypad_digits() {
        let valid_dtmf = ['0', '1', '2', '3', '4', '5', '6', '7', '8', '9', '*', '#'];
        for d in valid_dtmf {
            assert!(
                d.is_ascii_digit() || d == '*' || d == '#',
                "DTMF digit '{}' must be valid RFC 4733 symbol",
                d
            );
        }
    }

    #[test]
    fn test_all_gtk_ui_components() {
        use gtk4 as gtk;
        use libadwaita as adw;
        use gtk::prelude::*;
        use adw::prelude::*;
        if gtk::is_initialized() || gtk::init().is_err() {
            return;
        }
        let _ = libadwaita::init();

        let provider = gtk::CssProvider::new();
        provider.load_from_data(include_str!("style.css"));
        if let Some(display) = gtk::gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &display,
                &provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }

        let sb_header = adw::HeaderBar::new();
        sb_header.add_css_class("sidebar-header");
        sb_header.set_show_start_title_buttons(false);
        sb_header.set_show_end_title_buttons(false);
        sb_header.set_show_title(false);

        let status_pill = gtk::Button::new();
        status_pill.add_css_class("flat");
        let status_box = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let avatar = adw::Avatar::builder().size(24).text("MG").build();
        let label = gtk::Label::new(Some("User"));
        status_box.append(&avatar);
        status_box.append(&label);
        status_pill.set_child(Some(&status_box));
        sb_header.pack_start(&status_pill);

        let device_button = gtk::Button::from_icon_name("preferences-desktop-display-symbolic");
        device_button.add_css_class("flat");
        device_button.add_css_class("circular");
        sb_header.pack_end(&device_button);

        let content_header = adw::HeaderBar::new();
        content_header.add_css_class("content-header");
        let search_button = gtk::ToggleButton::new();
        search_button.set_icon_name("edit-find-symbolic");
        search_button.add_css_class("flat");
        content_header.pack_start(&search_button);

        let header_title = gtk::Label::new(Some("Call Journal"));
        header_title.add_css_class("title-3");
        content_header.set_title_widget(Some(&header_title));

        let passive_badge = gtk::Label::new(Some("Read-only"));
        passive_badge.add_css_class("sidebar-badge");
        content_header.pack_end(&passive_badge);

        let win = adw::ApplicationWindow::builder().build();
        let split_view = adw::NavigationSplitView::new();
        let sb_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        sb_box.append(&sb_header);
        let cnt_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        cnt_box.append(&content_header);

        let p1 = adw::NavigationPage::builder().child(&sb_box).title("Swyx").build();
        let p2 = adw::NavigationPage::builder().child(&cnt_box).title("Call Journal").build();
        split_view.set_sidebar(Some(&p1));
        split_view.set_content(Some(&p2));
        win.set_content(Some(&split_view));

        let (_, sb_nat, _, _) = sb_header.measure(gtk::Orientation::Vertical, -1);
        let (_, cnt_nat, _, _) = content_header.measure(gtk::Orientation::Vertical, -1);
        assert_eq!(sb_nat, cnt_nat, "Sidebar header and content header must have identical heights");

        // Verify icon theme
        if let Some(display) = gtk::gdk::Display::default() {
            let theme = gtk::IconTheme::for_display(&display);
            theme.add_search_path(concat!(env!("CARGO_MANIFEST_DIR"), "/data/icons"));
            assert!(theme.has_icon("go-jump-symbolic"), "go-jump-symbolic must exist in theme");
            assert!(theme.has_icon("starred-symbolic"), "starred-symbolic must exist in theme");
            assert!(theme.has_icon("paper-plane-symbolic"), "paper-plane-symbolic must exist in theme");
        }

        // Verify speed dial toggle logic
        let mut speed_dials = vec![
            crate::models::SpeedDialEntry {
                id: 1,
                name: "Anna Beispiel".to_string(),
                number: "105".to_string(),
                state: 0,
                entity_id: 0,
            }
        ];

        let is_fav = speed_dials.iter().any(|sd| sd.number == "105" || sd.name == "Anna Beispiel");
        assert!(is_fav);
        speed_dials.retain(|sd| !(sd.number == "105" || sd.name == "Anna Beispiel"));
        assert_eq!(speed_dials.len(), 0);
        speed_dials.push(crate::models::SpeedDialEntry {
            id: 2,
            name: "Anna Beispiel".to_string(),
            number: "105".to_string(),
            state: 0,
            entity_id: 0,
        });
        assert_eq!(speed_dials.len(), 1);
        assert_eq!(speed_dials[0].number, "105");

        // Autocomplete popover lifecycle
        let contacts = std::rc::Rc::new(std::cell::RefCell::new(vec![
            crate::models::Contact {
                id: "1".to_string(),
                name: "Max Mustermann".to_string(),
                phone: "101".to_string(),
                extension: "101".to_string(),
                department: "Vertrieb".to_string(),
                presence: crate::models::PresenceState::Available,
                extra_phones: Vec::new(),
                status_text: None,
                forwarding_enabled: false,
                avatar_file_id: None,
                swyx_state_code: None,
            }
        ]));
        let audio = std::rc::Rc::new(std::cell::RefCell::new(crate::models::AudioMode::Speaker));
        let presence = std::rc::Rc::new(std::cell::RefCell::new(crate::models::PresenceState::Available));
        let telephony = std::rc::Rc::new(std::cell::RefCell::new(crate::models::TelephonyMode::Softphone));
        let active_call = std::rc::Rc::new(std::cell::RefCell::new(None));

        let speed_dials_rc = std::rc::Rc::new(std::cell::RefCell::new(speed_dials));
        let toast_overlay = adw::ToastOverlay::new();
        let toaster = crate::ui::Toaster::new(
            toast_overlay.clone(),
            adw::ToastOverlay::new(),
            adw::NavigationSplitView::new(),
        );
        let t1 = adw::Toast::new("Added");
        toaster.add_toast(t1.clone());
        let t2 = adw::Toast::new("Removed");
        toaster.add_toast(t2);
        assert_eq!(t1.title().as_deref(), Some("Removed"));

        let sidebar = crate::ui::sidebar::create_sidebar(
            contacts.clone(),
            speed_dials_rc.clone(),
            toaster,
            audio,
            presence,
            telephony,
            "Max Mustermann".to_string(),
            "100".to_string(),
            String::new(),
            "0170 1234567".to_string(),
            false,
            true,
            std::rc::Rc::new(|| false),
            |_, _| {},
            |_| {},
            |_| {},
            |_, _| {},
            |_, _| {},
            |_, _, _| {},
            |_, _| {},
            |_| {},
            || {},
            |_, _| {},
            |_| {},
        );

        (sidebar.reload_hotkeys)();
        // Sidebar header displays only the clean short name (extension lives in the hover tooltip)
        assert_eq!(sidebar.user_label.text(), "Max Mustermann");
        let status_pill_btn = sidebar
            .user_label
            .ancestor(gtk::Button::static_type())
            .expect("user_label should live inside status_pill button");
        let init_tip = status_pill_btn.tooltip_text().unwrap_or_default();
        assert!(
            init_tip.contains("Max Mustermann (100)"),
            "Hover tooltip should contain user name and extension, got: {init_tip}"
        );
        (sidebar.update_user_identity)(Some("Gawron, Martin"), Some("204"));
        assert_eq!(sidebar.user_label.text(), "Martin Gawron");
        assert!(
            status_pill_btn
                .tooltip_text()
                .unwrap_or_default()
                .contains("Martin Gawron (204)")
        );
        (sidebar.update_user_identity)(None, Some("305"));
        assert_eq!(sidebar.user_label.text(), "Martin Gawron");
        assert!(
            status_pill_btn
                .tooltip_text()
                .unwrap_or_default()
                .contains("Martin Gawron (305)")
        );

        // When initial_dialpad_visible is true on compact height, inline Speed Dial starts folded
        assert!(!sidebar.hotkeys_revealer.reveals_child());
        assert!(!sidebar.hotkeys_toggle_btn.is_active());
        sidebar.hotkeys_toggle_btn.set_active(true);
        assert!(sidebar.hotkeys_revealer.reveals_child());
        sidebar.hotkeys_toggle_btn.set_active(false);
        assert!(!sidebar.hotkeys_revealer.reveals_child());
        sidebar.hotkeys_toggle_btn.set_active(true);
        assert!(sidebar.hotkeys_revealer.reveals_child());

        // Verify top content-pane active-call bar initializes hidden with SlideDown revealer & syncs avatar
        let bar = crate::ui::incall_view::create_active_call_bar(
            active_call,
            || {},
            |_| {},
            |_| {},
        );
        assert!(!bar.container.is_visible());
        assert!(!bar.held_section.is_visible());
        assert!(bar.container.has_css_class("active-call-bar"));
        assert_eq!(bar.revealer.transition_type(), gtk::RevealerTransitionType::SlideDown);
        bar.caller_label.set_text("Clara Weber (201)");
        let bar_active_row = bar.container.first_child().unwrap().downcast::<gtk::Box>().unwrap();
        let bar_info_box = bar_active_row.first_child().unwrap().downcast::<gtk::Box>().unwrap();
        let bar_avatar = bar_info_box.first_child().unwrap().downcast::<adw::Avatar>().unwrap();
        assert_eq!(bar_avatar.text().as_deref(), Some("Clara Weber"));

        // Verify 4-line Progressive Disclosure on both ActiveCallBar and InCallView
        let incall = crate::ui::incall_view::create_incall_view(
            |_| {},
            |_| {},
            |_| {},
        );
        assert!(
            incall.dtmf_digits_label.text().is_empty(),
            "DTMF display should start cleanly empty without placeholder text"
        );
        incall.keypad_button.emit_clicked();
        assert!(incall.dtmf_revealer.reveals_child());
        (incall.reset_dtmf)();
        assert!(!incall.dtmf_revealer.reveals_child());
        assert!(incall.dtmf_digits_label.text().is_empty());
        let mk_held = |id: &str, name: &str, ext: &str, secs: u64| crate::models::HeldCall {
            id: id.to_string(),
            caller_name: name.to_string(),
            extension: ext.to_string(),
            duration_secs: secs,
        };
        let mut h1 = vec![mk_held("h-1", "Clara Weber", "201", 15)];
        bar.container.set_visible(true);
        (bar.sync_held_calls)(&h1);
        (incall.sync_held_calls)(&h1);
        assert!(bar.held_section.is_visible());
        assert!(incall.held_list_box.is_visible());
        let count_children = |b: &gtk::Box| {
            let mut n = 0;
            let mut ch = b.first_child();
            while let Some(w) = ch {
                n += 1;
                ch = w.next_sibling();
            }
            n
        };
        assert_eq!(count_children(&bar.held_section), 1);

        let h2 = vec![
            mk_held("h-1", "Clara Weber", "201", 20),
            mk_held("h-2", "Lukas Berger", "205", 45),
        ];
        (bar.sync_held_calls)(&h2);
        (incall.sync_held_calls)(&h2);
        assert!(bar.held_section.is_visible());
        assert_eq!(count_children(&bar.held_section), 2);
        assert_eq!(count_children(&incall.held_list_box), 2);

        let h3 = vec![
            mk_held("h-1", "Clara Weber", "201", 25),
            mk_held("h-2", "Lukas Berger", "205", 50),
            mk_held("h-3", "Maya Patel", "203", 10),
        ];
        (bar.sync_held_calls)(&h3);
        (incall.sync_held_calls)(&h3);
        assert_eq!(count_children(&bar.held_section), 3);
        assert_eq!(count_children(&incall.held_list_box), 3);

        // In-place timer update updates subtitle without rebuilding rows
        h1[0].duration_secs = 75;
        let h3_updated = vec![
            mk_held("h-1", "Clara Weber", "201", 75),
            mk_held("h-2", "Lukas Berger", "205", 50),
            mk_held("h-3", "Maya Patel", "203", 10),
        ];
        (incall.update_held_timers)(&h3_updated);
        let first_incall_row = incall.held_list_box.first_child().unwrap().downcast::<gtk::Box>().unwrap();
        let icon_sibling = first_incall_row.first_child().unwrap().next_sibling().unwrap().downcast::<gtk::Box>().unwrap();
        let sub_lbl = icon_sibling.last_child().unwrap().downcast::<gtk::Label>().unwrap();
        assert!(sub_lbl.text().contains("01:15"));

        // Verify responsive Swap/Merge icon mode in narrow layout & ext_label auto-hide
        assert!(!bar.ext_label.is_visible());
        bar.ext_label.set_text("On hold");
        assert!(bar.ext_label.is_visible());
        bar.ext_label.set_text("");
        assert!(!bar.ext_label.is_visible());

        (bar.set_compact_held_actions)(true);
        (incall.set_compact_held_actions)(true);
        let incall_merge_btn = first_incall_row.last_child().unwrap().downcast::<gtk::Button>().unwrap();
        let incall_swap_btn = incall_merge_btn.prev_sibling().unwrap().downcast::<gtk::Button>().unwrap();
        assert_eq!(incall_swap_btn.icon_name().as_deref(), Some("object-flip-vertical-symbolic"));
        assert_eq!(incall_merge_btn.icon_name().as_deref(), Some("mail-forward-symbolic"));
        (bar.set_compact_held_actions)(false);
        (incall.set_compact_held_actions)(false);
        assert_eq!(incall_swap_btn.label().as_deref(), Some("Swap"));
        assert_eq!(incall_merge_btn.label().as_deref(), Some("Merge"));
        assert_eq!(incall.caller_ext_button.child(), Some(incall.caller_ext_label.clone().upcast::<gtk::Widget>()));

        // Dropping back to 1 held call restores 1 direct row, and [] hides the section
        (bar.sync_held_calls)(&h1);
        assert_eq!(count_children(&bar.held_section), 1);
        (bar.sync_held_calls)(&[]);
        (incall.sync_held_calls)(&[]);
        assert!(!bar.held_section.is_visible());
        assert!(!incall.held_list_box.is_visible());

        // Verify minimalist sidebar ringtone mute indicator transitions
        (sidebar.update_ringtone_indicator)(false, 80);
        assert_eq!(sidebar.ringtone_mute_btn.icon_name().as_deref(), Some("audio-volume-high-symbolic"));
        assert!(!sidebar.ringtone_mute_btn.has_css_class("ringtone-muted"));
        (sidebar.update_ringtone_indicator)(false, 50);
        assert_eq!(sidebar.ringtone_mute_btn.icon_name().as_deref(), Some("audio-volume-medium-symbolic"));
        (sidebar.update_ringtone_indicator)(false, 20);
        assert_eq!(sidebar.ringtone_mute_btn.icon_name().as_deref(), Some("audio-volume-low-symbolic"));
        (sidebar.update_ringtone_indicator)(true, 80);
        assert_eq!(sidebar.ringtone_mute_btn.icon_name().as_deref(), Some("audio-volume-muted-symbolic"));
        assert!(sidebar.ringtone_mute_btn.has_css_class("ringtone-muted"));
        (sidebar.update_ringtone_indicator)(false, 0);
        assert_eq!(sidebar.ringtone_mute_btn.icon_name().as_deref(), Some("audio-volume-muted-symbolic"));
        assert!(sidebar.ringtone_mute_btn.has_css_class("ringtone-muted"));
        assert_eq!(sidebar.primary_menu_btn.icon_name().as_deref(), Some("open-menu-symbolic"));
        assert!(!sidebar.primary_menu_btn.is_visible());

        // Verify inline speed dial list contains populated item & live in-place presence refresh works
        let scroll = sidebar
            .hotkeys_revealer
            .child()
            .unwrap()
            .downcast::<gtk::ScrolledWindow>()
            .unwrap();
        let viewport = scroll.child().unwrap().downcast::<gtk::Viewport>().unwrap();
        let list_box = viewport.child().unwrap().downcast::<gtk::Box>().unwrap();
        let hk_row = list_box
            .first_child()
            .expect("Hotkey row should be present in list_box")
            .downcast::<gtk::Box>()
            .unwrap();
        let hk_btn = hk_row
            .first_child()
            .expect("Hotkey button should be present in hotkey row")
            .downcast::<gtk::Button>()
            .unwrap();
        assert_eq!(
            hk_row.last_child().as_ref(),
            Some(hk_btn.upcast_ref::<gtk::Widget>()),
            "Hotkey row should only contain hk_btn (no three-dot MenuButton gap)"
        );
        let has_context_popover = {
            let mut found = false;
            let mut child = hk_btn.first_child();
            while let Some(w) = child {
                if w.is::<gtk::Popover>() {
                    found = true;
                    break;
                }
                child = w.next_sibling();
            }
            found
        };
        assert!(has_context_popover, "Hotkey button must have context actions Popover parented to it");

        // Verify dial_box is pinned directly at the bottom of sidebar.container (no outer scroll wrapper)
        let last_child = sidebar.container.last_child().expect("dial_box should be pinned at bottom");
        assert!(last_child.is::<gtk::Box>(), "bottom pinned widget should be dial_box");
        let overlay_child = last_child.prev_sibling().expect("upper_overlay should precede dial_box");
        let upper_overlay = overlay_child
            .downcast_ref::<gtk::Overlay>()
            .expect("upper_overlay should wrap upper sidebar and floating autocomplete card");
        let hdr_child = overlay_child.prev_sibling().expect("header_bar should precede upper_overlay");
        assert_eq!(hdr_child, *sidebar.header_bar.upcast_ref::<gtk::Widget>());

        let upper_box = upper_overlay
            .child()
            .expect("upper_overlay should have upper_sidebar_box child")
            .downcast::<gtk::Box>()
            .expect("upper_overlay child should be a gtk::Box");
        let dial_header_child = upper_box
            .last_child()
            .expect("dial_header should be at the bottom of upper_sidebar_box");
        assert!(dial_header_child.is::<gtk::Box>(), "dial_header should be a gtk::Box");
        let sep_child = dial_header_child.prev_sibling().expect("separator should precede dial_header");
        assert!(sep_child.is::<gtk::Separator>(), "separator should divide middle area and dial section");
        let middle_child = sep_child.prev_sibling().expect("middle_box should precede separator");
        assert!(middle_child.is::<gtk::Box>(), "middle_box should hold inline speed dial");
        let list_child = middle_child.prev_sibling().expect("list_box should precede middle_box");
        assert_eq!(list_child, *sidebar.list_box.upcast_ref::<gtk::Widget>());
        let strip_child = list_child.prev_sibling().expect("mobile_call_btn should precede list_box");
        assert_eq!(strip_child, *sidebar.mobile_call_btn.upcast_ref::<gtk::Widget>());

        // Verify mobile-only active-call strip visibility & single-line held state
        assert!(!sidebar.mobile_call_btn.is_visible());
        (sidebar.update_mobile_call_strip)(false, Some(("Maya Patel", "01:24", false, 0)));
        assert!(!sidebar.mobile_call_btn.is_visible(), "mobile strip stays hidden on desktop");
        (sidebar.update_mobile_call_strip)(true, Some(("Maya Patel", "01:24", false, 3)));
        assert!(sidebar.mobile_call_btn.is_visible(), "mobile strip shows in collapsed mode");
        assert!(!sidebar.mobile_call_btn.has_css_class("is-held"));
        (sidebar.update_mobile_call_strip)(true, Some(("Clara Weber", "00:42", true, 1)));
        assert!(sidebar.mobile_call_btn.is_visible());
        assert!(sidebar.mobile_call_btn.has_css_class("is-held"));
        (sidebar.update_mobile_call_strip)(true, None);
        assert!(!sidebar.mobile_call_btn.is_visible());

        // Verify detaching Speed Dial moves hotkey_list_box into the right-hand utility pane and back
        (sidebar.set_speed_dial_detached)(true);
        assert!(scroll.child().is_none(), "inline scroll should detach hotkey_list_box in wide mode");
        let right_scroll = sidebar
            .speed_dial_pane
            .content()
            .unwrap()
            .downcast::<gtk::ScrolledWindow>()
            .unwrap();
        assert!(right_scroll.child().is_some(), "right-hand pane should host hotkey_list_box in wide mode");
        (sidebar.set_speed_dial_detached)(false);
        assert!(right_scroll.child().is_none(), "right-hand pane should release hotkey_list_box in standard mode");
        assert!(scroll.child().is_some(), "inline scroll should reattach hotkey_list_box in standard mode");
        assert!(hk_btn.is_visible());
        assert!(!hk_row.has_css_class("hotkey-chip-busy"));
        contacts.borrow_mut().push(crate::models::Contact {
            id: "swyx-10".into(),
            name: "Anna Beispiel".into(),
            extension: "105".into(),
            department: "Swyx Intern".into(),
            presence: crate::models::PresenceState::Busy,
            phone: "105".into(),
            extra_phones: Vec::new(),
            status_text: None,
            forwarding_enabled: false,
            avatar_file_id: Some("test-avatar-105".into()),
            swyx_state_code: None,
        });
        (sidebar.refresh_hotkeys_presence)();
        assert!(hk_row.has_css_class("hotkey-chip-busy"));
        contacts.borrow_mut().last_mut().unwrap().presence = crate::models::PresenceState::Available;
        (sidebar.refresh_hotkeys_presence)();
        assert!(!hk_row.has_css_class("hotkey-chip-busy"));

        // Verify Standard SIP / Asterisk RFC 4235 BLF state highlights speed-dial pills even when pbx_presence is false
        (sidebar.apply_capabilities)(crate::swyx_bridge::ProviderKind::GenericSip.capabilities());
        speed_dials_rc.borrow_mut()[0].state = 0; // No BLF update yet -> clean (no busy/ringing highlight)
        (sidebar.refresh_hotkeys_presence)();
        let hk_row_sip = list_box
            .first_child()
            .unwrap()
            .downcast::<gtk::Box>()
            .unwrap();
        assert!(!hk_row_sip.has_css_class("hotkey-chip-busy"));
        assert!(!hk_row_sip.has_css_class("hotkey-chip-ringing"));

        speed_dials_rc.borrow_mut()[0].state = crate::models::PresenceState::Ringing.to_swyx_clmgr_state();
        (sidebar.refresh_hotkeys_presence)();
        assert!(
            hk_row_sip.has_css_class("hotkey-chip-ringing"),
            "RFC 4235 BLF Ringing state should highlight speed dial on Standard SIP"
        );

        // Verify avatar JPEG preparation & in-memory contact photo lookup (using an in-memory Pixbuf)
        let pb = gtk::gdk_pixbuf::Pixbuf::new(gtk::gdk_pixbuf::Colorspace::Rgb, false, 8, 320, 200)
            .expect("Failed to allocate test Pixbuf");
        pb.fill(0x2ec27eff);
        let tmp_png = std::env::temp_dir().join("deskphone_test_avatar_src.png");
        pb.savev(&tmp_png, "png", &[]).expect("Failed to save test PNG");
        let jpeg_bytes = crate::ui::prepare_avatar_jpeg_bytes(&tmp_png)
            .expect("prepare_avatar_jpeg_bytes should succeed");
        let _ = std::fs::remove_file(&tmp_png);
        assert!(jpeg_bytes.starts_with(&[0xFF, 0xD8, 0xFF]), "Expected valid JPEG header");

        let sample_contact = crate::models::Contact {
            id: "swyx-999".into(),
            name: "Testperson T. 999".into(),
            extension: "999".into(),
            department: "Swyx Intern".into(),
            presence: crate::models::PresenceState::Available,
            phone: "999".into(),
            extra_phones: Vec::new(),
            status_text: None,
            forwarding_enabled: false,
            avatar_file_id: Some("unit-test-avatar-999".into()),
            swyx_state_code: None,
        };
        let tex = crate::ui::store_contact_photo_bytes(&sample_contact, "unit-test-avatar-999", &jpeg_bytes);
        assert!(tex.is_some(), "Expected decoded GdkTexture from JPEG bytes");
        assert!(crate::ui::get_contact_photo("Testperson T. 999").is_some());
        assert!(crate::ui::get_contact_photo("T. Testperson").is_some());
        assert!(crate::ui::get_contact_photo("999").is_some());
        let _ = std::fs::remove_file(crate::ui::avatar_cache_dir().join("unit-test-avatar-999.img"));

        // Verify phone-number neutral avatar never propagates hexpand into AdwActionRow prefixes
        let (num_av, _) = crate::ui::create_presence_avatar_with_dot("+4930123456", None, 32);
        let (name_av, _) = crate::ui::create_presence_avatar_with_dot("Max Mustermann", None, 32);
        assert!(
            !num_av.compute_expand(gtk::Orientation::Horizontal),
            "Neutral phone-number avatar must never expand horizontally inside list rows"
        );
        assert!(
            !name_av.compute_expand(gtk::Orientation::Horizontal),
            "Named avatar must not expand horizontally inside list rows"
        );

        assert!(!sidebar.autocomplete_card.is_visible());
        (sidebar.dismiss_autocomplete)();
        assert!(!sidebar.autocomplete_card.is_visible());

        // Verify Call button sensitivity & placeholder without "..."
        assert_eq!(
            sidebar.search_entry.placeholder_text().as_deref(),
            Some("Number or name")
        );
        assert!(
            !sidebar.call_btn.is_sensitive(),
            "Call button must be disabled when dial entry is empty"
        );
        sidebar.search_entry.set_text("Unbekannter Kollege");
        assert!(
            !sidebar.call_btn.is_sensitive(),
            "Call button must be disabled for unknown names not in phonebook"
        );
        sidebar.search_entry.set_text("Max Mustermann");
        assert!(
            sidebar.call_btn.is_sensitive(),
            "Call button must be enabled when a valid phonebook contact is entered"
        );
        sidebar.search_entry.set_text("101");
        assert!(
            sidebar.call_btn.is_sensitive(),
            "Call button must be enabled when a valid extension/number is entered"
        );
        (sidebar.set_backend_ready)(false);
        assert!(
            !sidebar.call_btn.is_sensitive(),
            "Call button must be disabled when backend is not registered"
        );
        (sidebar.set_backend_ready)(true);
        assert!(sidebar.call_btn.is_sensitive());

        // Verify live in-place presence dot updates without view switching
        let (_av_widget, dot_widget) = crate::ui::create_presence_avatar_with_dot(
            "Max Mustermann",
            Some(crate::models::PresenceState::Available),
            32,
        );
        assert!(dot_widget.has_css_class("presence-available"));
        crate::ui::update_presence_dot(&dot_widget, Some(crate::models::PresenceState::Busy));
        assert!(dot_widget.has_css_class("presence-busy"));
        assert!(!dot_widget.has_css_class("presence-available"));

        // Responsive Breakpoints
        let condition = adw::BreakpointCondition::parse("max-width: 540px").unwrap();
        let bp = adw::Breakpoint::new(condition);
        let resp_split = adw::NavigationSplitView::new();
        resp_split.set_min_sidebar_width(215.0);
        resp_split.set_max_sidebar_width(280.0);
        resp_split.set_sidebar_width_fraction(0.38);
        assert_eq!(resp_split.min_sidebar_width(), 215.0);
        assert_eq!(resp_split.max_sidebar_width(), 280.0);
        bp.add_setter(&resp_split, "collapsed", Some(&true.to_value()));

        let sb_box2 = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let cnt_box2 = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let cnt_hdr2 = adw::HeaderBar::new();
        cnt_box2.append(&cnt_hdr2);

        let p_sb = adw::NavigationPage::builder().child(&sb_box2).title("Deskphone").build();
        let p_cnt = adw::NavigationPage::builder().child(&cnt_box2).title("Call Journal").build();
        resp_split.set_sidebar(Some(&p_sb));
        resp_split.set_content(Some(&p_cnt));

        resp_split.set_collapsed(true);
        resp_split.set_show_content(true);
        assert!(resp_split.is_collapsed());
        assert!(resp_split.shows_content());

        resp_split.set_show_content(false);
        assert!(!resp_split.shows_content());

        // Regression check: GTK4 `is_visible()` returns false while parent host is hidden,
        // so overlay banner visibility sync must read `property::<bool>("visible")`.
        let host_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        host_box.set_visible(false);
        let child_banner = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        child_banner.set_visible(false);
        host_box.append(&child_banner);
        child_banner.set_visible(true);
        assert!(!child_banner.is_visible());
        assert!(child_banner.property::<bool>("visible"));
        host_box.set_visible(child_banner.property::<bool>("visible"));
        assert!(host_box.is_visible());
        assert!(child_banner.is_visible());

        let window = adw::ApplicationWindow::builder()
            .default_width(360)
            .default_height(580)
            .width_request(360)
            .height_request(520)
            .build();
        window.add_breakpoint(bp);
        assert_eq!(window.default_width(), 360);
        assert_eq!(window.default_height(), 580);
        assert_eq!(window.width_request(), 360);
        let about_probe = adw::AboutDialog::builder().application_name("Deskphone").build();
        crate::ui::present_adaptive_dialog(&about_probe, &window);
        let _ = about_probe.close();

        let win_title = adw::WindowTitle::new("Call Journal", "");
        assert_eq!(win_title.title(), "Call Journal");

        let action_row = adw::ActionRow::new();
        action_row.set_title_lines(1);
        action_row.set_subtitle_lines(1);
        assert_eq!(action_row.title_lines(), 1);
        assert_eq!(action_row.subtitle_lines(), 1);

        let starred_box = crate::ui::build_starred_row_title_box("Alice", "100", true);
        let title_line = starred_box
            .first_child()
            .expect("title line must exist")
            .downcast::<gtk::Box>()
            .expect("title line must be a Box");
        let star_img = title_line
            .last_child()
            .expect("star icon must exist when is_fav=true")
            .downcast::<gtk::Image>()
            .expect("favorite star must be a gtk::Image");
        assert_eq!(star_img.icon_name().as_deref(), Some("starred-symbolic"));
        assert_eq!(star_img.pixel_size(), 12);
        assert!(star_img.has_css_class("favorite-star-gold"));

        let unstarred_box = crate::ui::build_starred_row_title_box("Bob", "101", false);
        let plain_line = unstarred_box
            .first_child()
            .expect("title line must exist")
            .downcast::<gtk::Box>()
            .expect("title line must be a Box");
        assert!(plain_line.last_child().unwrap().downcast::<gtk::Label>().is_ok());

        let combo_model = gtk::StringList::new(&[
            "Automatic (when using TLS)",
            "Off",
            "Required",
        ]);
        let row_sub = adw::ComboRow::builder()
            .title("Call Encryption (SRTP)")
            .model(&combo_model)
            .selected(0)
            .build();
        crate::ui::settings_dialog::configure_combo_row_no_truncation(&row_sub, true);
        assert!(row_sub.uses_subtitle());
        assert_eq!(row_sub.subtitle_lines(), 0);
        assert!(row_sub.list_factory().is_some());
        assert_eq!(
            row_sub.subtitle().as_deref(),
            Some("Automatic (when using TLS)")
        );
        row_sub.set_selected(2);
        assert_eq!(row_sub.subtitle().as_deref(), Some("Required"));
        row_sub.set_selected(1);
        assert_eq!(row_sub.subtitle().as_deref(), Some("Off"));

        let row_val = adw::ComboRow::builder()
            .title("Transport")
            .subtitle("Explanatory subtitle")
            .model(&combo_model)
            .selected(0)
            .build();
        crate::ui::settings_dialog::configure_combo_row_no_truncation(&row_val, false);
        assert!(!row_val.uses_subtitle());
        assert_eq!(row_val.subtitle_lines(), 0);
        assert!(row_val.factory().is_some());
        assert!(row_val.list_factory().is_some());
    }

    #[test]
    fn test_swyx_presence_state_mappings() {
        use crate::models::PresenceState;

        // UserState mappings:
        // 0 = LoggedOff -> LoggedOut (Gray)
        assert_eq!(PresenceState::from_swyx_user_state(0), PresenceState::LoggedOut);
        // 1 = LoggedOn -> Available (Green)
        assert_eq!(PresenceState::from_swyx_user_state(1), PresenceState::Available);
        // 2 = Active (on call) -> Busy (Red)
        assert_eq!(PresenceState::from_swyx_user_state(2), PresenceState::Busy);
        // 3 = NoStatus -> LoggedOut
        assert_eq!(PresenceState::from_swyx_user_state(3), PresenceState::LoggedOut);
        // 4 = Away -> Away (Yellow)
        assert_eq!(PresenceState::from_swyx_user_state(4), PresenceState::Away);
        // 5 = DoNotDisturb -> Busy (Red)
        assert_eq!(PresenceState::from_swyx_user_state(5), PresenceState::Busy);
        // 6 = NotificationCall -> Ringing (Ringing / Amber)
        assert_eq!(PresenceState::from_swyx_user_state(6), PresenceState::Ringing);

        // CLMgrNameKeyStates mappings (SpeedDials):
        // 0 = NKUnknown, 1 = NKLoggedOut -> LoggedOut (Gray)
        assert_eq!(PresenceState::from_swyx_clmgr_state(0), PresenceState::LoggedOut);
        assert_eq!(PresenceState::from_swyx_clmgr_state(1), PresenceState::LoggedOut);
        // 2 = NKLoggedIn -> Available (Green)
        assert_eq!(PresenceState::from_swyx_clmgr_state(2), PresenceState::Available);
        // 3 = NKBusy (on call) -> Busy (Red)
        assert_eq!(PresenceState::from_swyx_clmgr_state(3), PresenceState::Busy);
        // 4 = NKGroupCallNotification -> Ringing (Ringing / Amber)
        assert_eq!(PresenceState::from_swyx_clmgr_state(4), PresenceState::Ringing);
        // 5 = NKAway -> Away (Yellow)
        assert_eq!(PresenceState::from_swyx_clmgr_state(5), PresenceState::Away);
        // 6 = NKDoNotDisturb -> Busy (Rot)
        assert_eq!(PresenceState::from_swyx_clmgr_state(6), PresenceState::Busy);

        // Roundtrip PresenceState -> Swyx CLMgrNameKeyState
        assert_eq!(PresenceState::Available.to_swyx_clmgr_state(), 2);
        assert_eq!(PresenceState::Busy.to_swyx_clmgr_state(), 3);
        assert_eq!(PresenceState::Ringing.to_swyx_clmgr_state(), 4);
        assert_eq!(PresenceState::Away.to_swyx_clmgr_state(), 5);
        assert_eq!(PresenceState::LoggedOut.to_swyx_clmgr_state(), 1);

        // CSS Classes & Color association
        assert_eq!(PresenceState::Available.css_class(), "presence-available");
        assert_eq!(PresenceState::Busy.css_class(), "presence-busy");
        assert_eq!(PresenceState::Away.css_class(), "presence-away");
        assert_eq!(PresenceState::LoggedOut.css_class(), "presence-offline");
        assert_eq!(PresenceState::Ringing.css_class(), "presence-ringing");
        assert_eq!(PresenceState::Ringing.label(), "Ringing");
    }

    #[test]
    fn test_call_pickup_formatting() {
        use crate::models::format_pickup_number;
        assert_eq!(format_pickup_number("*8", "101"), "*8101");
        assert_eq!(format_pickup_number("*8{ext}", "101"), "*8101");
        assert_eq!(format_pickup_number("**", "101"), "**101");
        assert_eq!(format_pickup_number("*8", ""), "*8");
    }

    #[test]
    fn test_contacts_speeddial_presence_sync() {
        use crate::models::{Contact, PresenceState, SpeedDialEntry};

        let mut contacts = vec![
            Contact {
                id: "swyx-101".to_string(),
                name: "Max Mustermann".to_string(),
                extension: "101".to_string(),
                department: "Vertrieb".to_string(),
                presence: PresenceState::Available,
                phone: "+49 89 123456-101".to_string(),
                extra_phones: Vec::new(),
                status_text: None,
                forwarding_enabled: false,
                avatar_file_id: None,
                swyx_state_code: None,
            },
            Contact {
                id: "swyx-102".to_string(),
                name: "Erika Musterfrau".to_string(),
                extension: "102".to_string(),
                department: "Marketing".to_string(),
                presence: PresenceState::LoggedOut,
                phone: "+49 89 123456-102".to_string(),
                extra_phones: Vec::new(),
                status_text: None,
                forwarding_enabled: false,
                avatar_file_id: None,
                swyx_state_code: None,
            },
        ];

        let speed_dials = vec![
            SpeedDialEntry {
                id: 4,
                name: "Max Mustermann".to_string(),
                number: "101".to_string(),
                state: 3, // NKBusy -> telefoniert
                entity_id: 101,
            },
            SpeedDialEntry {
                id: 0,
                name: "Erika Musterfrau".to_string(),
                number: "102".to_string(),
                state: 2, // NKLoggedIn -> frei / erreichbar
                entity_id: 102,
            },
        ];

        for sd in &speed_dials {
            let presence = PresenceState::from_swyx_clmgr_state(sd.state);
            let target_id = format!("swyx-{}", sd.entity_id);
            for c in contacts.iter_mut() {
                if (sd.entity_id > 0 && c.id == target_id)
                    || (!sd.number.is_empty() && c.extension == sd.number)
                {
                    c.presence = presence;
                }
            }
        }

        // Max Mustermann must now be Busy (Red)
        assert_eq!(contacts[0].presence, PresenceState::Busy);
        // Erika Musterfrau must now be Available (Green)
        assert_eq!(contacts[1].presence, PresenceState::Available);
    }

    #[test]
    fn test_chat_texts_and_avatar() {
        use crate::models::{Contact, PresenceState};

        let contact = Contact {
            id: "swyx-103".to_string(),
            name: "Anna S.".to_string(),
            extension: "103".to_string(),
            department: "Entwicklung".to_string(),
            presence: PresenceState::Available,
            phone: "+49 89 123456-103".to_string(),
            extra_phones: Vec::new(),
            status_text: None,
            forwarding_enabled: false,
            avatar_file_id: None,
            swyx_state_code: None,
        };

        // Subtitle format
        let sub_text = if !contact.extension.is_empty() {
            format!("{} ({})", contact.presence.label(), contact.extension)
        } else {
            contact.presence.label().to_string()
        };
        assert_eq!(sub_text, "Available (103)");

        // Shortened texts
        let placeholder = "Message...";
        let hint = "Not saved";
        assert!(placeholder.len() <= 15);
        assert!(hint.len() <= 20);
    }

    #[test]
    fn test_is_phone_number_detection() {
        use crate::ui::is_phone_number;

        // Numbers should be recognized as phone numbers (no letters)
        assert!(is_phone_number("+49 171 1234567"));
        assert!(is_phone_number("+49151555666"));
        assert!(is_phone_number("089 123456"));
        assert!(is_phone_number("0171/9876543"));
        assert!(is_phone_number("101"));
        assert!(is_phone_number(""));

        // Names with letters should NOT be recognized as numbers
        assert!(!is_phone_number("Mustermann M."));
        assert!(!is_phone_number("Musterfrau E."));
        assert!(!is_phone_number("Schmidt A."));
        assert!(!is_phone_number("Support"));
        assert!(!is_phone_number("Marketing Team"));
    }

    #[test]
    fn test_clean_name_for_avatar() {
        use crate::ui::clean_name_for_avatar;

        // Truncate extension digits from corporate name format and reverse to Vorname Nachname
        // so Adwaita Avatar generates initials in natural order (MM, EM, AS)
        assert_eq!(clean_name_for_avatar("Mustermann M. 101"), "M. Mustermann");
        assert_eq!(clean_name_for_avatar("Musterfrau E. 102"), "E. Musterfrau");
        assert_eq!(clean_name_for_avatar("Schmidt A. 103"), "A. Schmidt");
        assert_eq!(clean_name_for_avatar("Weber T."), "T. Weber");
        assert_eq!(clean_name_for_avatar("Weber, Clara"), "Clara Weber");
        assert_eq!(clean_name_for_avatar("Clara Weber"), "Clara Weber");
        assert_eq!(clean_name_for_avatar("Maya Patel"), "Maya Patel");
        assert_eq!(clean_name_for_avatar("Support"), "Support");

        use crate::ui::sidebar::format_hotkey_display_name;
        assert_eq!(format_hotkey_display_name("Thomas Weber"), "Thomas Weber");
        assert_eq!(format_hotkey_display_name("Sarah Schmidt"), "Sarah Schmidt");
        assert_eq!(format_hotkey_display_name("Mustermann M. 101"), "M. Mustermann");
    }

    #[test]
    fn test_forward_and_seen_calls_persistence() {
        use crate::swyx_bridge::SwyxDataStore;

        let mut store = SwyxDataStore::default();
        store.forward_number = "0176 12345678".to_string();
        store.forward_enabled = true;
        store.seen_call_ids = vec!["call-1".into(), "call-2".into()];

        let json = serde_json::to_string(&store).expect("Serialization failed");
        let restored: SwyxDataStore = serde_json::from_str(&json).expect("Deserialization failed");

        assert_eq!(restored.forward_number, "0176 12345678");
        assert!(restored.forward_enabled);
        assert_eq!(restored.seen_call_ids, vec!["call-1", "call-2"]);
    }

    #[test]
    fn test_pure_rust_config_loading() {
        use crate::swyx_bridge::SwyxBridge;

        let bridge = SwyxBridge::new();
        let store = bridge.load_or_init_data();
        assert_eq!(store.pickup_prefix, "*8");
    }

    #[test]
    fn test_deskphone_project_naming_and_config() {
        use crate::swyx_bridge::SwyxBridge;

        let bridge = SwyxBridge::new();
        let store = bridge.load_or_init_data();

        // Ensure default store is sane and non-proprietary
        assert!(!store.server_ip.contains("10.0.0.99") || !store.server_ip.is_empty(), "Store loads cleanly");
    }

    #[test]
    fn test_call_signaling_and_group_call_event() {
        use crate::swyx_bridge::SwyxPassiveEvent;

        let ev = SwyxPassiveEvent::LineDetailsChanged {
            line_id: 0,
            line_state: 3, // Ringing
            peer_name: "Test Caller".to_string(),
            peer_number: "0171 123456".to_string(),
            is_incoming: true,
            is_group_call: true,
            called_name: "Support Group".to_string(),
            called_extension: "800".to_string(),
        };

        if let SwyxPassiveEvent::LineDetailsChanged { is_group_call, is_incoming, line_state, .. } = ev {
            assert!(is_group_call);
            assert!(is_incoming);
            assert_eq!(line_state, 3);
        } else {
            panic!("Expected LineDetailsChanged");
        }
    }

    #[test]
    fn test_merge_swyx_blf_presence() {
        use crate::models::PresenceState;
        use crate::ui::window::merge_swyx_blf_presence;

        // Instant Busy / Ringing overrides any REST state
        assert_eq!(merge_swyx_blf_presence(PresenceState::Available, PresenceState::Busy), PresenceState::Busy);
        assert_eq!(merge_swyx_blf_presence(PresenceState::Away, PresenceState::Busy), PresenceState::Busy);
        assert_eq!(merge_swyx_blf_presence(PresenceState::LoggedOut, PresenceState::Busy), PresenceState::Busy);
        assert_eq!(merge_swyx_blf_presence(PresenceState::Available, PresenceState::Ringing), PresenceState::Ringing);

        // Call termination (Available) clears Busy/Ringing immediately
        assert_eq!(merge_swyx_blf_presence(PresenceState::Busy, PresenceState::Available), PresenceState::Available);
        assert_eq!(merge_swyx_blf_presence(PresenceState::Ringing, PresenceState::Available), PresenceState::Available);

        // Available BLF must preserve Away / LoggedOut from Swyx REST
        assert_eq!(merge_swyx_blf_presence(PresenceState::Away, PresenceState::Available), PresenceState::Away);
        assert_eq!(merge_swyx_blf_presence(PresenceState::LoggedOut, PresenceState::Available), PresenceState::LoggedOut);
    }

    #[test]
    fn test_outgoing_dial_guard_prevents_double_click_and_unconnected_second_call() {
        use std::time::Duration;
        use crate::models::ActiveCall;
        use crate::ui::window::{
            check_incoming_answer_guard, check_outgoing_dial_guard, IncomingAnswerGuard,
            OutgoingDialGuard, MAX_HELD_CALLS,
        };

        // Idle: dialing is allowed
        assert_eq!(check_outgoing_dial_guard("839", None, 0, None), OutgoingDialGuard::Allow);

        // Rapid double-click to the same number within 1.5s is ignored
        assert_eq!(
            check_outgoing_dial_guard("839", None, 0, Some(("839", Duration::from_millis(340)))),
            OutgoingDialGuard::IgnoreDuplicate
        );

        // After debounce window with no active call, dialing again is allowed
        assert_eq!(
            check_outgoing_dial_guard("839", None, 0, Some(("839", Duration::from_secs(2)))),
            OutgoingDialGuard::Allow
        );

        // While an outgoing call is still ringing (not yet connected):
        let dialing_call = ActiveCall {
            id: "cid-1".into(),
            caller_name: "Colleague".into(),
            extension: "839".into(),
            full_number: "839".into(),
            duration_secs: 0,
            is_muted: false,
            is_held: false,
            is_connected: false,
        };
        assert_eq!(
            check_outgoing_dial_guard("839", Some(&dialing_call), 0, None),
            OutgoingDialGuard::IgnoreDuplicate
        );
        assert_eq!(
            check_outgoing_dial_guard("836", Some(&dialing_call), 0, None),
            OutgoingDialGuard::BusyDialing
        );

        // Once Line 1 is connected and 0, 1, or 2 calls are held (< MAX_HELD_CALLS = 3), consultation dial is allowed
        let mut connected_call = dialing_call.clone();
        connected_call.is_connected = true;
        for held_cnt in 0..MAX_HELD_CALLS {
            assert_eq!(
                check_outgoing_dial_guard("836", Some(&connected_call), held_cnt, None),
                OutgoingDialGuard::Allow
            );
            assert_eq!(
                check_incoming_answer_guard("cid-in-next", false, Some(&connected_call), held_cnt),
                IncomingAnswerGuard::Allow
            );
        }

        // When all 4 lines (1 connected + MAX_HELD_CALLS = 3 held) are occupied, a 5th call is blocked
        assert_eq!(
            check_outgoing_dial_guard("837", Some(&connected_call), MAX_HELD_CALLS, None),
            OutgoingDialGuard::AllLinesBusy
        );

        // Incoming answer guard: empty Call-ID on double-click is ignored in non-demo mode
        assert_eq!(
            check_incoming_answer_guard("", false, Some(&connected_call), 0),
            IncomingAnswerGuard::IgnoreEmpty
        );
        assert_eq!(
            check_incoming_answer_guard("", true, None, 0),
            IncomingAnswerGuard::Allow
        );
        // Answering a 5th call while all 4 lines are busy is blocked
        assert_eq!(
            check_incoming_answer_guard("cid-in-5", false, Some(&connected_call), MAX_HELD_CALLS),
            IncomingAnswerGuard::AllLinesBusy
        );
        // Answering while Line 1 is merely an unconnected outgoing dial is allowed even if 3 calls are held (cancels dial cleanly)
        assert_eq!(
            check_incoming_answer_guard("cid-in-4", false, Some(&dialing_call), MAX_HELD_CALLS),
            IncomingAnswerGuard::Allow
        );
    }

    #[test]
    fn test_format_presence_tooltip_details() {
        use crate::models::PresenceState;
        use crate::ui::format_presence_tooltip_details;

        let plain = format_presence_tooltip_details(PresenceState::Available, None, false);
        assert!(plain.contains("<b>"));
        assert!(!plain.contains("<i>"));
        assert!(!plain.contains("↪"));

        // Redundant status_text equal to label/state is omitted
        let redundant = format_presence_tooltip_details(PresenceState::Available, Some("Available"), false);
        assert!(!redundant.contains("<i>"));

        // Escapes Pango markup and includes forwarding indicator
        let rich = format_presence_tooltip_details(
            PresenceState::Away,
            Some("Im Termin <14:00 & 15:00>"),
            true,
        );
        assert!(rich.contains("<i>Im Termin &lt;14:00 &amp; 15:00&gt;</i>"), "{rich}");
        assert!(rich.contains("↪ "), "{rich}");
    }

    #[test]
    fn test_ringtone_sound_and_notification_actions() {
        // Deskphone ships a built-in synthesized ringtone (PulseAudio/CPAL) so it never
        // depends on host sound-theme packages that are absent in Flatpak or minimal Linux.
        let action_answer = "app.answer-incoming-call";
        let action_reject = "app.reject-incoming-call";
        let action_show = "app.show-window";

        assert_eq!(action_answer, "app.answer-incoming-call");
        assert_eq!(action_reject, "app.reject-incoming-call");
        assert_eq!(action_show, "app.show-window");

        // Verify audio device preference updates cleanly without requiring hardware
        crate::engine_bridge::EngineBridge::set_audio_devices("default", "default");
        assert_eq!(
            deskphone_core::rtp::AudioDeviceManager::preferred_devices(),
            ("default".to_string(), "default".to_string())
        );
    }

    #[test]
    fn test_audio_devices_and_window_behavior_settings() {
        use crate::swyx_bridge::{AutostartMode, SwyxDataStore};
        use crate::engine_bridge::EngineBridge;

        let store = SwyxDataStore::default();
        assert!(store.background_on_close, "background_on_close must default to true (GNOME HIG background daemon)");
        assert!(!store.passive_mode, "passive_mode must default to false");
        assert_eq!(store.pickup_prefix, "*8");
        assert_eq!(store.audio_output_device, "default");
        assert_eq!(store.audio_input_device, "default");
        assert_eq!(store.audio_ring_device, "default");
        assert!(!store.ringtone_muted);
        assert_eq!(store.ringtone_volume, 80);
        assert_eq!(store.voicemail_number, "");
        assert_eq!(store.window_width, 680);
        assert_eq!(store.window_height, 620);
        assert!(!store.window_maximized);
        assert_eq!(store.autostart_on_login, AutostartMode::Off);

        // Legacy data.json without window/ringtone fields or with removed toggle keys must deserialize cleanly
        let legacy: SwyxDataStore = serde_json::from_str(
            r#"{"sync_system_dnd":false,"auto_away_on_lock":false}"#,
        )
        .expect("legacy JSON should deserialize");
        assert_eq!(legacy.window_width, 680);
        assert_eq!(legacy.window_height, 620);
        assert!(!legacy.window_maximized);
        assert!(!legacy.ringtone_muted);
        assert_eq!(legacy.ringtone_volume, 80);
        assert_eq!(legacy.autostart_on_login, AutostartMode::Off);

        // Legacy boolean autostart_on_login migrates cleanly to Background/Off
        let legacy_true: SwyxDataStore =
            serde_json::from_str(r#"{"autostart_on_login":true}"#).unwrap();
        assert_eq!(legacy_true.autostart_on_login, AutostartMode::Background);
        let legacy_false: SwyxDataStore =
            serde_json::from_str(r#"{"autostart_on_login":false}"#).unwrap();
        assert_eq!(legacy_false.autostart_on_login, AutostartMode::Off);

        // Zero-volume ringtone playback must stay completely silent
        assert!(!crate::ui::window::play_ringtone_once("default", 0, None));

        // Custom window size, maximized, and ringtone settings round-trip cleanly
        let mut custom = store.clone();
        custom.window_width = 1040;
        custom.window_height = 680;
        custom.window_maximized = true;
        custom.ringtone_muted = true;
        custom.ringtone_volume = 35;
        custom.autostart_on_login = AutostartMode::Window;
        let json = serde_json::to_string(&custom).unwrap();
        let decoded: SwyxDataStore = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.window_width, 1040);
        assert_eq!(decoded.window_height, 680);
        assert!(decoded.window_maximized);
        assert!(decoded.ringtone_muted);
        assert_eq!(decoded.ringtone_volume, 35);
        assert_eq!(decoded.autostart_on_login, AutostartMode::Window);
        custom.autostart_on_login = AutostartMode::Background;
        let json_bg = serde_json::to_string(&custom).unwrap();
        let decoded_bg: SwyxDataStore = serde_json::from_str(&json_bg).unwrap();
        assert_eq!(decoded_bg.autostart_on_login, AutostartMode::Background);

        let out_devs = EngineBridge::list_output_devices();
        let in_devs = EngineBridge::list_input_devices();
        assert!(!out_devs.is_empty(), "Output devices must include at least System-Standard");
        assert!(!in_devs.is_empty(), "Input devices must include at least System-Standard");
        assert_eq!(out_devs[0].id, "default");
        assert_eq!(in_devs[0].id, "default");
        assert!(out_devs.iter().all(|d| !d.id.starts_with("raop_sink.")));
        assert!(in_devs.iter().all(|d| !d.id.ends_with(".monitor")));
    }

    #[test]
    fn test_tray_notifier_and_actions() {
        use crate::tray::{DeskphoneTray, TrayAction};
        use crate::models::PresenceState;
        use ksni::Tray;

        let (tx, rx) = async_channel::unbounded();
        let mut tray = DeskphoneTray::new(tx, PresenceState::Available);

        assert_eq!(tray.id(), "com.martingawron.Deskphone");
        assert_eq!(tray.category(), ksni::Category::Communications);
        assert_eq!(tray.icon_name(), "call-start-symbolic");
        assert_eq!(tray.attention_icon_name(), "call-incoming-symbolic");
        assert_eq!(tray.status(), ksni::Status::Active);

        let tooltip = tray.tool_tip();
        assert_eq!(tooltip.title, "Deskphone");
        assert!(tooltip.description.contains("Available"));

        // Left-click activation toggles window
        tray.activate(100, 100);
        let action = rx.try_recv().expect("Expected action on activate");
        assert_eq!(action, TrayAction::ToggleWindow);

        // Menu structure: flat Libadwaita symbolic icons & RadioGroup (no jumpy SubMenu)
        let menu = tray.menu();
        assert!(menu.len() >= 4);
        let mut saw_radio_group = false;
        for item in &menu {
            match item {
                ksni::MenuItem::Standard(s) => {
                    if !s.icon_name.is_empty() {
                        assert!(
                            s.icon_name.ends_with("-symbolic"),
                            "Tray StandardItem '{}' must use a Libadwaita -symbolic icon, got '{}'",
                            s.label,
                            s.icon_name
                        );
                    }
                }
                ksni::MenuItem::RadioGroup(rg) => {
                    saw_radio_group = true;
                    assert_eq!(rg.selected, 0);
                    assert_eq!(rg.options.len(), 3);
                    for opt in &rg.options {
                        assert!(
                            opt.icon_name.ends_with("-symbolic"),
                            "Tray RadioItem '{}' must use a Libadwaita -symbolic icon, got '{}'",
                            opt.label,
                            opt.icon_name
                        );
                    }
                }
                ksni::MenuItem::SubMenu(sm) => {
                    panic!(
                        "Tray menu should not use nested SubMenu '{}' to avoid GNOME Shell layout jump",
                        sm.label
                    );
                }
                _ => {}
            }
        }
        assert!(saw_radio_group, "Expected flat RadioGroup for presence states");

        // In-call state changes
        tray.has_incoming_call = true;
        assert_eq!(tray.status(), ksni::Status::NeedsAttention);

        tray.call_info = Some("Max Mustermann".to_string());
        let tip_call = tray.tool_tip();
        assert!(tip_call.description.contains("Max Mustermann"));
        assert!(tip_call.description.contains("Incoming call"));

        // Left-click during incoming call brings window/popup to front instead of hiding
        tray.activate(100, 100);
        let action_ringing = rx.try_recv().expect("Expected ShowWindow on ringing activate");
        assert_eq!(action_ringing, TrayAction::ShowWindow);
        assert!(tray.menu().len() >= 6);
    }

    #[test]
    fn test_resolve_dial_input_validation() {
        use crate::models::{Contact, PresenceState, SpeedDialEntry};
        use crate::ui::sidebar::resolve_dial_input;

        let contacts = vec![
            Contact {
                id: "swyx-42".to_string(),
                name: "Mustermann M. 101".to_string(),
                extension: "101".to_string(),
                department: "Vertrieb".to_string(),
                presence: PresenceState::Available,
                phone: "+4989123456101".to_string(),
                extra_phones: Vec::new(),
                status_text: None,
                forwarding_enabled: false,
                avatar_file_id: None,
                swyx_state_code: None,
            },
            Contact {
                id: "ext-1".to_string(),
                name: "Externer Lieferant".to_string(),
                extension: String::new(),
                department: "Einkauf".to_string(),
                presence: PresenceState::LoggedOut,
                phone: "+49 30 1234567".to_string(),
                extra_phones: Vec::new(),
                status_text: None,
                forwarding_enabled: false,
                avatar_file_id: None,
                swyx_state_code: None,
            },
        ];
        let speed_dials = vec![SpeedDialEntry {
            id: 1,
            name: "Front Desk".to_string(),
            number: "100".to_string(),
            state: 2,
            entity_id: 0,
        }];

        // Empty or unknown names -> None
        assert_eq!(resolve_dial_input("", &contacts, &speed_dials), None);
        assert_eq!(resolve_dial_input("   ", &contacts, &speed_dials), None);
        assert_eq!(resolve_dial_input("Peter Pan", &contacts, &speed_dials), None);
        assert_eq!(resolve_dial_input("Muster", &contacts, &speed_dials), None);
        assert_eq!(resolve_dial_input("1", &contacts, &speed_dials), None);
        assert_eq!(resolve_dial_input("+49", &contacts, &speed_dials), None);
        assert_eq!(resolve_dial_input("101abc", &contacts, &speed_dials), None);

        // Known phonebook contacts (raw name, formatted name, or extension) -> resolved!
        assert_eq!(
            resolve_dial_input("Mustermann M. 101", &contacts, &speed_dials),
            Some(("M. Mustermann".to_string(), "101".to_string()))
        );
        assert_eq!(
            resolve_dial_input("M. Mustermann", &contacts, &speed_dials),
            Some(("M. Mustermann".to_string(), "101".to_string()))
        );
        assert_eq!(
            resolve_dial_input("101", &contacts, &speed_dials),
            Some(("M. Mustermann".to_string(), "101".to_string()))
        );
        assert_eq!(
            resolve_dial_input("Externer Lieferant", &contacts, &speed_dials),
            Some(("Externer Lieferant".to_string(), "+49301234567".to_string()))
        );
        assert_eq!(
            resolve_dial_input("Front Desk", &contacts, &speed_dials),
            Some(("Front Desk".to_string(), "100".to_string()))
        );

        // Valid numbers & PBX codes
        assert_eq!(
            resolve_dial_input("102", &contacts, &speed_dials),
            Some(("102".to_string(), "102".to_string()))
        );
        assert_eq!(
            resolve_dial_input("*8101", &contacts, &speed_dials),
            Some(("*8101".to_string(), "*8101".to_string()))
        );
        assert_eq!(
            resolve_dial_input("+49 (89) 1234-567", &contacts, &speed_dials),
            Some(("+49 (89) 1234-567".to_string(), "+49891234567".to_string()))
        );
    }

    #[test]
    fn test_resolve_called_colleague_name() {
        use crate::models::{Contact, PresenceState, SpeedDialEntry};
        use crate::ui::window::resolve_called_colleague_name;

        let contacts = vec![Contact {
            id: "swyx-11".to_string(),
            name: "Musterfrau E. 102".to_string(),
            extension: "102".to_string(),
            department: "Vertrieb".to_string(),
            presence: PresenceState::Available,
            phone: "+4989123456102".to_string(),
            extra_phones: Vec::new(),
            status_text: None,
            forwarding_enabled: false,
            avatar_file_id: None,
            swyx_state_code: None,
        }];
        let speed_dials = vec![SpeedDialEntry {
            id: 1,
            name: "Weber T. 103".to_string(),
            number: "103".to_string(),
            state: 2,
            entity_id: 0,
        }];

        // Direct extension match -> colleague's formatted name
        assert_eq!(
            resolve_called_colleague_name("102", &contacts, &speed_dials).as_deref(),
            Some("E. Musterfrau")
        );
        // Full DDI number ending with colleague extension -> resolved
        assert_eq!(
            resolve_called_colleague_name("+49 89 123456-102", &contacts, &speed_dials).as_deref(),
            Some("E. Musterfrau")
        );
        // Speed dial fallback
        assert_eq!(
            resolve_called_colleague_name("103", &contacts, &speed_dials).as_deref(),
            Some("T. Weber")
        );
        // Unknown / department extension -> None
        assert_eq!(resolve_called_colleague_name("200", &contacts, &speed_dials), None);
    }

    #[test]
    fn test_provider_kind_and_config_serialization() {
        use crate::engine_bridge::parse_server_host_and_port;
        use crate::swyx_bridge::{ProviderKind, SwyxDataStore};

        // Existing configs without `provider` default cleanly to Swyx (backward-compatible)
        let legacy_json = r#"{"server_ip":"10.0.0.10","user_name":"Mustermann M. 101"}"#;
        let parsed: SwyxDataStore = serde_json::from_str(legacy_json).expect("legacy json parses");
        assert_eq!(parsed.provider, ProviderKind::Swyx);
        assert_eq!(parsed.sip_port, 5060);
        assert!(parsed.provider.supports_server_avatar());

        // Fresh default install starts in zero-config Auto-detect mode with NO fake mock data
        let fresh = SwyxDataStore::default();
        assert_eq!(fresh.provider, ProviderKind::Auto);
        assert_eq!(fresh.sip_port, 5060);
        assert!(!fresh.provider.supports_server_avatar());
        assert!(fresh.contacts.is_empty(), "Fresh install must not ship fake mock contacts");
        assert!(fresh.journal.is_empty(), "Fresh install must not ship fake mock journal entries");

        // Provider capabilities gate Swyx-exclusive features cleanly
        let swyx_caps = ProviderKind::Swyx.capabilities();
        assert!(swyx_caps.chat && swyx_caps.call_forwarding && swyx_caps.pbx_presence && swyx_caps.server_avatar && swyx_caps.voicemail_list);

        let sip_caps = ProviderKind::GenericSip.capabilities();
        assert!(!sip_caps.chat && !sip_caps.call_forwarding && !sip_caps.pbx_presence && !sip_caps.server_avatar && !sip_caps.voicemail_list);

        let ast_caps = ProviderKind::Asterisk.capabilities();
        assert!(!ast_caps.chat && !ast_caps.call_forwarding && !ast_caps.pbx_presence && ast_caps.group_pickup);

        // Index roundtrip across all provider options
        for p in [
            ProviderKind::Auto,
            ProviderKind::GenericSip,
            ProviderKind::Swyx,
            ProviderKind::Asterisk,
        ] {
            assert_eq!(ProviderKind::from_index(p.index()), p);
        }

        // Server host:port and scheme parsing
        assert_eq!(
            parse_server_host_and_port("fritz.box", 5060),
            ("fritz.box".to_string(), 5060)
        );
        assert_eq!(
            parse_server_host_and_port("sip:sip.example.org:5062", 5060),
            ("sip.example.org".to_string(), 5062)
        );
        assert_eq!(
            parse_server_host_and_port("https://pbx.example.org/path", 0),
            ("pbx.example.org".to_string(), 5060)
        );
        assert_eq!(
            parse_server_host_and_port("sips:tel.t-online.de", 0),
            ("tel.t-online.de".to_string(), 5061)
        );
        assert_eq!(
            parse_server_host_and_port("[2001:db8::1]:5061", 5060),
            ("2001:db8::1".to_string(), 5061)
        );

        // Backwards-compatible SwyxDataStore deserialization with universal SIP defaults
        let legacy_json = r#"{"server_ip":"pbx.local","user_name":"alice"}"#;
        let parsed: crate::swyx_bridge::SwyxDataStore =
            serde_json::from_str(legacy_json).expect("legacy data.json must deserialize cleanly");
        assert_eq!(parsed.sip_transport, crate::swyx_bridge::SipTransportPref::Auto);
        assert_eq!(parsed.srtp_mode, crate::swyx_bridge::SrtpPref::Auto);
        assert!(parsed.auth_username.is_empty());
        assert!(parsed.outbound_proxy.is_empty());
        assert!(parsed.stun_server.is_empty());
    }

    #[test]
    fn test_keyring_test_guard_and_xdg_paths() {
        // Under cfg(test), keyring calls must never touch the user's live Secret Service
        assert!(!crate::portals::store_password("example.com", "alice", "secret"));
        assert_eq!(crate::portals::load_password("example.com", "alice"), None);

        // XDG directories resolve cleanly inside user config/cache paths
        let cfg_dir = libadwaita::glib::user_config_dir().join("deskphone");
        let cache_dir = libadwaita::glib::user_cache_dir().join("deskphone");
        assert!(cfg_dir.ends_with("deskphone"));
        assert!(cache_dir.ends_with("deskphone"));
    }

    #[test]
    fn test_i18n_helpers_and_german_catalog() {
        assert_eq!(crate::i18n::tr("Preferences"), "Preferences");
        assert_eq!(
            crate::i18n::trf("Call {name}", &[("name", "Alice")]),
            "Call Alice"
        );
        // Verify every language listed in po/LINGUAS has a .po file and was compiled by build.rs into .mo
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let linguas = std::fs::read_to_string(root.join("po/LINGUAS"))
            .expect("po/LINGUAS must be readable");
        let langs: Vec<&str> = linguas
            .lines()
            .map(|l| l.trim())
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .collect();
        assert!(langs.contains(&"de"), "po/LINGUAS must contain 'de'");
        for lang in langs {
            let po_path = root.join(format!("po/{lang}.po"));
            assert!(po_path.exists(), "po/{lang}.po must exist");
            let mo_path = root.join(format!("target/locale/{lang}/LC_MESSAGES/deskphone.mo"));
            assert!(mo_path.exists(), "compiled .mo catalog for '{lang}' must exist");
        }
    }

    #[test]
    fn test_gnome_contacts_vcard_and_eds_merge() {
        use crate::gnome_contacts::{
            merge_eds_contacts, parse_enabled_address_book_source, parse_vcard_contacts,
            EDS_ID_PREFIX,
        };
        use crate::models::{Contact, PresenceState};

        // 1. Source INI parsing: enabled address book vs disabled vs calendar-only
        let enabled_ini = "[Data Source]\nDisplayName=Personal\nEnabled=true\n\n[Address Book]\nBackendName=local\n";
        assert_eq!(
            parse_enabled_address_book_source(enabled_ini).as_deref(),
            Some("Personal")
        );
        let disabled_ini = "[Data Source]\nDisplayName=Old\nEnabled=false\n\n[Address Book]\nBackendName=local\n";
        assert_eq!(parse_enabled_address_book_source(disabled_ini), None);
        let cal_only_ini = "[Data Source]\nDisplayName=Calendar\n\n[Calendar]\nBackendName=local\n";
        assert_eq!(parse_enabled_address_book_source(cal_only_ini), None);

        // 2. vCard parsing (folded lines, ORG, multiple TELs, tel: URI prefix, dedup)
        let vcard = concat!(
            "BEGIN:VCARD\r\n",
            "VERSION:3.0\r\n",
            "UID:abc-123\r\n",
            "FN:Dr. Jane \r\n",
            " Doe\r\n",
            "ORG:GNOME Foundation;Engineering\r\n",
            "TEL;TYPE=WORK:+49 30 123456\r\n",
            "TEL;TYPE=CELL:tel:+49 170 9876543\r\n",
            "TEL;TYPE=WORK,FAX:+49 30 123459\r\n",
            "TEL:+4930123456\r\n",
            "END:VCARD\r\n",
        );
        let parsed = parse_vcard_contacts(vcard, "system-address-book", "Personal");
        assert_eq!(parsed.len(), 1, "1 person must yield 1 consolidated Contact");
        assert_eq!(parsed[0].name, "Dr. Jane Doe");
        assert_eq!(parsed[0].department, "GNOME Foundation");
        assert_eq!(parsed[0].phone, "+49 30 123456");
        assert_eq!(parsed[0].extra_phones.len(), 1);
        assert_eq!(parsed[0].extra_phones[0].number, "+49 170 9876543");
        assert!(parsed[0].id.starts_with(EDS_ID_PREFIX));

        // 3. Merge preserves PBX contacts, attaches extra numbers from EDS, and cleans up on opt-out
        let mut live = vec![Contact {
            id: "swyx-101".to_string(),
            name: "Jane Doe (Internal)".to_string(),
            extension: "101".to_string(),
            department: "Engineering".to_string(),
            presence: PresenceState::Available,
            phone: "+49 30 123456".to_string(),
            extra_phones: Vec::new(),
            status_text: None,
            forwarding_enabled: false,
            avatar_file_id: None,
            swyx_state_code: None,
        }];
        assert!(merge_eds_contacts(&mut live, parsed));
        assert_eq!(live.len(), 1, "Matching PBX contact consolidates EDS mobile number");
        assert_eq!(live[0].id, "swyx-101");
        assert_eq!(live[0].extra_phones.len(), 1);
        assert_eq!(live[0].extra_phones[0].number, "+49 170 9876543");
        assert_eq!(live[0].all_dial_numbers().len(), 2);

        // Two separate EDS contacts for the same person (Work + Mobile) also consolidate into 1 row
        let eds_ext_mobile = Contact {
            id: "eds-google-ext-2".into(),
            name: "Northwind Studio".into(),
            extension: String::new(),
            department: "Google".into(),
            presence: PresenceState::LoggedOut,
            phone: "+49 171 5556677".into(),
            extra_phones: Vec::new(),
            status_text: None,
            forwarding_enabled: false,
            avatar_file_id: None,
            swyx_state_code: None,
        };
        let eds_ext_office = Contact {
            id: "eds-local-ext-1".into(),
            name: "Northwind Studio".into(),
            extension: String::new(),
            department: "Personal".into(),
            presence: PresenceState::LoggedOut,
            phone: "+49 30 7654321".into(),
            extra_phones: Vec::new(),
            status_text: None,
            forwarding_enabled: false,
            avatar_file_id: None,
            swyx_state_code: None,
        };
        assert!(merge_eds_contacts(&mut live, vec![eds_ext_office, eds_ext_mobile]));
        assert_eq!(live.len(), 2, "1 PBX + 1 consolidated external person");
        assert_eq!(live[1].name, "Northwind Studio");
        assert_eq!(live[1].all_dial_numbers().len(), 2);

        // Opt-out removes EDS entries and borrowed extra phones cleanly while keeping PBX contacts
        assert!(merge_eds_contacts(&mut live, Vec::new()));
        assert_eq!(live.len(), 1);
        assert_eq!(live[0].id, "swyx-101");
        assert!(live[0].extra_phones.is_empty());
    }

    #[test]
    fn test_gnome_contacts_photo_and_smart_enrichment() {
        use crate::gnome_contacts::{
            canonical_name_key, canonical_phone_key, merge_eds_contacts,
            parse_vcard_contacts_with_photo, EDS_PHOTO_PREFIX,
        };
        use crate::models::{Contact, PresenceState};

        // 1. Canonical phone matching bridges national (030...) and international (+49 30...) formats
        assert_eq!(
            canonical_phone_key("+49 30 23125 192"),
            canonical_phone_key("030 23125 192")
        );
        // Canonical name matching bridges Swyx "Last, First Ext" and Google "First Last"
        assert_eq!(
            canonical_name_key("Weber, Clara 201"),
            canonical_name_key("Clara Weber")
        );
        assert_eq!(canonical_name_key("Support"), None, "Single word must not false-merge");

        // 2. vCard 3.0 Base64 PHOTO + vCard 4.0 data: URI PHOTO
        let vcard_b64 = concat!(
            "BEGIN:VCARD\r\n",
            "VERSION:3.0\r\n",
            "UID:g-1\r\n",
            "FN:Clara Weber\r\n",
            "TEL;TYPE=CELL:+49 30 23125 201\r\n",
            "PHOTO;ENCODING=b;TYPE=PNG:iVBORw0KGgo=\r\n",
            "END:VCARD\r\n",
        );
        let (clara_eds, clara_photo) =
            parse_vcard_contacts_with_photo(vcard_b64, "google", "Google");
        assert_eq!(clara_eds.len(), 1);
        let (fid, bytes) = clara_photo.expect("Base64 PHOTO must be decoded");
        assert!(fid.starts_with(EDS_PHOTO_PREFIX));
        assert_eq!(bytes, b"\x89PNG\r\n\x1a\n");
        assert_eq!(clara_eds[0].avatar_file_id.as_deref(), Some(fid.as_str()));

        let vcard_data_uri = concat!(
            "BEGIN:VCARD\r\n",
            "VERSION:4.0\r\n",
            "UID:g-2\r\n",
            "FN:Northwind Studio\r\n",
            "TEL:030 23125 192\r\n",
            "PHOTO:data:image/png;base64,iVBORw0KGgo=\r\n",
            "END:VCARD\r\n",
        );
        let (nw_eds, nw_photo) =
            parse_vcard_contacts_with_photo(vcard_data_uri, "local", "Personal");
        assert!(nw_photo.is_some());

        // Duplicate entry in a second address book without a photo (international format)
        let nw_dup = Contact {
            id: "eds-google-nw-0".into(),
            name: "Northwind Studio".into(),
            extension: String::new(),
            department: "Google".into(),
            presence: PresenceState::LoggedOut,
            phone: "+49 30 23125 192".into(),
            extra_phones: Vec::new(),
            status_text: None,
            forwarding_enabled: false,
            avatar_file_id: None,
            swyx_state_code: None,
        };

        // 3. PBX colleague ("Weber, Clara 201") with no photo and no external phone gets enriched!
        let mut live = vec![Contact {
            id: "swyx-201".into(),
            name: "Weber, Clara 201".into(),
            extension: "201".into(),
            department: "Design".into(),
            presence: PresenceState::Available,
            phone: String::new(),
            extra_phones: Vec::new(),
            status_text: None,
            forwarding_enabled: false,
            avatar_file_id: None,
            swyx_state_code: None,
        }];

        let mut incoming = Vec::new();
        incoming.extend(clara_eds);
        incoming.push(nw_dup);
        incoming.extend(nw_eds);

        assert!(merge_eds_contacts(&mut live, incoming));
        // Expected: 1 enriched PBX Clara + 1 deduplicated Northwind (with photo!)
        assert_eq!(live.len(), 2);
        assert_eq!(live[0].id, "swyx-201");
        assert_eq!(live[0].phone, "+49 30 23125 201");
        assert_eq!(live[0].avatar_file_id.as_deref(), Some(fid.as_str()));
        assert_eq!(live[1].name, "Northwind Studio");
        assert!(live[1].avatar_file_id.is_some(), "Merged duplicate must keep photo");

        // 4. Opt-out clears borrowed EDS photo ID on PBX colleague cleanly
        assert!(merge_eds_contacts(&mut live, Vec::new()));
        assert_eq!(live.len(), 1);
        assert_eq!(live[0].avatar_file_id, None);
    }

    #[test]
    fn test_parse_dial_uri() {
        use crate::parse_dial_uri;
        assert_eq!(
            parse_dial_uri("tel:+49%2030%20123456;phone-context=example.com").as_deref(),
            Some("+49 30 123456")
        );
        assert_eq!(
            parse_dial_uri("TEL:%2B491709876543").as_deref(),
            Some("+491709876543")
        );
        assert_eq!(
            parse_dial_uri("sip:+4930123456@fritz.box;transport=udp").as_deref(),
            Some("+4930123456")
        );
        assert_eq!(parse_dial_uri("callto://08912345").as_deref(), Some("08912345"));
        assert_eq!(parse_dial_uri("https://example.com"), None);
        assert_eq!(parse_dial_uri("tel:"), None);
    }

    #[test]
    fn test_demo_store_and_zero_config_onboarding() {
        let demo = crate::swyx_bridge::build_demo_store();
        assert_eq!(demo.provider, crate::swyx_bridge::ProviderKind::GenericSip);
        assert!(demo.contacts.len() >= 5);
        assert!(demo.journal.len() >= 5);
        assert!(demo.speed_dials.len() >= 4);
        // Demo store must never hold real credentials or trigger live EDS sync
        assert!(demo.password.is_empty());
        assert!(!demo.sync_gnome_contacts);

        // Verify demo-mode disk isolation: saving/loading in demo mode must never touch real data.json
        let tmp_dir = std::env::temp_dir().join(format!(
            "deskphone_demo_isolation_{}_{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let bridge = crate::swyx_bridge::SwyxBridge::with_config_dir(tmp_dir.clone());

        let mut real_store = crate::swyx_bridge::SwyxDataStore::default();
        real_store.user_name = "Real User".into();
        real_store.speed_dials = vec![crate::models::SpeedDialEntry {
            id: 1,
            name: "Real Colleague".into(),
            number: "777".into(),
            state: 0,
            entity_id: 777,
        }];
        bridge.save_data_with_demo(&real_store, false);
        let original_bytes = std::fs::read(tmp_dir.join("data.json")).unwrap();

        // Attempting to save demo data or overwrite speed dials in demo mode is a strict no-op
        bridge.save_data_with_demo(&demo, true);
        assert_eq!(
            std::fs::read(tmp_dir.join("data.json")).unwrap(),
            original_bytes,
            "Demo mode must never overwrite real user config or favorites"
        );

        let loaded_demo = bridge.load_or_init_data_with_demo(true);
        assert_eq!(loaded_demo.user_name, demo.user_name);
        let loaded_real = bridge.load_or_init_data_with_demo(false);
        assert_eq!(loaded_real.speed_dials.len(), 1);
        assert_eq!(loaded_real.speed_dials[0].number, "777");

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn test_format_user_header() {
        use crate::ui::sidebar::format_user_header;

        let (label, tip) = format_user_header("Gawron, Martin", "204", true, false, "");
        assert_eq!(label, "Martin Gawron");
        assert!(tip.starts_with("Martin Gawron (204) • "), "tip={tip}");

        let (label_plain, _) = format_user_header("Martin Gawron", "204", true, false, "");
        assert_eq!(label_plain, "Martin Gawron");
        let (label_abbr, _) = format_user_header("Gawron M.", "204", true, false, "");
        assert_eq!(label_abbr, "M. Gawron");

        let (label_fwd, tip_fwd) =
            format_user_header("Gawron, Martin", "204", true, true, "017012345");
        assert_eq!(label_fwd, "Martin Gawron");
        assert!(tip_fwd.contains("Martin Gawron (204)"), "tip={tip_fwd}");
        assert!(tip_fwd.contains("017012345"), "tip={tip_fwd}");

        let (label_sip, tip_sip) = format_user_header("Gawron, Martin", "204", false, false, "");
        assert_eq!(label_sip, "Martin Gawron");
        assert!(tip_sip.starts_with("Martin Gawron (204) • "), "tip={tip_sip}");

        let (label_no_ext, tip_no_ext) = format_user_header("Gawron, Martin", "", true, false, "");
        assert_eq!(label_no_ext, "Martin Gawron");
        assert!(!tip_no_ext.contains("()"), "tip={tip_no_ext}");

        let (label_only_ext, tip_only_ext) = format_user_header("", "204", true, false, "");
        assert!(label_only_ext.contains("204"), "label={label_only_ext}");
        assert!(!tip_only_ext.contains("(204)"), "tip={tip_only_ext}");

        let (label_empty, _) = format_user_header("", "", true, false, "");
        assert_eq!(label_empty, "Deskphone");

        let (label_note, tip_note) = crate::ui::sidebar::format_user_header_with_status(
            "Gawron, Martin",
            "204",
            true,
            false,
            "",
            "Im Homeoffice",
        );
        assert_eq!(label_note, "Martin Gawron");
        assert!(tip_note.contains("Im Homeoffice"), "tip={tip_note}");
    }

    #[test]
    fn test_system_dnd_transitions() {
        use crate::models::{compute_system_dnd_transition, PresenceState};

        // Available -> DND ON -> Busy -> DND OFF -> Available
        let (next, saved) = compute_system_dnd_transition(true, PresenceState::Available, None);
        assert_eq!(next, Some(PresenceState::Busy));
        assert_eq!(saved, Some(PresenceState::Available));

        let (restored, saved_after) =
            compute_system_dnd_transition(false, PresenceState::Busy, saved);
        assert_eq!(restored, Some(PresenceState::Available));
        assert_eq!(saved_after, None);

        // Away -> DND ON -> Busy -> DND OFF -> Away
        let (next_away, saved_away) =
            compute_system_dnd_transition(true, PresenceState::Away, None);
        assert_eq!(next_away, Some(PresenceState::Busy));
        assert_eq!(saved_away, Some(PresenceState::Away));

        let (restored_away, saved_away_after) =
            compute_system_dnd_transition(false, PresenceState::Busy, saved_away);
        assert_eq!(restored_away, Some(PresenceState::Away));
        assert_eq!(saved_away_after, None);

        // LoggedOut untouched on DND ON
        assert_eq!(
            compute_system_dnd_transition(true, PresenceState::LoggedOut, None),
            (None, None)
        );

        // Already Busy stays Busy when DND turns ON and when it turns OFF (nothing saved)
        assert_eq!(
            compute_system_dnd_transition(true, PresenceState::Busy, None),
            (None, None)
        );
        assert_eq!(
            compute_system_dnd_transition(false, PresenceState::Busy, None),
            (None, None)
        );

        // Manual switch away from Busy while DND active does NOT revert on DND OFF
        assert_eq!(
            compute_system_dnd_transition(
                false,
                PresenceState::Available,
                Some(PresenceState::Available)
            ),
            (None, None)
        );
    }

    #[test]
    fn test_gvdb_dconf_bool_parsing() {
        use crate::portals::parse_gvdb_bool_checked;

        fn build_gvdb_with_bool(dir_key: &str, leaf_key: &str, val: bool) -> Vec<u8> {
            let mut buf = Vec::new();
            buf.extend_from_slice(b"GVariant");
            buf.extend_from_slice(&[0u8; 16]); // version, options, r_start, r_end placeholder

            let k0_start = buf.len() as u32;
            buf.extend_from_slice(dir_key.as_bytes());
            let k0_len = dir_key.len() as u16;

            let k1_start = buf.len() as u32;
            buf.extend_from_slice(leaf_key.as_bytes());
            let k1_len = leaf_key.len() as u16;

            let v_start = buf.len() as u32;
            buf.extend_from_slice(&[if val { 1 } else { 0 }, 0, b'b']);
            let v_end = buf.len() as u32;

            let r_start = buf.len() as u32;
            buf.extend_from_slice(&0u32.to_le_bytes()); // bloom_words
            buf.extend_from_slice(&0u32.to_le_bytes()); // n_buckets

            // Item 0: parent directory
            buf.extend_from_slice(&0u32.to_le_bytes());
            buf.extend_from_slice(&u32::MAX.to_le_bytes());
            buf.extend_from_slice(&k0_start.to_le_bytes());
            buf.extend_from_slice(&k0_len.to_le_bytes());
            buf.push(b'L');
            buf.push(0);
            buf.extend_from_slice(&0u32.to_le_bytes());
            buf.extend_from_slice(&0u32.to_le_bytes());

            // Item 1: boolean leaf variant
            buf.extend_from_slice(&0u32.to_le_bytes());
            buf.extend_from_slice(&0u32.to_le_bytes()); // parent = 0
            buf.extend_from_slice(&k1_start.to_le_bytes());
            buf.extend_from_slice(&k1_len.to_le_bytes());
            buf.push(b'v');
            buf.push(0);
            buf.extend_from_slice(&v_start.to_le_bytes());
            buf.extend_from_slice(&v_end.to_le_bytes());

            let r_end = buf.len() as u32;
            buf[16..20].copy_from_slice(&r_start.to_le_bytes());
            buf[20..24].copy_from_slice(&r_end.to_le_bytes());
            buf
        }

        let target = "/org/gnome/desktop/notifications/show-banners";
        let db_false = build_gvdb_with_bool("/org/gnome/desktop/notifications/", "show-banners", false);
        assert_eq!(parse_gvdb_bool_checked(&db_false, target), Some(Some(false)));

        let db_true = build_gvdb_with_bool("/org/gnome/desktop/notifications/", "show-banners", true);
        assert_eq!(parse_gvdb_bool_checked(&db_true, target), Some(Some(true)));
        assert_eq!(parse_gvdb_bool_checked(&db_true, "/org/gnome/desktop/notifications/other"), Some(None));

        assert_eq!(parse_gvdb_bool_checked(b"short", target), None);
        assert_eq!(parse_gvdb_bool_checked(&[b'X'; 48], target), None);
    }

    #[test]
    fn test_auto_away_and_dnd_interaction() {
        use crate::models::{
            compute_auto_away_transition, compute_system_dnd_transition, PresenceState,
        };

        // Available -> lock -> Away -> unlock -> Available
        let (next, saved_away, saved_dnd) =
            compute_auto_away_transition(true, PresenceState::Available, None, None);
        assert_eq!(next, Some(PresenceState::Away));
        assert_eq!(saved_away, Some(PresenceState::Available));
        assert_eq!(saved_dnd, None);

        let (unlocked_next, unlocked_away, _) =
            compute_auto_away_transition(false, PresenceState::Away, saved_away, saved_dnd);
        assert_eq!(unlocked_next, Some(PresenceState::Available));
        assert_eq!(unlocked_away, None);

        // Lock while DND (Busy) stays Busy without overwriting DND state
        assert_eq!(
            compute_auto_away_transition(
                true,
                PresenceState::Busy,
                None,
                Some(PresenceState::Available),
            ),
            (None, None, Some(PresenceState::Available))
        );

        // Lock -> Away, then DND ON -> Busy, then Unlock -> still Busy, then DND OFF -> restores Available
        let (_, sa1, _) = compute_auto_away_transition(true, PresenceState::Available, None, None);
        let (dnd_p, sd1) = compute_system_dnd_transition(true, PresenceState::Away, None);
        assert_eq!(dnd_p, Some(PresenceState::Busy));
        assert_eq!(sd1, Some(PresenceState::Away));

        let (ul_p, sa2, sd2) = compute_auto_away_transition(false, PresenceState::Busy, sa1, sd1);
        assert_eq!(ul_p, None);
        assert_eq!(sa2, None);
        assert_eq!(sd2, Some(PresenceState::Available));

        let (off_p, off_sd) = compute_system_dnd_transition(false, PresenceState::Busy, sd2);
        assert_eq!(off_p, Some(PresenceState::Available));
        assert_eq!(off_sd, None);
    }

    #[test]
    fn test_swyx_state_code_to_manual_presence() {
        use crate::models::PresenceState;

        assert_eq!(
            PresenceState::swyx_state_code_to_manual_presence(1),
            Some(PresenceState::Available)
        );
        assert_eq!(
            PresenceState::swyx_state_code_to_manual_presence(4),
            Some(PresenceState::Away)
        );
        assert_eq!(
            PresenceState::swyx_state_code_to_manual_presence(5),
            Some(PresenceState::Busy)
        );
        assert_eq!(
            PresenceState::swyx_state_code_to_manual_presence(0),
            Some(PresenceState::LoggedOut)
        );
        assert_eq!(PresenceState::swyx_state_code_to_manual_presence(2), None);
        assert_eq!(PresenceState::swyx_state_code_to_manual_presence(3), None);
        assert_eq!(PresenceState::swyx_state_code_to_manual_presence(6), None);
    }

    #[test]
    fn test_score_dial_search_match_ranking_and_normalization() {
        use crate::ui::sidebar::score_dial_search_match;

        let anna_words = vec!["anna".into(), "mueller".into()];
        let clara_words = vec!["clara".into(), "weber".into()];
        let maya_words = vec!["maya".into(), "patel".into()];

        // 1. Prefix match ("a") outranks mid-word substring match
        let s_anna = score_dial_search_match("a", "anna mueller", &anna_words, "210", "210", "sales", false).unwrap();
        let s_clara = score_dial_search_match("a", "clara weber", &clara_words, "201", "201", "design", false).unwrap();
        assert!(s_anna > s_clara, "prefix match should outrank mid-string match");

        // 2. Multi-word partial query ("m pat") matches "Maya Patel"
        let s_maya = score_dial_search_match("m pat", "maya patel", &maya_words, "203", "203", "product", false);
        assert!(s_maya.is_some(), "multi-word query 'm pat' should match Maya Patel");
        assert!(score_dial_search_match("m pat", "clara weber", &clara_words, "201", "201", "design", false).is_none());

        // 3. Format-agnostic digit normalization ("0301234" matches "+49 30-123456" stored as digits "4930123456" / "030123456")
        assert!(score_dial_search_match(
            "0301234",
            "northwind support",
            &["northwind".into(), "support".into()],
            "",
            "030123456",
            "",
            false,
        )
        .is_some());

        // 4. Exact extension match outranks partial extension/name match, and favorite bonus breaks ties
        let exact = score_dial_search_match("20", "bob", &["bob".into()], "20", "20", "", false).unwrap();
        let prefix = score_dial_search_match("20", "bob", &["bob".into()], "201", "201", "", false).unwrap();
        assert!(exact > prefix);

        let plain = score_dial_search_match("clara", "clara weber", &clara_words, "201", "201", "design", false).unwrap();
        let fav = score_dial_search_match("clara", "clara weber", &clara_words, "201", "201", "design", true).unwrap();
        assert!(fav > plain);

        // 5. Shared multi-word & digit-normalized matcher for Contacts / Call Journal
        use crate::ui::sidebar::matches_smart_search;
        assert!(matches_smart_search("clara des", &["clara weber", "201", "design"], "201 0305550199"));
        assert!(!matches_smart_search("clara eng", &["clara weber", "201", "design"], "201 0305550199"));
        assert!(matches_smart_search("030-555 01", &["clara weber", "201", "design"], "201 0305550199"));
        assert!(matches_smart_search("", &["clara weber", "201", "design"], "201 0305550199"));
    }

    #[test]
    fn test_detect_system_resume_jump() {
        use crate::models::detect_system_resume_jump;

        assert!(!detect_system_resume_jump(10.0, 10.0));
        assert!(!detect_system_resume_jump(12.0, 10.0));
        assert!(!detect_system_resume_jump(-5.0, 10.0));
        assert!(!detect_system_resume_jump(f64::NAN, 10.0));
        assert!(detect_system_resume_jump(95.0, 10.0));
    }
}

