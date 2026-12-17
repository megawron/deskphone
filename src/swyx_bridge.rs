use std::fs;
use std::path::{Path, PathBuf};
use serde::{Deserialize, Serialize};

use crate::models::{CallJournalEntry, Contact};
use crate::safety::{SafetyError, SafetyGate};

/// Feature flags exposed by the active phone system provider so provider-exclusive UI
/// (such as SwyxWare chat, server-side call forwarding, live BLF presence, or server avatars)
/// stays cleanly hidden when using Standard SIP or Asterisk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderCapabilities {
    pub chat: bool,
    pub call_forwarding: bool,
    pub pbx_presence: bool,
    pub voicemail_list: bool,
    pub server_avatar: bool,
    pub group_pickup: bool,
}

/// Supported telephony providers / PBX protocols
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProviderKind {
    Auto,
    GenericSip,
    Swyx,
    Asterisk,
}

impl Default for ProviderKind {
    fn default() -> Self {
        // Backwards compatible with legacy Deskphone configs that lack a `provider` field
        Self::Swyx
    }
}

impl ProviderKind {
    pub fn index(&self) -> u32 {
        match self {
            Self::Auto => 0,
            Self::GenericSip => 1,
            Self::Swyx => 2,
            Self::Asterisk => 3,
        }
    }

    pub fn from_index(idx: u32) -> Self {
        match idx {
            0 => Self::Auto,
            1 => Self::GenericSip,
            2 => Self::Swyx,
            3 => Self::Asterisk,
            _ => Self::Auto,
        }
    }

    pub fn capabilities(&self) -> ProviderCapabilities {
        match self {
            Self::Swyx => ProviderCapabilities {
                chat: true,
                call_forwarding: true,
                pbx_presence: true,
                voicemail_list: true,
                server_avatar: true,
                group_pickup: true,
            },
            Self::Asterisk => ProviderCapabilities {
                chat: false,
                call_forwarding: false,
                pbx_presence: false,
                voicemail_list: false,
                server_avatar: false,
                group_pickup: true,
            },
            Self::GenericSip | Self::Auto => ProviderCapabilities {
                chat: false,
                call_forwarding: false,
                pbx_presence: false,
                voicemail_list: false,
                server_avatar: false,
                group_pickup: false,
            },
        }
    }

    pub fn supports_server_avatar(&self) -> bool {
        self.capabilities().server_avatar
    }
}

/// Preferred SIP signaling transport (persisted in `data.json`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SipTransportPref {
    #[default]
    Auto,
    Udp,
    Tcp,
    Tls,
}

impl SipTransportPref {
    pub fn index(&self) -> u32 {
        match self {
            Self::Auto => 0,
            Self::Udp => 1,
            Self::Tcp => 2,
            Self::Tls => 3,
        }
    }

    pub fn from_index(idx: u32) -> Self {
        match idx {
            0 => Self::Auto,
            1 => Self::Udp,
            2 => Self::Tcp,
            3 => Self::Tls,
            _ => Self::Auto,
        }
    }
}

/// Preferred SDES-SRTP media encryption mode (persisted in `data.json`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SrtpPref {
    #[default]
    Auto,
    Off,
    Required,
}

impl SrtpPref {
    pub fn index(&self) -> u32 {
        match self {
            Self::Auto => 0,
            Self::Off => 1,
            Self::Required => 2,
        }
    }

    pub fn from_index(idx: u32) -> Self {
        match idx {
            0 => Self::Auto,
            1 => Self::Off,
            2 => Self::Required,
            _ => Self::Auto,
        }
    }

    pub fn to_core(&self) -> deskphone_core::SrtpMode {
        match self {
            Self::Auto => deskphone_core::SrtpMode::Optional,
            Self::Off => deskphone_core::SrtpMode::Disabled,
            Self::Required => deskphone_core::SrtpMode::Required,
        }
    }
}

/// How Deskphone launches automatically when signing in to the desktop session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub enum AutostartMode {
    #[default]
    Off,
    Background,
    Window,
}

impl AutostartMode {
    pub fn index(&self) -> u32 {
        match self {
            Self::Off => 0,
            Self::Background => 1,
            Self::Window => 2,
        }
    }

    pub fn from_index(idx: u32) -> Self {
        match idx {
            0 => Self::Off,
            1 => Self::Background,
            2 => Self::Window,
            _ => Self::Off,
        }
    }

    pub fn is_enabled(&self) -> bool {
        !matches!(self, Self::Off)
    }
}

impl<'de> Deserialize<'de> for AutostartMode {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum RawAutostart {
            Bool(bool),
            Str(String),
        }

        match RawAutostart::deserialize(deserializer)? {
            RawAutostart::Bool(true) => Ok(Self::Background),
            RawAutostart::Bool(false) => Ok(Self::Off),
            RawAutostart::Str(s) => match s.trim().to_ascii_lowercase().as_str() {
                "background" => Ok(Self::Background),
                "window" => Ok(Self::Window),
                _ => Ok(Self::Off),
            },
        }
    }
}

/// Data container stored in ~/.config/deskphone/data.json for persistence
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SwyxDataStore {
    #[serde(default)]
    pub provider: ProviderKind,
    #[serde(default)]
    pub sip_transport: SipTransportPref,
    #[serde(default)]
    pub srtp_mode: SrtpPref,
    #[serde(default = "default_sip_port")]
    pub sip_port: u16,
    #[serde(default)]
    pub sip_realm: String,
    #[serde(default)]
    pub auth_username: String,
    #[serde(default)]
    pub outbound_proxy: String,
    #[serde(default)]
    pub stun_server: String,
    #[serde(default)]
    pub server_ip: String,
    #[serde(default)]
    pub user_name: String,
    #[serde(default)]
    pub extension: String,
    #[serde(default)]
    pub site_id: i64,
    #[serde(default)]
    pub user_id: i64,
    #[serde(default)]
    pub passive_mode: bool,
    #[serde(default)]
    pub contacts: Vec<Contact>,
    #[serde(default)]
    pub journal: Vec<CallJournalEntry>,
    #[serde(default)]
    pub speed_dials: Vec<crate::models::SpeedDialEntry>,
    #[serde(default)]
    pub forward_number: String,
    #[serde(default)]
    pub forward_enabled: bool,
    #[serde(default)]
    pub password: String,
    #[serde(default)]
    pub seen_call_ids: Vec<String>,
    #[serde(default = "default_pickup_prefix")]
    pub pickup_prefix: String,
    #[serde(default = "default_background_on_close")]
    pub background_on_close: bool,
    #[serde(default = "default_audio_device")]
    pub audio_output_device: String,
    #[serde(default = "default_audio_device")]
    pub audio_input_device: String,
    #[serde(default = "default_audio_device")]
    pub audio_ring_device: String,
    #[serde(default)]
    pub ringtone_muted: bool,
    #[serde(default = "default_ringtone_volume")]
    pub ringtone_volume: u8,
    #[serde(default)]
    pub voicemail_number: String,
    #[serde(default = "default_background_on_close")]
    pub show_hotkeys_sidebar: bool,
    #[serde(default = "default_background_on_close")]
    pub show_dialpad: bool,
    #[serde(default = "default_background_on_close")]
    pub sync_gnome_contacts: bool,
    #[serde(default)]
    pub autostart_on_login: AutostartMode,
    #[serde(default)]
    pub status_text: String,
    #[serde(default = "default_window_width")]
    pub window_width: i32,
    #[serde(default = "default_window_height")]
    pub window_height: i32,
    #[serde(default)]
    pub window_maximized: bool,
}

fn default_sip_port() -> u16 {
    5060
}

fn default_pickup_prefix() -> String {
    "*8".to_string()
}

fn default_background_on_close() -> bool {
    true
}

fn default_audio_device() -> String {
    "default".to_string()
}

fn default_ringtone_volume() -> u8 {
    80
}

fn default_window_width() -> i32 {
    680
}

fn default_window_height() -> i32 {
    620
}

impl Default for SwyxDataStore {
    fn default() -> Self {
        Self {
            provider: ProviderKind::Auto,
            sip_transport: SipTransportPref::Auto,
            srtp_mode: SrtpPref::Auto,
            sip_port: default_sip_port(),
            sip_realm: String::new(),
            auth_username: String::new(),
            outbound_proxy: String::new(),
            stun_server: String::new(),
            server_ip: String::new(),
            user_name: String::new(),
            extension: String::new(),
            password: String::new(),
            site_id: 0,
            user_id: 0,
            passive_mode: false,
            contacts: Vec::new(),
            journal: Vec::new(),
            speed_dials: Vec::new(),
            forward_number: String::new(),
            forward_enabled: false,
            seen_call_ids: Vec::new(),
            pickup_prefix: default_pickup_prefix(),
            background_on_close: true,
            audio_output_device: default_audio_device(),
            audio_input_device: default_audio_device(),
            audio_ring_device: default_audio_device(),
            ringtone_muted: false,
            ringtone_volume: default_ringtone_volume(),
            voicemail_number: String::new(),
            show_hotkeys_sidebar: true,
            show_dialpad: true,
            sync_gnome_contacts: true,
            autostart_on_login: AutostartMode::Off,
            status_text: String::new(),
            window_width: default_window_width(),
            window_height: default_window_height(),
            window_maximized: false,
        }
    }
}

/// Builds an offline, privacy-safe fictional dataset for `--demo` showcase & review mode.
pub fn build_demo_store() -> SwyxDataStore {
    use chrono::{Local, TimeDelta};
    use crate::models::{CallDirection, CallJournalEntry, PresenceState, SpeedDialEntry};

    let now = Local::now();
    let contacts = vec![
        Contact {
            id: "demo-1".into(),
            name: "Clara Weber".into(),
            extension: "201".into(),
            department: "Design".into(),
            presence: PresenceState::Available,
            phone: "+49 30 23125 201".into(),
            extra_phones: Vec::new(),
            status_text: Some("Im Homeoffice".into()),
            forwarding_enabled: false,
            avatar_file_id: None,
            swyx_state_code: None,
        },
        Contact {
            id: "demo-2".into(),
            name: "Jonas Lindner".into(),
            extension: "202".into(),
            department: "Engineering".into(),
            presence: PresenceState::Busy,
            phone: "+49 30 23125 202".into(),
            extra_phones: Vec::new(),
            status_text: None,
            forwarding_enabled: false,
            avatar_file_id: None,
            swyx_state_code: None,
        },
        Contact {
            id: "demo-3".into(),
            name: "Maya Patel".into(),
            extension: "203".into(),
            department: "Product".into(),
            presence: PresenceState::Available,
            phone: "+49 30 23125 203".into(),
            extra_phones: Vec::new(),
            status_text: None,
            forwarding_enabled: false,
            avatar_file_id: None,
            swyx_state_code: None,
        },
        Contact {
            id: "demo-4".into(),
            name: "Lukas Berger".into(),
            extension: "205".into(),
            department: "Operations".into(),
            presence: PresenceState::Away,
            phone: "+49 30 23125 205".into(),
            extra_phones: Vec::new(),
            status_text: Some("Termin bis 15:00".into()),
            forwarding_enabled: true,
            avatar_file_id: None,
            swyx_state_code: None,
        },
        Contact {
            id: "demo-5".into(),
            name: "Sofia Rossi".into(),
            extension: "206".into(),
            department: "Support".into(),
            presence: PresenceState::Available,
            phone: "+49 30 23125 206".into(),
            extra_phones: Vec::new(),
            status_text: None,
            forwarding_enabled: false,
            avatar_file_id: None,
            swyx_state_code: None,
        },
        Contact {
            id: "eds-demo-1".into(),
            name: "Northwind Studio".into(),
            extension: String::new(),
            department: "GNOME Contacts".into(),
            presence: PresenceState::LoggedOut,
            phone: "+49 30 23125 192".into(),
            extra_phones: Vec::new(),
            status_text: None,
            forwarding_enabled: false,
            avatar_file_id: None,
            swyx_state_code: None,
        },
    ];

    let speed_dials = vec![
        SpeedDialEntry { id: 1, name: "Clara Weber".into(), number: "201".into(), state: 2, entity_id: 201 },
        SpeedDialEntry { id: 2, name: "Jonas Lindner".into(), number: "202".into(), state: 3, entity_id: 202 },
        SpeedDialEntry { id: 3, name: "Maya Patel".into(), number: "203".into(), state: 2, entity_id: 203 },
        SpeedDialEntry { id: 4, name: "Lukas Berger".into(), number: "205".into(), state: 5, entity_id: 205 },
    ];

    let journal = vec![
        CallJournalEntry {
            id: "demo-j1".into(),
            direction: CallDirection::Incoming,
            name: "Clara Weber".into(),
            number: "201".into(),
            called_target: "204".into(),
            timestamp: now - TimeDelta::minutes(18),
            connected_with: "204".into(),
            duration: "04:12".into(),
        },
        CallJournalEntry {
            id: "demo-j2".into(),
            direction: CallDirection::Missed,
            name: "+49 30 23125 192".into(),
            number: "+49 30 23125 192".into(),
            called_target: "204".into(),
            timestamp: now - TimeDelta::minutes(46),
            connected_with: String::new(),
            duration: "00:00".into(),
        },
        CallJournalEntry {
            id: "demo-j3".into(),
            direction: CallDirection::Outgoing,
            name: "Jonas Lindner".into(),
            number: "202".into(),
            called_target: "202".into(),
            timestamp: now - TimeDelta::hours(2),
            connected_with: "202".into(),
            duration: "02:38".into(),
        },
        CallJournalEntry {
            id: "demo-j4".into(),
            direction: CallDirection::Incoming,
            name: "Maya Patel".into(),
            number: "203".into(),
            called_target: "204".into(),
            timestamp: now - TimeDelta::hours(4),
            connected_with: "204".into(),
            duration: "06:15".into(),
        },
        CallJournalEntry {
            id: "demo-j5".into(),
            direction: CallDirection::Missed,
            name: "+1 415 555 0148".into(),
            number: "+1 415 555 0148".into(),
            called_target: "200".into(),
            timestamp: now - TimeDelta::days(1) - TimeDelta::hours(1),
            connected_with: String::new(),
            duration: "00:00".into(),
        },
        CallJournalEntry {
            id: "demo-j6".into(),
            direction: CallDirection::Outgoing,
            name: "Sofia Rossi".into(),
            number: "206".into(),
            called_target: "206".into(),
            timestamp: now - TimeDelta::days(1) - TimeDelta::hours(3),
            connected_with: "206".into(),
            duration: "01:44".into(),
        },
    ];

    SwyxDataStore {
        provider: ProviderKind::GenericSip,
        sip_transport: SipTransportPref::Auto,
        srtp_mode: SrtpPref::Auto,
        sip_port: 5060,
        sip_realm: "sip.example.org".into(),
        auth_username: String::new(),
        outbound_proxy: String::new(),
        stun_server: String::new(),
        server_ip: "sip.example.org".into(),
        user_name: "Gawron, Martin".into(),
        extension: "204".into(),
        password: String::new(),
        site_id: 0,
        user_id: 0,
        passive_mode: false,
        contacts,
        journal,
        speed_dials,
        forward_number: String::new(),
        forward_enabled: false,
        seen_call_ids: vec!["demo-j5".into()],
        pickup_prefix: "*8".into(),
        background_on_close: false,
        audio_output_device: default_audio_device(),
        audio_input_device: default_audio_device(),
        audio_ring_device: default_audio_device(),
        ringtone_muted: false,
        ringtone_volume: default_ringtone_volume(),
        voicemail_number: "900".into(),
        show_hotkeys_sidebar: true,
        show_dialpad: false,
        sync_gnome_contacts: false,
        autostart_on_login: AutostartMode::Off,
        status_text: String::new(),
        window_width: default_window_width(),
        window_height: default_window_height(),
        window_maximized: false,
    }
}

pub struct SwyxBridge {
    config_dir: PathBuf,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub enum SwyxPassiveEvent {
    UserLoaded {
        user_name: String,
        extension: String,
        site_id: i64,
        user_id: i64,
        presence_state: i64,
    },
    ContactsLoaded(Vec<Contact>),
    JournalLoaded(Vec<CallJournalEntry>),
    SpeedDialsLoaded(Vec<crate::models::SpeedDialEntry>),
    PresenceUpdated {
        entity_id: i64,
        state: i64,
    },
    NameKeyStateChanged {
        key_index: i64,
        new_state: i64,
    },
    LineStateChanged {
        line_index: i64,
        line_state: i64,
    },
    LineDetailsChanged {
        line_id: i64,
        line_state: i64,
        peer_name: String,
        peer_number: String,
        is_incoming: bool,
        is_group_call: bool,
        called_name: String,
        called_extension: String,
    },
}

impl Default for SwyxBridge {
    fn default() -> Self {
        Self::new()
    }
}

impl SwyxBridge {
    #[cfg(test)]
    pub(crate) fn with_config_dir(config_dir: PathBuf) -> Self {
        Self { config_dir }
    }

    pub fn new() -> Self {
        let xdg_config = libadwaita::glib::user_config_dir();
        let config_dir = xdg_config.join("deskphone");
        let old_config_dir = xdg_config.join("swyxgtk");
        let _ = fs::create_dir_all(&config_dir);

        // Nahtlose Migration vorhandener Konfigurationen
        let old_data = old_config_dir.join("data.json");
        let new_data = config_dir.join("data.json");
        if old_data.exists() && !new_data.exists() {
            println!("[Deskphone] Migriere Konfigurationsdaten nach {:?}...", config_dir);
            let _ = fs::copy(&old_data, &new_data);
        }

        Self {
            config_dir,
        }
    }

    /// Loads persisted data or initializes from default PBX data if not yet present.
    /// Automatically migrates legacy plaintext passwords into GNOME Keyring (`oo7`).
    /// Never reads or creates user configuration files when `is_demo` is true.
    pub(crate) fn load_or_init_data_with_demo(&self, is_demo: bool) -> SwyxDataStore {
        if is_demo {
            return build_demo_store();
        }
        let file_path = self.config_dir.join("data.json");
        let mut store = if file_path.exists() {
            if let Ok(content) = fs::read_to_string(&file_path) {
                serde_json::from_str::<SwyxDataStore>(&content).unwrap_or_default()
            } else {
                SwyxDataStore::default()
            }
        } else {
            SwyxDataStore::default()
        };

        // Smart GNOME HIG Defaults erzwingen
        store.passive_mode = false;
        if store.pickup_prefix.is_empty() {
            store.pickup_prefix = "*8".to_string();
        }

        // Secure password storage via GNOME Keyring / Flatpak Secret Portal (oo7)
        if !store.password.is_empty() {
            // One-time migration: save plaintext password to keyring and strip it from data.json
            if crate::portals::store_password(&store.server_ip, &store.user_name, &store.password) {
                let mut sanitized = store.clone();
                sanitized.password.clear();
                if let Ok(json) = serde_json::to_string_pretty(&sanitized) {
                    write_private_file(&file_path, json.as_bytes());
                }
            }
        } else if !store.server_ip.is_empty() && !store.user_name.is_empty() {
            if let Some(secret) = crate::portals::load_password(&store.server_ip, &store.user_name) {
                store.password = secret;
            }
        }

        if !file_path.exists() {
            self.save_data_with_demo(&store, false);
        }
        store
    }

    /// Loads persisted data or initializes from default PBX data if not yet present.
    /// Returns the offline demo dataset without touching disk or keyring in `--demo` mode.
    pub fn load_or_init_data(&self) -> SwyxDataStore {
        self.load_or_init_data_with_demo(crate::is_demo_mode())
    }

    /// Saves the current dataset safely unless running in `--demo` showcase mode.
    pub(crate) fn save_data_with_demo(&self, store: &SwyxDataStore, is_demo: bool) {
        if is_demo {
            return;
        }
        let file_path = self.config_dir.join("data.json");
        let mut to_disk = store.clone();
        if !to_disk.password.is_empty() {
            if crate::portals::store_password(
                &to_disk.server_ip,
                &to_disk.user_name,
                &to_disk.password,
            ) {
                to_disk.password.clear();
            } else {
                tracing::warn!(
                    "System keyring unavailable; persisting configuration with restricted 0600 permissions"
                );
            }
        }
        if let Ok(json) = serde_json::to_string_pretty(&to_disk) {
            write_private_file(&file_path, json.as_bytes());
        }
    }

    /// Saves the current dataset safely (credentials stored encrypted in Keyring, omitted from data.json;
    /// file permissions locked to `0600` on Unix). No-op in `--demo` mode.
    pub fn save_data(&self, store: &SwyxDataStore) {
        self.save_data_with_demo(store, crate::is_demo_mode());
    }

    /// Strict Passive Dial Check: Always asserts SafetyGate.
    /// Under NO circumstances will an external call be initiated.
    #[allow(dead_code)]
    pub fn assert_can_call(target: &str) -> Result<(), SafetyError> {
        SafetyGate::assert_can_call(target)
    }
}

fn write_private_file(path: &Path, bytes: &[u8]) {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        if let Ok(mut f) = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)
        {
            let _ = f.write_all(bytes);
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
            return;
        }
    }
    let _ = fs::write(path, bytes);
}
