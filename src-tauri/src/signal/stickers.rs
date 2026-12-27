use super::types::{
    encode_hex, guess_mime_type, make_message_id, parse_thread_id, SignalAttachmentData,
    SignalMessage, SignalSticker, SignalStickerEntry, SignalStickerPackSummary,
};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use presage::libsignal_service::content::{DataMessage, GroupContextV2};
use presage::libsignal_service::proto::data_message::Sticker as ProtoSticker;
use presage::libsignal_service::protocol::ServiceId;
use presage::libsignal_service::sender::AttachmentSpec;
use presage::manager::Registered;
use presage::store::{ContentsStore, StickerPack, Thread};
use presage::Manager as SignalManager;
use presage_store_sqlite::SqliteStore;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_STICKER_CACHE_BYTES: usize = 4 * 1024 * 1024;

pub(crate) fn decode_hex_bytes(input: &str) -> Option<Vec<u8>> {
    let trimmed = input.trim();
    if trimmed.is_empty() || !trimmed.len().is_multiple_of(2) || !trimmed.is_ascii() {
        return None;
    }
    let mut out = Vec::with_capacity(trimmed.len() / 2);
    for idx in (0..trimmed.len()).step_by(2) {
        let byte = u8::from_str_radix(&trimmed[idx..idx + 2], 16).ok()?;
        out.push(byte);
    }
    Some(out)
}

/// Parses a `https://signal.art/addstickers/#pack_id=...&pack_key=...`, `sgnl://addstickers?...`,
/// or `packIdHex:packKeyHex` string into `(pack_id, pack_key)`.
pub(crate) fn parse_sticker_pack_input(input: &str) -> Result<(Vec<u8>, Vec<u8>), String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("Enter a Signal sticker pack link or pack_id:pack_key".to_string());
    }

    let (id_hex, key_hex) = if let Some(rest) = trimmed
        .split_once('#')
        .map(|(_, frag)| frag)
        .or_else(|| trimmed.split_once('?').map(|(_, q)| q))
    {
        let mut pack_id = None;
        let mut pack_key = None;
        for part in rest.split('&') {
            let Some((k, v)) = part.split_once('=') else {
                continue;
            };
            match k.trim() {
                "pack_id" => pack_id = Some(v.trim()),
                "pack_key" => pack_key = Some(v.trim()),
                _ => {}
            }
        }
        match (pack_id, pack_key) {
            (Some(id), Some(key)) => (id, key),
            _ => return Err("Sticker pack link must include both pack_id and pack_key".to_string()),
        }
    } else if let Some((id, key)) = trimmed.split_once(':') {
        (id.trim(), key.trim())
    } else {
        return Err("Unsupported sticker pack link format".to_string());
    };

    let pack_id = decode_hex_bytes(id_hex).ok_or_else(|| "Invalid hex pack_id".to_string())?;
    let pack_key = decode_hex_bytes(key_hex).ok_or_else(|| "Invalid hex pack_key".to_string())?;
    if pack_id.len() != 16 {
        return Err("Sticker pack_id must be 16 bytes (32 hex chars)".to_string());
    }
    if pack_key.len() != 32 {
        return Err("Sticker pack_key must be 32 bytes (64 hex chars)".to_string());
    }
    Ok((pack_id, pack_key))
}

fn summarize_pack(pack: &StickerPack) -> SignalStickerPackSummary {
    SignalStickerPackSummary {
        pack_id: encode_hex(&pack.id),
        pack_key: encode_hex(&pack.key),
        title: pack.manifest.title.clone(),
        author: pack.manifest.author.clone(),
        cover_id: pack
            .manifest
            .cover
            .as_ref()
            .map(|c| c.id)
            .or_else(|| pack.manifest.stickers.first().map(|s| s.id)),
        stickers: pack
            .manifest
            .stickers
            .iter()
            .map(|s| SignalStickerEntry {
                id: s.id,
                emoji: s.emoji.clone(),
                content_type: s
                    .content_type
                    .clone()
                    .unwrap_or_else(|| "image/webp".to_string()),
            })
            .collect(),
    }
}

pub(crate) async fn list_installed_packs(
    manager: &SignalManager<SqliteStore, Registered>,
) -> Result<Vec<SignalStickerPackSummary>, String> {
    let iter = manager
        .store()
        .sticker_packs()
        .await
        .map_err(|error| format!("Unable to list sticker packs: {error}"))?;
    let mut packs = Vec::new();
    for item in iter {
        match item {
            Ok(pack) => packs.push(summarize_pack(&pack)),
            Err(error) => eprintln!("Skipping unreadable Signal sticker pack: {error}"),
        }
    }
    packs.sort_by_key(|a| a.title.to_lowercase());
    Ok(packs)
}

fn sticker_cache_path(signal_dir: &Path, pack_id_hex: &str, sticker_id: u32) -> std::path::PathBuf {
    signal_dir
        .join("sticker-cache")
        .join(pack_id_hex)
        .join(format!("{sticker_id}.bin"))
}

fn guess_sticker_mime(bytes: &[u8], fallback: Option<&str>) -> String {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png".to_string()
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "image/webp".to_string()
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        "image/gif".to_string()
    } else {
        fallback
            .filter(|ct| !ct.trim().is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| "image/webp".to_string())
    }
}

async fn load_sticker_bytes(
    manager: &SignalManager<SqliteStore, Registered>,
    signal_dir: &Path,
    pack_id_hex: &str,
    pack_id: &[u8],
    pack_key: &[u8],
    sticker_id: u32,
) -> Result<(Vec<u8>, String), String> {
    let stored_pack = manager.store().sticker_pack(pack_id).await.ok().flatten();
    let fallback_ct = stored_pack.as_ref().and_then(|pack| {
        pack.manifest
            .stickers
            .iter()
            .find(|s| s.id == sticker_id)
            .and_then(|s| s.content_type.clone())
            .or_else(|| {
                pack.manifest
                    .cover
                    .as_ref()
                    .filter(|c| c.id == sticker_id)
                    .and_then(|c| c.content_type.clone())
            })
    });

    if let Some(bytes) = stored_pack.as_ref().and_then(|pack| {
        pack.manifest
            .stickers
            .iter()
            .find(|s| s.id == sticker_id)
            .and_then(|s| s.bytes.clone())
            .or_else(|| {
                pack.manifest
                    .cover
                    .as_ref()
                    .filter(|c| c.id == sticker_id)
                    .and_then(|c| c.bytes.clone())
            })
    }) {
        let ct = guess_sticker_mime(&bytes, fallback_ct.as_deref());
        return Ok((bytes, ct));
    }

    let cache_path = sticker_cache_path(signal_dir, pack_id_hex, sticker_id);
    if let Ok(bytes) = std::fs::read(&cache_path) {
        if !bytes.is_empty() && bytes.len() <= MAX_STICKER_CACHE_BYTES {
            let ct = guess_sticker_mime(&bytes, fallback_ct.as_deref());
            return Ok((bytes, ct));
        }
    }

    let bytes = manager
        .download_sticker(pack_id, pack_key, sticker_id)
        .await
        .map_err(|error| format!("Unable to download Signal sticker: {error}"))?;
    if bytes.len() <= MAX_STICKER_CACHE_BYTES {
        if let Some(parent) = cache_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(&cache_path, &bytes);
    }
    let ct = guess_sticker_mime(&bytes, fallback_ct.as_deref());
    Ok((bytes, ct))
}

pub(crate) async fn get_sticker_image(
    manager: &SignalManager<SqliteStore, Registered>,
    signal_dir: &Path,
    pack_id_hex: &str,
    pack_key_hex: &str,
    sticker_id: u32,
) -> Result<SignalAttachmentData, String> {
    let pack_id =
        decode_hex_bytes(pack_id_hex).ok_or_else(|| "Invalid sticker pack_id".to_string())?;
    let pack_key =
        decode_hex_bytes(pack_key_hex).ok_or_else(|| "Invalid sticker pack_key".to_string())?;
    let clean_hex = encode_hex(&pack_id);
    let (bytes, content_type) = load_sticker_bytes(
        manager, signal_dir, &clean_hex, &pack_id, &pack_key, sticker_id,
    )
    .await?;
    Ok(SignalAttachmentData {
        content_type,
        file_name: Some(format!("sticker-{sticker_id}.webp")),
        data_base64: BASE64.encode(bytes),
    })
}

pub(crate) async fn install_pack(
    manager: &mut SignalManager<SqliteStore, Registered>,
    input: &str,
) -> Result<SignalStickerPackSummary, String> {
    let (pack_id, pack_key) = parse_sticker_pack_input(input)?;
    manager
        .install_sticker_pack(&pack_id, &pack_key)
        .await
        .map_err(|error| format!("Unable to install Signal sticker pack: {error}"))?;
    let pack = manager
        .store()
        .sticker_pack(&pack_id)
        .await
        .map_err(|error| format!("Unable to load installed sticker pack: {error}"))?
        .ok_or_else(|| "Installed sticker pack was not saved locally".to_string())?;
    Ok(summarize_pack(&pack))
}

pub(crate) async fn remove_pack(
    manager: &mut SignalManager<SqliteStore, Registered>,
    signal_dir: &Path,
    pack_id_hex: &str,
) -> Result<(), String> {
    let pack_id =
        decode_hex_bytes(pack_id_hex).ok_or_else(|| "Invalid sticker pack_id".to_string())?;
    let pack_key = manager
        .store()
        .sticker_pack(&pack_id)
        .await
        .ok()
        .flatten()
        .map(|p| p.key)
        .unwrap_or_default();
    manager
        .remove_sticker_pack(&pack_id, &pack_key)
        .await
        .map_err(|error| format!("Unable to remove Signal sticker pack: {error}"))?;
    let cache_dir = signal_dir.join("sticker-cache").join(encode_hex(&pack_id));
    let _ = std::fs::remove_dir_all(cache_dir);
    Ok(())
}

pub(crate) async fn send_sticker(
    manager: &mut SignalManager<SqliteStore, Registered>,
    signal_dir: &Path,
    thread_id: &str,
    pack_id_hex: &str,
    pack_key_hex: &str,
    sticker_id: u32,
) -> Result<SignalMessage, String> {
    let thread = parse_thread_id(thread_id)?;
    let pack_id =
        decode_hex_bytes(pack_id_hex).ok_or_else(|| "Invalid sticker pack_id".to_string())?;
    let pack_key =
        decode_hex_bytes(pack_key_hex).ok_or_else(|| "Invalid sticker pack_key".to_string())?;
    let clean_hex = encode_hex(&pack_id);
    let emoji = manager
        .store()
        .sticker_pack(&pack_id)
        .await
        .ok()
        .flatten()
        .and_then(|pack| {
            pack.manifest
                .stickers
                .iter()
                .find(|s| s.id == sticker_id)
                .and_then(|s| s.emoji.clone())
        });
    let (bytes, content_type) = load_sticker_bytes(
        manager, signal_dir, &clean_hex, &pack_id, &pack_key, sticker_id,
    )
    .await?;
    let ext = match content_type.as_str() {
        "image/png" => "png",
        "image/gif" => "gif",
        _ => "webp",
    };
    let file_name = format!("sticker-{sticker_id}.{ext}");
    let spec = AttachmentSpec {
        content_type: if content_type.is_empty() {
            guess_mime_type(&file_name)
        } else {
            content_type.clone()
        },
        length: bytes.len(),
        file_name: Some(file_name),
        preview: None,
        voice_note: None,
        borderless: Some(true),
        width: None,
        height: None,
        caption: None,
        blur_hash: None,
    };
    let pointer = manager
        .upload_attachments(vec![(spec, bytes)])
        .await
        .map_err(|error| format!("Unable to upload Signal sticker: {error}"))?
        .into_iter()
        .next()
        .ok_or_else(|| "Sticker upload returned no attachment".to_string())?
        .map_err(|error| format!("Signal sticker upload failed: {error}"))?;

    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let data_message = DataMessage {
        sticker: Some(ProtoSticker {
            pack_id: Some(pack_id),
            pack_key: Some(pack_key),
            sticker_id: Some(sticker_id),
            data: Some(pointer),
            emoji: emoji.clone(),
        }),
        timestamp: Some(timestamp),
        group_v2: match &thread {
            Thread::Group(master_key) => Some(GroupContextV2 {
                master_key: Some(master_key.to_vec()),
                revision: Some(0),
                ..Default::default()
            }),
            Thread::Contact(_) => None,
        },
        ..Default::default()
    };
    match &thread {
        Thread::Contact(service_id) => {
            manager
                .send_message(*service_id, data_message, timestamp)
                .await
                .map_err(|error| format!("Unable to send Signal sticker: {error}"))?;
        }
        Thread::Group(master_key) => {
            manager
                .send_message_to_group(master_key, data_message, timestamp)
                .await
                .map_err(|error| format!("Unable to send Signal group sticker: {error}"))?;
        }
    }

    let own_id = ServiceId::from(manager.registration_data().service_ids.aci()).service_id_string();
    Ok(SignalMessage {
        id: make_message_id(timestamp, &own_id),
        thread_id: thread_id.to_owned(),
        sender_id: own_id,
        sender_name: "You".to_string(),
        body: String::new(),
        timestamp,
        is_outgoing: true,
        delivery_status: "sent".to_string(),
        attachments: Vec::new(),
        reactions: Vec::new(),
        is_edited: false,
        is_deleted: false,
        deleted_by_me: false,
        quote: None,
        body_ranges: Vec::new(),
        previews: Vec::new(),
        sticker: Some(SignalSticker {
            emoji,
            content_type,
            has_data: true,
        }),
        poll: None,
        is_pinned: false,
        is_view_once: false,
        is_view_once_viewed: false,
        expires_in_seconds: 0,
        expires_at: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_signal_art_and_raw_sticker_pack_inputs() {
        let id = "0123456789abcdef0123456789abcdef";
        let key = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";
        let url = format!("https://signal.art/addstickers/#pack_id={id}&pack_key={key}");
        let (parsed_id, parsed_key) = parse_sticker_pack_input(&url).unwrap();
        assert_eq!(encode_hex(&parsed_id), id);
        assert_eq!(encode_hex(&parsed_key), key);

        let raw = format!("{id}:{key}");
        let (raw_id, raw_key) = parse_sticker_pack_input(&raw).unwrap();
        assert_eq!(encode_hex(&raw_id), id);
        assert_eq!(encode_hex(&raw_key), key);

        assert!(parse_sticker_pack_input("not-a-sticker-link").is_err());
        assert!(parse_sticker_pack_input("abcd:ef01").is_err());
    }
}
