use presage::libsignal_service::content::{Content, ContentBody, DataMessage, SyncMessage};
use presage::libsignal_service::proto::sync_message::Content as SyncContent;
use presage::libsignal_service::protocol::ServiceId;
use presage::libsignal_service::zkgroup::GroupMasterKeyBytes;
use presage::store::{ContentExt, Thread};
use qrcode::render::svg;
use qrcode::QrCode;
use serde::Serialize;

pub(crate) const SIGNAL_RECIPE_ID: &str = "tauridium-signal";

pub(crate) const EVENT_LINKING_URI: &str = "signal_linking_uri";
pub(crate) const EVENT_STATUS_CHANGED: &str = "signal_status_changed";
pub(crate) const EVENT_MESSAGE_RECEIVED: &str = "signal_message_received";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SignalConnectionStatus {
    #[default]
    Unlinked,
    Linking,
    Connected,
    Error,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct SignalStatusResponse {
    pub status: SignalConnectionStatus,
    pub device_name: Option<String>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct SignalLinkingUriEvent {
    pub uri: String,
    pub qr_svg: String,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct SignalStatusChangedEvent {
    pub status: SignalConnectionStatus,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct SignalThreadSummary {
    pub thread_id: String,
    pub title: String,
    pub is_group: bool,
    pub last_message: Option<String>,
    pub last_timestamp: Option<u64>,
    pub unread_count: usize,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct SignalMessage {
    pub id: String,
    pub thread_id: String,
    pub sender_id: String,
    pub sender_name: String,
    pub body: String,
    pub timestamp: u64,
    pub is_outgoing: bool,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct SignalMessageReceivedEvent {
    pub thread_id: String,
    pub message: SignalMessage,
}

pub(crate) fn encode_thread_id(thread: &Thread) -> String {
    match thread {
        Thread::Contact(service_id) => format!("contact:{}", service_id.service_id_string()),
        Thread::Group(master_key) => format!("group:{}", encode_hex(master_key)),
    }
}

pub(crate) fn parse_thread_id(thread_id: &str) -> Result<Thread, String> {
    if let Some(raw) = thread_id.strip_prefix("contact:") {
        let service_id = ServiceId::parse_from_service_id_string(raw)
            .ok_or_else(|| format!("Invalid Signal contact thread id: {thread_id}"))?;
        return Ok(Thread::Contact(service_id));
    }
    if let Some(raw) = thread_id.strip_prefix("group:") {
        let key = decode_group_master_key(raw)
            .ok_or_else(|| format!("Invalid Signal group thread id: {thread_id}"))?;
        return Ok(Thread::Group(key));
    }
    Err(format!("Unsupported Signal thread id: {thread_id}"))
}

pub(crate) fn encode_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn decode_group_master_key(hex: &str) -> Option<GroupMasterKeyBytes> {
    if hex.len() != 64 || !hex.is_ascii() {
        return None;
    }
    let mut key = [0u8; 32];
    for (index, slot) in key.iter_mut().enumerate() {
        let pair = &hex[index * 2..index * 2 + 2];
        *slot = u8::from_str_radix(pair, 16).ok()?;
    }
    Some(key)
}

pub(crate) fn render_qr_svg(uri: &str) -> Result<String, String> {
    let code = QrCode::new(uri.as_bytes())
        .map_err(|error| format!("Unable to encode Signal linking QR code: {error}"))?;
    Ok(code
        .render::<svg::Color<'_>>()
        .min_dimensions(220, 220)
        .dark_color(svg::Color("#11131a"))
        .light_color(svg::Color("#ffffff"))
        .quiet_zone(true)
        .build())
}

pub(crate) struct ExtractedTextMessage {
    pub thread: Thread,
    pub sender_id: String,
    pub body: String,
    pub timestamp: u64,
    pub is_outgoing: bool,
}

pub(crate) fn extract_text_message(
    content: &Content,
    own_service_id: Option<ServiceId>,
) -> Option<ExtractedTextMessage> {
    let thread = Thread::try_from(content).ok()?;
    let (body, is_sync_sent) = match &content.body {
        ContentBody::DataMessage(DataMessage {
            body: Some(body), ..
        }) => (body.as_str(), false),
        ContentBody::SynchronizeMessage(SyncMessage {
            content: Some(SyncContent::Sent(sent)),
            ..
        }) => {
            let body = sent.message.as_ref().and_then(|msg| msg.body.as_deref())?;
            (body, true)
        }
        _ => return None,
    };

    if body.trim().is_empty() {
        return None;
    }

    let sender = content.metadata.sender;
    let is_outgoing = is_sync_sent || own_service_id.is_some_and(|me| me == sender);
    Some(ExtractedTextMessage {
        thread,
        sender_id: sender.service_id_string(),
        body: body.to_owned(),
        timestamp: content.timestamp(),
        is_outgoing,
    })
}

pub(crate) fn make_message_id(timestamp: u64, sender_id: &str) -> String {
    format!("{timestamp}:{sender_id}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use presage::libsignal_service::protocol::Aci;
    use uuid::Uuid;

    #[test]
    fn thread_id_round_trips_for_contacts_and_groups() {
        let aci = ServiceId::from(Aci::from(Uuid::from_u128(
            0x0123_4567_89ab_cdef_0123_4567_89ab_cdef,
        )));
        let contact = Thread::Contact(aci);
        let encoded_contact = encode_thread_id(&contact);
        assert!(encoded_contact.starts_with("contact:"));
        assert_eq!(parse_thread_id(&encoded_contact).unwrap(), contact);

        let group_key = [0xab; 32];
        let group = Thread::Group(group_key);
        let encoded_group = encode_thread_id(&group);
        assert_eq!(encoded_group.len(), "group:".len() + 64);
        assert_eq!(parse_thread_id(&encoded_group).unwrap(), group);
    }

    #[test]
    fn thread_id_rejects_invalid_inputs() {
        assert!(parse_thread_id("").is_err());
        assert!(parse_thread_id("unknown:123").is_err());
        assert!(parse_thread_id("contact:not-a-uuid").is_err());
        assert!(parse_thread_id("group:abcd").is_err());
        assert!(parse_thread_id(&format!("group:{}", "z".repeat(64))).is_err());
    }

    #[test]
    fn qr_svg_renders_valid_svg_document() {
        let svg = render_qr_svg("tsdevice:/?uuid=abc123&pub_key=def456").unwrap();
        assert!(svg.contains("<svg"));
        assert!(svg.contains("</svg>"));
    }
}
