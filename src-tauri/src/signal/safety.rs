use super::meta::SignalMeta;
use super::storage_sync::{apply_storage_mutation, StorageMutation};
use super::types::{encode_hex, parse_thread_id, render_qr_bytes_svg, SignalSafetyNumber};
use presage::libsignal_service::proto::sync_message::Content as SyncContent;
use presage::libsignal_service::proto::verified::State as VerifiedState;
use presage::libsignal_service::proto::{SyncMessage, Verified};
use presage::libsignal_service::protocol::{
    Fingerprint, IdentityKey, IdentityKeyStore, ProtocolAddress, ServiceId,
};
use presage::libsignal_service::push_service::DEFAULT_DEVICE_ID;
use presage::manager::Registered;
use presage::store::{Store, Thread};
use presage::Manager as SignalManager;
use presage_store_sqlite::SqliteStore;
use std::time::{SystemTime, UNIX_EPOCH};

const FINGERPRINT_VERSION: u32 = 2;
const FINGERPRINT_ITERATIONS: u32 = 5200;

pub(crate) fn format_safety_number_groups(display: &str) -> String {
    let digits: String = display.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return display.trim().to_owned();
    }
    digits
        .as_bytes()
        .chunks(5)
        .map(|chunk| std::str::from_utf8(chunk).unwrap_or(""))
        .collect::<Vec<_>>()
        .join(" ")
}

async fn load_contact_identity_key(
    manager: &SignalManager<SqliteStore, Registered>,
    remote: ServiceId,
) -> Result<IdentityKey, String> {
    let store = manager.store().aci_protocol_store();
    let address = ProtocolAddress::new(remote.service_id_string(), *DEFAULT_DEVICE_ID);
    store
        .get_identity(&address)
        .await
        .map_err(|error| format!("Unable to read Signal identity key: {error}"))?
        .ok_or_else(|| {
            "No safety number is available yet. Send or receive a message first.".to_string()
        })
}

pub(crate) async fn get_safety_number(
    manager: &SignalManager<SqliteStore, Registered>,
    meta: &SignalMeta,
    thread_id: &str,
) -> Result<SignalSafetyNumber, String> {
    let Thread::Contact(remote) = parse_thread_id(thread_id)? else {
        return Err("Safety numbers are only available for 1:1 conversations".to_string());
    };
    let own_aci = ServiceId::from(manager.registration_data().service_ids.aci());
    let own_key = *manager
        .store()
        .aci_protocol_store()
        .get_identity_key_pair()
        .await
        .map_err(|error| format!("Unable to load own Signal identity key: {error}"))?
        .identity_key();
    let remote_key = load_contact_identity_key(manager, remote).await?;

    let own_id_bytes = own_aci.service_id_binary();
    let remote_id_bytes = remote.service_id_binary();
    let fingerprint = Fingerprint::new(
        FINGERPRINT_VERSION,
        FINGERPRINT_ITERATIONS,
        &own_id_bytes,
        &own_key,
        &remote_id_bytes,
        &remote_key,
    )
    .map_err(|error| format!("Unable to compute safety number: {error}"))?;
    let raw_display = fingerprint
        .display_string()
        .map_err(|error| format!("Unable to format safety number: {error}"))?;
    let scannable = fingerprint
        .scannable
        .serialize()
        .map_err(|error| format!("Unable to encode safety number QR code: {error}"))?;
    let qr_svg = render_qr_bytes_svg(&scannable)?;

    Ok(SignalSafetyNumber {
        thread_id: thread_id.to_owned(),
        display_number: format_safety_number_groups(&raw_display),
        qr_svg,
        is_verified: meta.verified_contacts.contains(thread_id),
        changed: meta.safety_changed.contains(thread_id),
    })
}

/// Compares a contact's current identity key against the last recorded one.
/// Returns `Some(true)` if the key changed (and was flagged), `Some(false)` on first observation.
pub(crate) async fn check_identity_key_change(
    manager: &SignalManager<SqliteStore, Registered>,
    meta: &mut SignalMeta,
    thread_id: &str,
) -> Option<bool> {
    let Thread::Contact(remote) = parse_thread_id(thread_id).ok()? else {
        return None;
    };
    let remote_key = load_contact_identity_key(manager, remote).await.ok()?;
    let encoded = encode_hex(&remote_key.serialize());
    match meta.known_identity_keys.get(thread_id) {
        Some(previous) if previous != &encoded => {
            meta.known_identity_keys
                .insert(thread_id.to_owned(), encoded);
            meta.safety_changed.insert(thread_id.to_owned());
            meta.verified_contacts.remove(thread_id);
            Some(true)
        }
        Some(_) => Some(false),
        None => {
            meta.known_identity_keys
                .insert(thread_id.to_owned(), encoded);
            Some(false)
        }
    }
}

pub(crate) async fn set_identity_verified(
    manager: &mut SignalManager<SqliteStore, Registered>,
    thread_id: &str,
    verified: bool,
) -> Result<(), String> {
    let Thread::Contact(remote) = parse_thread_id(thread_id)? else {
        return Err("Only 1:1 conversations can be verified".to_string());
    };
    let remote_key = load_contact_identity_key(manager, remote).await?;
    let state = if verified {
        VerifiedState::Verified
    } else {
        VerifiedState::Default
    };
    let verified_msg = Verified {
        destination_aci: Some(remote.service_id_string()),
        destination_aci_binary: Some(remote.service_id_binary()),
        identity_key: Some(remote_key.serialize().to_vec()),
        state: Some(state as i32),
        null_message: None,
    };
    let sync = SyncMessage {
        content: Some(SyncContent::Verified(verified_msg)),
        ..Default::default()
    };
    let own_aci = ServiceId::from(manager.registration_data().service_ids.aci());
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let _ = manager.send_message(own_aci, sync, ts).await;
    if let Err(error) = apply_storage_mutation(
        manager,
        StorageMutation::IdentityState {
            thread_id: thread_id.to_owned(),
            verified,
            identity_key: remote_key.serialize().to_vec(),
        },
    )
    .await
    {
        eprintln!("Signal identity state storage sync failed: {error}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use presage::libsignal_service::protocol::KeyPair;
    use uuid::Uuid;

    #[test]
    fn computes_v2_sixty_digit_safety_number_and_qr() {
        let mut rng = rand::rng();
        let own_kp = KeyPair::generate(&mut rng);
        let peer_kp = KeyPair::generate(&mut rng);
        let own_key = IdentityKey::new(own_kp.public_key);
        let peer_key = IdentityKey::new(peer_kp.public_key);
        let own_id = ServiceId::from(presage::libsignal_service::protocol::Aci::from(
            Uuid::from_u128(11),
        ))
        .service_id_binary();
        let peer_id = ServiceId::from(presage::libsignal_service::protocol::Aci::from(
            Uuid::from_u128(22),
        ))
        .service_id_binary();
        let fp = Fingerprint::new(
            FINGERPRINT_VERSION,
            FINGERPRINT_ITERATIONS,
            &own_id,
            &own_key,
            &peer_id,
            &peer_key,
        )
        .unwrap();
        let formatted = format_safety_number_groups(&fp.display_string().unwrap());
        let groups: Vec<&str> = formatted.split(' ').collect();
        assert_eq!(groups.len(), 12);
        assert!(groups.iter().all(|g| g.len() == 5));
        let qr = render_qr_bytes_svg(&fp.scannable.serialize().unwrap()).unwrap();
        assert!(qr.contains("<svg"));
    }
}
