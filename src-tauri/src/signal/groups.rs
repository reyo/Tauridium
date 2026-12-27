use super::meta::{build_push_service, build_service_credentials, stored_profile_name};
use super::types::{encode_thread_id, SignalGroupInfo, SignalGroupMember, SignalThreadSummary};
use presage::libsignal_service::configuration::ServiceConfiguration;
use presage::libsignal_service::content::{DataMessage, GroupContextV2};
use presage::libsignal_service::groups_v2::{
    AccessControl, AccessRequired, GroupMemberCandidate, GroupOperations, GroupsManager,
    InMemoryCredentialsCache, Role,
};
use presage::libsignal_service::prelude::{
    GroupMasterKey, GroupSecretParams, ProfileKey, ProtobufMessage, Timer,
};
use presage::libsignal_service::proto::group_change::Actions;
use presage::libsignal_service::protocol::{Aci, ServiceId};
use presage::libsignal_service::push_service::PushService;
use presage::libsignal_service::websocket::{Identified, SignalWebSocket};
use presage::libsignal_service::zkgroup::{GroupMasterKeyBytes, ServerPublicParams};
use presage::manager::Registered;
use presage::store::{ContentsStore, Thread};
use presage::Manager as SignalManager;
use presage_store_sqlite::SqliteStore;
use rand::RngCore;
use std::time::{SystemTime, UNIX_EPOCH};

const SIGNAL_UA: &str = concat!("Tauridium/", env!("CARGO_PKG_VERSION"));

async fn build_groups_manager(
    manager: &SignalManager<SqliteStore, Registered>,
) -> Result<(GroupsManager<InMemoryCredentialsCache>, ServerPublicParams), String> {
    let reg = manager.registration_data();
    let cfg: ServiceConfiguration = reg.signal_servers.into();
    let server_public_params = cfg.zkgroup_server_public_params;
    let identified_push = build_push_service(manager)?;
    let mut unidentified_push = PushService::new(reg.signal_servers, None, SIGNAL_UA);
    let unidentified_ws = unidentified_push
        .ws("/v1/websocket/", "/v1/keepalive", &[], None)
        .await
        .map_err(|error| format!("Unable to open Signal groups websocket: {error}"))?;
    let groups_manager = GroupsManager::new(
        reg.service_ids.clone(),
        identified_push,
        unidentified_ws,
        InMemoryCredentialsCache::default(),
        server_public_params.clone(),
    );
    Ok((groups_manager, server_public_params))
}

async fn open_identified_ws(
    manager: &SignalManager<SqliteStore, Registered>,
) -> Result<SignalWebSocket<Identified>, String> {
    let credentials = build_service_credentials(manager)?;
    let mut identified_push = build_push_service(manager)?;
    identified_push
        .ws("/v1/websocket/", "/v1/keepalive", &[], Some(credentials))
        .await
        .map_err(|error| format!("Unable to open Signal identified websocket: {error}"))
}

async fn resolve_member_name(store: &SqliteStore, aci: Aci, own_aci: Aci) -> String {
    if aci == own_aci {
        return "You".to_string();
    }
    let sid = ServiceId::from(aci);
    if let Ok(Some(contact)) = store.contact_by_id(&sid).await {
        if !contact.name.trim().is_empty() {
            return contact.name.trim().to_owned();
        }
        if let Some(profile_name) =
            stored_profile_name(store, contact.uuid, &contact.profile_key).await
        {
            return profile_name;
        }
        if let Some(phone) = contact.phone_number {
            return phone.to_string();
        }
    }
    sid.service_id_string()
}

pub(crate) async fn get_group_info(
    manager: &SignalManager<SqliteStore, Registered>,
    master_key: GroupMasterKeyBytes,
) -> Result<SignalGroupInfo, String> {
    let store = manager.store();
    let group = store
        .group(master_key)
        .await
        .map_err(|error| format!("Unable to load Signal group: {error}"))?
        .ok_or_else(|| "Signal group not found".to_string())?;
    let own_aci = manager.registration_data().service_ids.aci();
    let mut members = Vec::with_capacity(group.members.len());
    let mut is_admin = false;
    for member in &group.members {
        let is_self = member.aci == own_aci;
        let role = match member.role {
            Role::Administrator => {
                if is_self {
                    is_admin = true;
                }
                "admin"
            }
            Role::Default | Role::Unknown => "member",
        };
        let name = resolve_member_name(store, member.aci, own_aci).await;
        members.push(SignalGroupMember {
            id: ServiceId::from(member.aci).service_id_string(),
            name,
            role: role.to_owned(),
            is_self,
        });
    }
    members.sort_by(|a, b| {
        b.is_self
            .cmp(&a.is_self)
            .then_with(|| (b.role == "admin").cmp(&(a.role == "admin")))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });

    Ok(SignalGroupInfo {
        thread_id: encode_thread_id(&Thread::Group(master_key)),
        title: if group.title.trim().is_empty() {
            "Untitled group".to_string()
        } else {
            group.title
        },
        description: group.description.filter(|d| !d.trim().is_empty()),
        expire_timer: group
            .disappearing_messages_timer
            .map(|t| t.duration)
            .unwrap_or(0),
        is_admin,
        members,
        pending_count: group.pending_members.len(),
    })
}

async fn fetch_member_credential(
    ws: &mut SignalWebSocket<Identified>,
    store: &SqliteStore,
    aci: Aci,
    profile_key_override: Option<ProfileKey>,
    server_public_params: &ServerPublicParams,
) -> Option<presage::libsignal_service::zkgroup::profiles::ExpiringProfileKeyCredential> {
    let profile_key = match profile_key_override {
        Some(key) => key,
        None => {
            let sid = ServiceId::from(aci);
            if let Ok(Some(pk)) = store.profile_key(&sid).await {
                pk
            } else {
                let contact = store.contact_by_id(&sid).await.ok().flatten()?;
                let raw: [u8; 32] = contact.profile_key.as_slice().try_into().ok()?;
                ProfileKey::create(raw)
            }
        }
    };
    let mut rng = rand::rng();
    ws.retrieve_expiring_profile_key_credential(&mut rng, aci, profile_key, server_public_params)
        .await
        .ok()
}

pub(crate) async fn create_group(
    manager: &mut SignalManager<SqliteStore, Registered>,
    title: String,
    member_ids: Vec<String>,
) -> Result<SignalThreadSummary, String> {
    let clean_title = title.trim().to_owned();
    if clean_title.is_empty() {
        return Err("Group title cannot be empty".to_string());
    }
    let reg = manager.registration_data().clone();
    let own_aci = reg.service_ids.aci();
    let own_profile_key = reg.profile_key();

    let mut target_ids: Vec<ServiceId> = Vec::new();
    for raw in member_ids {
        let trimmed = raw.trim().strip_prefix("contact:").unwrap_or(raw.trim());
        if let Some(sid) = ServiceId::parse_from_service_id_string(trimmed) {
            if sid != ServiceId::from(own_aci) && !target_ids.contains(&sid) {
                target_ids.push(sid);
            }
        }
    }
    if target_ids.is_empty() {
        return Err("Select at least one member to create a group".to_string());
    }

    let (mut groups_manager, server_public_params) = build_groups_manager(manager).await?;
    let mut ws = open_identified_ws(manager).await?;
    let self_credential = fetch_member_credential(
        &mut ws,
        manager.store(),
        own_aci,
        Some(own_profile_key),
        &server_public_params,
    )
    .await
    .ok_or_else(|| {
        "Unable to fetch own profile credential for Signal group creation".to_string()
    })?;

    let mut candidates = Vec::with_capacity(target_ids.len());
    for sid in target_ids {
        let credential = match sid {
            ServiceId::Aci(aci) => {
                fetch_member_credential(&mut ws, manager.store(), aci, None, &server_public_params)
                    .await
            }
            ServiceId::Pni(_) => None,
        };
        candidates.push(GroupMemberCandidate {
            service_id: sid,
            credential,
        });
    }

    let mut master_key_bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut master_key_bytes);
    let group_secret_params =
        GroupSecretParams::derive_from_master_key(GroupMasterKey::new(master_key_bytes));
    let ops = GroupOperations::new(group_secret_params);
    let access_control = AccessControl {
        attributes: AccessRequired::Member,
        members: AccessRequired::Member,
        add_from_invite_link: AccessRequired::Unsatisfiable,
        member_label: AccessRequired::Member,
    };
    let mut rng = rand::rng();
    let encrypted_group = ops
        .encrypt_group_with_credentials(
            &clean_title,
            None,
            None::<&Timer>,
            Some(&access_control),
            &self_credential,
            &candidates,
            &server_public_params,
            String::new(),
            &mut rng,
        )
        .map_err(|error| format!("Unable to encrypt new Signal group: {error}"))?;

    let response = groups_manager
        .create_group(&mut rng, &master_key_bytes, encrypted_group)
        .await
        .map_err(|error| format!("Unable to create Signal group on server: {error}"))?;

    let decrypted = if let Some(proto_group) = response.group {
        ops.decrypt_group(proto_group)
            .map_err(|error| format!("Unable to decrypt created Signal group: {error}"))?
    } else {
        let fetched = groups_manager
            .fetch_encrypted_group(&mut rng, &master_key_bytes)
            .await
            .map_err(|error| format!("Unable to fetch created Signal group: {error}"))?;
        ops.decrypt_group(fetched)
            .map_err(|error| format!("Unable to decrypt fetched Signal group: {error}"))?
    };

    let group_revision = decrypted.version;
    let group_title = if decrypted.title.trim().is_empty() {
        clean_title
    } else {
        decrypted.title.clone()
    };
    manager
        .store()
        .save_group(master_key_bytes, decrypted)
        .await
        .map_err(|error| format!("Unable to save Signal group locally: {error}"))?;

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let init_msg = DataMessage {
        group_v2: Some(GroupContextV2 {
            master_key: Some(master_key_bytes.to_vec()),
            revision: Some(group_revision),
            group_change: None,
        }),
        timestamp: Some(now),
        ..Default::default()
    };
    let _ = manager
        .send_message_to_group(&master_key_bytes, init_msg, now)
        .await;

    Ok(SignalThreadSummary {
        thread_id: encode_thread_id(&Thread::Group(master_key_bytes)),
        title: group_title,
        is_group: true,
        is_note_to_self: false,
        is_pinned: false,
        pin_order: None,
        is_archived: false,
        is_muted: false,
        is_blocked: false,
        expire_timer: 0,
        last_message: None,
        last_timestamp: Some(now),
        unread_count: 0,
        marked_unread: false,
        has_avatar: false,
    })
}

pub(crate) async fn modify_group(
    manager: &mut SignalManager<SqliteStore, Registered>,
    master_key: GroupMasterKeyBytes,
    title: Option<String>,
    description: Option<String>,
    add_member_ids: Vec<String>,
    remove_member_ids: Vec<String>,
    expire_timer: Option<u32>,
) -> Result<SignalGroupInfo, String> {
    let (mut groups_manager, server_public_params) = build_groups_manager(manager).await?;
    let mut identified_ws: Option<SignalWebSocket<Identified>> = None;
    let group_secret_params =
        GroupSecretParams::derive_from_master_key(GroupMasterKey::new(master_key));
    let ops = GroupOperations::new(group_secret_params);

    let mut rng = rand::rng();
    let encrypted = groups_manager
        .fetch_encrypted_group(&mut rng, &master_key)
        .await
        .map_err(|error| format!("Unable to fetch latest Signal group state: {error}"))?;
    let current = ops
        .decrypt_group(encrypted)
        .map_err(|error| format!("Unable to decrypt Signal group state: {error}"))?;

    let mut actions = Actions {
        version: current.version.saturating_add(1),
        ..Default::default()
    };
    let mut has_changes = false;

    if let Some(new_title) = title {
        let trimmed = new_title.trim();
        if trimmed.is_empty() {
            return Err("Group title cannot be empty".to_string());
        }
        if trimmed != current.title {
            actions.modify_title = Some(ops.build_modify_title_action(trimmed, &mut rng));
            has_changes = true;
        }
    }

    if let Some(new_desc) = description {
        let trimmed = new_desc.trim();
        let current_desc = current.description_text.as_deref().unwrap_or("");
        if trimmed != current_desc {
            actions.modify_description =
                Some(ops.build_modify_description_action(trimmed, &mut rng));
            has_changes = true;
        }
    }

    if let Some(seconds) = expire_timer {
        let current_timer = current
            .disappearing_messages_timer
            .as_ref()
            .map(|t| t.duration)
            .unwrap_or(0);
        if seconds != current_timer {
            actions.modify_disappearing_message_timer =
                Some(ops.build_modify_disappearing_messages_timer_action(seconds, &mut rng));
            has_changes = true;
        }
    }

    let own_aci = manager.registration_data().service_ids.aci();
    for raw in add_member_ids {
        let trimmed = raw.trim().strip_prefix("contact:").unwrap_or(raw.trim());
        let Some(sid) = ServiceId::parse_from_service_id_string(trimmed) else {
            continue;
        };
        if let ServiceId::Aci(aci) = sid {
            if current.members.iter().any(|m| m.aci == aci) {
                continue;
            }
            if identified_ws.is_none() {
                identified_ws = open_identified_ws(manager).await.ok();
            }
            if let Some(ref mut ws) = identified_ws {
                if let Some(cred) =
                    fetch_member_credential(ws, manager.store(), aci, None, &server_public_params)
                        .await
                {
                    actions
                        .add_members
                        .push(ops.build_add_member_action_with_credential(
                            &cred,
                            Role::Default,
                            &server_public_params,
                        ));
                    has_changes = true;
                    continue;
                }
            }
        }
        if let Ok(pending_action) = ops.build_add_pending_member_action(sid, own_aci, Role::Default)
        {
            actions.add_members_pending_profile_key.push(pending_action);
            has_changes = true;
        }
    }

    for raw in remove_member_ids {
        let trimmed = raw.trim().strip_prefix("contact:").unwrap_or(raw.trim());
        let Some(ServiceId::Aci(aci)) = ServiceId::parse_from_service_id_string(trimmed) else {
            continue;
        };
        if !current.members.iter().any(|m| m.aci == aci) {
            continue;
        }
        let remove_action = ops
            .build_remove_member_action(aci)
            .map_err(|error| format!("Unable to encode member removal: {error}"))?;
        actions.delete_members.push(remove_action);
        has_changes = true;
    }

    if !has_changes {
        return get_group_info(manager, master_key).await;
    }

    let change = groups_manager
        .modify_group(&mut rng, &master_key, actions)
        .await
        .map_err(|error| format!("Unable to update Signal group: {error}"))?;

    let updated_enc = groups_manager
        .fetch_encrypted_group(&mut rng, &master_key)
        .await
        .map_err(|error| format!("Unable to refresh updated Signal group: {error}"))?;
    let updated = ops
        .decrypt_group(updated_enc)
        .map_err(|error| format!("Unable to decrypt updated Signal group: {error}"))?;
    let new_revision = updated.version;

    manager
        .store()
        .save_group(master_key, updated)
        .await
        .map_err(|error| format!("Unable to store updated Signal group: {error}"))?;

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let update_msg = DataMessage {
        group_v2: Some(GroupContextV2 {
            master_key: Some(master_key.to_vec()),
            revision: Some(new_revision),
            group_change: Some(change.encode_to_vec()),
        }),
        timestamp: Some(now),
        ..Default::default()
    };
    let _ = manager
        .send_message_to_group(&master_key, update_msg, now)
        .await;

    get_group_info(manager, master_key).await
}

pub(crate) async fn leave_group(
    manager: &mut SignalManager<SqliteStore, Registered>,
    master_key: GroupMasterKeyBytes,
) -> Result<(), String> {
    let (mut groups_manager, _params) = build_groups_manager(manager).await?;
    let group_secret_params =
        GroupSecretParams::derive_from_master_key(GroupMasterKey::new(master_key));
    let ops = GroupOperations::new(group_secret_params);
    let own_aci = manager.registration_data().service_ids.aci();

    let mut rng = rand::rng();
    let encrypted = groups_manager
        .fetch_encrypted_group(&mut rng, &master_key)
        .await
        .map_err(|error| format!("Unable to fetch Signal group before leaving: {error}"))?;
    let current = ops
        .decrypt_group(encrypted)
        .map_err(|error| format!("Unable to decrypt Signal group: {error}"))?;

    let remove_self = ops
        .build_remove_member_action(own_aci)
        .map_err(|error| format!("Unable to prepare leave-group action: {error}"))?;
    let actions = Actions {
        version: current.version.saturating_add(1),
        delete_members: vec![remove_self],
        ..Default::default()
    };

    let change = groups_manager
        .modify_group(&mut rng, &master_key, actions)
        .await
        .map_err(|error| format!("Unable to leave Signal group: {error}"))?;

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let leave_msg = DataMessage {
        group_v2: Some(GroupContextV2 {
            master_key: Some(master_key.to_vec()),
            revision: Some(current.version.saturating_add(1)),
            group_change: Some(change.encode_to_vec()),
        }),
        timestamp: Some(now),
        ..Default::default()
    };
    let _ = manager
        .send_message_to_group(&master_key, leave_msg, now)
        .await;
    let _ = manager.store().mark_group_left(master_key).await;
    Ok(())
}
