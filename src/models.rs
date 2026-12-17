use chrono::{DateTime, Datelike, Local, Weekday};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CallDirection {
    Incoming,
    Outgoing,
    Missed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallJournalEntry {
    pub id: String,
    pub direction: CallDirection,
    pub name: String,
    pub number: String,
    pub called_target: String,
    pub timestamp: DateTime<Local>,
    pub connected_with: String,
    pub duration: String,
}

impl CallJournalEntry {
    /// Smart relative timestamp for lists:
    /// - Same day: time only (e.g. "09:20")
    /// - Within 7 days: weekday + time (e.g. "Thu 16:38")
    /// - Older than 1 week: date (e.g. "28.09.2026")
    pub fn formatted_time(&self) -> String {
        let now = Local::now();
        format_smart_time(&self.timestamp, &now)
    }

    /// Compact duration distinct from wall-clock times for the call journal:
    /// e.g. "00:19" -> "19s", "04:12" -> "4m 12s", "65:03" -> "1h 05m", "00:00" -> "".
    pub fn formatted_duration(&self) -> String {
        let trimmed = self.duration.trim();
        let parts: Vec<&str> = trimmed.split(':').collect();
        let total_secs: Option<u64> = (|| match parts.as_slice() {
            [m, s] => Some(m.parse::<u64>().ok()? * 60 + s.parse::<u64>().ok()?),
            [h, m, s] => Some(
                h.parse::<u64>().ok()? * 3600
                    + m.parse::<u64>().ok()? * 60
                    + s.parse::<u64>().ok()?,
            ),
            _ => None,
        })();
        match total_secs {
            Some(0) => String::new(),
            Some(secs) if secs < 60 => format!("{secs}s"),
            Some(secs) if secs < 3600 => {
                let m = secs / 60;
                let s = secs % 60;
                if s == 0 {
                    format!("{m}m")
                } else {
                    format!("{m}m {s:02}s")
                }
            }
            Some(secs) => {
                let h = secs / 3600;
                let m = (secs % 3600) / 60;
                if m == 0 {
                    format!("{h}h")
                } else {
                    format!("{h}h {m:02}m")
                }
            }
            None => trimmed.to_string(),
        }
    }

    /// Full timestamp for the hover tooltip
    pub fn formatted_full(&self) -> String {
        format_full_time(&self.timestamp)
    }
}

/// Formats a date according to the active system `LC_TIME` locale (`%x`, e.g.
/// `01.12.2026` on `de_DE`, `12/01/2026` on `en_US`, `2026-12-01` on `sv_SE`).
pub fn format_locale_date(dt: &DateTime<Local>) -> String {
    gtk4::glib::DateTime::from_unix_local(dt.timestamp())
        .ok()
        .and_then(|gdt| gdt.format("%x").ok())
        .map(|s| s.to_string())
        .unwrap_or_else(|| dt.format("%Y-%m-%d").to_string())
}

pub fn format_smart_time(dt: &DateTime<Local>, now: &DateTime<Local>) -> String {
    let dt_date = dt.date_naive();
    let now_date = now.date_naive();

    if dt_date == now_date {
        dt.format("%H:%M").to_string()
    } else {
        let days_diff = (now_date - dt_date).num_days();
        if days_diff > 0 && days_diff < 7 {
            use crate::i18n::tr;
            let wday = match dt.weekday() {
                Weekday::Mon => tr("Mon"),
                Weekday::Tue => tr("Tue"),
                Weekday::Wed => tr("Wed"),
                Weekday::Thu => tr("Thu"),
                Weekday::Fri => tr("Fri"),
                Weekday::Sat => tr("Sat"),
                Weekday::Sun => tr("Sun"),
            };
            format!("{} {}", wday, dt.format("%H:%M"))
        } else {
            format_locale_date(dt)
        }
    }
}

pub fn format_full_time(dt: &DateTime<Local>) -> String {
    use crate::i18n::tr;
    let wday = match dt.weekday() {
        Weekday::Mon => tr("Monday"),
        Weekday::Tue => tr("Tuesday"),
        Weekday::Wed => tr("Wednesday"),
        Weekday::Thu => tr("Thursday"),
        Weekday::Fri => tr("Friday"),
        Weekday::Sat => tr("Saturday"),
        Weekday::Sun => tr("Sunday"),
    };
    format!("{}, {} {}", wday, format_locale_date(dt), dt.format("%H:%M"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PresenceState {
    Available, // Green
    Busy,      // Red (In a call)
    Away,      // Yellow (Away)
    LoggedOut, // Gray (Logged out)
    Ringing,   // Amber / Pulse (Ringing)
}

impl PresenceState {
    pub fn label(&self) -> String {
        use crate::i18n::tr;
        match self {
            Self::Available => tr("Available"),
            Self::Busy => tr("In a Call"),
            Self::Away => tr("Away"),
            Self::LoggedOut => tr("Offline"),
            Self::Ringing => tr("Ringing"),
        }
    }

    pub fn css_class(&self) -> &'static str {
        match self {
            Self::Available => "presence-available",
            Self::Busy => "presence-busy",
            Self::Away => "presence-away",
            Self::LoggedOut => "presence-offline",
            Self::Ringing => "presence-ringing",
        }
    }

    /// Swyx UserState (used in PhoneBook curState, userAppearanceChanged.presenceState, GetLoggedInUser):
    /// 0 = LoggedOff -> LoggedOut / Offline (Gray)
    /// 1 = LoggedOn -> Available (Green)
    /// 2 = Active -> In a call (Red / Busy)
    /// 3 = NoStatus -> LoggedOut / Offline (Gray)
    /// 4 = Away -> Away (Yellow)
    /// 5 = DoNotDisturb -> Do Not Disturb (Red / Busy)
    /// 6 = NotificationCall -> Ringing (Ringing / Pulse)
    pub fn from_swyx_user_state(code: i64) -> Self {
        match code {
            1 => Self::Available,
            2 | 5 => Self::Busy,
            4 => Self::Away,
            6 => Self::Ringing,
            _ => Self::LoggedOut,
        }
    }

    /// Swyx CLMgrNameKeyStates (used in GetSpeedDials state):
    /// 0 = NKUnknown -> LoggedOut / Offline (Gray)
    /// 1 = NKLoggedOut -> LoggedOut / Offline (Gray)
    /// 2 = NKLoggedIn -> Available (Green)
    /// 3 = NKBusy -> Busy (Red)
    /// 4 = NKGroupCallNotification -> Ringing (Ringing / Pulse)
    /// 5 = NKAway -> Away (Yellow)
    /// 6 = NKDoNotDisturb -> Do Not Disturb (Red / Busy)
    pub fn from_swyx_clmgr_state(code: i64) -> Self {
        match code {
            2 => Self::Available,
            3 | 6 => Self::Busy,
            4 => Self::Ringing,
            5 => Self::Away,
            _ => Self::LoggedOut,
        }
    }

    /// Maps PresenceState back to a Swyx CLMgrNameKeyState code for SpeedDials
    pub fn to_swyx_clmgr_state(&self) -> i64 {
        match self {
            Self::Available => 2,
            Self::Busy => 3,
            Self::Ringing => 4,
            Self::Away => 5,
            Self::LoggedOut => 1,
        }
    }

    /// Maps Swyx UserState code to a manual presence state for server-to-client sync.
    /// Ignores transient call states (2=InCall, 3=NoStatus, 6=Ringing) so active calls
    /// never falsely toggle local SIP Do-Not-Disturb.
    pub fn swyx_state_code_to_manual_presence(code: i64) -> Option<Self> {
        match code {
            1 => Some(Self::Available),
            4 => Some(Self::Away),
            5 => Some(Self::Busy),
            0 => Some(Self::LoggedOut),
            _ => None,
        }
    }

    /// Alias for from_swyx_user_state
    #[allow(dead_code)]
    pub fn from_swyx_code(code: i64) -> Self {
        Self::from_swyx_user_state(code)
    }
}

/// Computes the next presence state and remembered pre-DND state when system
/// "Do Not Disturb" transitions or is evaluated.
pub fn compute_system_dnd_transition(
    dnd_active: bool,
    current: PresenceState,
    saved_before_dnd: Option<PresenceState>,
) -> (Option<PresenceState>, Option<PresenceState>) {
    if dnd_active {
        match current {
            PresenceState::Available | PresenceState::Away => {
                (Some(PresenceState::Busy), saved_before_dnd.or(Some(current)))
            }
            PresenceState::Busy | PresenceState::LoggedOut | PresenceState::Ringing => {
                (None, saved_before_dnd)
            }
        }
    } else if let Some(prev) = saved_before_dnd {
        if current == PresenceState::Busy {
            (Some(prev), None)
        } else {
            (None, None)
        }
    } else {
        (None, None)
    }
}

/// Computes the next presence state and remembered pre-away/pre-DND states when
/// the desktop session locks or unlocks (XDG Inhibit Portal `screensaver-active`).
/// Only transitions `Available` -> `Away` so manual `Busy`/DND/`Away` states stay untouched.
pub fn compute_auto_away_transition(
    screen_locked: bool,
    current: PresenceState,
    saved_before_away: Option<PresenceState>,
    saved_before_dnd: Option<PresenceState>,
) -> (
    Option<PresenceState>,
    Option<PresenceState>,
    Option<PresenceState>,
) {
    if screen_locked {
        if current == PresenceState::Available {
            (
                Some(PresenceState::Away),
                saved_before_away.or(Some(PresenceState::Available)),
                saved_before_dnd,
            )
        } else {
            (None, saved_before_away, saved_before_dnd)
        }
    } else if let Some(prev) = saved_before_away {
        if current == PresenceState::Away {
            (Some(prev), None, saved_before_dnd)
        } else if current == PresenceState::Busy
            && saved_before_dnd == Some(PresenceState::Away)
        {
            (None, None, Some(prev))
        } else {
            (None, None, saved_before_dnd)
        }
    } else {
        (None, None, saved_before_dnd)
    }
}

/// Detects a system suspend/resume gap by comparing wall-clock elapsed seconds
/// against monotonic elapsed seconds (works inside Flatpak without `login1` system bus).
pub fn detect_system_resume_jump(wall_delta_secs: f64, mono_delta_secs: f64) -> bool {
    wall_delta_secs.is_finite()
        && mono_delta_secs.is_finite()
        && (wall_delta_secs - mono_delta_secs) >= 15.0
}

/// Formats the dial string for call pickup
pub fn format_pickup_number(prefix: &str, extension: &str) -> String {
    let clean_prefix = if prefix.is_empty() { "*8" } else { prefix };
    if clean_prefix.contains("{ext}") {
        clean_prefix.replace("{ext}", extension)
    } else if !extension.is_empty() {
        format!("{}{}", clean_prefix, extension)
    } else {
        clean_prefix.to_string()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactPhone {
    pub label: String,
    pub number: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Contact {
    pub id: String,
    pub name: String,
    pub extension: String,
    pub department: String,
    pub presence: PresenceState,
    pub phone: String,
    #[serde(default)]
    pub extra_phones: Vec<ContactPhone>,
    #[serde(default)]
    pub status_text: Option<String>,
    #[serde(default)]
    pub forwarding_enabled: bool,
    #[serde(default)]
    pub avatar_file_id: Option<String>,
    #[serde(skip)]
    pub swyx_state_code: Option<i64>,
}

impl Contact {
    /// Returns true if this contact is an internal PBX colleague with an extension
    pub fn is_internal(&self) -> bool {
        !self.extension.is_empty()
    }

    /// Returns true if this contact belongs to a PBX directory with live presence.
    /// External address-book contacts (e.g. GNOME Contacts / EDS) do not carry PBX presence.
    pub fn has_pbx_presence(&self) -> bool {
        !self.id.starts_with("eds-")
    }

    /// Returns all unique dialable numbers for this contact, ordered with its primary
    /// number first (`extension` for internal colleagues, `phone` for external contacts)
    /// followed by any non-duplicate `extra_phones`.
    pub fn all_dial_numbers(&self) -> Vec<ContactPhone> {
        let mut out = Vec::new();
        let mut seen_keys: Vec<String> = Vec::new();

        let key_for = |num: &str| -> String {
            crate::gnome_contacts::canonical_phone_key(num)
                .unwrap_or_else(|| crate::gnome_contacts::normalize_phone_digits(num))
        };

        let ext = self.extension.trim();
        let primary_phone = self.phone.trim();
        if !ext.is_empty() {
            out.push(ContactPhone {
                label: crate::i18n::tr("Internal"),
                number: ext.to_string(),
            });
            seen_keys.push(key_for(ext));
            if !primary_phone.is_empty() {
                let pk = key_for(primary_phone);
                if !pk.is_empty() && !seen_keys.contains(&pk) {
                    seen_keys.push(pk);
                }
            }
        } else if !primary_phone.is_empty() {
            out.push(ContactPhone {
                label: crate::i18n::tr("Phone"),
                number: primary_phone.to_string(),
            });
            seen_keys.push(key_for(primary_phone));
        }

        for ep in &self.extra_phones {
            let num = ep.number.trim();
            if num.is_empty() {
                continue;
            }
            let k = key_for(num);
            if k.is_empty() || seen_keys.contains(&k) {
                continue;
            }
            seen_keys.push(k);
            out.push(ContactPhone {
                label: if ep.label.trim().is_empty() {
                    crate::i18n::tr("Phone")
                } else {
                    ep.label.clone()
                },
                number: num.to_string(),
            });
        }

        out
    }
}

/// Returns true if a phone number is an internal PBX extension
/// (typically 2 to 4 digits, no leading trunk '0' or country prefix '+')
pub fn is_internal_extension(number: &str) -> bool {
    let clean = number.trim();
    !clean.is_empty()
        && !clean.starts_with('0')
        && !clean.starts_with('+')
        && clean.len() <= 4
        && clean.chars().all(|c| c.is_ascii_digit())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveCall {
    pub id: String,
    pub caller_name: String,
    pub extension: String,
    pub full_number: String,
    pub duration_secs: u64,
    pub is_muted: bool,
    pub is_held: bool,
    #[serde(default)]
    pub is_connected: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HeldCall {
    pub id: String,
    pub caller_name: String,
    pub extension: String,
    pub duration_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub id: String,
    pub sender: String,
    pub is_self: bool,
    pub text: String,
    pub timestamp: DateTime<Local>,
}


#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioMode {
    Headset,
    Speaker,
}

#[allow(dead_code)]
impl AudioMode {
    pub fn label(&self) -> String {
        use crate::i18n::tr;
        match self {
            Self::Headset => tr("Headset"),
            Self::Speaker => tr("Speakerphone"),
        }
    }

    pub fn icon_name(&self) -> &'static str {
        match self {
            Self::Headset => "audio-headphones-symbolic",
            Self::Speaker => "audio-speakers-symbolic",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum TelephonyMode {
    Softphone, // PC audio (headset / speakerphone)
    Cti,       // Remote control of a desk phone (e.g. Yealink, Snom, SwyxPhone)
}

#[allow(dead_code)]
impl TelephonyMode {
    pub fn label(&self) -> String {
        use crate::i18n::tr;
        match self {
            Self::Softphone => tr("Softphone (PC Audio)"),
            Self::Cti => tr("CTI (Desk Phone)"),
        }
    }

    pub fn icon_name(&self) -> &'static str {
        match self {
            Self::Softphone => "preferences-desktop-display-symbolic",
            Self::Cti => "phone-old-symbolic",
        }
    }

    pub fn tooltip(&self) -> String {
        use crate::i18n::tr;
        match self {
            Self::Softphone => tr("Telephony: PC Audio active • Click for CTI (Desk Phone)"),
            Self::Cti => tr("Telephony: CTI (Desk Phone) active • Click for PC Audio"),
        }
    }

    pub fn is_cti(&self) -> bool {
        matches!(self, Self::Cti)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpeedDialEntry {
    pub id: i64,
    pub name: String,
    pub number: String,
    pub state: i64,
    pub entity_id: i64,
}

#[allow(dead_code)]
pub fn parse_swyx_speeddials(json: &serde_json::Value) -> Vec<SpeedDialEntry> {
    let entries = if let Some(arr) = json.as_array() {
        arr
    } else {
        return Vec::new();
    };

    let mut result = Vec::new();
    for item in entries {
        let name = item.get("name").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        let number = item.get("number").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        if name.is_empty() && number.is_empty() {
            continue;
        }
        let id = item.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
        let state = item.get("state").and_then(|v| v.as_i64()).unwrap_or(0);
        let entity_id = item.get("userEntityId").and_then(|v| v.as_i64()).unwrap_or(0);

        result.push(SpeedDialEntry {
            id,
            name,
            number,
            state,
            entity_id,
        });
    }
    result
}

/// Parses PhoneBook entries from the Swyx ComSocket API
#[allow(dead_code)]
pub fn parse_swyx_phonebook(json: &serde_json::Value) -> Vec<Contact> {
    let entries = if let Some(arr) = json.get("entries").and_then(|e| e.as_array()) {
        arr
    } else if let Some(arr) = json.as_array() {
        arr
    } else {
        return Vec::new();
    };

    let mut result = Vec::new();
    for item in entries {
        let raw_name = item.get("name").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        let number = item.get("number").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        if raw_name.is_empty() && number.is_empty() {
            continue;
        }

        let entity_id = item.get("entityId").and_then(|v| v.as_i64()).unwrap_or(0);
        let cur_state = item.get("curState").and_then(|v| v.as_i64()).unwrap_or(0);

        let presence = PresenceState::from_swyx_user_state(cur_state);

        // Clean up display name: strip trailing extension suffix like " 451" for tidy rendering
        let display_name = if !number.is_empty() && raw_name.ends_with(&format!(" {}", number)) {
            raw_name[..raw_name.len() - (number.len() + 1)].trim().to_string()
        } else {
            raw_name.clone()
        };

        let phone = number.clone();

        let contact_id = if entity_id > 0 {
            format!("swyx-{}", entity_id)
        } else {
            format!("num-{}", number)
        };

        result.push(Contact {
            id: contact_id,
            name: if display_name.is_empty() { number.clone() } else { display_name },
            extension: number.clone(),
            department: if is_internal_extension(&number) {
                crate::i18n::tr("Internal")
            } else {
                crate::i18n::tr("External")
            },
            presence,
            phone,
            extra_phones: Vec::new(),
            status_text: None,
            forwarding_enabled: false,
            avatar_file_id: None,
            swyx_state_code: None,
        });
    }

    result
}

/// Parses call history entries from the Swyx ComSocket API
#[allow(dead_code)]
pub fn parse_swyx_journal(json: &serde_json::Value) -> Vec<CallJournalEntry> {
    let entries = if let Some(arr) = json.as_array() {
        arr
    } else {
        return Vec::new();
    };

    let mut result = Vec::new();
    for item in entries {
        let id = item.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let kind = item.get("kind").and_then(|v| v.as_i64()).unwrap_or(0);
        let call_state = item.get("callState").and_then(|v| v.as_i64()).unwrap_or(0);
        let call_duration = item.get("callDuration").and_then(|v| v.as_i64()).unwrap_or(0);

        let raw_name = item.get("name").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        let dialed_name = item.get("dialedName").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        let connected_name = item.get("connectedName").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();

        let raw_number = item.get("number").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        let dialed_number = item.get("dialedNumber").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();

        // Direction:
        // kind == 1 -> Outgoing
        // kind == 0 -> Incoming (if answered) or Missed (unanswered / callDuration == 0)
        let direction = if kind == 1 {
            CallDirection::Outgoing
        } else if call_state != 0 || call_duration == 0 {
            CallDirection::Missed
        } else {
            CallDirection::Incoming
        };

        let number = if !raw_number.is_empty() {
            raw_number.clone()
        } else if !dialed_number.is_empty() {
            dialed_number.clone()
        } else {
            crate::i18n::tr("Unknown")
        };

        let name = if !raw_name.is_empty() {
            raw_name
        } else if !dialed_name.is_empty() {
            dialed_name.clone()
        } else {
            number.clone()
        };

        let called_target = if !dialed_name.is_empty() {
            dialed_name
        } else if !dialed_number.is_empty() {
            dialed_number
        } else {
            crate::i18n::tr("Own Line")
        };

        let connected_with = if !connected_name.is_empty() {
            connected_name
        } else {
            name.clone()
        };

        // Timestamp parsing: "2026-10-09T13:09:05"
        let timestamp = if let Some(time_str) = item.get("callStart").and_then(|v| v.as_str()) {
            chrono::NaiveDateTime::parse_from_str(time_str, "%Y-%m-%dT%H:%M:%S")
                .ok()
                .and_then(|naive| naive.and_local_timezone(Local).single())
                .unwrap_or_else(Local::now)
        } else {
            Local::now()
        };

        let duration = format!("{:02}:{:02}", call_duration / 60, call_duration % 60);

        result.push(CallJournalEntry {
            id,
            direction,
            name,
            number,
            called_target,
            timestamp,
            connected_with,
            duration,
        });
    }

    // Neueste Anrufe immer zuerst anzeigen
    result.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));

    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn test_format_smart_time_same_day() {
        let now = Local.with_ymd_and_hms(2026, 10, 9, 14, 30, 0).unwrap();
        let call_same_day = Local.with_ymd_and_hms(2026, 10, 9, 9, 15, 0).unwrap();
        assert_eq!(format_smart_time(&call_same_day, &now), "09:15");
    }

    #[test]
    fn test_format_smart_time_within_week() {
        let now = Local.with_ymd_and_hms(2026, 10, 9, 14, 30, 0).unwrap(); // Friday
        let call_yesterday = Local.with_ymd_and_hms(2026, 10, 8, 16, 45, 0).unwrap(); // Thursday
        assert_eq!(format_smart_time(&call_yesterday, &now), "Thu 16:45");

        let call_3_days_ago = Local.with_ymd_and_hms(2026, 10, 6, 11, 20, 0).unwrap(); // Tuesday
        assert_eq!(format_smart_time(&call_3_days_ago, &now), "Tue 11:20");
    }

    #[test]
    fn test_format_smart_time_older_than_week() {
        let now = Local.with_ymd_and_hms(2026, 10, 9, 14, 30, 0).unwrap();
        let call_older = Local.with_ymd_and_hms(2026, 9, 25, 8, 10, 0).unwrap();
        let expected_date = format_locale_date(&call_older);
        assert!(!expected_date.is_empty());
        assert_eq!(format_smart_time(&call_older, &now), expected_date);
        assert_eq!(
            format_full_time(&call_older),
            format!("Friday, {} 08:10", expected_date)
        );
    }

    #[test]
    fn test_telephony_mode_helpers() {
        let soft = TelephonyMode::Softphone;
        assert_eq!(soft.icon_name(), "preferences-desktop-display-symbolic");
        assert!(!soft.is_cti());
        assert!(soft.tooltip().contains("PC Audio"));

        let cti = TelephonyMode::Cti;
        assert_eq!(cti.icon_name(), "phone-old-symbolic");
        assert!(cti.is_cti());
        assert!(cti.tooltip().contains("CTI"));
    }

    #[test]
    fn test_is_internal_extension() {
        assert!(is_internal_extension("431"));
        assert!(is_internal_extension("102"));
        assert!(is_internal_extension("10"));
        assert!(is_internal_extension("1000"));

        // External phone numbers (fictional 555 test fixtures)
        assert!(!is_internal_extension("00491705550199"));
        assert!(!is_internal_extension("089123456"));
        assert!(!is_internal_extension("+49170123456"));
        assert!(!is_internal_extension(""));
        assert!(!is_internal_extension("12345")); // > 4 digits
    }

    #[test]
    fn test_classify_phone_number_subtitle() {
        assert_eq!(classify_phone_number_subtitle("+4917655501234", ""), "Mobile");
        assert_eq!(classify_phone_number_subtitle("01511234567", "100"), "Mobile → 100");
        assert_eq!(classify_phone_number_subtitle("+491605550123", ""), "Mobile");
        assert_eq!(classify_phone_number_subtitle("431", ""), "Internal");
        assert_eq!(classify_phone_number_subtitle("+49305550123", ""), "Landline");
        assert_eq!(classify_phone_number_subtitle("03023125100", "201"), "Landline → 201");
        // Freecall, service, VoIP, and non-German international numbers must not be mislabeled as Landline
        assert_eq!(classify_phone_number_subtitle("+49800123456", ""), "External");
        assert_eq!(classify_phone_number_subtitle("01805123456", ""), "External");
        assert_eq!(classify_phone_number_subtitle("0043664123456", ""), "External");
        assert_eq!(classify_phone_number_subtitle("+14155550148", "200"), "External → 200");
    }

    #[test]
    fn test_formatted_duration() {
        let mk = |d: &str| CallJournalEntry {
            id: "1".into(),
            direction: CallDirection::Incoming,
            name: String::new(),
            number: "201".into(),
            called_target: String::new(),
            timestamp: Local::now(),
            connected_with: String::new(),
            duration: d.into(),
        };
        assert_eq!(mk("00:00").formatted_duration(), "");
        assert_eq!(mk("00:19").formatted_duration(), "19s");
        assert_eq!(mk("04:00").formatted_duration(), "4m");
        assert_eq!(mk("04:12").formatted_duration(), "4m 12s");
        assert_eq!(mk("65:08").formatted_duration(), "1h 05m");
    }
}

/// Classifies an unknown phone number for the journal row subtitle so the raw number
/// is not duplicated on both title and subtitle lines.
///
/// Only classifies Mobile / Landline where the numbering plan is unambiguous (Germany / +49);
/// service numbers (0800/0180/0900/032/0700) and international numbers fall back to External
/// so labels are never misleading.
pub fn classify_phone_number_subtitle(number: &str, called_target: &str) -> String {
    use crate::i18n::tr;
    let clean: String = number
        .chars()
        .filter(|c| !matches!(c, ' ' | '\t' | '-' | '/' | '(' | ')' | '.'))
        .collect();

    let kind = if is_internal_extension(&clean) {
        tr("Internal")
    } else {
        // Extract German national subscriber prefix (digits after +49 / 0049 / single leading 0)
        let de_national: Option<&str> = if let Some(rest) = clean.strip_prefix("+49") {
            Some(rest)
        } else if let Some(rest) = clean.strip_prefix("0049") {
            Some(rest)
        } else if clean.starts_with('0') && !clean.starts_with("00") {
            Some(&clean[1..])
        } else {
            None
        };

        if let Some(nat) = de_national {
            if nat.starts_with("15")
                || nat.starts_with("160")
                || nat.starts_with("162")
                || nat.starts_with("163")
                || nat.starts_with("17")
            {
                tr("Mobile")
            } else if nat.starts_with("800")
                || nat.starts_with("180")
                || nat.starts_with("900")
                || nat.starts_with("137")
                || nat.starts_with("138")
                || nat.starts_with("700")
                || nat.starts_with("32")
                || nat.starts_with('1')
            {
                tr("External")
            } else if nat.as_bytes().first().is_some_and(|b| (b'2'..=b'9').contains(b)) {
                tr("Landline")
            } else {
                tr("External")
            }
        } else {
            tr("External")
        }
    };

    let target = called_target.trim();
    if !target.is_empty() && target != number && target != clean {
        format!("{kind} → {target}")
    } else {
        kind
    }
}
