//! Freedesktop / GNOME Desktop Portals & Secret Service integration:
//! - Encrypted credential storage via `oo7` (GNOME Keyring / Flatpak Secret Portal)
//! - Background execution & status reporting via `ashpd` (`org.freedesktop.portal.Background`)
//! - Session lock / screensaver monitoring via `ashpd` (`org.freedesktop.portal.Inhibit`)
//! - Read-only host `dconf` GVDB lookup for GNOME Do Not Disturb (`show-banners`) inside Flatpak

use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

const KEYRING_APP_ID: &str = "com.martingawron.Deskphone";
const KEYRING_ITEM_LABEL: &str = "Deskphone SIP / PBX Account";

/// In-memory cache of `(server, user, password)` to avoid repeated D-Bus roundtrips
/// when `load_or_init_data` is called on background sync ticks.
fn password_cache() -> &'static Mutex<Option<(String, String, String)>> {
    static CACHE: OnceLock<Mutex<Option<(String, String, String)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

fn keyring_disabled() -> bool {
    cfg!(test) || std::env::var("DESKPHONE_DISABLE_KEYRING").as_deref() == Ok("1")
}

/// Persistent multi-threaded Tokio runtime shared across all portal and keyring calls
/// (`oo7` + `ashpd`) so `ashpd`'s process-wide D-Bus session connection never outlives its runtime.
fn portal_runtime() -> Option<&'static tokio::runtime::Runtime> {
    static PORTAL_RT: OnceLock<Option<tokio::runtime::Runtime>> = OnceLock::new();
    PORTAL_RT
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .thread_name("deskphone-portal")
                .build()
                .ok()
        })
        .as_ref()
}

/// Runs a short async keyring operation on the persistent portal Tokio runtime.
fn run_keyring_op<F, T>(fut: F) -> Option<T>
where
    F: std::future::Future<Output = Result<T, oo7::Error>> + Send + 'static,
    T: Send + 'static,
{
    if keyring_disabled() {
        return None;
    }
    let rt = portal_runtime()?;
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    rt.spawn(async move {
        let outcome = tokio::time::timeout(std::time::Duration::from_secs(5), fut).await;
        let _ = tx.send(outcome);
    });
    match rx.recv_timeout(std::time::Duration::from_secs(6)) {
        Ok(Ok(Ok(val))) => Some(val),
        Ok(Ok(Err(e))) => {
            eprintln!("[Deskphone] Keyring unavailable: {}", e);
            None
        }
        Ok(Err(_)) | Err(_) => {
            eprintln!("[Deskphone] Keyring operation timed out");
            None
        }
    }
}

/// Stores the account password encrypted in the GNOME Keyring / Flatpak Secret Portal.
/// Returns `true` if the secret was safely stored in the keyring.
pub fn store_password(server: &str, user: &str, password: &str) -> bool {
    if password.is_empty() {
        if let Ok(mut guard) = password_cache().lock() {
            *guard = Some((server.to_string(), user.to_string(), String::new()));
        }
        return false;
    }

    if let Ok(guard) = password_cache().lock() {
        if let Some((ref cs, ref cu, ref cp)) = *guard {
            if cs == server && cu == user && cp == password {
                return !keyring_disabled();
            }
        }
    }

    let srv = server.to_string();
    let usr = user.to_string();
    let pwd = password.to_string();
    let stored = run_keyring_op(async move {
        let keyring = oo7::Keyring::new().await?;
        let attrs = [
            ("app", KEYRING_APP_ID),
            ("server", srv.as_str()),
            ("user", usr.as_str()),
        ];
        keyring
            .create_item(KEYRING_ITEM_LABEL, &attrs, pwd.as_bytes(), true)
            .await?;
        Ok(())
    })
    .is_some();

    if stored {
        if let Ok(mut guard) = password_cache().lock() {
            *guard = Some((server.to_string(), user.to_string(), password.to_string()));
        }
    }
    stored
}

/// Retrieves the account password from the GNOME Keyring / Flatpak Secret Portal.
pub fn load_password(server: &str, user: &str) -> Option<String> {
    if let Ok(guard) = password_cache().lock() {
        if let Some((ref cs, ref cu, ref cp)) = *guard {
            if cs == server && cu == user && !cp.is_empty() {
                return Some(cp.clone());
            }
        }
    }

    let srv = server.to_string();
    let usr = user.to_string();
    let loaded = run_keyring_op(async move {
        let keyring = oo7::Keyring::new().await?;
        let _ = keyring.unlock().await;
        let mut items = keyring
            .search_items(&[
                ("app", KEYRING_APP_ID),
                ("server", srv.as_str()),
                ("user", usr.as_str()),
            ])
            .await?;
        if items.is_empty() {
            items = keyring.search_items(&[("app", KEYRING_APP_ID)]).await?;
        }
        if let Some(item) = items.into_iter().next() {
            if item.is_locked().await.unwrap_or(false) {
                let _ = item.unlock().await;
            }
            let secret = item.secret().await?;
            let text = String::from_utf8_lossy(secret.as_bytes()).to_string();
            Ok(Some(text))
        } else {
            Ok(None)
        }
    })
    .flatten();

    if let Some(ref pwd) = loaded {
        if let Ok(mut guard) = password_cache().lock() {
            *guard = Some((server.to_string(), user.to_string(), pwd.clone()));
        }
    }
    loaded
}

/// Requests native GNOME background execution permission via `org.freedesktop.portal.Background`
/// when running inside a Flatpak sandbox so GNOME Shell shows Deskphone in Quick Settings.
pub fn request_background_portal(
    runtime: &tokio::runtime::Runtime,
    reason: &str,
    mode: crate::swyx_bridge::AutostartMode,
) {
    let reason_str = reason.to_string();
    let rt = portal_runtime().unwrap_or(runtime);
    rt.spawn(async move {
        if !ashpd::is_sandboxed() {
            return;
        }
        let mut req_builder = ashpd::desktop::background::Background::request()
            .reason(reason_str.as_str())
            .auto_start(mode.is_enabled())
            .dbus_activatable(false);
        match mode {
            crate::swyx_bridge::AutostartMode::Background => {
                req_builder = req_builder.command(["deskphone", "--background"]);
            }
            crate::swyx_bridge::AutostartMode::Window => {
                req_builder = req_builder.command(["deskphone"]);
            }
            crate::swyx_bridge::AutostartMode::Off => {}
        }
        let res = req_builder.send().await;
        match res {
            Ok(req) => match req.response() {
                Ok(bg) => tracing::info!(
                    "XDG Background Portal: allowed={}, autostart={}",
                    bg.run_in_background(),
                    bg.auto_start()
                ),
                Err(e) => tracing::warn!("XDG Background Portal response error: {}", e),
            },
            Err(e) => tracing::warn!("XDG Background Portal unavailable: {}", e),
        }
    });
}

/// Configures automatic launch at desktop login (`Off`, `Background`, or `Window`):
/// uses `org.freedesktop.portal.Background` inside Flatpak and XDG autostart on host.
pub fn set_autostart_on_login(
    runtime: &tokio::runtime::Runtime,
    reason: &str,
    mode: crate::swyx_bridge::AutostartMode,
) {
    if ashpd::is_sandboxed() {
        request_background_portal(runtime, reason, mode);
        return;
    }
    if cfg!(test) {
        return;
    }
    let autostart_dir = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|h| PathBuf::from(h).join(".config"))
        })
        .map(|cfg| cfg.join("autostart"));
    let Some(dir) = autostart_dir else {
        return;
    };
    let desktop_path = dir.join("com.martingawron.Deskphone.desktop");
    let exec_line = match mode {
        crate::swyx_bridge::AutostartMode::Background => Some("deskphone --background"),
        crate::swyx_bridge::AutostartMode::Window => Some("deskphone"),
        crate::swyx_bridge::AutostartMode::Off => None,
    };
    if let Some(exec_cmd) = exec_line {
        if std::fs::create_dir_all(&dir).is_ok() {
            let desktop = format!(
                "[Desktop Entry]\nType=Application\nName=Deskphone\nComment=Make and receive SIP and PBX phone calls\nExec={exec_cmd}\nIcon=com.martingawron.Deskphone\nTerminal=false\nCategories=GNOME;GTK;Network;Telephony;\nX-GNOME-Autostart-enabled=true\n"
            );
            let _ = std::fs::write(desktop_path, desktop);
        }
    } else {
        let _ = std::fs::remove_file(desktop_path);
    }
}

/// Updates the status text shown for Deskphone in GNOME Shell's Quick Settings → Background Apps.
pub fn set_background_status(runtime: &tokio::runtime::Runtime, status: &str) {
    let msg = status.to_string();
    let rt = portal_runtime().unwrap_or(runtime);
    rt.spawn(async move {
        if !ashpd::is_sandboxed() {
            return;
        }
        if let Ok(proxy) = ashpd::desktop::background::BackgroundProxy::new().await {
            let opts = ashpd::desktop::background::SetStatusOptions::default().set_message(msg.as_str());
            if let Err(e) = proxy.set_status(opts).await {
                tracing::debug!("XDG Background Portal SetStatus note: {}", e);
            }
        }
    });
}

/// Returns the path to the user's host `dconf` database (`~/.config/dconf/user`)
/// when mounted inside Flatpak (`--filesystem=xdg-config/dconf:ro`) or on host.
pub fn host_dconf_user_path() -> Option<PathBuf> {
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
        if !xdg.is_empty() {
            let p = PathBuf::from(xdg).join("dconf/user");
            if p.is_file() {
                return Some(p);
            }
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        if !home.is_empty() {
            let p = PathBuf::from(home).join(".config/dconf/user");
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

fn read_u32(data: &[u8], off: usize, big_endian: bool) -> Option<u32> {
    let bytes: [u8; 4] = data.get(off..off.checked_add(4)?)?.try_into().ok()?;
    Some(if big_endian {
        u32::from_be_bytes(bytes)
    } else {
        u32::from_le_bytes(bytes)
    })
}

fn read_u16(data: &[u8], off: usize, big_endian: bool) -> Option<u16> {
    let bytes: [u8; 2] = data.get(off..off.checked_add(2)?)?.try_into().ok()?;
    Some(if big_endian {
        u16::from_be_bytes(bytes)
    } else {
        u16::from_le_bytes(bytes)
    })
}

/// Parses a read-only GVDB `dconf` file and looks up a boolean key (e.g.
/// `"/org/gnome/desktop/notifications/show-banners"`).
///
/// Returns:
/// - `Some(Some(val))` if the GVDB is valid and the boolean key is stored
/// - `Some(None)` if the GVDB is valid and the key is absent (schema default applies)
/// - `None` if `data` is not a valid / well-formed GVDB file
pub fn parse_gvdb_bool_checked(data: &[u8], target_key: &str) -> Option<Option<bool>> {
    if data.len() < 24 {
        return None;
    }
    let big_endian = match &data[0..8] {
        b"GVariant" => false,
        b"tnairaVG" => true,
        _ => return None,
    };

    let r_start = read_u32(data, 16, big_endian)? as usize;
    let r_end = read_u32(data, 20, big_endian)? as usize;
    if r_start < 24 || r_end > data.len() || r_start.checked_add(8)? > r_end {
        return None;
    }

    let bloom_words = read_u32(data, r_start, big_endian)?;
    let n_buckets = read_u32(data, r_start + 4, big_endian)? as usize;
    let bloom_size = (bloom_words & ((1u32 << 27) - 1)) as usize;

    let items_off = r_start
        .checked_add(8)?
        .checked_add(bloom_size.checked_mul(4)?)?
        .checked_add(n_buckets.checked_mul(4)?)?;
    if items_off > r_end || (r_end - items_off) % 24 != 0 {
        return None;
    }
    let n_items = (r_end - items_off) / 24;

    let read_item = |idx: usize| -> Option<(u32, &str, u8, usize, usize)> {
        let off = items_off.checked_add(idx.checked_mul(24)?)?;
        let parent = read_u32(data, off + 4, big_endian)?;
        let k_start = read_u32(data, off + 8, big_endian)? as usize;
        let k_size = read_u16(data, off + 12, big_endian)? as usize;
        let typ = *data.get(off + 14)?;
        let v_start = read_u32(data, off + 16, big_endian)? as usize;
        let v_end = read_u32(data, off + 20, big_endian)? as usize;
        let k_end = k_start.checked_add(k_size)?;
        let seg = std::str::from_utf8(data.get(k_start..k_end)?).ok()?;
        Some((parent, seg, typ, v_start, v_end))
    };

    for idx in 0..n_items {
        let item_off = items_off + idx * 24;
        if data.get(item_off + 14).copied() != Some(b'v') {
            continue;
        }
        let (mut parent, leaf_seg, _, v_start, v_end) = read_item(idx)?;
        if !target_key.ends_with(leaf_seg) {
            continue;
        }

        let mut segs: Vec<&str> = Vec::with_capacity(8);
        segs.push(leaf_seg);
        let mut depth = 0usize;
        while parent != u32::MAX {
            depth += 1;
            if depth > 64 {
                return None;
            }
            let p_idx = parent as usize;
            if p_idx >= n_items {
                return None;
            }
            let (next_parent, p_seg, _, _, _) = read_item(p_idx)?;
            segs.push(p_seg);
            parent = next_parent;
        }

        let total_len: usize = segs.iter().map(|s| s.len()).sum();
        if total_len != target_key.len() {
            continue;
        }
        let mut full_key = String::with_capacity(total_len);
        for seg in segs.iter().rev() {
            full_key.push_str(seg);
        }
        if full_key == target_key {
            if v_start > v_end || v_end > data.len() {
                return None;
            }
            let val = &data[v_start..v_end];
            if val.len() == 3 && val[1] == 0 && val[2] == b'b' {
                return Some(Some(val[0] != 0));
            }
            return Some(None);
        }
    }

    Some(None)
}

/// Reads GNOME's "Do Not Disturb" state directly from the host `dconf` database
/// (`show-banners == false` -> DND active `Some(true)`).
pub fn read_system_dnd_from_dconf() -> Option<bool> {
    let path = host_dconf_user_path()?;
    let bytes = std::fs::read(path).ok()?;
    match parse_gvdb_bool_checked(&bytes, "/org/gnome/desktop/notifications/show-banners")? {
        Some(show_banners) => Some(!show_banners),
        None => Some(false),
    }
}

/// Monitors desktop screen lock / screensaver transitions inside and outside Flatpak
/// via `org.freedesktop.portal.Inhibit::CreateMonitor` (`screensaver-active`).
pub fn spawn_screensaver_monitor(runtime: &tokio::runtime::Runtime) -> async_channel::Receiver<bool> {
    let (tx, rx) = async_channel::unbounded();
    let rt = portal_runtime().unwrap_or(runtime);
    rt.spawn(async move {
        use ashpd::desktop::inhibit::{CreateMonitorOptions, InhibitProxy, SessionState};
        use zbus::export::futures_core::Stream;

        let Ok(proxy) = InhibitProxy::new().await else {
            if ashpd::is_sandboxed() {
                tracing::warn!("XDG Inhibit Portal unavailable");
            } else {
                tracing::debug!("XDG Inhibit Portal unavailable");
            }
            return;
        };
        let Ok(stream) = proxy.receive_state_changed().await else {
            if ashpd::is_sandboxed() {
                tracing::warn!("XDG Inhibit Portal StateChanged signal unavailable");
            } else {
                tracing::debug!("XDG Inhibit Portal StateChanged signal unavailable");
            }
            return;
        };
        let session = match proxy
            .create_monitor(None, CreateMonitorOptions::default())
            .await
        {
            Ok(session) => session,
            Err(e) => {
                if ashpd::is_sandboxed() {
                    tracing::warn!("XDG Inhibit Portal CreateMonitor failed: {}", e);
                } else {
                    tracing::debug!("XDG Inhibit Portal CreateMonitor failed: {}", e);
                }
                return;
            }
        };
        tracing::info!("XDG Inhibit Portal: screensaver monitor active");

        let mut stream = std::pin::pin!(stream);
        let mut last_locked: Option<bool> = None;
        while let Some(state) = std::future::poll_fn(|cx| stream.as_mut().poll_next(cx)).await {
            if state.session_state() == SessionState::QueryEnd {
                let _ = proxy.query_end_response(&session).await;
            }
            let locked = state.screensaver_active();
            if last_locked != Some(locked) {
                last_locked = Some(locked);
                if tx.send(locked).await.is_err() {
                    break;
                }
            }
        }
        let _ = session.close().await;
    });
    rx
}
