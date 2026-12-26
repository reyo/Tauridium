use presage::libsignal_service::content::{Content, ContentBody, DataMessage, SyncMessage};
use presage::libsignal_service::proto::attachment_pointer::Flags as AttachmentPointerFlags;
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
pub(crate) const EVENT_REACTION_UPDATED: &str = "signal_reaction_updated";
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct SignalReaction {
    pub emoji: String,
    pub count: usize,
    pub reacted_by_me: bool,
    pub senders: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct SignalReactionUpdatedEvent {
    pub thread_id: String,
    pub target_timestamp: u64,
    pub reactions: Vec<SignalReaction>,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct SignalAttachment {
    pub index: usize,
    pub content_type: String,
    pub file_name: Option<String>,
    pub size: Option<u32>,
    pub is_image: bool,
    pub is_video: bool,
    pub is_gif: bool,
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
    pub reactions: Vec<SignalReaction>,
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
            let lower = content_type.to_ascii_lowercase();
            let is_image = lower.starts_with("image/");
            let is_video = lower.starts_with("video/");
            let flags = ptr.flags.unwrap_or(0);
            let is_gif =
                lower == "image/gif" || (flags & (AttachmentPointerFlags::Gif as u32) != 0);
            SignalAttachment {
                index,
                content_type,
                file_name: ptr.file_name.clone(),
                size: ptr.size,
                is_image,
                is_video,
                is_gif,
                width: ptr.width,
                height: ptr.height,
            }
        })
        .collect()
}

pub(crate) fn attachment_preview_label(attachments: &[SignalAttachment]) -> Option<String> {
    let first = attachments.first()?;
    let extra = attachments.len().saturating_sub(1);
    if first.is_gif {
        Some(if extra > 0 {
            format!("GIF (+{extra})")
        } else {
            "GIF".to_string()
        })
    } else if first.is_image {
        Some(if extra > 0 {
            format!("Photo (+{extra})")
        } else {
            "Photo".to_string()
        })
    } else if first.is_video {
        Some(if extra > 0 {
            format!("Video (+{extra})")
        } else {
            "Video".to_string()
        })
    } else if extra > 0 {
        Some(format!("Attachments ({})", attachments.len()))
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

pub(crate) struct ExtractedReaction {
    pub thread: Thread,
    pub author_id: String,
    pub target_timestamp: u64,
    pub emoji: String,
    pub remove: bool,
}

pub(crate) fn extract_reaction(content: &Content) -> Option<ExtractedReaction> {
    let thread = Thread::try_from(content).ok()?;
    let (dm, _is_sync_sent) = extract_data_message(content)?;
    let reaction = dm.reaction.as_ref()?;
    let target_timestamp = reaction.target_sent_timestamp?;
    let emoji = reaction.emoji.as_deref().unwrap_or("").trim().to_owned();
    let remove = reaction.remove.unwrap_or(false);
    if !remove && emoji.is_empty() {
        return None;
    }
    Some(ExtractedReaction {
        thread,
        author_id: content.metadata.sender.service_id_string(),
        target_timestamp,
        emoji,
        remove,
    })
}

pub(crate) fn summarize_reactions(
    by_author: &std::collections::HashMap<String, String>,
    own_id: Option<&str>,
    contact_names: &std::collections::HashMap<String, String>,
) -> Vec<SignalReaction> {
    if by_author.is_empty() {
        return Vec::new();
    }
    let mut grouped: std::collections::BTreeMap<&str, (usize, bool, Vec<String>)> =
        std::collections::BTreeMap::new();
    for (author_id, emoji) in by_author {
        let entry = grouped.entry(emoji.as_str()).or_default();
        entry.0 += 1;
        let is_me = own_id.is_some_and(|me| me == author_id);
        if is_me {
            entry.1 = true;
            entry.2.push("You".to_string());
        } else {
            let label = contact_names
                .get(author_id)
                .cloned()
                .unwrap_or_else(|| author_id.clone());
            entry.2.push(label);
        }
    }
    let mut list: Vec<SignalReaction> = grouped
        .into_iter()
        .map(|(emoji, (count, reacted_by_me, mut senders))| {
            senders.sort();
            SignalReaction {
                emoji: emoji.to_owned(),
                count,
                reacted_by_me,
                senders,
            }
        })
        .collect();
    list.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.emoji.cmp(&b.emoji)));
    list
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
        Some("avif") => "image/avif",
        Some("bmp") => "image/bmp",
        Some("svg") => "image/svg+xml",
        Some("pdf") => "application/pdf",
        Some("txt" | "log" | "md") => "text/plain",
        Some("json") => "application/json",
        Some("zip") => "application/zip",
        Some("mp4" | "m4v") => "video/mp4",
        Some("webm") => "video/webm",
        Some("mov") => "video/quicktime",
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

pub(crate) fn detect_media_mime(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        "image/jpeg"
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        "image/gif"
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "image/webp"
    } else if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        "video/mp4"
    } else if bytes.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]) {
        "video/webm"
    } else {
        "application/octet-stream"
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
    use std::collections::HashMap;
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
    fn mime_helpers_detect_common_types_and_video_gifs() {
        assert_eq!(guess_mime_type("photo.PNG"), "image/png");
        assert_eq!(guess_mime_type("clip.mp4"), "video/mp4");
        assert_eq!(guess_mime_type("loop.webm"), "video/webm");
        assert_eq!(guess_mime_type("anim.gif"), "image/gif");
        assert_eq!(guess_mime_type("doc.pdf"), "application/pdf");
        assert_eq!(detect_image_mime(b"\x89PNG\r\n\x1a\nrest"), "image/png");
        assert_eq!(detect_image_mime(b"\xff\xd8\xff\xe0"), "image/jpeg");
        assert_eq!(detect_media_mime(b"GIF89a..."), "image/gif");
        assert_eq!(detect_media_mime(b"\x00\x00\x00\x18ftypmp42"), "video/mp4");
        assert_eq!(
            detect_media_mime(&[0x1a, 0x45, 0xdf, 0xa3, 0x9f]),
            "video/webm"
        );
    }

    #[test]
    fn map_attachments_identifies_video_gifs_and_preview_labels() {
        let pointers = vec![
            AttachmentPointer {
                content_type: Some("video/mp4".to_string()),
                flags: Some(AttachmentPointerFlags::Gif as u32),
                ..Default::default()
            },
            AttachmentPointer {
                content_type: Some("image/png".to_string()),
                ..Default::default()
            },
        ];
        let mapped = map_attachments(&pointers);
        assert_eq!(mapped.len(), 2);
        assert!(mapped[0].is_video && mapped[0].is_gif && !mapped[0].is_image);
        assert!(mapped[1].is_image && !mapped[1].is_gif && !mapped[1].is_video);
        assert_eq!(
            attachment_preview_label(&mapped).as_deref(),
            Some("GIF (+1)")
        );
    }

    #[test]
    fn summarize_reactions_groups_counts_and_resolves_names() {
        let mut by_author = HashMap::new();
        by_author.insert("me".to_string(), "👍".to_string());
        by_author.insert("alice".to_string(), "👍".to_string());
        by_author.insert("bob".to_string(), "❤️".to_string());

        let mut names = HashMap::new();
        names.insert("alice".to_string(), "Alice".to_string());
        names.insert("bob".to_string(), "Bob".to_string());

        let summary = summarize_reactions(&by_author, Some("me"), &names);
        assert_eq!(summary.len(), 2);
        assert_eq!(summary[0].emoji, "👍");
        assert_eq!(summary[0].count, 2);
        assert!(summary[0].reacted_by_me);
        assert_eq!(summary[0].senders, vec!["Alice", "You"]);
        assert_eq!(summary[1].emoji, "❤️");
        assert_eq!(summary[1].count, 1);
        assert!(!summary[1].reacted_by_me);
        assert_eq!(summary[1].senders, vec!["Bob"]);
    }
}
