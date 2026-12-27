//! Shared Signal Storage Service read-modify-write helpers for folders, thread state,
//! contact nicknames/notes, identity verification state, and account privacy preferences.

use super::meta::build_push_service;
use super::types::parse_thread_id;
use presage::libsignal_service::configuration::Endpoint;
use presage::libsignal_service::content::{ContentBody, SyncMessage};
use presage::libsignal_service::master_key::StorageServiceKey;
use presage::libsignal_service::prelude::ProtobufMessage;
use presage::libsignal_service::proto::account_record::pinned_conversation;
use presage::libsignal_service::proto::contact_record::{IdentityState, Name as ContactName};
use presage::libsignal_service::proto::manifest_record::identifier::Type as ManifestIdType;
use presage::libsignal_service::proto::sync_message::{
    fetch_latest, Content as SyncContent, FetchLatest,
};
use presage::libsignal_service::proto::{
    account_record, manifest_record, storage_record, AccountRecord, ContactRecord, ManifestRecord,
    ReadOperation, StorageItem, StorageItems, StorageManifest, StorageRecord, WriteOperation,
};
use presage::libsignal_service::protocol::{Aci, ServiceId};
use presage::libsignal_service::push_service::{HttpAuth, HttpAuthOverride, PushService};
use presage::libsignal_service::zkgroup::GroupMasterKeyBytes;
use presage::libsignal_service::StorageService;
use presage::manager::Registered;
use presage::store::{StateStore, Thread};
use presage::Manager as SignalManager;
use presage_store_sqlite::SqliteStore;
use rand::RngCore;
use reqwest::Method;
use serde::Deserialize;
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

pub(super) const MAX_STORAGE_WRITE_RETRIES: usize = 3;

#[derive(Debug, Deserialize)]
struct StorageAuthResponse {
    username: String,
    password: String,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ThreadStorageUpdate {
    pub thread_id: String,
    pub pinned: Option<bool>,
    pub archived: Option<bool>,
    pub muted_until: Option<u64>,
    pub marked_unread: Option<bool>,
    pub whitelisted: Option<bool>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct AccountSettingsStorageUpdate {
    pub read_receipts: Option<bool>,
    pub typing_indicators: Option<bool>,
    pub link_previews: Option<bool>,
    pub sealed_sender_indicators: Option<bool>,
    pub given_name: Option<String>,
    pub family_name: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) enum StorageMutation {
    Thread(ThreadStorageUpdate),
    ContactNickname {
        thread_id: String,
        given: String,
        family: String,
        note: String,
    },
    IdentityState {
        thread_id: String,
        verified: bool,
        identity_key: Vec<u8>,
    },
    AccountSettings(AccountSettingsStorageUpdate),
}

pub(super) struct StorageWritePlan {
    pub new_manifest: ManifestRecord,
    pub inserted_items: Vec<(Vec<u8>, StorageRecord)>,
    pub deleted_keys: Vec<Vec<u8>>,
}

pub(super) fn random_storage_id() -> Vec<u8> {
    let mut key = vec![0u8; 16];
    rand::rng().fill_bytes(&mut key);
    key
}

pub(super) fn random_uuid_v4_bytes() -> Vec<u8> {
    let mut bytes = [0u8; 16];
    rand::rng().fill_bytes(&mut bytes);
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    bytes.to_vec()
}

pub(super) fn replace_storage_key(
    identifiers: &mut Vec<manifest_record::Identifier>,
    deleted_keys: &mut Vec<Vec<u8>>,
    old_key: Option<&[u8]>,
    new_key: Vec<u8>,
    id_type: ManifestIdType,
) {
    if let Some(old) = old_key {
        identifiers.retain(|ident| ident.raw.as_slice() != old);
        deleted_keys.push(old.to_vec());
    }
    identifiers.push(manifest_record::Identifier {
        raw: new_key,
        r#type: id_type as i32,
    });
}

pub(super) async fn fetch_storage_auth(push_service: &PushService) -> Result<HttpAuth, String> {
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

pub(super) async fn fetch_manifest(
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

pub(super) async fn read_keyed_items(
    push_service: &PushService,
    auth: &HttpAuth,
    storage_key: &StorageServiceKey,
    manifest: &ManifestRecord,
    types: &[ManifestIdType],
) -> Result<Vec<(Vec<u8>, StorageRecord)>, String> {
    let keys: Vec<Vec<u8>> = manifest
        .identifiers
        .iter()
        .filter(|id| types.contains(&id.r#type()))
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
            .map_err(|e| format!("Unable to read Signal storage items: {e}"))?
            .error_for_status()
            .map_err(|e| format!("Signal storage read error: {e}"))?
            .bytes()
            .await
            .map_err(|e| format!("Unable to read Signal storage items body: {e}"))?;
        let items = StorageItems::decode(bytes.as_ref())
            .map_err(|e| format!("Invalid Signal storage items protobuf: {e}"))?;
        for item in items.items {
            if let Ok(record) = StorageService::decrypt_item(storage_key, &item, ikm) {
                out.push((item.key, record));
            }
        }
    }
    Ok(out)
}

pub(super) async fn commit_storage_write(
    push_service: &PushService,
    auth: &HttpAuth,
    storage_key: &StorageServiceKey,
    plan: StorageWritePlan,
) -> Result<bool, String> {
    let ikm = (!plan.new_manifest.record_ikm.is_empty())
        .then_some(plan.new_manifest.record_ikm.as_slice());
    let insert_item: Vec<StorageItem> = plan
        .inserted_items
        .into_iter()
        .map(|(raw_key, record)| StorageService::encrypt_item(storage_key, raw_key, &record, ikm))
        .collect();
    let encrypted_manifest = StorageService::encrypt_manifest(storage_key, &plan.new_manifest);
    let write_op = WriteOperation {
        manifest: Some(encrypted_manifest),
        insert_item,
        delete_key: plan.deleted_keys,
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
        .map_err(|e| format!("Unable to write to Signal Storage Service: {e}"))?;

    let status = response.status().as_u16();
    if status == 409 {
        return Ok(false);
    }
    if !(200..300).contains(&status) {
        return Err(format!(
            "Signal Storage Service rejected update (HTTP {status})"
        ));
    }
    Ok(true)
}

pub(super) async fn notify_storage_manifest_updated(
    manager: &mut SignalManager<SqliteStore, Registered>,
) {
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
}

fn contact_matches_thread(contact: &ContactRecord, target_sid: &ServiceId) -> bool {
    if !contact.aci_binary.is_empty() {
        if let Ok(uuid) = Uuid::from_slice(&contact.aci_binary) {
            return ServiceId::from(Aci::from(uuid)) == *target_sid;
        }
    }
    if !contact.aci.is_empty() {
        if let Some(sid) = ServiceId::parse_from_service_id_string(&contact.aci) {
            return sid == *target_sid;
        }
    }
    false
}

fn pinned_matches_thread(
    pinned: &account_record::PinnedConversation,
    target_thread: &Thread,
) -> bool {
    match (&pinned.identifier, target_thread) {
        (Some(pinned_conversation::Identifier::Contact(c)), Thread::Contact(target_sid)) => {
            if !c.service_id_binary.is_empty() {
                if let Some(sid) = ServiceId::parse_from_service_id_binary(&c.service_id_binary) {
                    return sid == *target_sid;
                }
            }
            if !c.service_id.is_empty() {
                if let Some(sid) = ServiceId::parse_from_service_id_string(&c.service_id) {
                    return sid == *target_sid;
                }
            }
            false
        }
        (Some(pinned_conversation::Identifier::GroupMasterKey(raw)), Thread::Group(target_key)) => {
            raw.as_slice() == target_key.as_slice()
        }
        _ => false,
    }
}

fn thread_to_pinned_conversation(thread: &Thread) -> account_record::PinnedConversation {
    match thread {
        Thread::Contact(sid) => account_record::PinnedConversation {
            identifier: Some(pinned_conversation::Identifier::Contact(
                pinned_conversation::Contact {
                    service_id: sid.service_id_string(),
                    e164: String::new(),
                    service_id_binary: sid.service_id_binary(),
                },
            )),
        },
        Thread::Group(key) => account_record::PinnedConversation {
            identifier: Some(pinned_conversation::Identifier::GroupMasterKey(
                key.to_vec(),
            )),
        },
    }
}

fn apply_account_pin(account: &mut AccountRecord, thread: &Thread, pinned: bool) -> bool {
    let exists = account
        .pinned_conversations
        .iter()
        .any(|item| pinned_matches_thread(item, thread));
    if pinned && !exists {
        account
            .pinned_conversations
            .push(thread_to_pinned_conversation(thread));
        true
    } else if !pinned && exists {
        account
            .pinned_conversations
            .retain(|item| !pinned_matches_thread(item, thread));
        true
    } else {
        false
    }
}

pub(super) fn plan_storage_mutation(
    manifest: &ManifestRecord,
    items: &[(Vec<u8>, StorageRecord)],
    mutation: &StorageMutation,
    source_device: u32,
    own_aci: ServiceId,
    mut next_storage_id: impl FnMut() -> Vec<u8>,
) -> Result<Option<StorageWritePlan>, String> {
    let mut identifiers = manifest.identifiers.clone();
    let mut inserted_items: Vec<(Vec<u8>, StorageRecord)> = Vec::new();
    let mut deleted_keys: Vec<Vec<u8>> = Vec::new();

    let find_account = || {
        items.iter().find_map(|(key, rec)| match &rec.record {
            Some(storage_record::Record::Account(account)) => Some((key.clone(), account.clone())),
            _ => None,
        })
    };

    let find_contact = |target_sid: &ServiceId| {
        items.iter().find_map(|(key, rec)| match &rec.record {
            Some(storage_record::Record::Contact(contact))
                if contact_matches_thread(contact, target_sid) =>
            {
                Some((key.clone(), contact.clone()))
            }
            _ => None,
        })
    };

    let find_group = |target_key: &GroupMasterKeyBytes| {
        items.iter().find_map(|(key, rec)| match &rec.record {
            Some(storage_record::Record::GroupV2(group))
                if group.master_key.as_slice() == target_key.as_slice() =>
            {
                Some((key.clone(), group.clone()))
            }
            _ => None,
        })
    };

    match mutation {
        StorageMutation::Thread(update) => {
            let thread = parse_thread_id(&update.thread_id)?;
            let is_note_to_self = matches!(thread, Thread::Contact(sid) if sid == own_aci);

            if update.pinned.is_some()
                || update.archived == Some(true)
                || (is_note_to_self
                    && (update.archived.is_some() || update.marked_unread.is_some()))
            {
                if let Some((old_key, mut account)) = find_account() {
                    let mut changed = false;
                    if let Some(pinned) = update.pinned {
                        changed |= apply_account_pin(&mut account, &thread, pinned);
                        if pinned && is_note_to_self && account.note_to_self_archived {
                            account.note_to_self_archived = false;
                            changed = true;
                        }
                    }
                    if is_note_to_self {
                        if let Some(archived) = update.archived {
                            if account.note_to_self_archived != archived {
                                account.note_to_self_archived = archived;
                                changed = true;
                            }
                            if archived {
                                changed |= apply_account_pin(&mut account, &thread, false);
                            }
                        }
                        if let Some(unread) = update.marked_unread {
                            if account.note_to_self_marked_unread != unread {
                                account.note_to_self_marked_unread = unread;
                                changed = true;
                            }
                        }
                    } else if update.archived == Some(true) {
                        changed |= apply_account_pin(&mut account, &thread, false);
                    }
                    if changed {
                        let new_key = next_storage_id();
                        replace_storage_key(
                            &mut identifiers,
                            &mut deleted_keys,
                            Some(&old_key),
                            new_key.clone(),
                            ManifestIdType::Account,
                        );
                        inserted_items.push((
                            new_key,
                            StorageRecord {
                                record: Some(storage_record::Record::Account(account)),
                            },
                        ));
                    }
                }
            }

            if !is_note_to_self
                && (update.archived.is_some()
                    || update.muted_until.is_some()
                    || update.marked_unread.is_some()
                    || update.whitelisted.is_some())
            {
                match thread {
                    Thread::Contact(sid) => {
                        if let Some((old_key, mut contact)) = find_contact(&sid) {
                            let mut changed = false;
                            if let Some(archived) = update.archived {
                                if contact.archived != archived {
                                    contact.archived = archived;
                                    changed = true;
                                }
                            }
                            if let Some(muted_until) = update.muted_until {
                                if contact.muted_until_timestamp != muted_until {
                                    contact.muted_until_timestamp = muted_until;
                                    changed = true;
                                }
                            }
                            if let Some(unread) = update.marked_unread {
                                if contact.marked_unread != unread {
                                    contact.marked_unread = unread;
                                    changed = true;
                                }
                            }
                            if let Some(whitelisted) = update.whitelisted {
                                if contact.whitelisted != whitelisted {
                                    contact.whitelisted = whitelisted;
                                    changed = true;
                                }
                            }
                            if changed {
                                let new_key = next_storage_id();
                                replace_storage_key(
                                    &mut identifiers,
                                    &mut deleted_keys,
                                    Some(&old_key),
                                    new_key.clone(),
                                    ManifestIdType::Contact,
                                );
                                inserted_items.push((
                                    new_key,
                                    StorageRecord {
                                        record: Some(storage_record::Record::Contact(contact)),
                                    },
                                ));
                            }
                        }
                    }
                    Thread::Group(group_key) => {
                        if let Some((old_key, mut group)) = find_group(&group_key) {
                            let mut changed = false;
                            if let Some(archived) = update.archived {
                                if group.archived != archived {
                                    group.archived = archived;
                                    changed = true;
                                }
                            }
                            if let Some(muted_until) = update.muted_until {
                                if group.muted_until_timestamp != muted_until {
                                    group.muted_until_timestamp = muted_until;
                                    changed = true;
                                }
                            }
                            if let Some(unread) = update.marked_unread {
                                if group.marked_unread != unread {
                                    group.marked_unread = unread;
                                    changed = true;
                                }
                            }
                            if let Some(whitelisted) = update.whitelisted {
                                if group.whitelisted != whitelisted {
                                    group.whitelisted = whitelisted;
                                    changed = true;
                                }
                            }
                            if changed {
                                let new_key = next_storage_id();
                                replace_storage_key(
                                    &mut identifiers,
                                    &mut deleted_keys,
                                    Some(&old_key),
                                    new_key.clone(),
                                    ManifestIdType::Groupv2,
                                );
                                inserted_items.push((
                                    new_key,
                                    StorageRecord {
                                        record: Some(storage_record::Record::GroupV2(group)),
                                    },
                                ));
                            }
                        }
                    }
                }
            }
        }
        StorageMutation::ContactNickname {
            thread_id,
            given,
            family,
            note,
        } => {
            let Thread::Contact(sid) = parse_thread_id(thread_id)? else {
                return Err("Nicknames and notes apply only to contacts".to_string());
            };
            let clean_given = given.trim().to_owned();
            let clean_family = family.trim().to_owned();
            let clean_note = note.trim().to_owned();
            let (old_key, mut contact) = match find_contact(&sid) {
                Some((k, c)) => (Some(k), c),
                None => (
                    None,
                    ContactRecord {
                        aci: sid.service_id_string(),
                        aci_binary: sid.raw_uuid().as_bytes().to_vec(),
                        ..Default::default()
                    },
                ),
            };
            let next_nick =
                (!clean_given.is_empty() || !clean_family.is_empty()).then_some(ContactName {
                    given: clean_given,
                    family: clean_family,
                });
            if contact.nickname != next_nick || contact.note != clean_note || old_key.is_none() {
                contact.nickname = next_nick;
                contact.note = clean_note;
                let new_key = next_storage_id();
                replace_storage_key(
                    &mut identifiers,
                    &mut deleted_keys,
                    old_key.as_deref(),
                    new_key.clone(),
                    ManifestIdType::Contact,
                );
                inserted_items.push((
                    new_key,
                    StorageRecord {
                        record: Some(storage_record::Record::Contact(contact)),
                    },
                ));
            }
        }
        StorageMutation::IdentityState {
            thread_id,
            verified,
            identity_key,
        } => {
            let Thread::Contact(sid) = parse_thread_id(thread_id)? else {
                return Err("Safety number verification applies only to 1:1 contacts".to_string());
            };
            if let Some((old_key, mut contact)) = find_contact(&sid) {
                let target_state = if *verified {
                    IdentityState::Verified as i32
                } else {
                    IdentityState::Default as i32
                };
                if contact.identity_state != target_state || contact.identity_key != *identity_key {
                    contact.identity_state = target_state;
                    contact.identity_key = identity_key.clone();
                    let new_key = next_storage_id();
                    replace_storage_key(
                        &mut identifiers,
                        &mut deleted_keys,
                        Some(&old_key),
                        new_key.clone(),
                        ManifestIdType::Contact,
                    );
                    inserted_items.push((
                        new_key,
                        StorageRecord {
                            record: Some(storage_record::Record::Contact(contact)),
                        },
                    ));
                }
            }
        }
        StorageMutation::AccountSettings(update) => {
            if let Some((old_key, mut account)) = find_account() {
                let mut changed = false;
                if let Some(val) = update.read_receipts {
                    if account.read_receipts != val {
                        account.read_receipts = val;
                        changed = true;
                    }
                }
                if let Some(val) = update.typing_indicators {
                    if account.typing_indicators != val {
                        account.typing_indicators = val;
                        changed = true;
                    }
                }
                if let Some(val) = update.link_previews {
                    if account.link_previews != val {
                        account.link_previews = val;
                        changed = true;
                    }
                }
                if let Some(val) = update.sealed_sender_indicators {
                    if account.sealed_sender_indicators != val {
                        account.sealed_sender_indicators = val;
                        changed = true;
                    }
                }
                if let Some(ref val) = update.given_name {
                    let trimmed = val.trim();
                    if account.given_name != trimmed {
                        account.given_name = trimmed.to_owned();
                        changed = true;
                    }
                }
                if let Some(ref val) = update.family_name {
                    let trimmed = val.trim();
                    if account.family_name != trimmed {
                        account.family_name = trimmed.to_owned();
                        changed = true;
                    }
                }
                if changed {
                    let new_key = next_storage_id();
                    replace_storage_key(
                        &mut identifiers,
                        &mut deleted_keys,
                        Some(&old_key),
                        new_key.clone(),
                        ManifestIdType::Account,
                    );
                    inserted_items.push((
                        new_key,
                        StorageRecord {
                            record: Some(storage_record::Record::Account(account)),
                        },
                    ));
                }
            }
        }
    }

    if inserted_items.is_empty() && deleted_keys.is_empty() {
        return Ok(None);
    }

    Ok(Some(StorageWritePlan {
        new_manifest: ManifestRecord {
            version: manifest.version.saturating_add(1),
            source_device,
            identifiers,
            record_ikm: manifest.record_ikm.clone(),
        },
        inserted_items,
        deleted_keys,
    }))
}

fn required_types_for_mutation(mutation: &StorageMutation) -> Vec<ManifestIdType> {
    match mutation {
        StorageMutation::Thread(update) => {
            let mut types = vec![ManifestIdType::Account];
            if update.thread_id.starts_with("group:") {
                types.push(ManifestIdType::Groupv2);
            } else {
                types.push(ManifestIdType::Contact);
            }
            types
        }
        StorageMutation::ContactNickname { .. } | StorageMutation::IdentityState { .. } => {
            vec![ManifestIdType::Contact]
        }
        StorageMutation::AccountSettings(_) => vec![ManifestIdType::Account],
    }
}

pub(crate) async fn apply_storage_mutation(
    manager: &mut SignalManager<SqliteStore, Registered>,
    mutation: StorageMutation,
) -> Result<bool, String> {
    let Some(master_key) = manager
        .store()
        .fetch_master_key()
        .await
        .map_err(|error| format!("Unable to read Signal master key: {error}"))?
    else {
        return Ok(false);
    };

    let push_service = build_push_service(manager)?;
    let storage_key = StorageServiceKey::from_master_key(&master_key);
    let auth = fetch_storage_auth(&push_service).await?;
    let source_device = manager.registration_data().device_id.unwrap_or(1);
    let own_aci: ServiceId = manager.registration_data().service_ids.aci().into();
    let types = required_types_for_mutation(&mutation);

    for attempt in 0..MAX_STORAGE_WRITE_RETRIES {
        let manifest = fetch_manifest(&push_service, &auth, &storage_key).await?;
        let items = read_keyed_items(&push_service, &auth, &storage_key, &manifest, &types).await?;
        let Some(plan) = plan_storage_mutation(
            &manifest,
            &items,
            &mutation,
            source_device,
            own_aci,
            random_storage_id,
        )?
        else {
            return Ok(false);
        };
        if commit_storage_write(&push_service, &auth, &storage_key, plan).await? {
            notify_storage_manifest_updated(manager).await;
            return Ok(true);
        }
        if attempt + 1 >= MAX_STORAGE_WRITE_RETRIES {
            break;
        }
    }

    Err("Signal Storage Service conflict persisted after retries; please try again".to_string())
}

#[cfg(test)]
mod tests {
    use super::super::types::encode_thread_id;
    use super::*;
    use presage::libsignal_service::proto::GroupV2Record;

    type TestFixture = (
        ServiceId,
        ServiceId,
        GroupMasterKeyBytes,
        ManifestRecord,
        Vec<(Vec<u8>, StorageRecord)>,
    );

    fn sample_fixture() -> TestFixture {
        let own = ServiceId::from(Aci::from(Uuid::from_u128(1)));
        let alice = ServiceId::from(Aci::from(Uuid::from_u128(2)));
        let group_key: GroupMasterKeyBytes = [7u8; 32];

        let manifest = ManifestRecord {
            version: 5,
            source_device: 1,
            identifiers: vec![
                manifest_record::Identifier {
                    raw: vec![10; 16],
                    r#type: ManifestIdType::Account as i32,
                },
                manifest_record::Identifier {
                    raw: vec![20; 16],
                    r#type: ManifestIdType::Contact as i32,
                },
                manifest_record::Identifier {
                    raw: vec![30; 16],
                    r#type: ManifestIdType::Groupv2 as i32,
                },
                manifest_record::Identifier {
                    raw: vec![40; 16],
                    r#type: ManifestIdType::ChatFolder as i32,
                },
            ],
            record_ikm: vec![9; 32],
        };

        let items = vec![
            (
                vec![10; 16],
                StorageRecord {
                    record: Some(storage_record::Record::Account(AccountRecord {
                        read_receipts: true,
                        ..Default::default()
                    })),
                },
            ),
            (
                vec![20; 16],
                StorageRecord {
                    record: Some(storage_record::Record::Contact(ContactRecord {
                        aci: alice.service_id_string(),
                        aci_binary: alice.raw_uuid().as_bytes().to_vec(),
                        given_name: "Alice".into(),
                        ..Default::default()
                    })),
                },
            ),
            (
                vec![30; 16],
                StorageRecord {
                    record: Some(storage_record::Record::GroupV2(GroupV2Record {
                        master_key: group_key.to_vec(),
                        ..Default::default()
                    })),
                },
            ),
        ];

        (own, alice, group_key, manifest, items)
    }

    #[test]
    fn thread_mutations_preserve_unrelated_manifest_ids_and_fields() {
        let (own, alice, _group_key, manifest, items) = sample_fixture();
        let alice_tid = encode_thread_id(&Thread::Contact(alice));
        let mut seq = 50u8;
        let plan = plan_storage_mutation(
            &manifest,
            &items,
            &StorageMutation::Thread(ThreadStorageUpdate {
                thread_id: alice_tid.clone(),
                pinned: Some(true),
                archived: Some(false),
                muted_until: Some(1_900_000_000_000),
                marked_unread: Some(true),
                whitelisted: Some(true),
            }),
            2,
            own,
            || {
                seq += 1;
                vec![seq; 16]
            },
        )
        .expect("plan should succeed")
        .expect("changes expected");

        assert_eq!(plan.new_manifest.version, 6);
        assert_eq!(plan.new_manifest.record_ikm, vec![9; 32]);
        assert!(plan
            .new_manifest
            .identifiers
            .iter()
            .any(|id| id.raw == vec![30; 16]));
        assert!(plan
            .new_manifest
            .identifiers
            .iter()
            .any(|id| id.raw == vec![40; 16]));
        assert_eq!(plan.deleted_keys, vec![vec![10; 16], vec![20; 16]]);

        let updated_contact = plan
            .inserted_items
            .iter()
            .find_map(|(_, rec)| match &rec.record {
                Some(storage_record::Record::Contact(c)) => Some(c),
                _ => None,
            })
            .expect("contact record updated");
        assert_eq!(updated_contact.given_name, "Alice");
        assert_eq!(updated_contact.muted_until_timestamp, 1_900_000_000_000);
        assert!(updated_contact.marked_unread);
        assert!(updated_contact.whitelisted);

        let nick_plan = plan_storage_mutation(
            &manifest,
            &items,
            &StorageMutation::ContactNickname {
                thread_id: alice_tid.clone(),
                given: "Ali".into(),
                family: "Work".into(),
                note: "Engineering lead".into(),
            },
            2,
            own,
            || {
                seq += 1;
                vec![seq; 16]
            },
        )
        .expect("nickname plan should succeed")
        .expect("nickname changes expected");
        let nick_contact = match &nick_plan.inserted_items[0].1.record {
            Some(storage_record::Record::Contact(c)) => c,
            _ => panic!("expected contact record"),
        };
        assert_eq!(nick_contact.nickname.as_ref().unwrap().given, "Ali");
        assert_eq!(nick_contact.nickname.as_ref().unwrap().family, "Work");
        assert_eq!(nick_contact.note, "Engineering lead");

        let id_plan = plan_storage_mutation(
            &manifest,
            &items,
            &StorageMutation::IdentityState {
                thread_id: alice_tid,
                verified: true,
                identity_key: vec![0x05; 33],
            },
            2,
            own,
            || {
                seq += 1;
                vec![seq; 16]
            },
        )
        .expect("identity plan should succeed")
        .expect("identity changes expected");
        let id_contact = match &id_plan.inserted_items[0].1.record {
            Some(storage_record::Record::Contact(c)) => c,
            _ => panic!("expected contact record"),
        };
        assert_eq!(id_contact.identity_state, IdentityState::Verified as i32);
        assert_eq!(id_contact.identity_key, vec![0x05; 33]);
    }
}
