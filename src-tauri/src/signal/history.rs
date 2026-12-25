use super::meta::{extract_registration_password, SignalMeta};
use super::types::{encode_thread_id, SignalSyncProgressEvent, EVENT_SYNC_PROGRESS};
use base64::Engine;
use libsignal_message_backup::backup::frame_to_json_string;
use libsignal_message_backup::frame::{FileReaderFactory, FramesReader};
use libsignal_message_backup::key::MessageBackupKey;
use libsignal_message_backup::parse::VarintDelimitedReader;
use presage::libsignal_service::configuration::SignalServers;
use presage::libsignal_service::content::{
    Content, ContentBody, DataMessage, Metadata, SyncMessage,
};
use presage::libsignal_service::libsignal_account_keys::BackupKey;
use presage::libsignal_service::proto::sync_message::{self, Content as SyncContent};
use presage::libsignal_service::proto::GroupContextV2;
use presage::libsignal_service::protocol::{Aci, ServiceId};
use presage::libsignal_service::push_service::DEFAULT_DEVICE_ID;
use presage::libsignal_service::zkgroup::GroupMasterKeyBytes;
use presage::manager::Registered;
use presage::model::contacts::Contact;
use presage::store::{ContentsStore, Thread};
use presage::Manager as SignalManager;
use presage_store_sqlite::SqliteStore;
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, EventTarget};
use tokio::sync::watch;
use uuid::Uuid;

const TRANSFER_TIMEOUT: Duration = Duration::from_secs(180);
const POLL_WINDOW_SECS: u64 = 45;
const SIGNAL_UA: &str = concat!("Tauridium/", env!("CARGO_PKG_VERSION"));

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

fn service_base_url(servers: SignalServers) -> &'static str {
    match servers {
        SignalServers::Production => "https://chat.signal.org",
        SignalServers::Staging => "https://chat.staging.signal.org",
    }
}

fn cdn_base_url(servers: SignalServers, cdn: u32) -> Option<&'static str> {
    match (servers, cdn) {
        (SignalServers::Production, 0) => Some("https://cdn.signal.org"),
        (SignalServers::Production, 2) => Some("https://cdn2.signal.org"),
        (SignalServers::Production, 3) => Some("https://cdn3.signal.org"),
        (SignalServers::Staging, 0) => Some("https://cdn-staging.signal.org"),
        (SignalServers::Staging, 2) => Some("https://cdn2-staging.signal.org"),
        (SignalServers::Staging, 3) => Some("https://cdn3-staging.signal.org"),
        _ => None,
    }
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
    manager: &SignalManager<SqliteStore, Registered>,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> Result<Option<(u32, String)>, String> {
    let reg = manager.registration_data();
    let Some(password) = extract_registration_password(manager) else {
        return Ok(None);
    };
    let aci = reg.service_ids.aci().service_id_string();
    let device_id: u32 = reg.device_id.unwrap_or(u8::from(*DEFAULT_DEVICE_ID) as u32);
    let username = if device_id > 1 {
        format!("{aci}.{device_id}")
    } else {
        aci
    };

    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(POLL_WINDOW_SECS + 15))
        .user_agent(SIGNAL_UA)
        .build()
        .map_err(|error| format!("Unable to create Signal transfer client: {error}"))?;

    let base = service_base_url(reg.signal_servers);
    let deadline = Instant::now() + TRANSFER_TIMEOUT;

    while Instant::now() < deadline {
        if *shutdown_rx.borrow() {
            return Ok(None);
        }
        let remaining = deadline
            .saturating_duration_since(Instant::now())
            .as_secs()
            .clamp(5, POLL_WINDOW_SECS);
        let url = format!("{base}/v1/devices/transfer_archive?timeout={remaining}");

        let req_fut = client
            .get(&url)
            .basic_auth(&username, Some(&password))
            .send();
        let response = tokio::select! {
            _ = shutdown_rx.changed() => return Ok(None),
            res = req_fut => res.map_err(|error| format!("Transfer archive poll failed: {error}"))?,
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
    servers: SignalServers,
    cdn: u32,
    key: &str,
    dest: &Path,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> Result<(), String> {
    let base = cdn_base_url(servers, cdn)
        .ok_or_else(|| format!("Unsupported Signal CDN number: {cdn}"))?;
    let url = format!("{base}/attachments/{key}");
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(180))
        .user_agent(SIGNAL_UA)
        .build()
        .map_err(|error| format!("Unable to build Signal CDN client: {error}"))?;

    let req_fut = client.get(&url).send();
    let response = tokio::select! {
        _ = shutdown_rx.changed() => return Err("History transfer cancelled".to_string()),
        res = req_fut => res.map_err(|error| format!("Unable to download Signal history archive: {error}"))?,
    };
    if !response.status().is_success() {
        return Err(format!(
            "Signal CDN returned HTTP {} for history archive",
            response.status()
        ));
    }

    let bytes_fut = response.bytes();
    let bytes = tokio::select! {
        _ = shutdown_rx.changed() => return Err("History transfer cancelled".to_string()),
        res = bytes_fut => res.map_err(|error| format!("Unable to read Signal history archive: {error}"))?,
    };
    std::fs::write(dest, &bytes)
        .map_err(|error| format!("Unable to stage Signal history archive: {error}"))?;
    Ok(())
}

/// Downloads, decrypts, and imports the primary phone's Link-and-Sync chat history archive
/// (messages, contacts, pinned conversations, archived flags, and read states).
pub(crate) async fn import_link_and_sync_history(
    app: &AppHandle,
    signal_dir: &Path,
    manager: &SignalManager<SqliteStore, Registered>,
    ephemeral_backup_key: [u8; 32],
    meta: &mut SignalMeta,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> Result<Option<HistoryImportStats>, String> {
    emit_progress(
        app,
        "waiting_history",
        Some("Waiting for phone to upload chat history…".to_string()),
    );

    let Some((cdn, key)) = poll_transfer_archive(manager, shutdown_rx).await? else {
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
    let download_result = download_archive_to_file(
        manager.registration_data().signal_servers,
        cdn,
        &key,
        &tmp_path,
        shutdown_rx,
    )
    .await;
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
        let thread_id = encode_thread_id(&Thread::Contact(service_id));
        if contact
            .get("blocked")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            meta.blocked.insert(thread_id.clone());
        }
        if contact
            .get("visibility")
            .and_then(Value::as_str)
            .is_some_and(|v| v != "VISIBLE")
        {
            meta.hidden.insert(thread_id);
        }

        let name = backup_contact_display_name(contact);
        if !name.is_empty() {
            meta.profile_names.insert(uuid.to_string(), name.clone());
        }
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
        let thread_id = encode_thread_id(&Thread::Group(master_key));
        if group
            .get("blocked")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            meta.blocked.insert(thread_id);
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
    let has_attachments = std_msg
        .get("attachments")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty());

    let final_body = if !body_text.is_empty() {
        body_text
    } else if has_attachments {
        "[Attachment]".to_string()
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

    let thread_id = encode_thread_id(thread);
    let ts_chrono =
        chrono::DateTime::from_timestamp_millis(date_sent as i64).unwrap_or_else(chrono::Utc::now);

    let group_v2 = match thread {
        Thread::Group(master_key) => Some(GroupContextV2 {
            master_key: Some(master_key.to_vec()),
            revision: Some(0),
            group_change: None,
        }),
        Thread::Contact(_) => None,
    };

    let data_message = DataMessage {
        body: Some(final_body),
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
