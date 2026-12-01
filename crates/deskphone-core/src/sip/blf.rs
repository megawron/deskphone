//! RFC 4235 `application/dialog-info+xml` Busy Lamp Field (BLF) parser.
//!
//! Supported by standard SIP PBXs including Asterisk (PJSIP), FreePBX, 3CX,
//! FreeSWITCH, Kamailio/OpenSIPS, Placetel, NFON, and innovaphone.

use quick_xml::events::Event;
use quick_xml::Reader;

use super::message::extract_user;

/// Normalized Busy Lamp Field (BLF) state for a monitored extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlfState {
    /// Extension is idle / reachable (`terminated` or no active `<dialog>`).
    Available,
    /// Extension is ringing (`early` or inbound `proceeding`).
    Ringing,
    /// Extension is on an active or outgoing call (`confirmed` / `trying`).
    Busy,
    /// Extension is offline / subscription terminated without resource.
    Offline,
}

impl BlfState {
    pub fn as_str(&self) -> &'static str {
        match self {
            BlfState::Available => "Available",
            BlfState::Ringing => "Ringing",
            BlfState::Busy => "Busy",
            BlfState::Offline => "Offline",
        }
    }
}

/// Parsed RFC 4235 `dialog-info+xml` notification payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DialogInfoNotification {
    /// Target extension/user extracted from `entity="sip:<user>@..."`, if present.
    pub entity_user: Option<String>,
    /// Aggregate BLF state across all `<dialog>` entries in this notification.
    pub state: BlfState,
    /// Optional remote peer display name or user (e.g. who is calling a ringing colleague).
    pub remote_caller: Option<String>,
}

/// Parses an RFC 4235 `application/dialog-info+xml` document (namespace-agnostic).
///
/// Handles real-world XML emitted by Asterisk PJSIP, FreePBX, 3CX, FreeSWITCH, and Kamailio.
pub fn parse_dialog_info(xml: &str) -> Option<DialogInfoNotification> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);

    let mut seen_root = false;
    let mut entity_user: Option<String> = None;

    let mut in_dialog = false;
    let mut dialog_direction = String::new();
    let mut in_state_elem = false;
    let mut in_remote = false;
    let mut in_remote_identity = false;
    let mut cur_remote_display: Option<String> = None;
    let mut cur_remote_uri: Option<String> = None;

    let mut best_state: Option<BlfState> = None;
    let mut best_remote_caller: Option<String> = None;

    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e)) => {
                let is_empty = matches!(
                    // Track empty elements separately below
                    e.name().as_ref().len(),
                    0
                );
                let _ = is_empty;
                let local = local_name_lower(e.name().as_ref());
                match local.as_str() {
                    "dialog-info" => {
                        seen_root = true;
                        for attr in e.attributes().flatten() {
                            if local_name_lower(attr.key.as_ref()) == "entity" {
                                if let Ok(val) = attr.unescape_value() {
                                    entity_user = extract_user(&val)
                                        .or_else(|| {
                                            let t = val.trim();
                                            if t.is_empty() { None } else { Some(t.to_string()) }
                                        });
                                }
                            }
                        }
                    }
                    "dialog" => {
                        in_dialog = true;
                        dialog_direction.clear();
                        cur_remote_display = None;
                        cur_remote_uri = None;
                        for attr in e.attributes().flatten() {
                            if local_name_lower(attr.key.as_ref()) == "direction" {
                                if let Ok(val) = attr.unescape_value() {
                                    dialog_direction = val.trim().to_ascii_lowercase();
                                }
                            }
                        }
                    }
                    "state" if in_dialog => {
                        in_state_elem = true;
                    }
                    "remote" if in_dialog => {
                        in_remote = true;
                    }
                    "identity" if in_remote => {
                        in_remote_identity = true;
                        for attr in e.attributes().flatten() {
                            if local_name_lower(attr.key.as_ref()) == "display" {
                                if let Ok(val) = attr.unescape_value() {
                                    let t = val.trim();
                                    if !t.is_empty() {
                                        cur_remote_display = Some(t.to_string());
                                    }
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Text(e)) => {
                if let Ok(text) = e.unescape() {
                    let trimmed = text.trim();
                    if in_state_elem && !trimmed.is_empty() {
                        let st = map_rfc4235_state(trimmed, &dialog_direction);
                        if state_priority(st) > best_state.map(state_priority).unwrap_or(0) {
                            best_state = Some(st);
                        }
                    } else if in_remote_identity && !trimmed.is_empty() {
                        cur_remote_uri = extract_user(trimmed).or_else(|| Some(trimmed.to_string()));
                    }
                }
            }
            Ok(Event::End(ref e)) => {
                let local = local_name_lower(e.name().as_ref());
                match local.as_str() {
                    "state" => in_state_elem = false,
                    "identity" => in_remote_identity = false,
                    "remote" => in_remote = false,
                    "dialog" => {
                        if best_remote_caller.is_none()
                            && matches!(best_state, Some(BlfState::Ringing | BlfState::Busy))
                        {
                            best_remote_caller = cur_remote_display.take().or_else(|| cur_remote_uri.take());
                        }
                        in_dialog = false;
                        in_remote = false;
                        in_state_elem = false;
                    }
                    _ => {}
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => return None,
            _ => {}
        }
        buf.clear();
    }

    if !seen_root {
        return None;
    }

    Some(DialogInfoNotification {
        entity_user,
        state: best_state.unwrap_or(BlfState::Available),
        remote_caller: best_remote_caller,
    })
}

fn local_name_lower(raw: &[u8]) -> String {
    let s = std::str::from_utf8(raw).unwrap_or("");
    let local = s.rsplit(':').next().unwrap_or(s);
    local.to_ascii_lowercase()
}

fn map_rfc4235_state(state_text: &str, direction: &str) -> BlfState {
    match state_text.trim().to_ascii_lowercase().as_str() {
        "early" => {
            // `direction="recipient"` (or unspecified, common on Asterisk/3CX) = incoming ringing.
            // `direction="initiator"` = colleague is dialing out -> Busy.
            if direction == "initiator" {
                BlfState::Busy
            } else {
                BlfState::Ringing
            }
        }
        "proceeding" => {
            if direction == "recipient" {
                BlfState::Ringing
            } else {
                BlfState::Busy
            }
        }
        "confirmed" | "trying" => BlfState::Busy,
        "terminated" => BlfState::Available,
        _ => BlfState::Available,
    }
}

fn state_priority(s: BlfState) -> u8 {
    match s {
        BlfState::Offline => 1,
        BlfState::Available => 2,
        BlfState::Busy => 3,
        BlfState::Ringing => 4,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_asterisk_pjsip_idle_ringing_confirmed_and_terminated() {
        // 1. Idle (empty dialog-info)
        let idle = r#"<?xml version="1.0" encoding="UTF-8"?>
<dialog-info xmlns="urn:ietf:params:xml:ns:dialog-info" version="0" state="full" entity="sip:1002@10.0.0.10">
</dialog-info>"#;
        let p_idle = parse_dialog_info(idle).unwrap();
        assert_eq!(p_idle.entity_user.as_deref(), Some("1002"));
        assert_eq!(p_idle.state, BlfState::Available);
        assert_eq!(p_idle.remote_caller, None);

        // 2. Ringing (incoming early dialog with remote identity)
        let ringing = r#"<?xml version="1.0" encoding="UTF-8"?>
<dialog-info xmlns="urn:ietf:params:xml:ns:dialog-info" version="1" state="full" entity="sip:1002@pbx.local">
  <dialog id="1002" direction="recipient">
    <state>early</state>
    <remote>
      <identity display="Clara Weber">sip:201@pbx.local</identity>
    </remote>
  </dialog>
</dialog-info>"#;
        let p_ring = parse_dialog_info(ringing).unwrap();
        assert_eq!(p_ring.entity_user.as_deref(), Some("1002"));
        assert_eq!(p_ring.state, BlfState::Ringing);
        assert_eq!(p_ring.remote_caller.as_deref(), Some("Clara Weber"));

        // 3. Confirmed (active call -> Busy)
        let busy = r#"<dl:dialog-info xmlns:dl="urn:ietf:params:xml:ns:dialog-info" version="2" state="full" entity="sip:1002@pbx.local">
  <dl:dialog id="d1" direction="initiator">
    <dl:state>confirmed</dl:state>
  </dl:dialog>
</dl:dialog-info>"#;
        let p_busy = parse_dialog_info(busy).unwrap();
        assert_eq!(p_busy.state, BlfState::Busy);

        // 4. Outgoing early ringback (direction="initiator") -> Busy, not Ringing for pickup
        let outgoing_ring = r#"<dialog-info xmlns="urn:ietf:params:xml:ns:dialog-info" version="3" state="full" entity="sip:1002@pbx.local">
  <dialog id="d2" direction="initiator">
    <state>early</state>
  </dialog>
</dialog-info>"#;
        assert_eq!(parse_dialog_info(outgoing_ring).unwrap().state, BlfState::Busy);

        // 5. Terminated -> Available
        let ended = r#"<dialog-info xmlns="urn:ietf:params:xml:ns:dialog-info" version="4" state="full" entity="sip:1002@pbx.local">
  <dialog id="d2">
    <state>terminated</state>
  </dialog>
</dialog-info>"#;
        assert_eq!(parse_dialog_info(ended).unwrap().state, BlfState::Available);
    }
}
