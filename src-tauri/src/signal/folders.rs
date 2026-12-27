use super::meta::build_push_service;
use super::types::{encode_hex, encode_thread_id, parse_thread_id, SignalChatFolder};
use presage::libsignal_service::configuration::Endpoint;
use presage::libsignal_service::content::{ContentBody, SyncMessage};
use presage::libsignal_service::master_key::StorageServiceKey;
use presage::libsignal_service::prelude::ProtobufMessage;
use presage::libsignal_service::proto::chat_folder_record::FolderType;
use presage::libsignal_service::proto::manifest_record::identifier::Type as ManifestIdType;
use presage::libsignal_service::proto::sync_message::{
    fetch_latest, Content as SyncContent, FetchLatest,
};
use presage::libsignal_service::proto::{
    manifest_record, recipient, storage_record, ChatFolderRecord, ManifestRecord, ReadOperation,
    Recipient, StorageItems, StorageManifest, StorageRecord, WriteOperation,
};
use presage::libsignal_service::protocol::{Aci, ServiceId};
use presage::libsignal_service::push_service::{HttpAuth, HttpAuthOverride, PushService};
use presage::libsignal_service::zkgroup::GroupMasterKeyBytes;
use presage::libsignal_service::StorageService;
use presage::manager::Registered;
use presage::store::{ContentsStore, StateStore, Thread};
use presage::Manager as SignalManager;
use presage_store_sqlite::SqliteStore;
use rand::RngCore;
use reqwest::Method;
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_FOLDER_NAME_CHARS: usize = 64;
const MAX_STORAGE_WRITE_RETRIES: usize = 3;

#[derive(Clone, Debug)]
pub(crate) struct SaveFolderInput {
    pub id: Option<String>,
    pub name: String,
    pub show_only_unread: bool,
    pub show_muted_chats: bool,
    pub include_all_individual_chats: bool,
    pub include_all_group_chats: bool,
    pub included_thread_ids: Vec<String>,
    pub excluded_thread_ids: Vec<String>,
}

#[derive(Clone, Debug)]
pub(crate) enum FolderMutation {
    Save(SaveFolderInput),
    Delete { id: String, now_ms: u64 },
    Reorder(Vec<String>),
}

#[derive(Debug, Deserialize)]
struct StorageAuthResponse {
    username: String,
    password: String,
}

#[derive(Default)]
pub(crate) struct ContactPhoneMaps {
    pub e164_to_thread: HashMap<String, String>,
    pub thread_to_e164: HashMap<String, String>,
}

pub(crate) async fn build_contact_phone_maps(store: &SqliteStore) -> ContactPhoneMaps {
    let mut maps = ContactPhoneMaps::default();
    if let Ok(contacts) = store.contacts().await {
        for contact in contacts.flatten() {
            if let Some(phone) = contact.phone_number {
                let phone_str = phone.to_string();
                let tid = encode_thread_id(&Thread::Contact(Aci::from(contact.uuid).into()));
                maps.e164_to_thread.insert(phone_str.clone(), tid.clone());
                maps.thread_to_e164.insert(tid, phone_str);
            }
        }
    }
    maps
}

pub(crate) fn recipient_to_thread_id(
    recipient: &Recipient,
    e164_to_thread: &HashMap<String, String>,
) -> Option<String> {
    match recipient.identifier.as_ref()? {
        recipient::Identifier::Contact(contact) => {
            if !contact.service_id_binary.is_empty() {
                if let Some(sid) =
                    ServiceId::parse_from_service_id_binary(&contact.service_id_binary)
                {
                    return Some(encode_thread_id(&Thread::Contact(sid)));
                }
            }
            if !contact.service_id.is_empty() {
                if let Some(sid) = ServiceId::parse_from_service_id_string(&contact.service_id) {
                    return Some(encode_thread_id(&Thread::Contact(sid)));
                }
            }
            if !contact.e164.is_empty() {
                if let Some(tid) = e164_to_thread.get(&contact.e164) {
                    return Some(tid.clone());
                }
            }
            None
        }
        recipient::Identifier::GroupMasterKey(raw) => {
            let key = GroupMasterKeyBytes::try_from(raw.as_slice()).ok()?;
            Some(encode_thread_id(&Thread::Group(key)))
        }
        recipient::Identifier::LegacyGroupId(_) => None,
    }
}

pub(crate) fn thread_id_to_recipient(
    thread_id: &str,
    thread_to_e164: &HashMap<String, String>,
) -> Option<Recipient> {
    match parse_thread_id(thread_id).ok()? {
        Thread::Contact(sid) => Some(Recipient {
            identifier: Some(recipient::Identifier::Contact(recipient::Contact {
                service_id: sid.service_id_string(),
                e164: thread_to_e164.get(thread_id).cloned().unwrap_or_default(),
                service_id_binary: sid.service_id_binary(),
            })),
        }),
        Thread::Group(key) => Some(Recipient {
            identifier: Some(recipient::Identifier::GroupMasterKey(key.to_vec())),
        }),
    }
}

fn dedup_thread_ids(ids: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        let trimmed = id.trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_owned()) {
            out.push(trimmed.to_owned());
        }
    }
    out
}

pub(crate) fn chat_folder_from_record(
    record: &ChatFolderRecord,
    e164_to_thread: &HashMap<String, String>,
) -> Option<SignalChatFolder> {
    if record.deleted_at_timestamp_ms > 0 {
        return None;
    }
    let folder_type = FolderType::try_from(record.folder_type).unwrap_or(FolderType::Unknown);
    let is_all_chats = folder_type == FolderType::All;
    let id = if record.identifier.is_empty() {
        return None;
    } else {
        encode_hex(&record.identifier)
    };
    let name = if is_all_chats && record.name.trim().is_empty() {
        "All chats".to_string()
    } else {
        record.name.trim().to_owned()
    };
    if name.is_empty() {
        return None;
    }

    let included: Vec<String> = dedup_thread_ids(
        &record
            .included_recipients
            .iter()
            .filter_map(|r| recipient_to_thread_id(r, e164_to_thread))
            .collect::<Vec<_>>(),
    );
    let excluded: Vec<String> = dedup_thread_ids(
        &record
            .excluded_recipients
            .iter()
            .filter_map(|r| recipient_to_thread_id(r, e164_to_thread))
            .collect::<Vec<_>>(),
    );

    Some(SignalChatFolder {
        id,
        name,
        position: record.position,
        is_all_chats,
        show_only_unread: record.show_only_unread,
        show_muted_chats: record.show_muted_chats,
        include_all_individual_chats: record.include_all_individual_chats,
        include_all_group_chats: record.include_all_group_chats,
        included_thread_ids: included,
        excluded_thread_ids: excluded,
    })
}

pub(crate) fn sort_folders(folders: &mut [SignalChatFolder]) {
    folders.sort_by(|a, b| {
        a.position
            .cmp(&b.position)
            .then_with(|| b.is_all_chats.cmp(&a.is_all_chats))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.id.cmp(&b.id))
    });
}

fn random_storage_id() -> Vec<u8> {
    let mut key = vec![0u8; 16];
    rand::rng().fill_bytes(&mut key);
    key
}

fn random_uuid_v4_bytes() -> Vec<u8> {
    let mut bytes = [0u8; 16];
    rand::rng().fill_bytes(&mut bytes);
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    bytes.to_vec()
}

fn encode_recipients(
    thread_ids: &[String],
    thread_to_e164: &HashMap<String, String>,
) -> Vec<Recipient> {
    dedup_thread_ids(thread_ids)
        .into_iter()
        .filter_map(|tid| thread_id_to_recipient(&tid, thread_to_e164))
        .collect()
}

struct PlannedFolderWrite {
    new_manifest: ManifestRecord,
    inserted_records: Vec<(Vec<u8>, ChatFolderRecord)>,
    deleted_keys: Vec<Vec<u8>>,
    active_folders: Vec<SignalChatFolder>,
}

fn plan_folder_mutation(
    manifest: &ManifestRecord,
    existing_items: &[(Vec<u8>, ChatFolderRecord)],
    mutation: &FolderMutation,
    source_device: u32,
    phone_maps: &ContactPhoneMaps,
    mut next_storage_id: impl FnMut() -> Vec<u8>,
    mut next_folder_uuid: impl FnMut() -> Vec<u8>,
) -> Result<PlannedFolderWrite, String> {
    // Keep a working copy of all folder items (including deleted tombstones) and manifest IDs.
    // Every non-ChatFolder identifier in `manifest.identifiers` is preserved verbatim.
    let mut folder_entries: Vec<(Vec<u8>, ChatFolderRecord)> = existing_items.to_vec();
    let mut identifiers: Vec<manifest_record::Identifier> = manifest.identifiers.clone();
    let mut inserted_records: Vec<(Vec<u8>, ChatFolderRecord)> = Vec::new();
    let mut deleted_keys: Vec<Vec<u8>> = Vec::new();

    let replace_storage_key = |identifiers: &mut Vec<manifest_record::Identifier>,
                               deleted_keys: &mut Vec<Vec<u8>>,
                               old_key: Option<&[u8]>,
                               new_key: Vec<u8>| {
        if let Some(old) = old_key {
            identifiers.retain(|ident| ident.raw.as_slice() != old);
            deleted_keys.push(old.to_vec());
        }
        identifiers.push(manifest_record::Identifier {
            raw: new_key,
            r#type: ManifestIdType::ChatFolder as i32,
        });
    };

    match mutation {
        FolderMutation::Save(input) => {
            let trimmed_name = input.name.trim();
            if trimmed_name.is_empty() {
                return Err("Folder name cannot be empty".to_string());
            }
            if trimmed_name.chars().count() > MAX_FOLDER_NAME_CHARS {
                return Err(format!(
                    "Folder name cannot exceed {MAX_FOLDER_NAME_CHARS} characters"
                ));
            }
            let included =
                encode_recipients(&input.included_thread_ids, &phone_maps.thread_to_e164);
            let excluded =
                encode_recipients(&input.excluded_thread_ids, &phone_maps.thread_to_e164);

            if let Some(existing_id) = input.id.as_deref().map(str::trim).filter(|s| !s.is_empty())
            {
                let Some(idx) = folder_entries
                    .iter()
                    .position(|(_, rec)| encode_hex(&rec.identifier) == existing_id)
                else {
                    return Err("Chat folder was not found in Signal storage".to_string());
                };
                let (old_key, mut rec) = folder_entries[idx].clone();
                let is_all = FolderType::try_from(rec.folder_type) == Ok(FolderType::All);
                if is_all {
                    return Err("The default All chats folder cannot be edited".to_string());
                }
                rec.name = trimmed_name.to_owned();
                rec.show_only_unread = input.show_only_unread;
                rec.show_muted_chats = input.show_muted_chats;
                rec.include_all_individual_chats = input.include_all_individual_chats;
                rec.include_all_group_chats = input.include_all_group_chats;
                rec.included_recipients = included;
                rec.excluded_recipients = excluded;
                rec.deleted_at_timestamp_ms = 0;

                let new_key = next_storage_id();
                replace_storage_key(
                    &mut identifiers,
                    &mut deleted_keys,
                    Some(&old_key),
                    new_key.clone(),
                );
                folder_entries[idx] = (new_key.clone(), rec.clone());
                inserted_records.push((new_key, rec));
            } else {
                // Match Signal Desktop/Android: ensure an `ALL` folder record exists at position 0.
                let has_all = folder_entries.iter().any(|(_, rec)| {
                    rec.deleted_at_timestamp_ms == 0
                        && FolderType::try_from(rec.folder_type) == Ok(FolderType::All)
                });
                if !has_all {
                    let all_key = next_storage_id();
                    let all_rec = ChatFolderRecord {
                        identifier: next_folder_uuid(),
                        name: String::new(),
                        position: 0,
                        show_only_unread: false,
                        show_muted_chats: true,
                        include_all_individual_chats: true,
                        include_all_group_chats: true,
                        folder_type: FolderType::All as i32,
                        included_recipients: Vec::new(),
                        excluded_recipients: Vec::new(),
                        deleted_at_timestamp_ms: 0,
                    };
                    replace_storage_key(&mut identifiers, &mut deleted_keys, None, all_key.clone());
                    folder_entries.push((all_key.clone(), all_rec.clone()));
                    inserted_records.push((all_key, all_rec));
                }

                let next_pos = folder_entries
                    .iter()
                    .filter(|(_, rec)| rec.deleted_at_timestamp_ms == 0)
                    .map(|(_, rec)| rec.position)
                    .max()
                    .map(|p| p.saturating_add(1))
                    .unwrap_or(1)
                    .max(1);

                let new_key = next_storage_id();
                let new_rec = ChatFolderRecord {
                    identifier: next_folder_uuid(),
                    name: trimmed_name.to_owned(),
                    position: next_pos,
                    show_only_unread: input.show_only_unread,
                    show_muted_chats: input.show_muted_chats,
                    include_all_individual_chats: input.include_all_individual_chats,
                    include_all_group_chats: input.include_all_group_chats,
                    folder_type: FolderType::Custom as i32,
                    included_recipients: included,
                    excluded_recipients: excluded,
                    deleted_at_timestamp_ms: 0,
                };
                replace_storage_key(&mut identifiers, &mut deleted_keys, None, new_key.clone());
                folder_entries.push((new_key.clone(), new_rec.clone()));
                inserted_records.push((new_key, new_rec));
            }
        }
        FolderMutation::Delete { id, now_ms } => {
            let trimmed = id.trim();
            let Some(idx) = folder_entries.iter().position(|(_, rec)| {
                rec.deleted_at_timestamp_ms == 0 && encode_hex(&rec.identifier) == trimmed
            }) else {
                return Err("Chat folder was not found".to_string());
            };
            let (old_key, mut rec) = folder_entries[idx].clone();
            if FolderType::try_from(rec.folder_type) == Ok(FolderType::All) {
                return Err("The default All chats folder cannot be deleted".to_string());
            }
            // Per StorageService.proto: when deletedAtTimestampMs > 0, position is -1 (u32::MAX)
            // and included/excluded recipients are cleared so other devices delete the folder.
            rec.deleted_at_timestamp_ms = (*now_ms).max(1);
            rec.position = u32::MAX;
            rec.included_recipients.clear();
            rec.excluded_recipients.clear();

            let new_key = next_storage_id();
            replace_storage_key(
                &mut identifiers,
                &mut deleted_keys,
                Some(&old_key),
                new_key.clone(),
            );
            folder_entries[idx] = (new_key.clone(), rec.clone());
            inserted_records.push((new_key, rec));
        }
        FolderMutation::Reorder(ordered_ids) => {
            let mut active_indices: Vec<usize> = folder_entries
                .iter()
                .enumerate()
                .filter(|(_, (_, rec))| rec.deleted_at_timestamp_ms == 0)
                .map(|(i, _)| i)
                .collect();
            active_indices.sort_by_key(|&i| folder_entries[i].1.position);

            let mut target_order: Vec<usize> = Vec::with_capacity(active_indices.len());
            // Keep `All chats` pinned at position 0 when present unless explicitly ordered.
            let explicit_set: HashSet<&str> = ordered_ids.iter().map(String::as_str).collect();
            for &idx in &active_indices {
                let id_hex = encode_hex(&folder_entries[idx].1.identifier);
                if FolderType::try_from(folder_entries[idx].1.folder_type) == Ok(FolderType::All)
                    && !explicit_set.contains(id_hex.as_str())
                {
                    target_order.push(idx);
                }
            }
            for requested in ordered_ids {
                if let Some(&idx) = active_indices
                    .iter()
                    .find(|&&i| encode_hex(&folder_entries[i].1.identifier) == requested.trim())
                {
                    if !target_order.contains(&idx) {
                        target_order.push(idx);
                    }
                }
            }
            for idx in active_indices {
                if !target_order.contains(&idx) {
                    target_order.push(idx);
                }
            }

            for (new_pos, idx) in target_order.into_iter().enumerate() {
                let target_pos = new_pos as u32;
                if folder_entries[idx].1.position == target_pos {
                    continue;
                }
                let (old_key, mut rec) = folder_entries[idx].clone();
                rec.position = target_pos;
                let new_key = next_storage_id();
                replace_storage_key(
                    &mut identifiers,
                    &mut deleted_keys,
                    Some(&old_key),
                    new_key.clone(),
                );
                folder_entries[idx] = (new_key.clone(), rec.clone());
                inserted_records.push((new_key, rec));
            }
        }
    }

    let mut active_folders: Vec<SignalChatFolder> = folder_entries
        .iter()
        .filter_map(|(_, rec)| chat_folder_from_record(rec, &phone_maps.e164_to_thread))
        .collect();
    sort_folders(&mut active_folders);

    let new_manifest = ManifestRecord {
        version: manifest.version.saturating_add(1),
        source_device,
        identifiers,
        record_ikm: manifest.record_ikm.clone(),
    };

    Ok(PlannedFolderWrite {
        new_manifest,
        inserted_records,
        deleted_keys,
        active_folders,
    })
}

async fn fetch_storage_auth(push_service: &PushService) -> Result<HttpAuth, String> {
    let resp: StorageAuthResponse = push_service
        .request(
            Method::GET,
            Endpoint::service("/v1/storage/auth"),
            HttpAuthOverride::NoOverride,
        )
        .map_err(|e| format!("Unable to build Signal storage auth request: {e}"))?
        .send()
        .await
        .map_err(|e| format!("Unable to contact Signal storage auth: {e}"))?
        .error_for_status()
        .map_err(|e| format!("Signal storage auth rejected: {e}"))?
        .json()
        .await
        .map_err(|e| format!("Invalid Signal storage auth response: {e}"))?;
    Ok(HttpAuth {
        username: resp.username,
        password: resp.password,
    })
}

async fn fetch_manifest(
    push_service: &PushService,
    auth: &HttpAuth,
    storage_key: &StorageServiceKey,
) -> Result<ManifestRecord, String> {
    let bytes = push_service
        .request(
            Method::GET,
            Endpoint::storage("/v1/storage/manifest"),
            HttpAuthOverride::Identified(auth.clone()),
        )
        .map_err(|e| format!("Unable to build Signal storage manifest request: {e}"))?
        .send()
        .await
        .map_err(|e| format!("Unable to fetch Signal storage manifest: {e}"))?
        .error_for_status()
        .map_err(|e| format!("Signal storage manifest error: {e}"))?
        .bytes()
        .await
        .map_err(|e| format!("Unable to read Signal storage manifest body: {e}"))?;
    let raw = StorageManifest::decode(bytes.as_ref())
        .map_err(|e| format!("Invalid Signal storage manifest protobuf: {e}"))?;
    StorageService::decrypt_manifest(storage_key, &raw)
        .map_err(|e| format!("Unable to decrypt Signal storage manifest: {e}"))
}

async fn read_keyed_chat_folders(
    push_service: &PushService,
    auth: &HttpAuth,
    storage_key: &StorageServiceKey,
    manifest: &ManifestRecord,
) -> Result<Vec<(Vec<u8>, ChatFolderRecord)>, String> {
    let keys: Vec<Vec<u8>> = manifest
        .identifiers
        .iter()
        .filter(|id| id.r#type() == ManifestIdType::ChatFolder)
        .map(|id| id.raw.clone())
        .collect();
    if keys.is_empty() {
        return Ok(Vec::new());
    }
    let ikm = (!manifest.record_ikm.is_empty()).then_some(manifest.record_ikm.as_slice());
    let mut out = Vec::new();
    for chunk in keys.chunks(100) {
        let body = ReadOperation {
            read_key: chunk.to_vec(),
        };
        let bytes = push_service
            .request(
                Method::PUT,
                Endpoint::storage("/v1/storage/read"),
                HttpAuthOverride::Identified(auth.clone()),
            )
            .map_err(|e| format!("Unable to build Signal storage read request: {e}"))?
            .header("Content-Type", "application/x-protobuf")
            .body(body.encode_to_vec())
            .send()
            .await
            .map_err(|e| format!("Unable to read Signal chat folders: {e}"))?
            .error_for_status()
            .map_err(|e| format!("Signal storage read error: {e}"))?
            .bytes()
            .await
            .map_err(|e| format!("Unable to read Signal storage items body: {e}"))?;
        let items = StorageItems::decode(bytes.as_ref())
            .map_err(|e| format!("Invalid Signal storage items protobuf: {e}"))?;
        for item in items.items {
            if let Ok(StorageRecord {
                record: Some(storage_record::Record::ChatFolder(folder)),
            }) = StorageService::decrypt_item(storage_key, &item, ikm)
            {
                out.push((item.key, folder));
            }
        }
    }
    Ok(out)
}

pub(crate) async fn mutate_storage_folders(
    manager: &mut SignalManager<SqliteStore, Registered>,
    mutation: FolderMutation,
) -> Result<Vec<SignalChatFolder>, String> {
    let Some(master_key) = manager
        .store()
        .fetch_master_key()
        .await
        .map_err(|error| format!("Unable to read Signal master key: {error}"))?
    else {
        return Err("Signal Storage Service master key is unavailable on this device".to_string());
    };

    let push_service = build_push_service(manager)?;
    let storage_key = StorageServiceKey::from_master_key(&master_key);
    let auth = fetch_storage_auth(&push_service).await?;
    let source_device = manager.registration_data().device_id.unwrap_or(1);
    let phone_maps = build_contact_phone_maps(manager.store()).await;

    for attempt in 0..MAX_STORAGE_WRITE_RETRIES {
        let manifest = fetch_manifest(&push_service, &auth, &storage_key).await?;
        let existing_items =
            read_keyed_chat_folders(&push_service, &auth, &storage_key, &manifest).await?;

        let planned = plan_folder_mutation(
            &manifest,
            &existing_items,
            &mutation,
            source_device,
            &phone_maps,
            random_storage_id,
            random_uuid_v4_bytes,
        )?;

        if planned.inserted_records.is_empty() && planned.deleted_keys.is_empty() {
            return Ok(planned.active_folders);
        }

        let ikm = (!planned.new_manifest.record_ikm.is_empty())
            .then_some(planned.new_manifest.record_ikm.as_slice());
        let insert_item = planned
            .inserted_records
            .into_iter()
            .map(|(raw_key, folder)| {
                let record = StorageRecord {
                    record: Some(storage_record::Record::ChatFolder(folder)),
                };
                StorageService::encrypt_item(&storage_key, raw_key, &record, ikm)
            })
            .collect();
        let encrypted_manifest =
            StorageService::encrypt_manifest(&storage_key, &planned.new_manifest);
        let write_op = WriteOperation {
            manifest: Some(encrypted_manifest),
            insert_item,
            delete_key: planned.deleted_keys,
            clear_all: false,
        };

        let response = push_service
            .request(
                Method::PUT,
                Endpoint::storage("/v1/storage"),
                HttpAuthOverride::Identified(auth.clone()),
            )
            .map_err(|e| format!("Unable to build Signal storage write request: {e}"))?
            .header("Content-Type", "application/x-protobuf")
            .body(write_op.encode_to_vec())
            .send()
            .await
            .map_err(|e| format!("Unable to save Signal chat folder to storage service: {e}"))?;

        let status = response.status().as_u16();
        if status == 409 && attempt + 1 < MAX_STORAGE_WRITE_RETRIES {
            continue;
        }
        if !(200..300).contains(&status) {
            return Err(format!(
                "Signal Storage Service rejected folder update (HTTP {status})"
            ));
        }

        // Notify phone and other linked devices to pull the updated Storage Manifest immediately.
        let own_aci: ServiceId = manager.registration_data().service_ids.aci().into();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let sync_msg = ContentBody::SynchronizeMessage(SyncMessage {
            content: Some(SyncContent::FetchLatest(FetchLatest {
                r#type: Some(fetch_latest::Type::StorageManifest as i32),
            })),
            ..Default::default()
        });
        let _ = manager.send_message(own_aci, sync_msg, now).await;

        return Ok(planned.active_folders);
    }

    Err("Unable to save Signal chat folder after concurrent storage updates; please retry".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn sample_manifest() -> ManifestRecord {
        ManifestRecord {
            version: 10,
            source_device: 1,
            identifiers: vec![
                manifest_record::Identifier {
                    raw: vec![1; 16],
                    r#type: ManifestIdType::Account as i32,
                },
                manifest_record::Identifier {
                    raw: vec![2; 16],
                    r#type: ManifestIdType::Contact as i32,
                },
            ],
            record_ikm: vec![9; 32],
        }
    }

    #[test]
    fn create_edit_reorder_and_delete_folders_preserve_unrelated_manifest_ids() {
        let base_manifest = sample_manifest();
        let phone_maps = ContactPhoneMaps::default();
        let aci_id = format!(
            "contact:{}",
            ServiceId::from(Aci::from(Uuid::from_u128(42))).service_id_string()
        );

        let mut key_seq = 10u8;
        let mut uuid_seq = 100u128;
        let planned_create = plan_folder_mutation(
            &base_manifest,
            &[],
            &FolderMutation::Save(SaveFolderInput {
                id: None,
                name: "Work".to_string(),
                show_only_unread: false,
                show_muted_chats: true,
                include_all_individual_chats: false,
                include_all_group_chats: true,
                included_thread_ids: vec![aci_id.clone()],
                excluded_thread_ids: vec![],
            }),
            2,
            &phone_maps,
            || {
                key_seq += 1;
                vec![key_seq; 16]
            },
            || {
                uuid_seq += 1;
                Uuid::from_u128(uuid_seq).as_bytes().to_vec()
            },
        )
        .expect("create folder should succeed");

        assert_eq!(planned_create.new_manifest.version, 11);
        assert_eq!(planned_create.new_manifest.record_ikm, vec![9; 32]);
        // Preserves Account + Contact and adds All + Work.
        assert_eq!(planned_create.new_manifest.identifiers.len(), 4);
        assert_eq!(planned_create.new_manifest.identifiers[0].raw, vec![1; 16]);
        assert_eq!(planned_create.new_manifest.identifiers[1].raw, vec![2; 16]);
        assert_eq!(planned_create.active_folders.len(), 2);
        assert!(planned_create.active_folders[0].is_all_chats);
        assert_eq!(planned_create.active_folders[1].name, "Work");
        assert_eq!(
            planned_create.active_folders[1].included_thread_ids,
            vec![aci_id.clone()]
        );

        let work_id = planned_create.active_folders[1].id.clone();
        let planned_second = plan_folder_mutation(
            &planned_create.new_manifest,
            &planned_create.inserted_records,
            &FolderMutation::Save(SaveFolderInput {
                id: None,
                name: "Family".to_string(),
                show_only_unread: false,
                show_muted_chats: true,
                include_all_individual_chats: false,
                include_all_group_chats: false,
                included_thread_ids: vec![aci_id.clone()],
                excluded_thread_ids: vec![],
            }),
            2,
            &phone_maps,
            || {
                key_seq += 1;
                vec![key_seq; 16]
            },
            || {
                uuid_seq += 1;
                Uuid::from_u128(uuid_seq).as_bytes().to_vec()
            },
        )
        .expect("second folder should succeed");

        let family_id = planned_second.active_folders[2].id.clone();
        let mut items_with_two = planned_create.inserted_records.clone();
        items_with_two.extend(planned_second.inserted_records.clone());

        let planned_reorder = plan_folder_mutation(
            &planned_second.new_manifest,
            &items_with_two,
            &FolderMutation::Reorder(vec![family_id.clone(), work_id.clone()]),
            2,
            &phone_maps,
            || {
                key_seq += 1;
                vec![key_seq; 16]
            },
            random_uuid_v4_bytes,
        )
        .expect("reorder should succeed");

        assert!(planned_reorder.active_folders[0].is_all_chats);
        assert_eq!(planned_reorder.active_folders[1].id, family_id);
        assert_eq!(planned_reorder.active_folders[2].id, work_id);

        let mut items_after_reorder = vec![items_with_two[0].clone()];
        items_after_reorder.extend(planned_reorder.inserted_records.clone());

        let planned_edit = plan_folder_mutation(
            &planned_reorder.new_manifest,
            &items_after_reorder,
            &FolderMutation::Save(SaveFolderInput {
                id: Some(work_id.clone()),
                name: "Office".to_string(),
                show_only_unread: true,
                show_muted_chats: false,
                include_all_individual_chats: true,
                include_all_group_chats: false,
                included_thread_ids: vec![],
                excluded_thread_ids: vec![aci_id.clone()],
            }),
            2,
            &phone_maps,
            || {
                key_seq += 1;
                vec![key_seq; 16]
            },
            random_uuid_v4_bytes,
        )
        .expect("edit folder should succeed");

        assert_eq!(planned_edit.deleted_keys.len(), 1);
        let office = planned_edit
            .active_folders
            .iter()
            .find(|f| f.id == work_id)
            .expect("edited folder present");
        assert_eq!(office.name, "Office");
        assert!(office.show_only_unread);
        assert!(!office.show_muted_chats);
        assert_eq!(office.excluded_thread_ids, vec![aci_id]);

        let mut state_after_edit: Vec<(Vec<u8>, ChatFolderRecord)> = items_after_reorder
            .into_iter()
            .filter(|(k, _)| !planned_edit.deleted_keys.contains(k))
            .collect();
        state_after_edit.extend(planned_edit.inserted_records.clone());

        let planned_delete = plan_folder_mutation(
            &planned_edit.new_manifest,
            &state_after_edit,
            &FolderMutation::Delete {
                id: work_id,
                now_ms: 1_700_000_000_000,
            },
            2,
            &phone_maps,
            || {
                key_seq += 1;
                vec![key_seq; 16]
            },
            random_uuid_v4_bytes,
        )
        .expect("delete folder should succeed");

        assert_eq!(planned_delete.active_folders.len(), 2);
        assert!(planned_delete.active_folders[0].is_all_chats);
        assert_eq!(planned_delete.active_folders[1].id, family_id);
        assert_eq!(planned_delete.inserted_records.len(), 1);
        assert_eq!(
            planned_delete.inserted_records[0].1.deleted_at_timestamp_ms,
            1_700_000_000_000
        );
        assert_eq!(planned_delete.inserted_records[0].1.position, u32::MAX);
    }
}
