use super::meta::{build_push_service, SignalMeta};
use super::types::{encode_thread_id, SignalSyncProgressEvent, EVENT_SYNC_PROGRESS};
use base64::Engine;
use futures::StreamExt;
use libsignal_message_backup::backup::frame_to_json_string;
use libsignal_message_backup::frame::{FileReaderFactory, FramesReader};
use libsignal_message_backup::key::MessageBackupKey;
use libsignal_message_backup::parse::VarintDelimitedReader;
use presage::libsignal_service::configuration::Endpoint;
use presage::libsignal_service::content::{
    Content, ContentBody, DataMessage, Metadata, SyncMessage,
};
use presage::libsignal_service::libsignal_account_keys::BackupKey;
use presage::libsignal_service::proto::attachment_pointer::{
    AttachmentIdentifier, Flags as AttachmentPointerFlags,
};
use presage::libsignal_service::proto::sync_message::{self, Content as SyncContent};
use presage::libsignal_service::proto::{AttachmentPointer, GroupContextV2};
use presage::libsignal_service::protocol::{Aci, ServiceId};
use presage::libsignal_service::push_service::{HttpAuthOverride, PushService, DEFAULT_DEVICE_ID};
use presage::libsignal_service::zkgroup::GroupMasterKeyBytes;
use presage::manager::Registered;
use presage::model::contacts::Contact;
use presage::store::{ContentsStore, Thread};
use presage::Manager as SignalManager;
use presage_store_sqlite::SqliteStore;
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::io::Write;
use std::path::Path;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, EventTarget};
use tokio::sync::watch;
use uuid::Uuid;

const TRANSFER_TIMEOUT: Duration = Duration::from_secs(180);
const POLL_WINDOW_SECS: u64 = 45;

#[derive(Deserialize)]
#[serde(untagged)]
enum TransferArchiveResponse {
    Ready { cdn: u32, key: String },
    Error { error: String },
}

enum BackupRecipient {
    SelfNote(ServiceId),
    Contact { service_id: ServiceId },
    Group { master_key: GroupMasterKeyBytes },
}

pub(crate) struct HistoryImportStats {
    pub chats: usize,
    pub messages: usize,
}

fn emit_progress(app: &AppHandle, stage: &str, detail: Option<String>) {
    let _ = app.emit_to(
        EventTarget::webview("main"),
        EVENT_SYNC_PROGRESS,
        &SignalSyncProgressEvent {
            stage: stage.to_string(),
            detail,
        },
    );
}

fn json_u64(value: Option<&Value>) -> Option<u64> {
    let v = value?;
    v.as_u64()
        .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
}

fn json_u32(value: Option<&Value>) -> Option<u32> {
    json_u64(value).and_then(|n| u32::try_from(n).ok())
}

fn json_bytes(value: Option<&Value>) -> Option<Vec<u8>> {
    let raw = value?.as_str()?;
    base64::engine::general_purpose::STANDARD
        .decode(raw)
        .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(raw))
        .ok()
}

fn combine_name(given: &str, family: &str) -> String {
    match (given.trim(), family.trim()) {
        ("", "") => String::new(),
        (g, "") => g.to_string(),
        ("", f) => f.to_string(),
        (g, f) => format!("{g} {f}"),
    }
}

fn backup_contact_display_name(contact: &Value) -> String {
    let nickname = contact
        .get("nickname")
        .map(|n| {
            combine_name(
                n.get("given").and_then(Value::as_str).unwrap_or(""),
                n.get("family").and_then(Value::as_str).unwrap_or(""),
            )
        })
        .unwrap_or_default();
    let system = combine_name(
        contact
            .get("systemGivenName")
            .and_then(Value::as_str)
            .unwrap_or(""),
        contact
            .get("systemFamilyName")
            .and_then(Value::as_str)
            .unwrap_or(""),
    );
    let profile = combine_name(
        contact
            .get("profileGivenName")
            .and_then(Value::as_str)
            .unwrap_or(""),
        contact
            .get("profileFamilyName")
            .and_then(Value::as_str)
            .unwrap_or(""),
    );
    let e164 = json_u64(contact.get("e164"))
        .map(|n| format!("+{n}"))
        .unwrap_or_default();
    let username = contact
        .get("username")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    [nickname, system, profile, e164, username]
        .into_iter()
        .find(|s| !s.trim().is_empty())
        .unwrap_or_default()
}

async fn poll_transfer_archive(
    push_service: &PushService,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> Result<Option<(u32, String)>, String> {
    let deadline = Instant::now() + TRANSFER_TIMEOUT;

    while Instant::now() < deadline {
        if *shutdown_rx.borrow() {
            return Ok(None);
        }
        let remaining = deadline
            .saturating_duration_since(Instant::now())
            .as_secs()
            .clamp(5, POLL_WINDOW_SECS);
        let path = format!("/v1/devices/transfer_archive?timeout={remaining}");

        let request = push_service
            .request(
                reqwest::Method::GET,
                Endpoint::service(path),
                HttpAuthOverride::NoOverride,
            )
            .map_err(|error| format!("Unable to prepare transfer archive request: {error}"))?;

        let response = tokio::select! {
            _ = shutdown_rx.changed() => return Ok(None),
            res = request.send() => res.map_err(|error| format!("Transfer archive poll failed: {error}"))?,
        };

        let status = response.status();
        if status.as_u16() == 204 {
            continue;
        }
        if status.as_u16() == 404 {
            return Ok(None);
        }
        if !status.is_success() {
            return Err(format!("Transfer archive returned HTTP {status}"));
        }

        let body = response
            .text()
            .await
            .map_err(|error| format!("Unable to read transfer archive response: {error}"))?;
        if body.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<TransferArchiveResponse>(&body)
            .map_err(|error| format!("Unable to parse transfer archive response: {error}"))?
        {
            TransferArchiveResponse::Ready { cdn, key } => return Ok(Some((cdn, key))),
            TransferArchiveResponse::Error { error } => {
                eprintln!("Signal primary skipped history transfer: {error}");
                return Ok(None);
            }
        }
    }

    Ok(None)
}

async fn download_archive_to_file(
    push_service: &PushService,
    cdn: u32,
    key: &str,
    dest: &Path,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> Result<(), String> {
    let request = push_service
        .request(
            reqwest::Method::GET,
            Endpoint::cdn(cdn, format!("attachments/{key}")),
            HttpAuthOverride::Unidentified,
        )
        .map_err(|error| format!("Unable to prepare Signal CDN download: {error}"))?;

    let response = tokio::select! {
        _ = shutdown_rx.changed() => return Err("History transfer cancelled".to_string()),
        res = request.send() => res.map_err(|error| format!("Unable to download Signal history archive: {error}"))?,
    };
    if !response.status().is_success() {
        return Err(format!(
            "Signal CDN returned HTTP {} for history archive",
            response.status()
        ));
    }

    let mut file = std::fs::File::create(dest)
        .map_err(|error| format!("Unable to create Signal history staging file: {error}"))?;
    let mut stream = response.bytes_stream();
    while let Some(chunk_res) = tokio::select! {
        _ = shutdown_rx.changed() => return Err("History transfer cancelled".to_string()),
        item = stream.next() => item,
    } {
        let chunk = chunk_res
            .map_err(|error| format!("Unable to read Signal history archive stream: {error}"))?;
        file.write_all(&chunk)
            .map_err(|error| format!("Unable to write Signal history archive chunk: {error}"))?;
    }
    file.flush()
        .map_err(|error| format!("Unable to flush Signal history archive: {error}"))?;
    Ok(())
}

/// Downloads, decrypts, and imports the primary phone's Link-and-Sync chat history archive
/// using Signal's pinned `PushService` transport.
pub(crate) async fn import_link_and_sync_history(
    app: &AppHandle,
    signal_dir: &Path,
    manager: &SignalManager<SqliteStore, Registered>,
    ephemeral_backup_key: [u8; 32],
    meta: &mut SignalMeta,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> Result<Option<HistoryImportStats>, String> {
    let push_service = build_push_service(manager)?;

    emit_progress(
        app,
        "waiting_history",
        Some("Waiting for phone to upload chat history…".to_string()),
    );

    let Some((cdn, key)) = poll_transfer_archive(&push_service, shutdown_rx).await? else {
        emit_progress(app, "idle", None);
        return Ok(None);
    };

    emit_progress(
        app,
        "downloading_history",
        Some("Downloading encrypted chat history…".to_string()),
    );

    std::fs::create_dir_all(signal_dir)
        .map_err(|error| format!("Unable to create Signal directory: {error}"))?;
    let tmp_path = signal_dir.join("transfer.tmp");
    let download_result =
        download_archive_to_file(&push_service, cdn, &key, &tmp_path, shutdown_rx).await;
    if let Err(error) = download_result {
        let _ = std::fs::remove_file(&tmp_path);
        emit_progress(app, "idle", None);
        return Err(error);
    }

    emit_progress(
        app,
        "importing_history",
        Some("Decrypting and importing chat history…".to_string()),
    );

    let import_result =
        parse_and_import_archive(&tmp_path, manager, ephemeral_backup_key, meta).await;
    let _ = std::fs::remove_file(&tmp_path);

    match import_result {
        Ok(stats) => {
            emit_progress(
                app,
                "complete",
                Some(format!(
                    "Imported {} messages across {} chats",
                    stats.messages, stats.chats
                )),
            );
            Ok(Some(stats))
        }
        Err(error) => {
            emit_progress(app, "idle", None);
            Err(error)
        }
    }
}

async fn parse_and_import_archive(
    archive_path: &Path,
    manager: &SignalManager<SqliteStore, Registered>,
    ephemeral_backup_key: [u8; 32],
    meta: &mut SignalMeta,
) -> Result<HistoryImportStats, String> {
    let own_aci = manager.registration_data().service_ids.aci();
    let own_service_id: ServiceId = own_aci.into();
    let backup_key: BackupKey = BackupKey(ephemeral_backup_key);
    let backup_id = backup_key.derive_backup_id(&own_aci);
    let msg_key = MessageBackupKey::derive(&backup_key, &backup_id, None);

    let frames_reader = FramesReader::new(
        &msg_key,
        FileReaderFactory {
            path: archive_path.to_path_buf(),
        },
    )
    .await
    .map_err(|error| format!("Unable to decrypt Signal history archive: {error}"))?;
    let mut reader = VarintDelimitedReader::new(frames_reader);

    // First length-delimited frame is BackupInfo.
    let Some(_backup_info) = reader
        .read_next()
        .await
        .map_err(|error| format!("Unable to read Signal backup header: {error}"))?
    else {
        return Ok(HistoryImportStats {
            chats: 0,
            messages: 0,
        });
    };

    let mut store = manager.store().clone();
    let mut recipients: HashMap<u64, BackupRecipient> = HashMap::new();
    let mut chats: HashMap<u64, Thread> = HashMap::new();
    let mut imported_messages = 0usize;

    while let Some(frame_bytes) = reader
        .read_next()
        .await
        .map_err(|error| format!("Unable to read Signal history frame: {error}"))?
    {
        let Ok(json_str) = frame_to_json_string(&frame_bytes) else {
            continue;
        };
        let Ok(frame) = serde_json::from_str::<Value>(&json_str) else {
            continue;
        };

        if let Some(recipient) = frame.get("recipient") {
            import_recipient(&mut store, own_service_id, recipient, &mut recipients, meta).await;
        } else if let Some(chat) = frame.get("chat") {
            import_chat(chat, &recipients, &mut chats, meta);
        } else if let Some(item) = frame.get("chatItem") {
            if import_chat_item(&store, own_service_id, item, &recipients, &chats, meta).await {
                imported_messages += 1;
            }
        }
    }

    Ok(HistoryImportStats {
        chats: chats.len(),
        messages: imported_messages,
    })
}

async fn import_recipient(
    store: &mut SqliteStore,
    own_service_id: ServiceId,
    recipient: &Value,
    recipients: &mut HashMap<u64, BackupRecipient>,
    meta: &mut SignalMeta,
) {
    let Some(id) = json_u64(recipient.get("id")) else {
        return;
    };

    if recipient.get("self").is_some() {
        recipients.insert(id, BackupRecipient::SelfNote(own_service_id));
        return;
    }

    if let Some(contact) = recipient.get("contact") {
        let Some(aci_bytes) = json_bytes(contact.get("aci")) else {
            return;
        };
        let Ok(uuid) = Uuid::from_slice(&aci_bytes) else {
            return;
        };
        let service_id: ServiceId = Aci::from(uuid).into();
        let thread = Thread::Contact(service_id);
        let thread_id = encode_thread_id(&thread);
        if contact
            .get("blocked")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            let _ = store.set_blocked(&thread, true).await;
        }
        if contact
            .get("visibility")
            .and_then(Value::as_str)
            .is_some_and(|v| v != "VISIBLE")
        {
            meta.hidden.insert(thread_id);
        }

        let name = backup_contact_display_name(contact);
        let existing = store.contact_by_id(&service_id).await.ok().flatten();
        if existing.is_none()
            || existing
                .as_ref()
                .is_some_and(|c| c.name.trim().is_empty() && !name.is_empty())
        {
            let phone_number = json_u64(contact.get("e164"))
                .and_then(|n| format!("+{n}").parse().ok())
                .or_else(|| existing.as_ref().and_then(|c| c.phone_number.clone()));
            let profile_key = json_bytes(contact.get("profileKey"))
                .filter(|k| k.len() == 32)
                .or_else(|| existing.as_ref().map(|c| c.profile_key.clone()))
                .unwrap_or_default();
            let merged = Contact {
                uuid,
                phone_number,
                name: if !name.is_empty() {
                    name
                } else {
                    existing.map(|c| c.name).unwrap_or_default()
                },
                verified: Default::default(),
                profile_key,
                expire_timer: 0,
                expire_timer_version: 2,
                inbox_position: 0,
                avatar: None,
            };
            let _ = store.save_contact(&merged).await;
        }

        recipients.insert(id, BackupRecipient::Contact { service_id });
        return;
    }

    if let Some(group) = recipient.get("group") {
        let Some(master_key_vec) = json_bytes(group.get("masterKey")) else {
            return;
        };
        let Ok(master_key) = GroupMasterKeyBytes::try_from(master_key_vec.as_slice()) else {
            return;
        };
        if group
            .get("blocked")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            let _ = store.set_blocked(&Thread::Group(master_key), true).await;
        }
        recipients.insert(id, BackupRecipient::Group { master_key });
    }
}

fn import_chat(
    chat: &Value,
    recipients: &HashMap<u64, BackupRecipient>,
    chats: &mut HashMap<u64, Thread>,
    meta: &mut SignalMeta,
) {
    let (Some(chat_id), Some(recipient_id)) =
        (json_u64(chat.get("id")), json_u64(chat.get("recipientId")))
    else {
        return;
    };
    let thread = match recipients.get(&recipient_id) {
        Some(BackupRecipient::SelfNote(id)) | Some(BackupRecipient::Contact { service_id: id }) => {
            Thread::Contact(*id)
        }
        Some(BackupRecipient::Group { master_key }) => Thread::Group(*master_key),
        None => return,
    };
    let thread_id = encode_thread_id(&thread);
    if let Some(pin_order) = json_u32(chat.get("pinnedOrder")) {
        meta.pinned_order.insert(thread_id.clone(), pin_order);
    }
    if chat
        .get("archived")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        meta.archived.insert(thread_id.clone());
    }
    if chat
        .get("markedUnread")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        meta.marked_unread.insert(thread_id);
    }
    chats.insert(chat_id, thread);
}

fn parse_backup_attachments(std_msg: &Value) -> Vec<AttachmentPointer> {
    let Some(raw_list) = std_msg.get("attachments").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut pointers = Vec::new();

    for item in raw_list {
        let Some(ptr) = item.get("pointer") else {
            continue;
        };
        let content_type = ptr
            .get("contentType")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let file_name = ptr
            .get("fileName")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let client_uuid = json_bytes(item.get("clientUuid")).filter(|u| !u.is_empty());

        let loc = ptr.get("locatorInfo");
        let cdn_key = loc
            .and_then(|l| l.get("transitCdnKey"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        let cdn_number = loc.and_then(|l| json_u32(l.get("transitCdnNumber")));
        let key = loc
            .and_then(|l| json_bytes(l.get("key")))
            .filter(|k| k.len() == 64);
        let digest = loc
            .and_then(|l| json_bytes(l.get("encryptedDigest")))
            .filter(|d| !d.is_empty());
        let size = loc.and_then(|l| json_u32(l.get("size")));

        // Keep transit CDN info whenever cdn_key + cdn_number + 64-byte key are present
        // (even when the phone stored plaintextHash instead of encryptedDigest).
        // When transit info has expired, still store attachment metadata so on-demand
        // AttachmentBackfillRequest can restore it from the primary phone.
        let (attachment_identifier, cdn_number, key, digest) = match (cdn_key, cdn_number, key) {
            (Some(cdn_key), Some(cdn_number), Some(key)) => (
                Some(AttachmentIdentifier::CdnKey(cdn_key.to_owned())),
                Some(cdn_number),
                Some(key),
                digest,
            ),
            _ => (None, None, None, None),
        };

        let flags = match item.get("flag") {
            Some(Value::String(s)) => match s.as_str() {
                "GIF" => Some(AttachmentPointerFlags::Gif as u32),
                "BORDERLESS" => Some(AttachmentPointerFlags::Borderless as u32),
                "VOICE_MESSAGE" => Some(AttachmentPointerFlags::VoiceMessage as u32),
                _ => None,
            },
            Some(Value::Number(n)) => match n.as_u64() {
                Some(3) => Some(AttachmentPointerFlags::Gif as u32),
                Some(2) => Some(AttachmentPointerFlags::Borderless as u32),
                Some(1) => Some(AttachmentPointerFlags::VoiceMessage as u32),
                _ => None,
            },
            _ => None,
        };

        pointers.push(AttachmentPointer {
            attachment_identifier,
            client_uuid,
            cdn_number,
            key,
            digest,
            size,
            content_type,
            file_name,
            flags,
            width: json_u32(ptr.get("width")),
            height: json_u32(ptr.get("height")),
            caption: ptr
                .get("caption")
                .and_then(Value::as_str)
                .map(str::to_owned),
            ..Default::default()
        });
    }

    pointers
}

fn import_backup_reactions(
    std_msg: &Value,
    thread_id: &str,
    date_sent: u64,
    recipients: &HashMap<u64, BackupRecipient>,
    meta: &mut SignalMeta,
) {
    let Some(raw_list) = std_msg.get("reactions").and_then(Value::as_array) else {
        return;
    };
    let mut entries: Vec<(u64, String, String)> = Vec::with_capacity(raw_list.len());
    for reaction in raw_list {
        let Some(emoji) = reaction
            .get("emoji")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|e| !e.is_empty())
        else {
            continue;
        };
        let Some(author_service_id) = json_u64(reaction.get("authorId"))
            .and_then(|aid| recipients.get(&aid))
            .and_then(|r| match r {
                BackupRecipient::SelfNote(id) | BackupRecipient::Contact { service_id: id } => {
                    Some(*id)
                }
                BackupRecipient::Group { .. } => None,
            })
        else {
            continue;
        };
        let sort_order = json_u64(reaction.get("sortOrder"))
            .or_else(|| json_u64(reaction.get("sentTimestamp")))
            .unwrap_or(0);
        entries.push((
            sort_order,
            author_service_id.service_id_string(),
            emoji.to_owned(),
        ));
    }
    entries.sort_by_key(|(order, _, _)| *order);
    for (_, author_id, emoji) in entries {
        meta.apply_reaction(thread_id, date_sent, &author_id, &emoji, false);
    }
}

fn parse_backup_body_ranges(
    text_obj: &Value,
    recipients: &HashMap<u64, BackupRecipient>,
) -> Vec<presage::libsignal_service::proto::BodyRange> {
    use presage::libsignal_service::proto::body_range::{AssociatedValue, Style};
    use presage::libsignal_service::proto::BodyRange;

    let Some(ranges) = text_obj.get("bodyRanges").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for range in ranges {
        let start = json_u32(range.get("start")).unwrap_or(0);
        let length = json_u32(range.get("length")).unwrap_or(0);
        if length == 0 {
            continue;
        }
        let associated_value = if let Some(aci_bytes) = json_bytes(range.get("mentionAci")) {
            if aci_bytes.len() == 16 {
                Some(AssociatedValue::MentionAciBinary(aci_bytes))
            } else {
                None
            }
        } else if let Some(mention_id) = json_u64(range.get("mentionRecipientId")) {
            recipients.get(&mention_id).and_then(|r| match r {
                BackupRecipient::SelfNote(id) | BackupRecipient::Contact { service_id: id } => {
                    Some(AssociatedValue::MentionAci(id.service_id_string()))
                }
                BackupRecipient::Group { .. } => None,
            })
        } else if let Some(style_val) = range.get("style") {
            let style = match style_val.as_str().map(str::to_ascii_uppercase).as_deref() {
                Some("BOLD") => Some(Style::Bold as i32),
                Some("ITALIC") => Some(Style::Italic as i32),
                Some("SPOILER") => Some(Style::Spoiler as i32),
                Some("STRIKETHROUGH") => Some(Style::Strikethrough as i32),
                Some("MONOSPACE") => Some(Style::Monospace as i32),
                _ => json_u32(Some(style_val)).and_then(|n| (n > 0 && n <= 5).then_some(n as i32)),
            };
            style.map(AssociatedValue::Style)
        } else {
            None
        };
        if let Some(val) = associated_value {
            out.push(BodyRange {
                start: Some(start),
                length: Some(length),
                associated_value: Some(val),
            });
        }
    }
    out
}

fn parse_backup_quote(
    std_msg: &Value,
    recipients: &HashMap<u64, BackupRecipient>,
) -> Option<presage::libsignal_service::proto::data_message::Quote> {
    use presage::libsignal_service::proto::data_message::Quote;
    let quote = std_msg.get("quote")?;
    let id = json_u64(quote.get("targetSentTimestamp"))?;
    let author_aci = json_u64(quote.get("authorId"))
        .and_then(|aid| recipients.get(&aid))
        .and_then(|r| match r {
            BackupRecipient::SelfNote(id) | BackupRecipient::Contact { service_id: id } => {
                Some(id.service_id_string())
            }
            BackupRecipient::Group { .. } => None,
        });
    let text = quote
        .get("text")
        .and_then(|t| t.get("body"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    Some(Quote {
        id: Some(id),
        author_aci,
        text,
        ..Default::default()
    })
}

async fn import_chat_item(
    store: &SqliteStore,
    own_service_id: ServiceId,
    item: &Value,
    recipients: &HashMap<u64, BackupRecipient>,
    chats: &HashMap<u64, Thread>,
    meta: &mut SignalMeta,
) -> bool {
    let (Some(chat_id), Some(date_sent)) =
        (json_u64(item.get("chatId")), json_u64(item.get("dateSent")))
    else {
        return false;
    };
    let Some(thread) = chats.get(&chat_id) else {
        return false;
    };
    let thread_id = encode_thread_id(thread);
    let ts_chrono =
        chrono::DateTime::from_timestamp_millis(date_sent as i64).unwrap_or_else(chrono::Utc::now);

    // Preserve remotely deleted messages as NullMessage tombstones.
    if item.get("remoteDeletedMessage").is_some() {
        let is_outgoing = item.get("outgoing").is_some();
        if is_outgoing {
            meta.mark_deleted_by_me(&thread_id, date_sent);
        }
        let destination = if is_outgoing {
            match thread {
                Thread::Contact(peer) => *peer,
                Thread::Group(_) => own_service_id,
            }
        } else {
            own_service_id
        };
        let tombstone = Content {
            metadata: Metadata {
                sender: Aci::from(Uuid::nil()).into(),
                destination,
                sender_device: *DEFAULT_DEVICE_ID,
                server_guid: None,
                client_timestamp: ts_chrono,
                server_timestamp: ts_chrono,
                needs_receipt: false,
                unidentified_sender: false,
                was_plaintext: false,
                pni_verified: None,
            },
            body: ContentBody::NullMessage(
                presage::libsignal_service::proto::NullMessage::default(),
            ),
        };
        return store.save_message(thread, tombstone).await.is_ok();
    }

    let Some(std_msg) = item.get("standardMessage") else {
        return false;
    };

    let body_text = std_msg
        .get("text")
        .and_then(|t| t.get("body"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let body_ranges = std_msg
        .get("text")
        .map(|t| parse_backup_body_ranges(t, recipients))
        .unwrap_or_default();
    let attachments = parse_backup_attachments(std_msg);
    let quote = parse_backup_quote(std_msg, recipients);

    let final_body = if !body_text.is_empty() {
        Some(body_text)
    } else if !attachments.is_empty() {
        None
    } else {
        return false;
    };

    let author_service_id = json_u64(item.get("authorId"))
        .and_then(|aid| recipients.get(&aid))
        .and_then(|r| match r {
            BackupRecipient::SelfNote(id) | BackupRecipient::Contact { service_id: id } => {
                Some(*id)
            }
            BackupRecipient::Group { .. } => None,
        })
        .unwrap_or(own_service_id);

    import_backup_reactions(std_msg, &thread_id, date_sent, recipients, meta);

    let expire_timer = json_u32(item.get("expiresInMs")).map(|ms| ms / 1000);
    if let (Some(start), Some(dur_ms)) = (
        json_u64(item.get("expireStartDate")),
        json_u64(item.get("expiresInMs")),
    ) {
        if dur_ms > 0 {
            meta.schedule_expiration(&thread_id, date_sent, start.saturating_add(dur_ms));
        }
    }

    let group_v2 = match thread {
        Thread::Group(master_key) => Some(GroupContextV2 {
            master_key: Some(master_key.to_vec()),
            revision: Some(0),
            group_change: None,
        }),
        Thread::Contact(_) => None,
    };

    let data_message = DataMessage {
        body: final_body,
        body_ranges,
        attachments,
        quote,
        expire_timer: expire_timer.filter(|s| *s > 0),
        timestamp: Some(date_sent),
        group_v2,
        ..Default::default()
    };

    let content = if let Some(outgoing) = item.get("outgoing") {
        if let Some(statuses) = outgoing.get("sendStatus").and_then(Value::as_array) {
            for status in statuses {
                if status.get("read").is_some() || status.get("viewed").is_some() {
                    meta.record_read(&thread_id, date_sent);
                } else if status.get("delivered").is_some() {
                    meta.record_delivered(&thread_id, date_sent);
                }
            }
        }
        let destination_service_id = match thread {
            Thread::Contact(id) => Some(id.service_id_string()),
            Thread::Group(_) => None,
        };
        Content {
            metadata: Metadata {
                sender: own_service_id,
                destination: own_service_id,
                sender_device: *DEFAULT_DEVICE_ID,
                server_guid: None,
                client_timestamp: ts_chrono,
                server_timestamp: ts_chrono,
                needs_receipt: false,
                unidentified_sender: false,
                was_plaintext: false,
                pni_verified: None,
            },
            body: ContentBody::SynchronizeMessage(SyncMessage {
                content: Some(SyncContent::Sent(sync_message::Sent {
                    destination_service_id,
                    timestamp: Some(date_sent),
                    message: Some(data_message),
                    ..Default::default()
                })),
                ..Default::default()
            }),
        }
    } else if let Some(incoming) = item.get("incoming") {
        let is_read = incoming
            .get("read")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        if !is_read {
            *meta.unread_counts.entry(thread_id).or_insert(0) += 1;
        }
        Content {
            metadata: Metadata {
                sender: author_service_id,
                destination: own_service_id,
                sender_device: *DEFAULT_DEVICE_ID,
                server_guid: None,
                client_timestamp: ts_chrono,
                server_timestamp: ts_chrono,
                needs_receipt: false,
                unidentified_sender: false,
                was_plaintext: false,
                pni_verified: None,
            },
            body: ContentBody::DataMessage(data_message),
        }
    } else {
        return false;
    };

    store.save_message(thread, content).await.is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backup_attachments_keep_transit_pointer_without_encrypted_digest_and_expired_metadata() {
        let key_b64 = base64::engine::general_purpose::STANDARD.encode([0x42u8; 64]);
        let std_msg = serde_json::json!({
            "attachments": [
                {
                    "pointer": {
                        "contentType": "image/jpeg",
                        "fileName": "recent.jpg",
                        "width": 800,
                        "height": 600,
                        "locatorInfo": {
                            "key": key_b64,
                            "plaintextHash": "AAAA",
                            "size": 12345,
                            "transitCdnKey": "cdn-key-recent",
                            "transitCdnNumber": 3
                        }
                    }
                },
                {
                    "pointer": {
                        "contentType": "video/mp4",
                        "fileName": "signal-2026-05-02-143128.mp4",
                        "locatorInfo": {
                            "key": key_b64,
                            "plaintextHash": "BBBB",
                            "size": 987654
                        }
                    }
                }
            ]
        });

        let parsed = parse_backup_attachments(&std_msg);
        assert_eq!(parsed.len(), 2);

        assert_eq!(
            parsed[0].attachment_identifier,
            Some(AttachmentIdentifier::CdnKey("cdn-key-recent".to_string()))
        );
        assert_eq!(parsed[0].cdn_number, Some(3));
        assert_eq!(parsed[0].key.as_deref().map(<[u8]>::len), Some(64));
        assert_eq!(parsed[0].digest, None);
        assert_eq!(parsed[0].file_name.as_deref(), Some("recent.jpg"));

        assert_eq!(parsed[1].attachment_identifier, None);
        assert_eq!(
            parsed[1].file_name.as_deref(),
            Some("signal-2026-05-02-143128.mp4")
        );
        assert_eq!(parsed[1].content_type.as_deref(), Some("video/mp4"));
        assert_eq!(parsed[1].size, Some(987654));
    }
}
