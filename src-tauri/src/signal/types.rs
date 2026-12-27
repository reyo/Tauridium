use presage::libsignal_service::content::{Content, ContentBody, DataMessage, SyncMessage};
use presage::libsignal_service::proto::attachment_pointer::Flags as AttachmentPointerFlags;
use presage::libsignal_service::proto::body_range::{AssociatedValue, Style as BodyRangeStyle};
use presage::libsignal_service::proto::data_message::Flags as DataMessageFlags;
use presage::libsignal_service::proto::sync_message::Content as SyncContent;
use presage::libsignal_service::proto::{AttachmentPointer, BodyRange, EditMessage};
use presage::libsignal_service::protocol::{Aci, ServiceId};
use presage::libsignal_service::zkgroup::GroupMasterKeyBytes;
use presage::store::{ContentExt, Thread};
use qrcode::render::svg;
use qrcode::QrCode;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub(crate) const SIGNAL_RECIPE_ID: &str = "tauridium-signal";

pub(crate) const EVENT_LINKING_URI: &str = "signal_linking_uri";
pub(crate) const EVENT_STATUS_CHANGED: &str = "signal_status_changed";
pub(crate) const EVENT_MESSAGE_RECEIVED: &str = "signal_message_received";
pub(crate) const EVENT_MESSAGE_DELETED: &str = "signal_message_deleted";
pub(crate) const EVENT_MESSAGE_EDITED: &str = "signal_message_edited";
pub(crate) const EVENT_TYPING_UPDATED: &str = "signal_typing_updated";
pub(crate) const EVENT_THREADS_UPDATED: &str = "signal_threads_updated";
pub(crate) const EVENT_FOLDERS_UPDATED: &str = "signal_folders_updated";
pub(crate) const EVENT_RECEIPT_UPDATED: &str = "signal_receipt_updated";
pub(crate) const EVENT_REACTION_UPDATED: &str = "signal_reaction_updated";
pub(crate) const EVENT_SYNC_PROGRESS: &str = "signal_sync_progress";
pub(crate) const EVENT_PINNED_UPDATED: &str = "signal_pinned_updated";
pub(crate) const EVENT_POLL_UPDATED: &str = "signal_poll_updated";
pub(crate) const EVENT_SAFETY_CHANGED: &str = "signal_safety_changed";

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
pub(crate) struct SignalMessageDeletedEvent {
    pub thread_id: String,
    pub timestamp: u64,
    pub deleted_by_me: bool,
    pub hard_delete: bool,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct SignalMessageEditedEvent {
    pub thread_id: String,
    pub target_timestamp: u64,
    pub body: String,
    pub body_ranges: Vec<SignalBodyRange>,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct SignalTypingUpdatedEvent {
    pub thread_id: String,
    pub sender_id: String,
    pub sender_name: String,
    pub started: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SignalBodyRange {
    pub start: u32,
    pub length: u32,
    pub style: Option<String>,
    pub mention_id: Option<String>,
    pub mention_name: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct SignalQuote {
    pub id: u64,
    pub author_id: String,
    pub author_name: String,
    pub text: String,
    pub attachment_label: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct SignalLinkPreview {
    pub url: String,
    pub title: String,
    pub description: String,
    pub has_image: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct SignalSticker {
    pub emoji: Option<String>,
    pub content_type: String,
    pub has_data: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct SignalPollOption {
    pub index: u32,
    pub text: String,
    pub count: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct SignalPoll {
    pub question: String,
    pub allow_multiple: bool,
    pub closed: bool,
    pub options: Vec<SignalPollOption>,
    pub my_votes: Vec<u32>,
    pub total_voters: usize,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct SignalPollUpdatedEvent {
    pub thread_id: String,
    pub target_timestamp: u64,
    pub poll: SignalPoll,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct SignalPinnedMessage {
    pub target_author_id: String,
    pub target_timestamp: u64,
    pub preview_text: String,
    pub sender_name: String,
    pub expires_at: Option<u64>,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct SignalPinnedUpdatedEvent {
    pub thread_id: String,
    pub pinned_messages: Vec<SignalPinnedMessage>,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct SignalSafetyChangedEvent {
    pub thread_id: String,
    pub changed: bool,
    pub is_verified: bool,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct SignalSafetyNumber {
    pub thread_id: String,
    pub display_number: String,
    pub qr_svg: String,
    pub is_verified: bool,
    pub changed: bool,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct SignalMessageRecipientStatus {
    pub recipient_id: String,
    pub recipient_name: String,
    pub delivered_at: Option<u64>,
    pub read_at: Option<u64>,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct SignalMessageInfo {
    pub thread_id: String,
    pub timestamp: u64,
    pub sender_name: String,
    pub is_outgoing: bool,
    pub delivery_status: String,
    pub body_length: usize,
    pub attachment_count: usize,
    pub recipients: Vec<SignalMessageRecipientStatus>,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct SignalThreadMediaItem {
    pub kind: String,
    pub timestamp: u64,
    pub sender_name: String,
    pub attachment_index: Option<usize>,
    pub content_type: Option<String>,
    pub file_name: Option<String>,
    pub size: Option<u32>,
    pub is_video: bool,
    pub is_gif: bool,
    pub url: Option<String>,
    pub title: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct SignalAccountSettings {
    pub given_name: String,
    pub family_name: String,
    pub about: String,
    pub about_emoji: String,
    pub username: Option<String>,
    pub phone_number: Option<String>,
    pub device_name: String,
    pub read_receipts: bool,
    pub typing_indicators: bool,
    pub link_previews: bool,
    pub unidentified_delivery_indicators: bool,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct SignalStickerEntry {
    pub id: u32,
    pub emoji: Option<String>,
    pub content_type: String,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct SignalStickerPackSummary {
    pub pack_id: String,
    pub pack_key: String,
    pub title: String,
    pub author: String,
    pub cover_id: Option<u32>,
    pub stickers: Vec<SignalStickerEntry>,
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
    pub is_audio: bool,
    pub is_voice_note: bool,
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
    pub is_muted: bool,
    pub muted_until: Option<u64>,
    pub is_blocked: bool,
    pub is_message_request: bool,
    pub nickname: Option<String>,
    pub note: Option<String>,
    pub chat_theme: String,
    pub safety_number_changed: bool,
    pub is_verified: bool,
    pub pinned_messages: Vec<SignalPinnedMessage>,
    pub expire_timer: u32,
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
    pub is_edited: bool,
    pub is_deleted: bool,
    pub deleted_by_me: bool,
    pub quote: Option<SignalQuote>,
    pub body_ranges: Vec<SignalBodyRange>,
    pub previews: Vec<SignalLinkPreview>,
    pub sticker: Option<SignalSticker>,
    pub poll: Option<SignalPoll>,
    pub is_pinned: bool,
    pub is_view_once: bool,
    pub is_view_once_viewed: bool,
    pub expires_in_seconds: u32,
    pub expires_at: Option<u64>,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct SignalMessageReceivedEvent {
    pub thread_id: String,
    pub message: SignalMessage,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct SignalSearchResult {
    pub thread_id: String,
    pub thread_title: String,
    pub timestamp: u64,
    pub sender_name: String,
    pub body: String,
    pub is_outgoing: bool,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct SignalGroupMember {
    pub id: String,
    pub name: String,
    pub role: String,
    pub is_self: bool,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct SignalGroupInfo {
    pub thread_id: String,
    pub title: String,
    pub description: Option<String>,
    pub expire_timer: u32,
    pub is_admin: bool,
    pub members: Vec<SignalGroupMember>,
    pub pending_count: usize,
    pub invite_link_url: Option<String>,
    pub invite_link_mode: String,
    pub attributes_access: String,
    pub members_access: String,
    pub announcements_only: bool,
    pub requesting_members: Vec<SignalGroupMember>,
}

fn default_show_muted_chats() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SignalChatFolder {
    pub id: String,
    pub name: String,
    pub position: u32,
    pub is_all_chats: bool,
    #[serde(default)]
    pub show_only_unread: bool,
    #[serde(default = "default_show_muted_chats")]
    pub show_muted_chats: bool,
    #[serde(default)]
    pub include_all_individual_chats: bool,
    #[serde(default)]
    pub include_all_group_chats: bool,
    #[serde(default)]
    pub included_thread_ids: Vec<String>,
    #[serde(default)]
    pub excluded_thread_ids: Vec<String>,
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
    render_qr_bytes_svg(uri.as_bytes())
}

pub(crate) fn render_qr_bytes_svg(bytes: &[u8]) -> Result<String, String> {
    let code =
        QrCode::new(bytes).map_err(|error| format!("Unable to encode Signal QR code: {error}"))?;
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
            let is_voice_note = (flags & (AttachmentPointerFlags::VoiceMessage as u32)) != 0;
            let is_audio = is_voice_note || lower.starts_with("audio/");
            SignalAttachment {
                index,
                content_type,
                file_name: ptr.file_name.clone(),
                size: ptr.size,
                is_image,
                is_video,
                is_gif,
                is_audio,
                is_voice_note,
                width: ptr.width,
                height: ptr.height,
            }
        })
        .collect()
}

pub(crate) fn map_body_ranges(ranges: &[BodyRange]) -> Vec<SignalBodyRange> {
    ranges
        .iter()
        .filter_map(|range| {
            let start = range.start.unwrap_or(0);
            let length = range.length.unwrap_or(0);
            if length == 0 {
                return None;
            }
            match range.associated_value.as_ref()? {
                AssociatedValue::Style(raw_style) => {
                    let style = match BodyRangeStyle::try_from(*raw_style).ok()? {
                        BodyRangeStyle::Bold => "bold",
                        BodyRangeStyle::Italic => "italic",
                        BodyRangeStyle::Spoiler => "spoiler",
                        BodyRangeStyle::Strikethrough => "strikethrough",
                        BodyRangeStyle::Monospace => "monospace",
                        BodyRangeStyle::None => return None,
                    };
                    Some(SignalBodyRange {
                        start,
                        length,
                        style: Some(style.to_owned()),
                        mention_id: None,
                        mention_name: None,
                    })
                }
                AssociatedValue::MentionAci(aci) => {
                    let trimmed = aci.trim();
                    if trimmed.is_empty() {
                        return None;
                    }
                    Some(SignalBodyRange {
                        start,
                        length,
                        style: None,
                        mention_id: Some(trimmed.to_owned()),
                        mention_name: None,
                    })
                }
                AssociatedValue::MentionAciBinary(bytes) => {
                    let sid = ServiceId::parse_from_service_id_binary(bytes)
                        .or_else(|| Uuid::from_slice(bytes).ok().map(|u| Aci::from(u).into()))?;
                    Some(SignalBodyRange {
                        start,
                        length,
                        style: None,
                        mention_id: Some(sid.service_id_string()),
                        mention_name: None,
                    })
                }
            }
        })
        .collect()
}

pub(crate) fn attachment_preview_label(attachments: &[SignalAttachment]) -> Option<String> {
    let first = attachments.first()?;
    let extra = attachments.len().saturating_sub(1);
    if first.is_voice_note {
        Some(if extra > 0 {
            format!("Voice message (+{extra})")
        } else {
            "Voice message".to_string()
        })
    } else if first.is_audio {
        Some(if extra > 0 {
            format!("Audio (+{extra})")
        } else {
            "Audio".to_string()
        })
    } else if first.is_gif {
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

pub(crate) struct ExtractedQuote {
    pub id: u64,
    pub author_id: String,
    pub text: String,
    pub attachment_label: Option<String>,
}

pub(crate) struct ExtractedPollCreate {
    pub question: String,
    pub allow_multiple: bool,
    pub options: Vec<String>,
}

pub(crate) struct ExtractedPollVote {
    pub thread: Thread,
    pub voter_id: String,
    pub target_timestamp: u64,
    pub option_indexes: Vec<u32>,
    pub vote_count: u32,
}

pub(crate) struct ExtractedPollTerminate {
    pub thread: Thread,
    pub target_timestamp: u64,
}

pub(crate) struct ExtractedPinMessage {
    pub thread: Thread,
    pub target_author_id: String,
    pub target_timestamp: u64,
    pub expires_at: Option<u64>,
}

pub(crate) struct ExtractedUnpinMessage {
    pub thread: Thread,
    pub target_timestamp: u64,
}

pub(crate) struct ExtractedMessage {
    pub thread: Thread,
    pub sender_id: String,
    pub body: String,
    pub timestamp: u64,
    pub is_outgoing: bool,
    pub is_deleted: bool,
    pub attachments: Vec<SignalAttachment>,
    pub quote: Option<ExtractedQuote>,
    pub body_ranges: Vec<SignalBodyRange>,
    pub previews: Vec<SignalLinkPreview>,
    pub sticker: Option<SignalSticker>,
    pub poll_create: Option<ExtractedPollCreate>,
    pub is_view_once: bool,
    pub expires_in_seconds: u32,
}

pub(crate) struct ExtractedReaction {
    pub thread: Thread,
    pub author_id: String,
    pub target_timestamp: u64,
    pub emoji: String,
    pub remove: bool,
}

pub(crate) struct ExtractedRemoteDelete {
    pub thread: Thread,
    pub target_timestamp: u64,
    pub is_outgoing: bool,
}

pub(crate) struct ExtractedEdit {
    pub thread: Thread,
    pub target_timestamp: u64,
    pub edit_timestamp: u64,
    pub body: String,
    pub body_ranges: Vec<SignalBodyRange>,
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

pub(crate) fn extract_remote_delete(
    content: &Content,
    own_service_id: Option<ServiceId>,
) -> Option<ExtractedRemoteDelete> {
    let thread = Thread::try_from(content).ok()?;
    let (dm, is_sync_sent) = extract_data_message(content)?;
    let target_timestamp = dm
        .delete
        .as_ref()
        .and_then(|d| d.target_sent_timestamp)
        .or_else(|| {
            dm.admin_delete
                .as_ref()
                .and_then(|d| d.target_sent_timestamp)
        })?;
    let is_outgoing =
        is_sync_sent || own_service_id.is_some_and(|me| me == content.metadata.sender);
    Some(ExtractedRemoteDelete {
        thread,
        target_timestamp,
        is_outgoing,
    })
}

pub(crate) fn extract_edit_message(content: &Content) -> Option<ExtractedEdit> {
    let thread = Thread::try_from(content).ok()?;
    let edit: &EditMessage = match &content.body {
        ContentBody::EditMessage(edit) => edit,
        ContentBody::SynchronizeMessage(SyncMessage {
            content: Some(SyncContent::Sent(sent)),
            ..
        }) => sent.edit_message.as_ref()?,
        _ => return None,
    };
    let target_timestamp = edit.target_sent_timestamp?;
    let dm = edit.data_message.as_ref()?;
    let body = dm.body.as_deref().unwrap_or("").trim().to_owned();
    let body_ranges = map_body_ranges(&dm.body_ranges);
    let edit_timestamp = dm
        .timestamp
        .unwrap_or_else(|| content.metadata.client_timestamp.timestamp_millis() as u64);
    Some(ExtractedEdit {
        thread,
        target_timestamp,
        edit_timestamp,
        body,
        body_ranges,
    })
}

fn decode_aci_binary(bytes: &[u8]) -> Option<String> {
    let sid = ServiceId::parse_from_service_id_binary(bytes)
        .or_else(|| Uuid::from_slice(bytes).ok().map(|u| Aci::from(u).into()))?;
    Some(sid.service_id_string())
}

pub(crate) fn extract_poll_create_from_dm(dm: &DataMessage) -> Option<ExtractedPollCreate> {
    let poll = dm.poll_create.as_ref()?;
    let question = poll.question.as_deref().unwrap_or("").trim().to_owned();
    let options: Vec<String> = poll
        .options
        .iter()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect();
    if question.is_empty() || options.len() < 2 {
        return None;
    }
    Some(ExtractedPollCreate {
        question,
        allow_multiple: poll.allow_multiple.unwrap_or(false),
        options,
    })
}

pub(crate) fn extract_poll_vote(content: &Content) -> Option<ExtractedPollVote> {
    let thread = Thread::try_from(content).ok()?;
    let (dm, _is_sync_sent) = extract_data_message(content)?;
    let vote = dm.poll_vote.as_ref()?;
    let target_timestamp = vote.target_sent_timestamp?;
    Some(ExtractedPollVote {
        thread,
        voter_id: content.metadata.sender.service_id_string(),
        target_timestamp,
        option_indexes: vote.option_indexes.clone(),
        vote_count: vote.vote_count.unwrap_or(0),
    })
}

pub(crate) fn extract_poll_terminate(content: &Content) -> Option<ExtractedPollTerminate> {
    let thread = Thread::try_from(content).ok()?;
    let (dm, _is_sync_sent) = extract_data_message(content)?;
    let terminate = dm.poll_terminate.as_ref()?;
    let target_timestamp = terminate.target_sent_timestamp?;
    Some(ExtractedPollTerminate {
        thread,
        target_timestamp,
    })
}

pub(crate) fn extract_pin_message(content: &Content, now_ms: u64) -> Option<ExtractedPinMessage> {
    use presage::libsignal_service::proto::data_message::pin_message::PinDuration;
    let thread = Thread::try_from(content).ok()?;
    let (dm, _is_sync_sent) = extract_data_message(content)?;
    let pin = dm.pin_message.as_ref()?;
    let target_timestamp = pin.target_sent_timestamp?;
    let target_author_id = pin
        .target_author_aci_binary
        .as_deref()
        .and_then(decode_aci_binary)
        .unwrap_or_default();
    let expires_at = match pin.pin_duration {
        Some(PinDuration::PinDurationSeconds(secs)) if secs > 0 => {
            Some(now_ms.saturating_add(u64::from(secs).saturating_mul(1000)))
        }
        _ => None,
    };
    Some(ExtractedPinMessage {
        thread,
        target_author_id,
        target_timestamp,
        expires_at,
    })
}

pub(crate) fn extract_unpin_message(content: &Content) -> Option<ExtractedUnpinMessage> {
    let thread = Thread::try_from(content).ok()?;
    let (dm, _is_sync_sent) = extract_data_message(content)?;
    let unpin = dm.unpin_message.as_ref()?;
    let target_timestamp = unpin.target_sent_timestamp?;
    Some(ExtractedUnpinMessage {
        thread,
        target_timestamp,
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

fn extract_quote(dm: &DataMessage) -> Option<ExtractedQuote> {
    let quote = dm.quote.as_ref()?;
    let id = quote.id?;
    let author_id = quote
        .author_aci_binary
        .as_deref()
        .and_then(|bytes| {
            ServiceId::parse_from_service_id_binary(bytes)
                .or_else(|| Uuid::from_slice(bytes).ok().map(|u| Aci::from(u).into()))
        })
        .map(|sid| sid.service_id_string())
        .or_else(|| {
            quote
                .author_aci
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        })
        .unwrap_or_default();
    let text = quote.text.as_deref().unwrap_or("").trim().to_owned();
    let attachment_label = quote.attachments.first().map(|att| {
        let ct = att
            .content_type
            .as_deref()
            .unwrap_or("")
            .to_ascii_lowercase();
        if ct.starts_with("image/gif") {
            "GIF".to_string()
        } else if ct.starts_with("image/") {
            "Photo".to_string()
        } else if ct.starts_with("video/") {
            "Video".to_string()
        } else if ct.starts_with("audio/") {
            "Audio".to_string()
        } else if let Some(name) = att.file_name.as_deref().filter(|n| !n.trim().is_empty()) {
            name.to_owned()
        } else {
            "Attachment".to_string()
        }
    });
    if text.is_empty() && attachment_label.is_none() {
        return None;
    }
    Some(ExtractedQuote {
        id,
        author_id,
        text,
        attachment_label,
    })
}

fn extract_previews(dm: &DataMessage) -> Vec<SignalLinkPreview> {
    dm.preview
        .iter()
        .filter_map(|p| {
            let url = p.url.as_deref()?.trim();
            if !(url.starts_with("https://") || url.starts_with("http://")) {
                return None;
            }
            let title = p.title.as_deref().unwrap_or("").trim().to_owned();
            let description = p.description.as_deref().unwrap_or("").trim().to_owned();
            Some(SignalLinkPreview {
                url: url.to_owned(),
                title: if title.is_empty() {
                    url.to_owned()
                } else {
                    title
                },
                description,
                has_image: p
                    .image
                    .as_ref()
                    .and_then(|img| img.attachment_identifier.as_ref())
                    .is_some(),
            })
        })
        .collect()
}

fn extract_sticker(dm: &DataMessage) -> Option<SignalSticker> {
    let sticker = dm.sticker.as_ref()?;
    let data = sticker.data.as_ref();
    let content_type = data
        .and_then(|ptr| ptr.content_type.clone())
        .unwrap_or_else(|| "image/webp".to_string());
    let has_data = data
        .and_then(|ptr| ptr.attachment_identifier.as_ref())
        .is_some();
    let emoji = sticker
        .emoji
        .as_deref()
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .map(str::to_owned);
    if !has_data && emoji.is_none() {
        return None;
    }
    Some(SignalSticker {
        emoji,
        content_type,
        has_data,
    })
}

pub(crate) fn extract_display_message(
    content: &Content,
    own_service_id: Option<ServiceId>,
) -> Option<ExtractedMessage> {
    extract_display_message_in_thread(content, own_service_id, None)
}

pub(crate) fn extract_display_message_in_thread(
    content: &Content,
    own_service_id: Option<ServiceId>,
    known_thread: Option<&Thread>,
) -> Option<ExtractedMessage> {
    // Remotely deleted messages are stored by `presage` as `NullMessage` rows in the thread.
    if matches!(&content.body, ContentBody::NullMessage(_)) {
        let thread = known_thread?.clone();
        let is_outgoing = own_service_id
            .is_some_and(|me| content.metadata.sender == me || content.metadata.destination != me);
        return Some(ExtractedMessage {
            thread,
            sender_id: content.metadata.sender.service_id_string(),
            body: String::new(),
            timestamp: content.timestamp(),
            is_outgoing,
            is_deleted: true,
            attachments: Vec::new(),
            quote: None,
            body_ranges: Vec::new(),
            previews: Vec::new(),
            sticker: None,
            poll_create: None,
            is_view_once: false,
            expires_in_seconds: 0,
        });
    }

    let thread = match known_thread {
        Some(t) => t.clone(),
        None => Thread::try_from(content).ok()?,
    };
    let (dm, is_sync_sent) = extract_data_message(content)?;
    if dm.delete.is_some()
        || dm.admin_delete.is_some()
        || dm.reaction.is_some()
        || dm.poll_vote.is_some()
        || dm.poll_terminate.is_some()
        || dm.pin_message.is_some()
        || dm.unpin_message.is_some()
    {
        return None;
    }

    let body = dm.body.as_deref().unwrap_or("").trim();
    let attachments = map_attachments(&dm.attachments);
    let sticker = extract_sticker(dm);
    let poll_create = extract_poll_create_from_dm(dm);
    let is_view_once = dm.is_view_once.unwrap_or(false);
    if body.is_empty()
        && attachments.is_empty()
        && sticker.is_none()
        && poll_create.is_none()
        && !is_view_once
    {
        return None;
    }
    if (dm.flags.unwrap_or(0) & (DataMessageFlags::ExpirationTimerUpdate as u32)) != 0
        && body.is_empty()
        && attachments.is_empty()
        && sticker.is_none()
        && poll_create.is_none()
    {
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
        is_deleted: false,
        attachments,
        quote: extract_quote(dm),
        body_ranges: map_body_ranges(&dm.body_ranges),
        previews: extract_previews(dm),
        sticker,
        poll_create,
        is_view_once,
        expires_in_seconds: dm.expire_timer.unwrap_or(0),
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
        Some("m4a" | "aac") => "audio/aac",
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
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WAVE" {
        "audio/wav"
    } else if bytes.starts_with(b"OggS") {
        "audio/ogg"
    } else if bytes.starts_with(b"ID3")
        || (bytes.len() >= 2 && bytes[0] == 0xff && (bytes[1] & 0xe0) == 0xe0)
    {
        "audio/mpeg"
    } else if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        if &bytes[8..12] == b"M4A " {
            "audio/mp4"
        } else {
            "video/mp4"
        }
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
    use presage::libsignal_service::content::Metadata;
    use presage::libsignal_service::proto::{data_message, NullMessage};
    use presage::libsignal_service::push_service::DEFAULT_DEVICE_ID;
    use std::collections::HashMap;

    fn sample_metadata(sender: ServiceId, destination: ServiceId, ts: i64) -> Metadata {
        let dt = chrono::DateTime::from_timestamp_millis(ts).unwrap();
        Metadata {
            sender,
            destination,
            sender_device: *DEFAULT_DEVICE_ID,
            server_guid: None,
            client_timestamp: dt,
            server_timestamp: dt,
            needs_receipt: false,
            unidentified_sender: false,
            was_plaintext: false,
            pni_verified: None,
        }
    }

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
        assert_eq!(guess_mime_type("voice.ogg"), "audio/ogg");
        assert_eq!(guess_mime_type("doc.pdf"), "application/pdf");
        assert_eq!(detect_image_mime(b"\x89PNG\r\n\x1a\nrest"), "image/png");
        assert_eq!(detect_image_mime(b"\xff\xd8\xff\xe0"), "image/jpeg");
        assert_eq!(detect_media_mime(b"GIF89a..."), "image/gif");
        assert_eq!(detect_media_mime(b"\x00\x00\x00\x18ftypmp42"), "video/mp4");
        assert_eq!(detect_media_mime(b"OggS\x00\x02"), "audio/ogg");
        assert_eq!(
            detect_media_mime(&[0x1a, 0x45, 0xdf, 0xa3, 0x9f]),
            "video/webm"
        );
    }

    #[test]
    fn map_attachments_identifies_video_gifs_voice_notes_and_preview_labels() {
        let pointers = vec![
            AttachmentPointer {
                content_type: Some("video/mp4".to_string()),
                flags: Some(AttachmentPointerFlags::Gif as u32),
                ..Default::default()
            },
            AttachmentPointer {
                content_type: Some("audio/aac".to_string()),
                flags: Some(AttachmentPointerFlags::VoiceMessage as u32),
                ..Default::default()
            },
        ];
        let mapped = map_attachments(&pointers);
        assert_eq!(mapped.len(), 2);
        assert!(mapped[0].is_video && mapped[0].is_gif && !mapped[0].is_audio);
        assert!(mapped[1].is_audio && mapped[1].is_voice_note && !mapped[1].is_video);
        assert_eq!(
            attachment_preview_label(&mapped).as_deref(),
            Some("GIF (+1)")
        );
        assert_eq!(
            attachment_preview_label(&mapped[1..]).as_deref(),
            Some("Voice message")
        );
    }

    #[test]
    fn extracts_deleted_tombstones_edits_quotes_and_body_ranges() {
        let me = ServiceId::from(Aci::from(Uuid::from_u128(1)));
        let peer = ServiceId::from(Aci::from(Uuid::from_u128(2)));
        let thread = Thread::Contact(peer);

        // NullMessage stored in thread represents a remotely deleted message tombstone.
        let tombstone = Content {
            metadata: sample_metadata(Aci::from(Uuid::nil()).into(), me, 1700000001000),
            body: ContentBody::NullMessage(NullMessage::default()),
        };
        assert!(extract_display_message(&tombstone, Some(me)).is_none());
        let extracted_tombstone =
            extract_display_message_in_thread(&tombstone, Some(me), Some(&thread)).unwrap();
        assert!(extracted_tombstone.is_deleted);
        assert_eq!(extracted_tombstone.timestamp, 1700000001000);

        // Remote delete message extraction.
        let delete_content = Content {
            metadata: sample_metadata(peer, me, 1700000002000),
            body: ContentBody::DataMessage(DataMessage {
                delete: Some(data_message::Delete {
                    target_sent_timestamp: Some(1700000001000),
                }),
                ..Default::default()
            }),
        };
        let remote_del = extract_remote_delete(&delete_content, Some(me)).unwrap();
        assert_eq!(remote_del.target_timestamp, 1700000001000);
        assert!(!remote_del.is_outgoing);
        assert!(extract_display_message(&delete_content, Some(me)).is_none());

        // EditMessage extraction with styled body range.
        let edit_content = Content {
            metadata: sample_metadata(peer, me, 1700000003000),
            body: ContentBody::EditMessage(EditMessage {
                target_sent_timestamp: Some(1700000001000),
                data_message: Some(DataMessage {
                    body: Some("Fixed text".to_string()),
                    timestamp: Some(1700000003000),
                    body_ranges: vec![BodyRange {
                        start: Some(0),
                        length: Some(5),
                        associated_value: Some(AssociatedValue::Style(BodyRangeStyle::Bold as i32)),
                    }],
                    ..Default::default()
                }),
            }),
        };
        let edit = extract_edit_message(&edit_content).unwrap();
        assert_eq!(edit.target_timestamp, 1700000001000);
        assert_eq!(edit.body, "Fixed text");
        assert_eq!(edit.body_ranges.len(), 1);
        assert_eq!(edit.body_ranges[0].style.as_deref(), Some("bold"));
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

    #[test]
    fn extracts_polls_and_pins_and_filters_control_messages() {
        let me = ServiceId::from(Aci::from(Uuid::from_u128(1)));
        let peer = ServiceId::from(Aci::from(Uuid::from_u128(2)));
        let peer_bytes = peer.service_id_binary();

        let poll_msg = Content {
            metadata: sample_metadata(peer, me, 1700000010000),
            body: ContentBody::DataMessage(DataMessage {
                poll_create: Some(data_message::PollCreate {
                    question: Some("Lunch?".to_string()),
                    allow_multiple: Some(true),
                    options: vec!["Sushi".to_string(), "Tacos".to_string(), " ".to_string()],
                }),
                ..Default::default()
            }),
        };
        let display_poll = extract_display_message(&poll_msg, Some(me)).unwrap();
        let pc = display_poll.poll_create.unwrap();
        assert_eq!(pc.question, "Lunch?");
        assert!(pc.allow_multiple);
        assert_eq!(pc.options, vec!["Sushi", "Tacos"]);

        let vote_msg = Content {
            metadata: sample_metadata(peer, me, 1700000011000),
            body: ContentBody::DataMessage(DataMessage {
                poll_vote: Some(data_message::PollVote {
                    target_author_aci_binary: Some(peer_bytes.clone()),
                    target_sent_timestamp: Some(1700000010000),
                    option_indexes: vec![1],
                    vote_count: Some(2),
                }),
                ..Default::default()
            }),
        };
        assert!(extract_display_message(&vote_msg, Some(me)).is_none());
        let vote = extract_poll_vote(&vote_msg).unwrap();
        assert_eq!(vote.target_timestamp, 1700000010000);
        assert_eq!(vote.option_indexes, vec![1]);
        assert_eq!(vote.vote_count, 2);

        let term_msg = Content {
            metadata: sample_metadata(peer, me, 1700000012000),
            body: ContentBody::DataMessage(DataMessage {
                poll_terminate: Some(data_message::PollTerminate {
                    target_sent_timestamp: Some(1700000010000),
                }),
                ..Default::default()
            }),
        };
        assert!(extract_display_message(&term_msg, Some(me)).is_none());
        assert_eq!(
            extract_poll_terminate(&term_msg).unwrap().target_timestamp,
            1700000010000
        );

        let pin_msg = Content {
            metadata: sample_metadata(peer, me, 1700000013000),
            body: ContentBody::DataMessage(DataMessage {
                pin_message: Some(data_message::PinMessage {
                    target_author_aci_binary: Some(peer_bytes.clone()),
                    target_sent_timestamp: Some(1700000010000),
                    pin_duration: Some(data_message::pin_message::PinDuration::PinDurationSeconds(
                        3600,
                    )),
                }),
                ..Default::default()
            }),
        };
        assert!(extract_display_message(&pin_msg, Some(me)).is_none());
        let pin = extract_pin_message(&pin_msg, 1_000).unwrap();
        assert_eq!(pin.target_timestamp, 1700000010000);
        assert_eq!(pin.expires_at, Some(3_601_000));

        let unpin_msg = Content {
            metadata: sample_metadata(peer, me, 1700000014000),
            body: ContentBody::DataMessage(DataMessage {
                unpin_message: Some(data_message::UnpinMessage {
                    target_author_aci_binary: Some(peer_bytes),
                    target_sent_timestamp: Some(1700000010000),
                }),
                ..Default::default()
            }),
        };
        assert!(extract_display_message(&unpin_msg, Some(me)).is_none());
        assert_eq!(
            extract_unpin_message(&unpin_msg).unwrap().target_timestamp,
            1700000010000
        );
    }
}
