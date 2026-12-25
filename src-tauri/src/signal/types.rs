use presage::libsignal_service::content::{Content, ContentBody, DataMessage, SyncMessage};
use presage::libsignal_service::proto::sync_message::Content as SyncContent;
use presage::libsignal_service::proto::AttachmentPointer;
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
pub(crate) const EVENT_THREADS_UPDATED: &str = "signal_threads_updated";
pub(crate) const EVENT_RECEIPT_UPDATED: &str = "signal_receipt_updated";
pub(crate) const EVENT_SYNC_PROGRESS: &str = "signal_sync_progress";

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
pub(crate) struct SignalSyncProgressEvent {
    pub stage: String,
    pub detail: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct SignalReceiptUpdatedEvent {
    pub thread_id: String,
    pub delivered_until: u64,
    pub read_until: u64,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct SignalAttachment {
    pub index: usize,
    pub content_type: String,
    pub file_name: Option<String>,
    pub size: Option<u32>,
    pub is_image: bool,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct SignalAttachmentData {
    pub content_type: String,
    pub file_name: Option<String>,
    pub data_base64: String,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct SignalThreadSummary {
    pub thread_id: String,
    pub title: String,
    pub is_group: bool,
    pub is_note_to_self: bool,
    pub is_pinned: bool,
    pub pin_order: Option<u32>,
    pub is_archived: bool,
    pub last_message: Option<String>,
    pub last_timestamp: Option<u64>,
    pub unread_count: usize,
    pub marked_unread: bool,
    pub has_avatar: bool,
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
    pub delivery_status: String,
    pub attachments: Vec<SignalAttachment>,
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

pub(crate) fn decode_group_master_key(hex: &str) -> Option<GroupMasterKeyBytes> {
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

pub(crate) fn extract_data_message(content: &Content) -> Option<(&DataMessage, bool)> {
    match &content.body {
        ContentBody::DataMessage(dm) => Some((dm, false)),
        ContentBody::SynchronizeMessage(SyncMessage {
            content: Some(SyncContent::Sent(sent)),
            ..
        }) => sent.message.as_ref().map(|dm| (dm, true)),
        _ => None,
    }
}

pub(crate) fn map_attachments(pointers: &[AttachmentPointer]) -> Vec<SignalAttachment> {
    pointers
        .iter()
        .enumerate()
        .filter(|(_, ptr)| {
            ptr.content_type.as_deref() != Some(presage::manager::LONG_TEXT_CONTENT_TYPE)
        })
        .map(|(index, ptr)| {
            let content_type = ptr
                .content_type
                .clone()
                .unwrap_or_else(|| "application/octet-stream".to_string());
            let is_image = content_type.starts_with("image/");
            SignalAttachment {
                index,
                content_type,
                file_name: ptr.file_name.clone(),
                size: ptr.size,
                is_image,
                width: ptr.width,
                height: ptr.height,
            }
        })
        .collect()
}

pub(crate) fn attachment_preview_label(attachments: &[SignalAttachment]) -> Option<String> {
    let first = attachments.first()?;
    if first.is_image {
        Some(if attachments.len() > 1 {
            format!("Photo (+{})", attachments.len() - 1)
        } else {
            "Photo".to_string()
        })
    } else if let Some(name) = first.file_name.as_deref().filter(|n| !n.trim().is_empty()) {
        Some(format!("Attachment: {name}"))
    } else {
        Some("Attachment".to_string())
    }
}

pub(crate) struct ExtractedMessage {
    pub thread: Thread,
    pub sender_id: String,
    pub body: String,
    pub timestamp: u64,
    pub is_outgoing: bool,
    pub attachments: Vec<SignalAttachment>,
}

pub(crate) fn extract_display_message(
    content: &Content,
    own_service_id: Option<ServiceId>,
) -> Option<ExtractedMessage> {
    let thread = Thread::try_from(content).ok()?;
    let (dm, is_sync_sent) = extract_data_message(content)?;
    let body = dm.body.as_deref().unwrap_or("").trim();
    let attachments = map_attachments(&dm.attachments);
    if body.is_empty() && attachments.is_empty() {
        return None;
    }

    let sender = content.metadata.sender;
    let is_outgoing = is_sync_sent || own_service_id.is_some_and(|me| me == sender);
    Some(ExtractedMessage {
        thread,
        sender_id: sender.service_id_string(),
        body: body.to_owned(),
        timestamp: content.timestamp(),
        is_outgoing,
        attachments,
    })
}

pub(crate) fn make_message_id(timestamp: u64, sender_id: &str) -> String {
    format!("{timestamp}:{sender_id}")
}

pub(crate) fn guess_mime_type(file_name: &str) -> String {
    let ext = std::path::Path::new(file_name)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("bmp") => "image/bmp",
        Some("svg") => "image/svg+xml",
        Some("pdf") => "application/pdf",
        Some("txt" | "log" | "md") => "text/plain",
        Some("json") => "application/json",
        Some("zip") => "application/zip",
        Some("mp4") => "video/mp4",
        Some("webm") => "video/webm",
        Some("mp3") => "audio/mpeg",
        Some("ogg" | "opus") => "audio/ogg",
        Some("wav") => "audio/wav",
        _ => "application/octet-stream",
    }
    .to_string()
}

pub(crate) fn detect_image_mime(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        "image/jpeg"
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        "image/gif"
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "image/webp"
    } else {
        "image/jpeg"
    }
}

pub(crate) fn delivery_status_for(
    is_outgoing: bool,
    timestamp: u64,
    delivered_until: u64,
    read_until: u64,
) -> String {
    if !is_outgoing {
        return "received".to_string();
    }
    if read_until >= timestamp {
        "read".to_string()
    } else if delivered_until >= timestamp {
        "delivered".to_string()
    } else {
        "sent".to_string()
    }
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
        let svg = render_qr_svg("sgnl://linkdevice?uuid=abc123&pub_key=def456").unwrap();
        assert!(svg.contains("<svg"));
        assert!(svg.contains("</svg>"));
    }

    #[test]
    fn delivery_status_tracks_sent_delivered_and_read() {
        assert_eq!(delivery_status_for(true, 100, 50, 0), "sent");
        assert_eq!(delivery_status_for(true, 100, 100, 50), "delivered");
        assert_eq!(delivery_status_for(true, 100, 100, 100), "read");
        assert_eq!(delivery_status_for(false, 100, 200, 200), "received");
    }

    #[test]
    fn mime_helpers_detect_common_types() {
        assert_eq!(guess_mime_type("photo.PNG"), "image/png");
        assert_eq!(guess_mime_type("doc.pdf"), "application/pdf");
        assert_eq!(detect_image_mime(b"\x89PNG\r\n\x1a\nrest"), "image/png");
        assert_eq!(detect_image_mime(b"\xff\xd8\xff\xe0"), "image/jpeg");
    }
}
