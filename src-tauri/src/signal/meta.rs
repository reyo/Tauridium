use super::folders::{build_contact_phone_maps, chat_folder_from_record, sort_folders};
use super::types::{encode_thread_id, SignalBodyRange, SignalChatFolder};
use crate::{read_persistent, write_atomic};
use presage::libsignal_service::configuration::ServiceCredentials;
use presage::libsignal_service::master_key::StorageServiceKey;
use presage::libsignal_service::prelude::ProfileKey;
use presage::libsignal_service::proto::account_record::pinned_conversation;
use presage::libsignal_service::proto::{manifest_record, storage_record};
use presage::libsignal_service::protocol::{Aci, ServiceId};
use presage::libsignal_service::push_service::{PushService, DEFAULT_DEVICE_ID};
use presage::libsignal_service::utils::TryIntoE164;
use presage::libsignal_service::zkgroup::GroupMasterKeyBytes;
use presage::libsignal_service::StorageService;
use presage::manager::Registered;
use presage::store::{ContentsStore, StateStore, Thread};
use presage::Manager as SignalManager;
use presage_store_sqlite::SqliteStore;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use uuid::Uuid;

const META_FILENAME: &str = "meta.json";
const MAX_PROFILES_PER_SYNC: usize = 40;
const SIGNAL_UA: &str = concat!("Tauridium/", env!("CARGO_PKG_VERSION"));

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct StoredMessageEdit {
    pub edit_timestamp: u64,
    pub body: String,
    pub body_ranges: Vec<SignalBodyRange>,
}

/// Minimal local metadata that `presage-store-sqlite` does not store directly
/// (pins, archive/hidden/mute flags, chat folders, unread counts, receipt watermarks, edits, deletes, expirations).
/// Blocked threads and profiles live in `presage`'s own SQLite tables.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct SignalMeta {
    pub pinned_order: HashMap<String, u32>,
    pub archived: HashSet<String>,
    pub hidden: HashSet<String>,
    pub muted: HashSet<String>,
    pub marked_unread: HashSet<String>,
    pub unread_counts: HashMap<String, usize>,
    pub read_watermarks: HashMap<String, u64>,
    pub outgoing_delivered: HashMap<String, u64>,
    pub outgoing_read: HashMap<String, u64>,
    pub reactions: HashMap<String, HashMap<u64, HashMap<String, String>>>,
    pub deleted_by_me: HashMap<String, HashSet<u64>>,
    pub edits: HashMap<String, HashMap<u64, StoredMessageEdit>>,
    pub viewed_once: HashMap<String, HashSet<u64>>,
    pub expirations: HashMap<String, HashMap<u64, u64>>,
    pub folders: Vec<SignalChatFolder>,
    pub gif_provider: Option<String>,
    pub gif_klipy_api_key: Option<String>,
    pub gif_giphy_api_key: Option<String>,
}

impl SignalMeta {
    pub(crate) fn load(signal_dir: &Path) -> Self {
        let path = signal_dir.join(META_FILENAME);
        let Ok(text) = read_persistent(&path) else {
            return Self::default();
        };
        serde_json::from_str(&text).unwrap_or_default()
    }

    pub(crate) fn save(&self, signal_dir: &Path) -> Result<(), String> {
        std::fs::create_dir_all(signal_dir)
            .map_err(|error| format!("Unable to create Signal storage directory: {error}"))?;
        let path = signal_dir.join(META_FILENAME);
        let text = serde_json::to_string_pretty(self)
            .map_err(|error| format!("Unable to serialize Signal metadata: {error}"))?;
        write_atomic(&path, &text)
            .map_err(|error| format!("Unable to write Signal metadata: {error}"))
    }

    pub(crate) fn total_unread(&self, blocked: &HashSet<String>) -> usize {
        let mut total = 0usize;
        let mut seen = HashSet::new();
        for (thread_id, count) in &self.unread_counts {
            if *count > 0
                && !self.archived.contains(thread_id)
                && !self.muted.contains(thread_id)
                && !blocked.contains(thread_id)
            {
                total = total.saturating_add(*count);
                seen.insert(thread_id.as_str());
            }
        }
        for thread_id in &self.marked_unread {
            if !seen.contains(thread_id.as_str())
                && !self.archived.contains(thread_id)
                && !self.muted.contains(thread_id)
                && !blocked.contains(thread_id)
            {
                total = total.saturating_add(1);
            }
        }
        total
    }

    pub(crate) fn record_delivered(&mut self, thread_id: &str, timestamp: u64) -> bool {
        let entry = self
            .outgoing_delivered
            .entry(thread_id.to_owned())
            .or_insert(0);
        if timestamp > *entry {
            *entry = timestamp;
            true
        } else {
            false
        }
    }

    pub(crate) fn record_read(&mut self, thread_id: &str, timestamp: u64) -> bool {
        let delivered_changed = self.record_delivered(thread_id, timestamp);
        let entry = self.outgoing_read.entry(thread_id.to_owned()).or_insert(0);
        if timestamp > *entry {
            *entry = timestamp;
            true
        } else {
            delivered_changed
        }
    }

    pub(crate) fn apply_reaction(
        &mut self,
        thread_id: &str,
        target_timestamp: u64,
        author_id: &str,
        emoji: &str,
        remove: bool,
    ) -> bool {
        let trimmed = emoji.trim();
        if remove || trimmed.is_empty() {
            let Some(by_msg) = self.reactions.get_mut(thread_id) else {
                return false;
            };
            let Some(by_author) = by_msg.get_mut(&target_timestamp) else {
                return false;
            };
            let removed = by_author.remove(author_id).is_some();
            if by_author.is_empty() {
                by_msg.remove(&target_timestamp);
            }
            if by_msg.is_empty() {
                self.reactions.remove(thread_id);
            }
            return removed;
        }

        let by_author = self
            .reactions
            .entry(thread_id.to_owned())
            .or_default()
            .entry(target_timestamp)
            .or_default();
        if by_author.get(author_id).map(String::as_str) == Some(trimmed) {
            return false;
        }
        by_author.insert(author_id.to_owned(), trimmed.to_owned());
        true
    }

    pub(crate) fn apply_edit(
        &mut self,
        thread_id: &str,
        target_timestamp: u64,
        edit: StoredMessageEdit,
    ) -> bool {
        let by_msg = self.edits.entry(thread_id.to_owned()).or_default();
        if let Some(existing) = by_msg.get(&target_timestamp) {
            if existing.edit_timestamp >= edit.edit_timestamp {
                return false;
            }
        }
        by_msg.insert(target_timestamp, edit);
        true
    }

    pub(crate) fn mark_deleted_by_me(&mut self, thread_id: &str, timestamp: u64) -> bool {
        self.clear_message_overlays(thread_id, timestamp);
        self.deleted_by_me
            .entry(thread_id.to_owned())
            .or_default()
            .insert(timestamp)
    }

    pub(crate) fn mark_viewed_once(&mut self, thread_id: &str, timestamp: u64) -> bool {
        self.viewed_once
            .entry(thread_id.to_owned())
            .or_default()
            .insert(timestamp)
    }

    pub(crate) fn schedule_expiration(
        &mut self,
        thread_id: &str,
        timestamp: u64,
        expires_at_ms: u64,
    ) -> bool {
        let by_msg = self.expirations.entry(thread_id.to_owned()).or_default();
        if by_msg.contains_key(&timestamp) {
            return false;
        }
        by_msg.insert(timestamp, expires_at_ms);
        true
    }

    pub(crate) fn clear_message_overlays(&mut self, thread_id: &str, timestamp: u64) {
        if let Some(by_msg) = self.reactions.get_mut(thread_id) {
            by_msg.remove(&timestamp);
            if by_msg.is_empty() {
                self.reactions.remove(thread_id);
            }
        }
        if let Some(by_msg) = self.edits.get_mut(thread_id) {
            by_msg.remove(&timestamp);
            if by_msg.is_empty() {
                self.edits.remove(thread_id);
            }
        }
        if let Some(by_msg) = self.expirations.get_mut(thread_id) {
            by_msg.remove(&timestamp);
            if by_msg.is_empty() {
                self.expirations.remove(thread_id);
            }
        }
    }

    pub(crate) fn purge_message_records(&mut self, thread_id: &str, timestamp: u64) {
        self.clear_message_overlays(thread_id, timestamp);
        if let Some(set) = self.deleted_by_me.get_mut(thread_id) {
            set.remove(&timestamp);
            if set.is_empty() {
                self.deleted_by_me.remove(thread_id);
            }
        }
        if let Some(set) = self.viewed_once.get_mut(thread_id) {
            set.remove(&timestamp);
            if set.is_empty() {
                self.viewed_once.remove(thread_id);
            }
        }
    }

    pub(crate) fn set_pinned(&mut self, thread_id: &str, pinned: bool) {
        if pinned {
            if !self.pinned_order.contains_key(thread_id) {
                let next_order = self
                    .pinned_order
                    .values()
                    .copied()
                    .max()
                    .map(|m| m.saturating_add(1))
                    .unwrap_or(0);
                self.pinned_order.insert(thread_id.to_owned(), next_order);
            }
        } else {
            self.pinned_order.remove(thread_id);
        }
    }
}

fn extract_registration_password(
    manager: &SignalManager<SqliteStore, Registered>,
) -> Option<String> {
    let val = serde_json::to_value(manager.registration_data()).ok()?;
    val.get("password")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

pub(crate) fn build_service_credentials(
    manager: &SignalManager<SqliteStore, Registered>,
) -> Result<ServiceCredentials, String> {
    let reg = manager.registration_data();
    let password = extract_registration_password(manager)
        .ok_or_else(|| "Signal registration credentials are unavailable".to_string())?;
    let e164 = (&reg.phone_number)
        .try_into_e164()
        .map_err(|error| format!("Invalid Signal phone number: {error:?}"))?;
    let device_id = reg
        .device_id
        .and_then(|id| id.try_into().ok())
        .unwrap_or(*DEFAULT_DEVICE_ID);
    Ok(ServiceCredentials {
        aci: Some(reg.service_ids.aci),
        pni: Some(reg.service_ids.pni),
        phonenumber: e164,
        password: Some(password),
        device_id: Some(device_id),
    })
}

/// Builds a `libsignal_service::PushService` configured with Signal's pinned Root CAs
/// and this device's registration credentials.
pub(crate) fn build_push_service(
    manager: &SignalManager<SqliteStore, Registered>,
) -> Result<PushService, String> {
    let credentials = build_service_credentials(manager)?;
    Ok(PushService::new(
        manager.registration_data().signal_servers,
        Some(credentials),
        SIGNAL_UA,
    ))
}

pub(crate) async fn load_blocked_thread_ids(store: &SqliteStore) -> HashSet<String> {
    store
        .blocked()
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|thread| encode_thread_id(&thread))
        .collect()
}

pub(crate) async fn stored_profile_name(
    store: &SqliteStore,
    uuid: Uuid,
    profile_key_bytes: &[u8],
) -> Option<String> {
    let key_bytes: [u8; 32] = profile_key_bytes.try_into().ok()?;
    let profile = store
        .profile(uuid, ProfileKey::create(key_bytes))
        .await
        .ok()
        .flatten()?;
    let name = profile.name?.to_string();
    let trimmed = name.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn parse_pinned_thread(
    pinned: &presage::libsignal_service::proto::account_record::PinnedConversation,
) -> Option<String> {
    match pinned.identifier.as_ref()? {
        pinned_conversation::Identifier::Contact(contact) => {
            let service_id = if !contact.service_id_binary.is_empty() {
                ServiceId::parse_from_service_id_binary(&contact.service_id_binary)
            } else if !contact.service_id.is_empty() {
                ServiceId::parse_from_service_id_string(&contact.service_id)
            } else {
                None
            }?;
            Some(encode_thread_id(&Thread::Contact(service_id)))
        }
        pinned_conversation::Identifier::GroupMasterKey(raw) => {
            let key = GroupMasterKeyBytes::try_from(raw.as_slice()).ok()?;
            Some(encode_thread_id(&Thread::Group(key)))
        }
        _ => None,
    }
}

fn contact_record_aci(record: &presage::libsignal_service::proto::ContactRecord) -> Option<Uuid> {
    Uuid::from_slice(&record.aci_binary)
        .ok()
        .or_else(|| Uuid::parse_str(&record.aci).ok())
}

/// Reads Signal's Storage Service for pinned conversations, archived/hidden flags,
/// and marked-unread states that `presage`'s SQLite schema does not persist yet.
pub(crate) async fn sync_storage_metadata(
    manager: &SignalManager<SqliteStore, Registered>,
    meta: &mut SignalMeta,
) -> Result<(), String> {
    let Some(master_key) = manager
        .store()
        .fetch_master_key()
        .await
        .map_err(|error| format!("Unable to fetch Signal master key: {error}"))?
    else {
        return Ok(());
    };

    let push_service = build_push_service(manager)?;
    let storage_key = StorageServiceKey::from_master_key(&master_key);
    let storage = StorageService::new(push_service, storage_key)
        .await
        .map_err(|error| format!("Unable to open Signal storage service: {error}"))?;
    let manifest = storage
        .manifest()
        .await
        .map_err(|error| format!("Unable to read Signal storage manifest: {error}"))?;

    use manifest_record::identifier::Type;
    let ids: Vec<Vec<u8>> = manifest
        .identifiers
        .iter()
        .filter(|id| {
            matches!(
                id.r#type(),
                Type::Account | Type::Contact | Type::Groupv2 | Type::ChatFolder
            )
        })
        .map(|id| id.raw.clone())
        .collect();

    let phone_maps = build_contact_phone_maps(manager.store()).await;
    let mut next_pinned = HashMap::new();
    let mut saw_account = false;
    let mut next_archived = HashSet::new();
    let mut next_hidden = HashSet::new();
    let mut next_marked_unread = HashSet::new();
    let mut next_folders: Vec<SignalChatFolder> = Vec::new();

    for chunk in ids.chunks(100) {
        let Ok(records) = storage
            .read_items(chunk.to_vec(), Some(&manifest.record_ikm))
            .await
        else {
            continue;
        };
        for record in records {
            match record.record {
                Some(storage_record::Record::Account(account)) => {
                    saw_account = true;
                    for (idx, pinned) in account.pinned_conversations.iter().enumerate() {
                        if let Some(thread_id) = parse_pinned_thread(pinned) {
                            next_pinned.insert(thread_id, idx as u32);
                        }
                    }
                    if account.note_to_self_marked_unread {
                        let own =
                            Thread::Contact(manager.registration_data().service_ids.aci().into());
                        next_marked_unread.insert(encode_thread_id(&own));
                    }
                }
                Some(storage_record::Record::Contact(contact)) => {
                    let Some(aci) = contact_record_aci(&contact) else {
                        continue;
                    };
                    let thread_id = encode_thread_id(&Thread::Contact(Aci::from(aci).into()));
                    if contact.archived {
                        next_archived.insert(thread_id.clone());
                    }
                    if contact.hidden {
                        next_hidden.insert(thread_id.clone());
                    }
                    if contact.marked_unread {
                        next_marked_unread.insert(thread_id);
                    }
                }
                Some(storage_record::Record::GroupV2(group)) => {
                    let Ok(key) = GroupMasterKeyBytes::try_from(group.master_key.as_slice()) else {
                        continue;
                    };
                    let thread_id = encode_thread_id(&Thread::Group(key));
                    if group.archived {
                        next_archived.insert(thread_id.clone());
                    }
                    if group.marked_unread {
                        next_marked_unread.insert(thread_id);
                    }
                }
                Some(storage_record::Record::ChatFolder(folder)) => {
                    if let Some(parsed) =
                        chat_folder_from_record(&folder, &phone_maps.e164_to_thread)
                    {
                        next_folders.push(parsed);
                    }
                }
                _ => {}
            }
        }
    }

    if saw_account {
        meta.pinned_order = next_pinned;
    }
    meta.archived = next_archived;
    meta.hidden = next_hidden;
    meta.marked_unread.extend(next_marked_unread);
    sort_folders(&mut next_folders);
    meta.folders = next_folders;
    Ok(())
}

/// Fetches decrypted Signal profiles into `presage`'s SQLite store for contacts
/// whose storage record has an empty display name and no cached profile yet.
pub(crate) async fn refresh_missing_profile_names(
    manager: &mut SignalManager<SqliteStore, Registered>,
    hidden: &HashSet<String>,
    blocked: &HashSet<String>,
) -> usize {
    let mut store = manager.store().clone();
    let Ok(contacts_iter) = store.contacts().await else {
        return 0;
    };

    let mut candidates = Vec::new();
    for contact in contacts_iter.flatten() {
        if !contact.name.trim().is_empty() {
            continue;
        }
        let thread_id = encode_thread_id(&Thread::Contact(Aci::from(contact.uuid).into()));
        if blocked.contains(&thread_id) || hidden.contains(&thread_id) {
            continue;
        }
        let Ok(key_bytes) = <[u8; 32]>::try_from(contact.profile_key.as_slice()) else {
            continue;
        };
        if stored_profile_name(&store, contact.uuid, &key_bytes)
            .await
            .is_some()
        {
            continue;
        }
        candidates.push((contact.uuid, ProfileKey::create(key_bytes)));
        if candidates.len() >= MAX_PROFILES_PER_SYNC {
            break;
        }
    }

    let mut updated = 0usize;
    for (uuid, profile_key) in candidates {
        let Ok(profile) = manager.retrieve_profile_by_uuid(uuid, profile_key).await else {
            continue;
        };
        let Some(name) = profile.name.map(|n| n.to_string()) else {
            continue;
        };
        let trimmed = name.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(Some(mut contact)) = store.contact_by_id(&Aci::from(uuid).into()).await {
            if contact.name.trim().is_empty() {
                contact.name = trimmed.to_owned();
                let _ = store.save_contact(&contact).await;
            }
        }
        updated += 1;
    }
    updated
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn total_unread_excludes_blocked_and_archived_without_double_counting() {
        let mut meta = SignalMeta::default();
        meta.unread_counts.insert("contact:a".into(), 3);
        meta.marked_unread.insert("contact:a".into());
        meta.marked_unread.insert("contact:b".into());
        meta.unread_counts.insert("contact:archived".into(), 5);
        meta.archived.insert("contact:archived".into());
        meta.unread_counts.insert("contact:blocked".into(), 7);
        meta.marked_unread.insert("contact:blocked2".into());

        let blocked = HashSet::from(["contact:blocked".into(), "contact:blocked2".into()]);
        assert_eq!(meta.total_unread(&blocked), 4);
    }

    #[test]
    fn meta_deserializes_legacy_v121_payloads_with_extra_fields() {
        let raw = r#"{
            "pinned_order": { "contact:a": 0 },
            "blocked": ["contact:x"],
            "profile_names": { "uuid-1": "Alice" },
            "unread_counts": { "contact:a": 2 }
        }"#;
        let parsed: SignalMeta = serde_json::from_str(raw).expect("legacy meta should parse");
        assert_eq!(parsed.pinned_order.get("contact:a"), Some(&0));
        assert_eq!(parsed.unread_counts.get("contact:a"), Some(&2));
    }
}
