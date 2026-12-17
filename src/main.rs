mod engine_bridge;
mod gnome_contacts;
mod i18n;
mod models;
mod portals;
mod safety;
mod swyx_bridge;
pub mod tray;
mod ui;

use std::sync::atomic::{AtomicBool, Ordering};
use libadwaita::prelude::*;
use libadwaita as adw;

pub const APP_ID: &str = "com.martingawron.Deskphone";

static DEMO_MODE: AtomicBool = AtomicBool::new(false);
static START_IN_BACKGROUND: AtomicBool = AtomicBool::new(false);

/// Returns `true` when Deskphone was launched with `--demo` or `DESKPHONE_DEMO=1`
/// for offline showcase/review without touching real user configuration or networks.
pub fn is_demo_mode() -> bool {
    DEMO_MODE.load(Ordering::Relaxed) || std::env::var_os("DESKPHONE_DEMO").is_some()
}

/// Extracts a clean dialable number or user target from `tel:`, `callto:`, or `sip:` URIs.
pub fn parse_dial_uri(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    let body = if lower.starts_with("tel:") {
        &trimmed[4..]
    } else if lower.starts_with("callto:") {
        &trimmed[7..]
    } else if lower.starts_with("sip:") {
        &trimmed[4..]
    } else if lower.starts_with("sips:") {
        &trimmed[5..]
    } else {
        return None;
    };

    // Strip URI parameters (e.g. ";phone-context=..." or ";transport=udp") and leading slashes
    let body = body.trim_start_matches('/');
    let without_params = body.split(';').next().unwrap_or(body);
    let user_part = without_params.split('@').next().unwrap_or(without_params);

    // Lightweight percent-decoding for common sequences (%20, %2B, %23, %2A)
    let mut decoded = String::with_capacity(user_part.len());
    let bytes = user_part.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex_str) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(byte) = u8::from_str_radix(hex_str, 16) {
                    decoded.push(byte as char);
                    i += 3;
                    continue;
                }
            }
        }
        decoded.push(bytes[i] as char);
        i += 1;
    }

    let cleaned: String = decoded
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | ' ' | '*' | '#' | '.' | '_'))
        .collect();
    let cleaned = cleaned.trim().to_string();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

fn main() {
    let raw_args: Vec<String> = std::env::args().collect();
    let demo_requested = raw_args.iter().any(|a| a == "--demo")
        || std::env::var_os("DESKPHONE_DEMO").is_some();
    let debug_requested = raw_args.iter().any(|a| a == "--debug")
        || std::env::var_os("DESKPHONE_DEBUG").is_some();
    let background_requested = raw_args.iter().any(|a| a == "--background");
    let non_unique = demo_requested
        || raw_args.iter().any(|a| a == "--new-instance")
        || std::env::var_os("DESKPHONE_NON_UNIQUE").is_some();
    if demo_requested {
        DEMO_MODE.store(true, Ordering::Relaxed);
    }
    if background_requested {
        START_IN_BACKGROUND.store(true, Ordering::Relaxed);
    }
    let filtered_args: Vec<String> = raw_args
        .into_iter()
        .filter(|a| a != "--demo" && a != "--debug" && a != "--new-instance" && a != "--background")
        .collect();

    init_logging(debug_requested);
    i18n::init_i18n();

    adw::glib::set_prgname(Some(APP_ID));
    adw::glib::set_application_name("Deskphone");

    let mut flags = adw::gio::ApplicationFlags::HANDLES_OPEN;
    if non_unique {
        // Allow running `--demo` or `--new-instance` alongside an active Deskphone instance
        flags |= adw::gio::ApplicationFlags::NON_UNIQUE;
    }

    let app = adw::Application::builder()
        .application_id(APP_ID)
        .flags(flags)
        .build();

    app.connect_activate(build_ui);
    app.connect_open(|app, files, _hint| {
        build_ui(app);
        for file in files {
            let uri = file.uri();
            if let Some(number) = parse_dial_uri(&uri) {
                if let Some(win) = app.active_window().or_else(|| app.windows().into_iter().next()) {
                    win.set_visible(true);
                    win.present();
                    let _ = gtk4::prelude::WidgetExt::activate_action(
                        &win,
                        "win.prefill-number",
                        Some(&number.to_variant()),
                    );
                }
                break;
            }
        }
    });
    app.run_with_args(&filtered_args);
}

/// Logging: writes to `~/.cache/deskphone/deskphone.log` (and stdout when launched from a
/// terminal). Defaults to `info`; pass `--debug`, `DESKPHONE_DEBUG=1`, or `RUST_LOG=debug`
/// for verbose SIP/REST tracing.
fn init_logging(debug_enabled: bool) {
    use std::io::{IsTerminal, Write};
    use std::sync::{Arc, Mutex};

    struct TeeWriter {
        file: Option<Arc<Mutex<std::fs::File>>>,
        to_stdout: bool,
    }

    impl Write for TeeWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            if let Some(ref f) = self.file {
                if let Ok(mut guard) = f.lock() {
                    let _ = guard.write_all(buf);
                }
            }
            if self.to_stdout {
                let _ = std::io::stdout().write_all(buf);
            }
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            if let Some(ref f) = self.file {
                if let Ok(mut guard) = f.lock() {
                    let _ = guard.flush();
                }
            }
            if self.to_stdout {
                let _ = std::io::stdout().flush();
            }
            Ok(())
        }
    }

    let filter = tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        if debug_enabled {
            tracing_subscriber::EnvFilter::new("info,deskphone_core=debug,deskphone=debug")
        } else {
            tracing_subscriber::EnvFilter::new("info")
        }
    });

    let file = {
        let dir = adw::glib::user_cache_dir().join("deskphone");
        let log_path = dir.join("deskphone.log");
        let _ = std::fs::create_dir_all(&dir);
        if log_path.exists() {
            let _ = std::fs::rename(&log_path, dir.join("deskphone.prev.log"));
        }
        std::fs::File::create(&log_path)
            .ok()
            .map(|f| Arc::new(Mutex::new(f)))
    };

    let to_stdout = std::io::stdout().is_terminal();
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(false)
        .with_writer(move || TeeWriter {
            file: file.clone(),
            to_stdout,
        })
        .try_init();
}

fn build_ui(app: &adw::Application) {
    if let Some(win) = app.active_window().or_else(|| app.windows().into_iter().next()) {
        win.set_visible(true);
        win.present();
        return;
    }

    app.set_accels_for_action("win.quit", &["<Primary>q"]);

    let style_manager = adw::StyleManager::default();
    style_manager.set_color_scheme(adw::ColorScheme::Default);

    let main_window = ui::window::MainWindow::new(app);
    let start_hidden = START_IN_BACKGROUND.swap(false, Ordering::Relaxed) && !is_demo_mode();
    if start_hidden && !main_window.is_unconfigured {
        main_window.window.set_visible(false);
    } else {
        main_window.window.present();
    }

    // Automated deterministic Light & Dark showcase capture (only when `--demo` + `DESKPHONE_CAPTURE_DIR`)
    if is_demo_mode() {
        if let Ok(capture_dir) = std::env::var("DESKPHONE_CAPTURE_DIR") {
            let win = main_window.window.clone();
            let app_cap = app.clone();
            let sm = style_manager.clone();
            // Optional overrides: DESKPHONE_CAPTURE_SIZE=WIDTHxHEIGHT, DESKPHONE_CAPTURE_VIEW=call|contacts,
            // DESKPHONE_CAPTURE_SCALE=2, DESKPHONE_CAPTURE_REEL=1, DESKPHONE_CAPTURE_THEME=light|dark
            let (cap_w, cap_h) = std::env::var("DESKPHONE_CAPTURE_SIZE")
                .ok()
                .and_then(|s| {
                    let (w, h) = s.split_once('x')?;
                    Some((w.trim().parse::<i32>().ok()?, h.trim().parse::<i32>().ok()?))
                })
                .unwrap_or((680, 530));
            let cap_scale = std::env::var("DESKPHONE_CAPTURE_SCALE")
                .ok()
                .and_then(|s| s.trim().parse::<f32>().ok())
                .filter(|&v| (1.0..=3.0).contains(&v))
                .unwrap_or(2.0);
            win.set_default_size(cap_w, cap_h);
            if let Some(child) = win.child() {
                child.set_can_target(false);
            }

            let capture_frame = move |w: &adw::ApplicationWindow, path: &std::path::Path| {
                use gtk4::prelude::*;
                let paintable = gtk4::WidgetPaintable::new(Some(w));
                let width = paintable.intrinsic_width().max(w.width()) as f64;
                let height = paintable.intrinsic_height().max(w.height()) as f64;
                if width > 0.0 && height > 0.0 {
                    let snapshot = gtk4::Snapshot::new();
                    snapshot.scale(cap_scale, cap_scale);
                    // Clip cleanly to Libadwaita 1.8's 15px window radius so outer corners
                    // are 100% transparent without clipped drop-shadow wedges.
                    let logical_bounds = gtk4::graphene::Rect::new(0.0, 0.0, width as f32, height as f32);
                    let rounded = gtk4::gsk::RoundedRect::from_rect(logical_bounds, 15.0);
                    snapshot.push_rounded_clip(&rounded);
                    paintable.snapshot(&snapshot, width, height);
                    snapshot.pop();
                    if let Some(node) = snapshot.to_node() {
                        if let Some(renderer) = w.renderer() {
                            let render_bounds = gtk4::graphene::Rect::new(
                                0.0,
                                0.0,
                                (width as f32) * cap_scale,
                                (height as f32) * cap_scale,
                            );
                            let tex = renderer.render_texture(&node, Some(&render_bounds));
                            let _ = tex.save_to_png(path);
                        }
                    }
                }
            };

            let dir = std::path::PathBuf::from(capture_dir);
            let _ = std::fs::create_dir_all(&dir);

            if std::env::var("DESKPHONE_CAPTURE_REEL").as_deref() == Ok("1") {
                let is_dark = std::env::var("DESKPHONE_CAPTURE_THEME").as_deref() == Ok("dark");
                sm.set_color_scheme(if is_dark {
                    adw::ColorScheme::ForceDark
                } else {
                    adw::ColorScheme::ForceLight
                });
                main_window.dial_entry.set_text("");
                (main_window.show_demo_journal)();

                let steps: Vec<(u64, &'static str, Box<dyn Fn(&ui::window::MainWindow)>)> = vec![
                    (550, "01_journal.png", Box::new(|mw| {
                        (mw.dismiss_demo_autocomplete)();
                        mw.dial_entry.set_text("");
                        (mw.show_demo_journal)();
                        gtk4::prelude::GtkWindowExt::set_focus(&mw.window, gtk4::Widget::NONE);
                        mw.window.set_focus_visible(false);
                    })),
                    (420, "02_contacts.png", Box::new(|mw| {
                        (mw.show_demo_contacts)();
                    })),
                    (280, "03_dial_1.png", Box::new(|mw| {
                        (mw.type_demo_dial)("2");
                        mw.window.set_focus_visible(false);
                    })),
                    (260, "04_dial_2.png", Box::new(|mw| {
                        (mw.type_demo_dial)("20");
                        mw.window.set_focus_visible(false);
                    })),
                    (245, "05a_dial_morph.png", Box::new(|mw| {
                        (mw.type_demo_dial)("201");
                        mw.window.set_focus_visible(false);
                    })),
                    (200, "05_dial_3.png", Box::new(|_| {})),
                    (450, "06_call_1.png", Box::new(|mw| {
                        (mw.dismiss_demo_autocomplete)();
                        mw.dial_entry.set_text("");
                        gtk4::prelude::GtkWindowExt::set_focus(&mw.window, gtk4::Widget::NONE);
                        mw.window.set_focus_visible(false);
                        (mw.show_demo_call)();
                        (mw.set_demo_call_timer)("00:01");
                    })),
                    (450, "07_incoming_2.png", Box::new(|mw| {
                        (mw.set_demo_call_timer)("00:02");
                        (mw.trigger_demo_incoming)();
                    })),
                    (480, "08_two_calls.png", Box::new(|mw| {
                        (mw.trigger_demo_answer)();
                        (mw.set_demo_call_timer)("00:01");
                    })),
                    (480, "09_incoming_3.png", Box::new(|mw| {
                        (mw.trigger_demo_incoming)();
                    })),
                    (480, "10_three_calls.png", Box::new(|mw| {
                        (mw.trigger_demo_answer)();
                        (mw.set_demo_call_timer)("00:01");
                    })),
                    (650, "11_merged.png", Box::new(|mw| {
                        (mw.trigger_demo_merge)();
                    })),
                    (850, "12_contacts_bar.png", Box::new(|mw| {
                        (mw.show_demo_contacts)();
                    })),
                    (850, "13_journal_bar.png", Box::new(|mw| {
                        (mw.show_demo_journal)();
                    })),
                    (1100, "14_ended_journal.png", Box::new(|mw| {
                        (mw.trigger_demo_hangup)();
                        gtk4::prelude::GtkWindowExt::set_focus(&mw.window, gtk4::Widget::NONE);
                        mw.window.set_focus_visible(false);
                    })),
                ];

                fn schedule_reel_step(
                    idx: usize,
                    steps: std::rc::Rc<Vec<(u64, &'static str, Box<dyn Fn(&ui::window::MainWindow)>)>>,
                    mw: std::rc::Rc<ui::window::MainWindow>,
                    dir: std::path::PathBuf,
                    app: adw::Application,
                    capture: std::rc::Rc<dyn Fn(&adw::ApplicationWindow, &std::path::Path)>,
                ) {
                    let Some((delay_ms, filename, action)) = steps.get(idx) else {
                        app.quit();
                        return;
                    };
                    action(&mw);
                    let mw_next = mw.clone();
                    let steps_next = steps.clone();
                    let dir_next = dir.clone();
                    let filename = *filename;
                    let delay = *delay_ms;
                    adw::glib::timeout_add_local_once(
                        std::time::Duration::from_millis(delay),
                        move || {
                            capture(&mw_next.window, &dir_next.join(filename));
                            schedule_reel_step(idx + 1, steps_next, mw_next, dir_next, app, capture);
                        },
                    );
                }

                schedule_reel_step(
                    0,
                    std::rc::Rc::new(steps),
                    std::rc::Rc::new(main_window),
                    dir,
                    app_cap,
                    std::rc::Rc::new(capture_frame),
                );
                return;
            }

            if std::env::var("DESKPHONE_CAPTURE_ADAPTIVE").as_deref() == Ok("1") {
                let is_dark = std::env::var("DESKPHONE_CAPTURE_THEME").as_deref() == Ok("dark");
                sm.set_color_scheme(if is_dark {
                    adw::ColorScheme::ForceDark
                } else {
                    adw::ColorScheme::ForceLight
                });
                main_window.dial_entry.set_text("");
                (main_window.show_demo_journal)();
                gtk4::prelude::GtkWindowExt::set_focus(&main_window.window, gtk4::Widget::NONE);
                main_window.window.set_focus_visible(false);

                fn schedule_adaptive_step(
                    idx: i32,
                    mw: std::rc::Rc<ui::window::MainWindow>,
                    dir: std::path::PathBuf,
                    app: adw::Application,
                    capture: std::rc::Rc<dyn Fn(&adw::ApplicationWindow, &std::path::Path)>,
                ) {
                    if idx > 30 {
                        app.quit();
                        return;
                    }
                    let w = 360 + idx * 20;
                    gtk4::prelude::WidgetExt::set_size_request(&mw.window, w, 540);
                    mw.window.set_default_size(w, 540);
                    let delay = if idx == 0 { 550 } else { 140 };
                    let mw_next = mw.clone();
                    let dir_next = dir.clone();
                    adw::glib::timeout_add_local_once(
                        std::time::Duration::from_millis(delay),
                        move || {
                            capture(&mw_next.window, &dir_next.join(format!("w_{idx:02}.png")));
                            schedule_adaptive_step(idx + 1, mw_next, dir_next, app, capture);
                        },
                    );
                }

                schedule_adaptive_step(
                    0,
                    std::rc::Rc::new(main_window),
                    dir,
                    app_cap,
                    std::rc::Rc::new(capture_frame),
                );
                return;
            }

            main_window.dial_entry.set_text("+49 30 23125 100");
            let file_prefix = match std::env::var("DESKPHONE_CAPTURE_VIEW").as_deref() {
                Ok("wide") => "deskphone-wide",
                Ok("compact") => "deskphone-compact",
                Ok("mobile-journal") => "deskphone-mobile-journal",
                Ok("mobile-call") => {
                    (main_window.show_demo_multicall)();
                    "deskphone-mobile-call"
                }
                Ok("incoming") => {
                    (main_window.trigger_demo_incoming)();
                    "deskphone-incoming"
                }
                Ok("call") => {
                    (main_window.show_demo_multicall)();
                    "deskphone-call"
                }
                Ok("contacts") => {
                    (main_window.show_demo_contacts)();
                    "deskphone-contacts"
                }
                _ => "deskphone",
            };
            sm.set_color_scheme(adw::ColorScheme::ForceLight);

            adw::glib::timeout_add_local_once(std::time::Duration::from_millis(550), move || {
                capture_frame(&win, &dir.join(format!("{file_prefix}-light.png")));
                sm.set_color_scheme(adw::ColorScheme::ForceDark);
                let win2 = win.clone();
                let dir2 = dir.clone();
                let app2 = app_cap.clone();
                adw::glib::timeout_add_local_once(std::time::Duration::from_millis(450), move || {
                    capture_frame(&win2, &dir2.join(format!("{file_prefix}-dark.png")));
                    app2.quit();
                });
            });
        }
    }
}
