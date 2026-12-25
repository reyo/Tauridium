use super::types::encode_thread_id;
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
pub(crate) struct SignalMeta {
    pub pinned_order: HashMap<String, u32>,
    pub archived: HashSet<String>,
    pub hidden: HashSet<String>,
    pub blocked: HashSet<String>,
    pub marked_unread: HashSet<String>,
    pub unread_counts: HashMap<String, usize>,
    pub read_watermarks: HashMap<String, u64>,
    pub outgoing_delivered: HashMap<String, u64>,
    pub outgoing_read: HashMap<String, u64>,
    pub profile_names: HashMap<String, String>,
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

    pub(crate) fn total_unread(&self) -> usize {
        let mut total = 0usize;
        let mut seen = HashSet::new();
        for (thread_id, count) in &self.unread_counts {
            if *count > 0 && !self.archived.contains(thread_id) && !self.blocked.contains(thread_id)
            {
                total = total.saturating_add(*count);
                seen.insert(thread_id.as_str());
            }
        }
        for thread_id in &self.marked_unread {
            if !seen.contains(thread_id.as_str())
                && !self.archived.contains(thread_id)
                && !self.blocked.contains(thread_id)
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
}

pub(crate) fn extract_registration_password(
    manager: &SignalManager<SqliteStore, Registered>,
) -> Option<String> {
    let val = serde_json::to_value(manager.registration_data()).ok()?;
    val.get("password")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

pub(crate) fn build_push_service(
    manager: &SignalManager<SqliteStore, Registered>,
) -> Result<PushService, String> {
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
    let credentials = ServiceCredentials {
        aci: Some(reg.service_ids.aci),
        pni: Some(reg.service_ids.pni),
        phonenumber: e164,
        password: Some(password),
        device_id: Some(device_id),
    };
    Ok(PushService::new(
        reg.signal_servers,
        Some(credentials),
        SIGNAL_UA,
    ))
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

/// Reads Signal's Storage Service directly to capture pinned conversations, archived/hidden/blocked
/// flags, and marked-unread states that `presage`'s built-in sync does not persist yet.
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
        .filter(|id| matches!(id.r#type(), Type::Account | Type::Contact | Type::Groupv2))
        .map(|id| id.raw.clone())
        .collect();

    let mut next_pinned = HashMap::new();
    let mut saw_account = false;
    let mut next_archived = HashSet::new();
    let mut next_hidden = HashSet::new();
    let mut next_blocked = HashSet::new();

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
                    if contact.blocked {
                        next_blocked.insert(thread_id.clone());
                    }
                    if contact.marked_unread {
                        meta.marked_unread.insert(thread_id);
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
                    if group.blocked {
                        next_blocked.insert(thread_id.clone());
                    }
                    if group.marked_unread {
                        meta.marked_unread.insert(thread_id);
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
    meta.blocked = next_blocked;
    Ok(())
}

/// Fetches decrypted Signal profile names for contacts whose storage record had an empty display name.
pub(crate) async fn refresh_missing_profile_names(
    manager: &mut SignalManager<SqliteStore, Registered>,
    meta: &mut SignalMeta,
) -> usize {
    let mut store = manager.store().clone();
    let Ok(contacts_iter) = store.contacts().await else {
        return 0;
    };

    let candidates: Vec<(Uuid, ProfileKey)> = contacts_iter
        .flatten()
        .filter(|c| c.name.trim().is_empty())
        .filter_map(|c| {
            let thread_id = encode_thread_id(&Thread::Contact(Aci::from(c.uuid).into()));
            if meta.blocked.contains(&thread_id)
                || meta.hidden.contains(&thread_id)
                || meta.profile_names.contains_key(&c.uuid.to_string())
            {
                return None;
            }
            let key_bytes: [u8; 32] = c.profile_key.as_slice().try_into().ok()?;
            Some((c.uuid, ProfileKey::create(key_bytes)))
        })
        .take(MAX_PROFILES_PER_SYNC)
        .collect();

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
        meta.profile_names
            .insert(uuid.to_string(), trimmed.to_owned());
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
