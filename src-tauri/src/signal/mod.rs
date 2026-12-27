//! Native Signal Messenger client backed by `presage` and `presage-store-sqlite`.

mod folders;
mod gif;
mod groups;
mod history;
mod meta;
mod safety;
mod stickers;
mod storage_sync;
pub(crate) mod types;

use crate::services::badges::notify_service_message;
use crate::AppState;
use base64::Engine;
use folders::{mutate_storage_folders, sort_folders, FolderMutation, SaveFolderInput};
use futures::{future, pin_mut, AsyncReadExt, StreamExt};
use gif::{
    download_gif_media, normalize_gif_provider, search_gifs, SignalGifConfig, SignalGifItem,
    DEFAULT_GIF_PROVIDER,
};
use meta::{
    build_push_service, is_valid_chat_theme, load_blocked_thread_ids,
    refresh_missing_profile_names, stored_profile_name, sync_storage_metadata, SignalMeta,
    StoredContactNickname, StoredMessageEdit, StoredPinnedMessage, StoredPoll,
};
use presage::libsignal_service::attachment_cipher::decrypt_in_place;
use presage::libsignal_service::configuration::SignalServers;
use presage::libsignal_service::content::{
    Content, ContentBody, DataMessage, GroupContextV2, Reaction, ReceiptMessage, SyncMessage,
    TypingMessage,
};
use presage::libsignal_service::prelude::{GroupMasterKey, GroupSecretParams, ProfileKey};
use presage::libsignal_service::proto::attachment_pointer::Flags as AttachmentPointerFlags;
use presage::libsignal_service::proto::body_range::{AssociatedValue, Style as BodyRangeStyle};
use presage::libsignal_service::proto::data_message::{
    self, Flags as DataMessageFlags, Quote as ProtoQuote,
};
use presage::libsignal_service::proto::sync_message::{
    delete_for_me, message_request_response, Blocked as SyncBlocked, Content as SyncContent,
    DeleteForMe,
};
use presage::libsignal_service::proto::verified::State as VerifiedState;
use presage::libsignal_service::proto::{
    addressable_message, conversation_identifier, receipt_message, sync_message, typing_message,
    AddressableMessage, AttachmentPointer, BodyRange, ConversationIdentifier, EditMessage,
    NullMessage,
};
use presage::libsignal_service::protocol::{Aci, ServiceId};
use presage::libsignal_service::sender::AttachmentSpec;
use presage::manager::Registered;
use presage::model::messages::Received;
use presage::store::{
    ContentsStore, MessageIterationOrder, MessagesQueryParams, StateStore, Store, Thread,
};
use presage::Manager as SignalManager;
use presage_store_sqlite::{OnNewIdentity, SqliteConnectOptions, SqliteStore};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use storage_sync::{
    apply_storage_mutation, AccountSettingsStorageUpdate, StorageMutation, ThreadStorageUpdate,
};
use tauri::{AppHandle, Emitter, EventTarget, Manager, State};
use tokio::sync::{mpsc, oneshot, watch};
use uuid::Uuid;

use types::{
    attachment_preview_label, delivery_status_for, detect_image_mime, detect_media_mime,
    encode_hex, encode_thread_id, extract_data_message, extract_display_message,
    extract_display_message_in_thread, extract_edit_message, extract_pin_message,
    extract_poll_terminate, extract_poll_vote, extract_reaction, extract_remote_delete,
    extract_unpin_message, guess_mime_type, make_message_id, map_attachments, map_body_ranges,
    parse_thread_id, render_qr_svg, summarize_reactions, EVENT_FOLDERS_UPDATED, EVENT_LINKING_URI,
    EVENT_MESSAGE_DELETED, EVENT_MESSAGE_EDITED, EVENT_MESSAGE_RECEIVED, EVENT_PINNED_UPDATED,
    EVENT_POLL_UPDATED, EVENT_REACTION_UPDATED, EVENT_RECEIPT_UPDATED, EVENT_SAFETY_CHANGED,
    EVENT_STATUS_CHANGED, EVENT_THREADS_UPDATED, EVENT_TYPING_UPDATED,
};
pub(crate) use types::{
    SignalAccountSettings, SignalAttachmentData, SignalBodyRange, SignalChatFolder,
    SignalConnectionStatus, SignalGroupInfo, SignalLinkPreview, SignalLinkingUriEvent,
    SignalMessage, SignalMessageDeletedEvent, SignalMessageEditedEvent, SignalMessageInfo,
    SignalMessageReceivedEvent, SignalMessageRecipientStatus, SignalPinnedMessage,
    SignalPinnedUpdatedEvent, SignalPoll, SignalPollOption, SignalPollUpdatedEvent, SignalQuote,
    SignalReaction, SignalReactionUpdatedEvent, SignalReceiptUpdatedEvent,
    SignalSafetyChangedEvent, SignalSafetyNumber, SignalSearchResult, SignalStatusChangedEvent,
    SignalStatusResponse, SignalStickerPackSummary, SignalThreadMediaItem, SignalThreadSummary,
    SignalTypingUpdatedEvent, SIGNAL_RECIPE_ID,
};

const DEFAULT_DEVICE_NAME: &str = "Tauridium";
const MAX_MESSAGES_LIMIT: usize = 200;
const MAX_ATTACHMENTS_PER_MESSAGE: usize = 32;
const MAX_ATTACHMENT_BYTES: usize = 100 * 1024 * 1024;
const MAX_CACHED_ATTACHMENT_BYTES: usize = 10 * 1024 * 1024;
const BACKFILL_TIMEOUT_SECS: u64 = 45;
const EXPIRY_SWEEP_SECS: u64 = 30;
const LINK_CAPABILITIES_QUERY: &str = "backup5,backup4,backup3,backup2,backup";

type ThreadLatest = Option<(String, u64)>;
type BackfillSender = mpsc::UnboundedSender<sync_message::AttachmentBackfillResponse>;

#[derive(Default)]
struct SignalInner {
    manager: Option<SignalManager<SqliteStore, Registered>>,
    status: SignalConnectionStatus,
    device_name: Option<String>,
    error: Option<String>,
    shutdown_tx: Option<watch::Sender<bool>>,
    meta: SignalMeta,
    blocked: HashSet<String>,
    latest_cache: HashMap<String, ThreadLatest>,
    backfill_waiters: HashMap<u64, Vec<BackfillSender>>,
    meta_io_lock: Arc<Mutex<()>>,
    generation: u64,
}

#[derive(Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SendQuoteInput {
    id: u64,
    author_id: String,
    text: Option<String>,
}

#[derive(Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SendBodyRangeInput {
    start: u32,
    length: u32,
    style: Option<String>,
    mention_id: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AttachmentInput {
    file_path: Option<String>,
    file_name: Option<String>,
    content_type: Option<String>,
    data_base64: Option<String>,
    #[serde(default)]
    is_gif: bool,
    #[serde(default)]
    is_voice_note: bool,
    #[serde(skip)]
    raw_bytes: Option<Vec<u8>>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SendAttachmentArgs {
    thread_id: String,
    body: Option<String>,
    #[serde(default)]
    attachments: Vec<AttachmentInput>,
    quote: Option<SendQuoteInput>,
    #[serde(default)]
    body_ranges: Vec<SendBodyRangeInput>,
    #[serde(default)]
    is_view_once: bool,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SendReactionArgs {
    thread_id: String,
    target_author_id: String,
    target_timestamp: u64,
    emoji: String,
    #[serde(default)]
    remove: bool,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SetGifConfigArgs {
    provider: String,
    klipy_api_key: Option<String>,
    giphy_api_key: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct UpdateThreadStateArgs {
    thread_id: String,
    pinned: Option<bool>,
    archived: Option<bool>,
    muted: Option<bool>,
    muted_until: Option<u64>,
    blocked: Option<bool>,
}

#[derive(Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GroupRoleChangeInput {
    member_id: String,
    role: String,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct UpdateGroupArgs {
    thread_id: String,
    title: Option<String>,
    description: Option<String>,
    #[serde(default)]
    add_member_ids: Vec<String>,
    #[serde(default)]
    remove_member_ids: Vec<String>,
    expire_timer: Option<u32>,
    #[serde(default)]
    role_changes: Vec<GroupRoleChangeInput>,
    avatar_file_path: Option<String>,
    #[serde(default)]
    clear_avatar: bool,
    invite_link_mode: Option<String>,
    #[serde(default)]
    reset_invite_link: bool,
    attributes_access: Option<String>,
    members_access: Option<String>,
    announcements_only: Option<bool>,
    #[serde(default)]
    approve_requesting_ids: Vec<String>,
    #[serde(default)]
    reject_requesting_ids: Vec<String>,
}

#[derive(Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SignalAccountSettingsUpdateRequest {
    given_name: Option<String>,
    family_name: Option<String>,
    about: Option<String>,
    about_emoji: Option<String>,
    #[serde(default)]
    remove_avatar: bool,
    read_receipts: Option<bool>,
    typing_indicators: Option<bool>,
    link_previews: Option<bool>,
    unidentified_delivery_indicators: Option<bool>,
}

#[derive(Clone, Debug, serde::Serialize)]
pub(crate) struct SignalRecipientLookup {
    pub thread_id: String,
    pub display_name: String,
    pub phone_number: Option<String>,
    pub matched_by: String,
}

fn default_show_muted_chats() -> bool {
    true
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SaveFolderArgs {
    id: Option<String>,
    name: String,
    #[serde(default)]
    show_only_unread: bool,
    #[serde(default = "default_show_muted_chats")]
    show_muted_chats: bool,
    #[serde(default)]
    include_all_individual_chats: bool,
    #[serde(default)]
    include_all_group_chats: bool,
    #[serde(default)]
    included_thread_ids: Vec<String>,
    #[serde(default)]
    excluded_thread_ids: Vec<String>,
}

enum WorkerCommand {
    Startup,
    StartLinking {
        device_name: String,
        reply: oneshot::Sender<Result<(), String>>,
    },
    ListThreads {
        reply: oneshot::Sender<Result<Vec<SignalThreadSummary>, String>>,
    },
    GetMessages {
        thread_id: String,
        limit: usize,
        before_timestamp: Option<u64>,
        reply: oneshot::Sender<Result<Vec<SignalMessage>, String>>,
    },
    SendMessage {
        thread_id: String,
        body: String,
        quote: Option<SendQuoteInput>,
        body_ranges: Vec<SendBodyRangeInput>,
        skip_link_preview: bool,
        reply: oneshot::Sender<Result<SignalMessage, String>>,
    },
    SendAttachment {
        args: SendAttachmentArgs,
        reply: oneshot::Sender<Result<SignalMessage, String>>,
    },
    SendReaction {
        args: SendReactionArgs,
        reply: oneshot::Sender<Result<Vec<SignalReaction>, String>>,
    },
    DeleteMessage {
        thread_id: String,
        timestamp: u64,
        for_everyone: bool,
        reply: oneshot::Sender<Result<(), String>>,
    },
    EditMessage {
        thread_id: String,
        target_timestamp: u64,
        body: String,
        body_ranges: Vec<SendBodyRangeInput>,
        reply: oneshot::Sender<Result<SignalMessageEditedEvent, String>>,
    },
    SendTyping {
        thread_id: String,
        started: bool,
        reply: oneshot::Sender<Result<(), String>>,
    },
    SearchMessages {
        query: String,
        thread_id: Option<String>,
        limit: usize,
        reply: oneshot::Sender<Result<Vec<SignalSearchResult>, String>>,
    },
    UpdateThreadState {
        args: UpdateThreadStateArgs,
        reply: oneshot::Sender<Result<(), String>>,
    },
    SetExpireTimer {
        thread_id: String,
        seconds: u32,
        reply: oneshot::Sender<Result<u32, String>>,
    },
    MarkViewOnceViewed {
        thread_id: String,
        timestamp: u64,
        reply: oneshot::Sender<Result<(), String>>,
    },
    GetSpecialMedia {
        thread_id: String,
        timestamp: u64,
        kind: String,
        reply: oneshot::Sender<Result<SignalAttachmentData, String>>,
    },
    ForwardMessage {
        from_thread_id: String,
        timestamp: u64,
        to_thread_id: String,
        reply: oneshot::Sender<Result<SignalMessage, String>>,
    },
    GetGroupInfo {
        thread_id: String,
        reply: oneshot::Sender<Result<SignalGroupInfo, String>>,
    },
    CreateGroup {
        title: String,
        member_ids: Vec<String>,
        reply: oneshot::Sender<Result<SignalThreadSummary, String>>,
    },
    UpdateGroup {
        args: UpdateGroupArgs,
        reply: oneshot::Sender<Result<SignalGroupInfo, String>>,
    },
    LeaveGroup {
        thread_id: String,
        reply: oneshot::Sender<Result<(), String>>,
    },
    GetAvatar {
        thread_id: String,
        reply: oneshot::Sender<Result<Option<String>, String>>,
    },
    GetAttachment {
        thread_id: String,
        timestamp: u64,
        attachment_index: usize,
        reply: oneshot::Sender<Result<SignalAttachmentData, String>>,
    },
    SetUnread {
        thread_id: String,
        unread: bool,
        reply: oneshot::Sender<Result<(), String>>,
    },
    SaveFolder {
        args: SaveFolderArgs,
        reply: oneshot::Sender<Result<Vec<SignalChatFolder>, String>>,
    },
    DeleteFolder {
        id: String,
        reply: oneshot::Sender<Result<Vec<SignalChatFolder>, String>>,
    },
    ReorderFolders {
        ordered_ids: Vec<String>,
        reply: oneshot::Sender<Result<Vec<SignalChatFolder>, String>>,
    },
    PinMessage {
        thread_id: String,
        target_author_id: String,
        target_timestamp: u64,
        duration_seconds: Option<u32>,
        reply: oneshot::Sender<Result<Vec<SignalPinnedMessage>, String>>,
    },
    UnpinMessage {
        thread_id: String,
        target_author_id: String,
        target_timestamp: u64,
        reply: oneshot::Sender<Result<Vec<SignalPinnedMessage>, String>>,
    },
    CreatePoll {
        thread_id: String,
        question: String,
        options: Vec<String>,
        allow_multiple: bool,
        reply: oneshot::Sender<Result<SignalMessage, String>>,
    },
    VotePoll {
        thread_id: String,
        target_author_id: String,
        target_timestamp: u64,
        option_indexes: Vec<u32>,
        reply: oneshot::Sender<Result<SignalPoll, String>>,
    },
    TerminatePoll {
        thread_id: String,
        target_timestamp: u64,
        reply: oneshot::Sender<Result<SignalPoll, String>>,
    },
    ListThreadMedia {
        thread_id: String,
        kind: String,
        limit: usize,
        reply: oneshot::Sender<Result<Vec<SignalThreadMediaItem>, String>>,
    },
    SaveAttachmentFile {
        thread_id: String,
        timestamp: u64,
        attachment_index: usize,
        destination_path: String,
        reply: oneshot::Sender<Result<(), String>>,
    },
    LookupRecipient {
        query: String,
        reply: oneshot::Sender<Result<Vec<SignalRecipientLookup>, String>>,
    },
    RespondMessageRequest {
        thread_id: String,
        action: String,
        reply: oneshot::Sender<Result<(), String>>,
    },
    GetSafetyNumber {
        thread_id: String,
        reply: oneshot::Sender<Result<SignalSafetyNumber, String>>,
    },
    SetIdentityVerified {
        thread_id: String,
        verified: bool,
        reply: oneshot::Sender<Result<SignalSafetyNumber, String>>,
    },
    GetMessageInfo {
        thread_id: String,
        timestamp: u64,
        reply: oneshot::Sender<Result<SignalMessageInfo, String>>,
    },
    UpdateContactNickname {
        thread_id: String,
        given: String,
        family: String,
        note: String,
        reply: oneshot::Sender<Result<(), String>>,
    },
    ClearConversation {
        thread_id: String,
        sync_to_devices: bool,
        reply: oneshot::Sender<Result<(), String>>,
    },
    GetAccountSettings {
        reply: oneshot::Sender<Result<SignalAccountSettings, String>>,
    },
    UpdateAccountSettings {
        update: SignalAccountSettingsUpdateRequest,
        reply: oneshot::Sender<Result<SignalAccountSettings, String>>,
    },
    GenerateLinkPreview {
        body: String,
        reply: oneshot::Sender<Result<Option<SignalLinkPreview>, String>>,
    },
    ListStickerPacks {
        reply: oneshot::Sender<Result<Vec<SignalStickerPackSummary>, String>>,
    },
    GetStickerImage {
        pack_id: String,
        pack_key: String,
        sticker_id: u32,
        reply: oneshot::Sender<Result<SignalAttachmentData, String>>,
    },
    InstallStickerPack {
        input: String,
        reply: oneshot::Sender<Result<SignalStickerPackSummary, String>>,
    },
    RemoveStickerPack {
        pack_id: String,
        reply: oneshot::Sender<Result<(), String>>,
    },
    SendSticker {
        thread_id: String,
        pack_id: String,
        pack_key: String,
        sticker_id: u32,
        reply: oneshot::Sender<Result<SignalMessage, String>>,
    },
    SyncContacts {
        reply: oneshot::Sender<Result<(), String>>,
    },
    Unlink {
        reply: oneshot::Sender<Result<(), String>>,
    },
    Shutdown,
}

pub(crate) struct SignalState {
    inner: Arc<Mutex<SignalInner>>,
    worker: OnceLock<mpsc::UnboundedSender<WorkerCommand>>,
}

impl Default for SignalState {
    fn default() -> Self {
        Self::new()
    }
}

impl SignalState {
    pub(crate) fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(SignalInner::default())),
            worker: OnceLock::new(),
        }
    }

    pub(crate) fn init(&self, app: AppHandle) {
        let _ = self.ensure_worker(app).send(WorkerCommand::Startup);
    }

    pub(crate) fn shutdown(&self) {
        {
            let mut inner = self.inner.lock().unwrap();
            inner.generation = inner.generation.wrapping_add(1);
            if let Some(tx) = inner.shutdown_tx.take() {
                let _ = tx.send(true);
            }
        }
        if let Some(sender) = self.worker.get() {
            let _ = sender.send(WorkerCommand::Shutdown);
        }
    }

    fn ensure_worker(&self, app: AppHandle) -> &mpsc::UnboundedSender<WorkerCommand> {
        self.worker.get_or_init(|| {
            let (tx, rx) = mpsc::unbounded_channel();
            let inner = Arc::clone(&self.inner);
            std::thread::Builder::new()
                .name("tauridium-signal".to_string())
                .spawn(move || run_worker_thread(app, inner, rx))
                .expect("Unable to start the Signal worker thread");
            tx
        })
    }

    fn status_snapshot(&self) -> SignalStatusResponse {
        let inner = self.inner.lock().unwrap();
        SignalStatusResponse {
            status: inner.status,
            device_name: inner.device_name.clone(),
            error: inner.error.clone(),
        }
    }
}

fn run_worker_thread(
    app: AppHandle,
    inner: Arc<Mutex<SignalInner>>,
    mut rx: mpsc::UnboundedReceiver<WorkerCommand>,
) {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(error) => {
            set_status(
                &app,
                &inner,
                SignalConnectionStatus::Error,
                Some(format!("Unable to initialize Signal runtime: {error}")),
            );
            return;
        }
    };

    let local = tokio::task::LocalSet::new();
    local.block_on(&runtime, async move {
        while let Some(command) = rx.recv().await {
            let app = app.clone();
            let inner = Arc::clone(&inner);
            match command {
                WorkerCommand::Startup => {
                    tokio::task::spawn_local(handle_startup(app, inner));
                }
                WorkerCommand::StartLinking { device_name, reply } => {
                    tokio::task::spawn_local(handle_start_linking(app, inner, device_name, reply));
                }
                WorkerCommand::ListThreads { reply } => {
                    tokio::task::spawn_local(async move {
                        let _ = reply.send(handle_list_threads(inner).await);
                    });
                }
                WorkerCommand::GetMessages {
                    thread_id,
                    limit,
                    before_timestamp,
                    reply,
                } => {
                    tokio::task::spawn_local(async move {
                        let _ = reply.send(
                            handle_get_messages(app, inner, &thread_id, limit, before_timestamp)
                                .await,
                        );
                    });
                }
                WorkerCommand::SendMessage {
                    thread_id,
                    body,
                    quote,
                    body_ranges,
                    skip_link_preview,
                    reply,
                } => {
                    tokio::task::spawn_local(async move {
                        let _ = reply.send(
                            handle_send_message(
                                app,
                                inner,
                                &thread_id,
                                body,
                                quote,
                                body_ranges,
                                skip_link_preview,
                            )
                            .await,
                        );
                    });
                }
                WorkerCommand::SendAttachment { args, reply } => {
                    tokio::task::spawn_local(async move {
                        let _ = reply.send(handle_send_attachment(app, inner, args).await);
                    });
                }
                WorkerCommand::SendReaction { args, reply } => {
                    tokio::task::spawn_local(async move {
                        let _ = reply.send(handle_send_reaction(app, inner, args).await);
                    });
                }
                WorkerCommand::DeleteMessage {
                    thread_id,
                    timestamp,
                    for_everyone,
                    reply,
                } => {
                    tokio::task::spawn_local(async move {
                        let _ = reply.send(
                            handle_delete_message(app, inner, &thread_id, timestamp, for_everyone)
                                .await,
                        );
                    });
                }
                WorkerCommand::EditMessage {
                    thread_id,
                    target_timestamp,
                    body,
                    body_ranges,
                    reply,
                } => {
                    tokio::task::spawn_local(async move {
                        let _ = reply.send(
                            handle_edit_message(
                                app,
                                inner,
                                &thread_id,
                                target_timestamp,
                                body,
                                body_ranges,
                            )
                            .await,
                        );
                    });
                }
                WorkerCommand::SendTyping {
                    thread_id,
                    started,
                    reply,
                } => {
                    tokio::task::spawn_local(async move {
                        let _ = reply.send(handle_send_typing(inner, &thread_id, started).await);
                    });
                }
                WorkerCommand::SearchMessages {
                    query,
                    thread_id,
                    limit,
                    reply,
                } => {
                    tokio::task::spawn_local(async move {
                        let _ = reply
                            .send(handle_search_messages(inner, &query, thread_id, limit).await);
                    });
                }
                WorkerCommand::UpdateThreadState { args, reply } => {
                    tokio::task::spawn_local(async move {
                        let _ = reply.send(handle_update_thread_state(app, inner, args).await);
                    });
                }
                WorkerCommand::SetExpireTimer {
                    thread_id,
                    seconds,
                    reply,
                } => {
                    tokio::task::spawn_local(async move {
                        let _ = reply
                            .send(handle_set_expire_timer(app, inner, &thread_id, seconds).await);
                    });
                }
                WorkerCommand::MarkViewOnceViewed {
                    thread_id,
                    timestamp,
                    reply,
                } => {
                    tokio::task::spawn_local(async move {
                        let _ = reply.send(
                            handle_mark_view_once_viewed(app, inner, &thread_id, timestamp).await,
                        );
                    });
                }
                WorkerCommand::GetSpecialMedia {
                    thread_id,
                    timestamp,
                    kind,
                    reply,
                } => {
                    tokio::task::spawn_local(async move {
                        let _ = reply.send(
                            handle_get_special_media(app, inner, &thread_id, timestamp, &kind)
                                .await,
                        );
                    });
                }
                WorkerCommand::ForwardMessage {
                    from_thread_id,
                    timestamp,
                    to_thread_id,
                    reply,
                } => {
                    tokio::task::spawn_local(async move {
                        let _ = reply.send(
                            handle_forward_message(
                                app,
                                inner,
                                &from_thread_id,
                                timestamp,
                                &to_thread_id,
                            )
                            .await,
                        );
                    });
                }
                WorkerCommand::GetGroupInfo { thread_id, reply } => {
                    tokio::task::spawn_local(async move {
                        let _ = reply.send(handle_get_group_info(inner, &thread_id).await);
                    });
                }
                WorkerCommand::CreateGroup {
                    title,
                    member_ids,
                    reply,
                } => {
                    tokio::task::spawn_local(async move {
                        let _ =
                            reply.send(handle_create_group(app, inner, title, member_ids).await);
                    });
                }
                WorkerCommand::UpdateGroup { args, reply } => {
                    tokio::task::spawn_local(async move {
                        let _ = reply.send(handle_update_group(app, inner, args).await);
                    });
                }
                WorkerCommand::LeaveGroup { thread_id, reply } => {
                    tokio::task::spawn_local(async move {
                        let _ = reply.send(handle_leave_group(app, inner, &thread_id).await);
                    });
                }
                WorkerCommand::GetAvatar { thread_id, reply } => {
                    tokio::task::spawn_local(async move {
                        let _ = reply.send(handle_get_avatar(inner, &thread_id).await);
                    });
                }
                WorkerCommand::GetAttachment {
                    thread_id,
                    timestamp,
                    attachment_index,
                    reply,
                } => {
                    tokio::task::spawn_local(async move {
                        let _ = reply.send(
                            handle_get_attachment(
                                app,
                                inner,
                                &thread_id,
                                timestamp,
                                attachment_index,
                            )
                            .await,
                        );
                    });
                }
                WorkerCommand::SetUnread {
                    thread_id,
                    unread,
                    reply,
                } => {
                    tokio::task::spawn_local(async move {
                        let _ = reply.send(handle_set_unread(app, inner, &thread_id, unread).await);
                    });
                }
                WorkerCommand::SaveFolder { args, reply } => {
                    tokio::task::spawn_local(async move {
                        let _ = reply.send(handle_save_folder(app, inner, args).await);
                    });
                }
                WorkerCommand::DeleteFolder { id, reply } => {
                    tokio::task::spawn_local(async move {
                        let _ = reply.send(handle_delete_folder(app, inner, id).await);
                    });
                }
                WorkerCommand::ReorderFolders { ordered_ids, reply } => {
                    tokio::task::spawn_local(async move {
                        let _ = reply.send(handle_reorder_folders(app, inner, ordered_ids).await);
                    });
                }
                WorkerCommand::PinMessage {
                    thread_id,
                    target_author_id,
                    target_timestamp,
                    duration_seconds,
                    reply,
                } => {
                    tokio::task::spawn_local(async move {
                        let _ = reply.send(
                            handle_pin_message(
                                app,
                                inner,
                                &thread_id,
                                &target_author_id,
                                target_timestamp,
                                duration_seconds,
                            )
                            .await,
                        );
                    });
                }
                WorkerCommand::UnpinMessage {
                    thread_id,
                    target_author_id,
                    target_timestamp,
                    reply,
                } => {
                    tokio::task::spawn_local(async move {
                        let _ = reply.send(
                            handle_unpin_message(
                                app,
                                inner,
                                &thread_id,
                                &target_author_id,
                                target_timestamp,
                            )
                            .await,
                        );
                    });
                }
                WorkerCommand::CreatePoll {
                    thread_id,
                    question,
                    options,
                    allow_multiple,
                    reply,
                } => {
                    tokio::task::spawn_local(async move {
                        let _ = reply.send(
                            handle_create_poll(
                                app,
                                inner,
                                &thread_id,
                                question,
                                options,
                                allow_multiple,
                            )
                            .await,
                        );
                    });
                }
                WorkerCommand::VotePoll {
                    thread_id,
                    target_author_id,
                    target_timestamp,
                    option_indexes,
                    reply,
                } => {
                    tokio::task::spawn_local(async move {
                        let _ = reply.send(
                            handle_vote_poll(
                                app,
                                inner,
                                &thread_id,
                                &target_author_id,
                                target_timestamp,
                                option_indexes,
                            )
                            .await,
                        );
                    });
                }
                WorkerCommand::TerminatePoll {
                    thread_id,
                    target_timestamp,
                    reply,
                } => {
                    tokio::task::spawn_local(async move {
                        let _ = reply.send(
                            handle_terminate_poll(app, inner, &thread_id, target_timestamp).await,
                        );
                    });
                }
                WorkerCommand::ListThreadMedia {
                    thread_id,
                    kind,
                    limit,
                    reply,
                } => {
                    tokio::task::spawn_local(async move {
                        let _ = reply
                            .send(handle_list_thread_media(inner, &thread_id, &kind, limit).await);
                    });
                }
                WorkerCommand::SaveAttachmentFile {
                    thread_id,
                    timestamp,
                    attachment_index,
                    destination_path,
                    reply,
                } => {
                    tokio::task::spawn_local(async move {
                        let _ = reply.send(
                            handle_save_attachment_file(
                                app,
                                inner,
                                &thread_id,
                                timestamp,
                                attachment_index,
                                &destination_path,
                            )
                            .await,
                        );
                    });
                }
                WorkerCommand::LookupRecipient { query, reply } => {
                    tokio::task::spawn_local(async move {
                        let _ = reply.send(handle_lookup_recipient(inner, &query).await);
                    });
                }
                WorkerCommand::RespondMessageRequest {
                    thread_id,
                    action,
                    reply,
                } => {
                    tokio::task::spawn_local(async move {
                        let _ = reply.send(
                            handle_respond_message_request(app, inner, &thread_id, &action).await,
                        );
                    });
                }
                WorkerCommand::GetSafetyNumber { thread_id, reply } => {
                    tokio::task::spawn_local(async move {
                        let _ = reply.send(handle_get_safety_number(inner, &thread_id).await);
                    });
                }
                WorkerCommand::SetIdentityVerified {
                    thread_id,
                    verified,
                    reply,
                } => {
                    tokio::task::spawn_local(async move {
                        let _ = reply.send(
                            handle_set_identity_verified(app, inner, &thread_id, verified).await,
                        );
                    });
                }
                WorkerCommand::GetMessageInfo {
                    thread_id,
                    timestamp,
                    reply,
                } => {
                    tokio::task::spawn_local(async move {
                        let _ =
                            reply.send(handle_get_message_info(inner, &thread_id, timestamp).await);
                    });
                }
                WorkerCommand::UpdateContactNickname {
                    thread_id,
                    given,
                    family,
                    note,
                    reply,
                } => {
                    tokio::task::spawn_local(async move {
                        let _ = reply.send(
                            handle_update_contact_nickname(
                                app, inner, &thread_id, given, family, note,
                            )
                            .await,
                        );
                    });
                }
                WorkerCommand::ClearConversation {
                    thread_id,
                    sync_to_devices,
                    reply,
                } => {
                    tokio::task::spawn_local(async move {
                        let _ = reply.send(
                            handle_clear_conversation(app, inner, &thread_id, sync_to_devices)
                                .await,
                        );
                    });
                }
                WorkerCommand::GetAccountSettings { reply } => {
                    tokio::task::spawn_local(async move {
                        let _ = reply.send(handle_get_account_settings(inner).await);
                    });
                }
                WorkerCommand::UpdateAccountSettings { update, reply } => {
                    tokio::task::spawn_local(async move {
                        let _ =
                            reply.send(handle_update_account_settings(app, inner, update).await);
                    });
                }
                WorkerCommand::GenerateLinkPreview { body, reply } => {
                    tokio::task::spawn_local(async move {
                        let _ = reply.send(handle_generate_link_preview(inner, &body).await);
                    });
                }
                WorkerCommand::ListStickerPacks { reply } => {
                    tokio::task::spawn_local(async move {
                        let _ = reply.send(handle_list_sticker_packs(inner).await);
                    });
                }
                WorkerCommand::GetStickerImage {
                    pack_id,
                    pack_key,
                    sticker_id,
                    reply,
                } => {
                    tokio::task::spawn_local(async move {
                        let _ = reply.send(
                            handle_get_sticker_image(app, inner, &pack_id, &pack_key, sticker_id)
                                .await,
                        );
                    });
                }
                WorkerCommand::InstallStickerPack { input, reply } => {
                    tokio::task::spawn_local(async move {
                        let _ = reply.send(handle_install_sticker_pack(inner, &input).await);
                    });
                }
                WorkerCommand::RemoveStickerPack { pack_id, reply } => {
                    tokio::task::spawn_local(async move {
                        let _ = reply.send(handle_remove_sticker_pack(app, inner, &pack_id).await);
                    });
                }
                WorkerCommand::SendSticker {
                    thread_id,
                    pack_id,
                    pack_key,
                    sticker_id,
                    reply,
                } => {
                    tokio::task::spawn_local(async move {
                        let _ = reply.send(
                            handle_send_sticker(
                                app, inner, &thread_id, &pack_id, &pack_key, sticker_id,
                            )
                            .await,
                        );
                    });
                }
                WorkerCommand::SyncContacts { reply } => {
                    tokio::task::spawn_local(async move {
                        let _ = reply.send(handle_sync_contacts(app, inner).await);
                    });
                }
                WorkerCommand::Unlink { reply } => {
                    tokio::task::spawn_local(async move {
                        let _ = reply.send(handle_unlink(app, inner).await);
                    });
                }
                WorkerCommand::Shutdown => {
                    let manager = inner.lock().unwrap().manager.take();
                    if let Some(manager) = manager {
                        let _ = manager.store().close().await;
                    }
                    break;
                }
            }
        }
    });
}

fn signal_dir(app: &AppHandle) -> Result<PathBuf, String> {
    app.path()
        .app_data_dir()
        .map(|dir| dir.join("signal"))
        .map_err(|error| format!("Unable to resolve application data directory: {error}"))
}

fn persist_meta(app: &AppHandle, inner: &Arc<Mutex<SignalInner>>) {
    let Ok(dir) = signal_dir(app) else { return };
    let inner = Arc::clone(inner);
    let io_lock = inner.lock().unwrap().meta_io_lock.clone();
    tokio::task::spawn_blocking(move || {
        let _io = io_lock.lock().unwrap();
        let snapshot = inner.lock().unwrap().meta.clone();
        let _ = snapshot.save(&dir);
    });
}

async fn open_signal_store(app: &AppHandle) -> Result<SqliteStore, String> {
    let dir = signal_dir(app)?;
    std::fs::create_dir_all(&dir)
        .map_err(|error| format!("Unable to create Signal storage directory: {error}"))?;
    let db_path = dir.join("signal.db");
    let options = SqliteConnectOptions::new()
        .filename(&db_path)
        .create_if_missing(true)
        .foreign_keys(true);
    SqliteStore::open_with_options(options, OnNewIdentity::Trust)
        .await
        .map_err(|error| format!("Unable to open Signal database: {error}"))
}

fn emit_to_main<T: serde::Serialize>(app: &AppHandle, event: &str, payload: &T) {
    let _ = app.emit_to(EventTarget::webview("main"), event, payload);
}

fn set_status(
    app: &AppHandle,
    inner: &Arc<Mutex<SignalInner>>,
    status: SignalConnectionStatus,
    error: Option<String>,
) {
    {
        let mut guard = inner.lock().unwrap();
        guard.status = status;
        guard.error = error.clone();
    }
    emit_to_main(
        app,
        EVENT_STATUS_CHANGED,
        &SignalStatusChangedEvent { status, error },
    );
}

fn signal_service_ids(app: &AppHandle) -> Vec<String> {
    let state = app.state::<AppState>();
    let services = state.local_profile.lock().unwrap().services_value();
    services
        .as_array()
        .into_iter()
        .flatten()
        .filter(|svc| {
            svc.get("recipeId").and_then(Value::as_str) == Some(SIGNAL_RECIPE_ID)
                && svc.get("isEnabled").and_then(Value::as_bool) != Some(false)
        })
        .filter_map(|svc| svc.get("id").and_then(Value::as_str).map(str::to_owned))
        .collect()
}

fn sync_tauridium_unread(app: &AppHandle, inner: &Arc<Mutex<SignalInner>>) {
    let total = {
        let guard = inner.lock().unwrap();
        guard.meta.total_unread(&guard.blocked)
    };
    let count = i64::try_from(total).unwrap_or(i64::MAX);
    let state = app.state::<AppState>();
    for service_id in signal_service_ids(app) {
        state.badges.set_service_unread(&service_id, count);
    }
}

fn notify_signal_incoming(app: &AppHandle, title: &str, body: &str) {
    for service_id in signal_service_ids(app) {
        notify_service_message(app, &service_id, "Signal", title, body);
    }
}

fn current_generation(inner: &Arc<Mutex<SignalInner>>) -> u64 {
    inner.lock().unwrap().generation
}

fn start_receive_loop(
    app: AppHandle,
    inner: Arc<Mutex<SignalInner>>,
    manager: SignalManager<SqliteStore, Registered>,
    generation: u64,
    shutdown_rx: watch::Receiver<bool>,
    initial_synced: bool,
) {
    tokio::task::spawn_local(receive_loop(
        app,
        inner,
        manager,
        generation,
        shutdown_rx,
        initial_synced,
    ));
}

async fn run_metadata_and_profile_sync(
    app: &AppHandle,
    inner: &Arc<Mutex<SignalInner>>,
    manager: &mut SignalManager<SqliteStore, Registered>,
    sync_presage_storage: bool,
) {
    if sync_presage_storage {
        let _ = manager.sync_from_storage_service().await;
    }
    let blocked = load_blocked_thread_ids(manager.store()).await;
    let mut meta_copy = inner.lock().unwrap().meta.clone();
    let _ = sync_storage_metadata(manager, &mut meta_copy).await;
    let _ = refresh_missing_profile_names(manager, &meta_copy.hidden, &blocked).await;
    let folders_snapshot = meta_copy.folders.clone();
    {
        let mut guard = inner.lock().unwrap();
        guard.blocked = blocked;
        guard.meta.pinned_order = meta_copy.pinned_order;
        guard.meta.archived = meta_copy.archived;
        guard.meta.hidden = meta_copy.hidden;
        guard.meta.folders = meta_copy.folders;
        guard.meta.marked_unread.extend(meta_copy.marked_unread);
    }
    persist_meta(app, inner);
    sync_tauridium_unread(app, inner);
    emit_to_main(app, EVENT_FOLDERS_UPDATED, &folders_snapshot);
    emit_to_main(app, EVENT_THREADS_UPDATED, &serde_json::json!({}));
}

async fn handle_startup(app: AppHandle, inner: Arc<Mutex<SignalInner>>) {
    let Ok(dir) = signal_dir(&app) else { return };
    if !dir.join("signal.db").exists() {
        return;
    }

    let loaded_meta = SignalMeta::load(&dir);
    let initial_folders = loaded_meta.folders.clone();
    inner.lock().unwrap().meta = loaded_meta;

    let store = match open_signal_store(&app).await {
        Ok(store) => store,
        Err(error) => {
            set_status(&app, &inner, SignalConnectionStatus::Error, Some(error));
            return;
        }
    };

    if !store.is_registered().await {
        let _ = store.close().await;
        return;
    }

    let blocked = load_blocked_thread_ids(&store).await;
    match SignalManager::load_registered(store).await {
        Ok(manager) => {
            let (generation, shutdown_rx) = {
                let mut guard = inner.lock().unwrap();
                if let Some(prev) = guard.shutdown_tx.take() {
                    let _ = prev.send(true);
                }
                guard.generation = guard.generation.wrapping_add(1);
                let (tx, rx) = watch::channel(false);
                guard.shutdown_tx = Some(tx);
                guard.device_name = manager
                    .registration_data()
                    .device_name()
                    .map(str::to_owned)
                    .or_else(|| Some(DEFAULT_DEVICE_NAME.to_string()));
                guard.manager = Some(manager.clone());
                guard.blocked = blocked;
                guard.latest_cache.clear();
                guard.status = SignalConnectionStatus::Connected;
                guard.error = None;
                (guard.generation, rx)
            };
            sync_tauridium_unread(&app, &inner);
            emit_to_main(&app, EVENT_FOLDERS_UPDATED, &initial_folders);
            emit_to_main(
                &app,
                EVENT_STATUS_CHANGED,
                &SignalStatusChangedEvent {
                    status: SignalConnectionStatus::Connected,
                    error: None,
                },
            );
            start_receive_loop(app, inner, manager, generation, shutdown_rx, false);
        }
        Err(error) => {
            set_status(
                &app,
                &inner,
                SignalConnectionStatus::Error,
                Some(format!("Unable to load Signal session: {error}")),
            );
        }
    }
}

fn append_link_capabilities(mut url: tauri::Url) -> String {
    if !url.query_pairs().any(|(key, _)| key == "capabilities") {
        url.query_pairs_mut()
            .append_pair("capabilities", LINK_CAPABILITIES_QUERY);
    }
    url.to_string()
}

async fn handle_start_linking(
    app: AppHandle,
    inner: Arc<Mutex<SignalInner>>,
    device_name: String,
    reply: oneshot::Sender<Result<(), String>>,
) {
    let device_name = {
        let trimmed = device_name.trim();
        if trimmed.is_empty() {
            DEFAULT_DEVICE_NAME.to_string()
        } else {
            trimmed.to_string()
        }
    };

    let (generation, mut shutdown_rx, previous_manager) = {
        let mut guard = inner.lock().unwrap();
        if let Some(prev) = guard.shutdown_tx.take() {
            let _ = prev.send(true);
        }
        guard.generation = guard.generation.wrapping_add(1);
        let (tx, rx) = watch::channel(false);
        guard.shutdown_tx = Some(tx);
        guard.status = SignalConnectionStatus::Linking;
        guard.device_name = Some(device_name.clone());
        guard.error = None;
        guard.meta = SignalMeta::default();
        guard.blocked.clear();
        guard.latest_cache.clear();
        (guard.generation, rx, guard.manager.take())
    };
    if let Some(prev) = previous_manager {
        let _ = prev.store().close().await;
    }
    persist_meta(&app, &inner);
    sync_tauridium_unread(&app, &inner);
    emit_to_main(
        &app,
        EVENT_STATUS_CHANGED,
        &SignalStatusChangedEvent {
            status: SignalConnectionStatus::Linking,
            error: None,
        },
    );

    let store = match open_signal_store(&app).await {
        Ok(store) => store,
        Err(error) => {
            set_status(
                &app,
                &inner,
                SignalConnectionStatus::Error,
                Some(error.clone()),
            );
            let _ = reply.send(Err(error));
            return;
        }
    };

    let (provisioning_tx, provisioning_rx) = futures::channel::oneshot::channel();
    let app_for_uri = app.clone();
    let mut reply_opt = Some(reply);

    let link_fut = SignalManager::link_secondary_device(
        store,
        SignalServers::Production,
        device_name.clone(),
        provisioning_tx,
    );
    pin_mut!(link_fut);

    let uri_fut = async move {
        if let Ok(url) = provisioning_rx.await {
            let uri = append_link_capabilities(url);
            let qr_svg = render_qr_svg(&uri).unwrap_or_default();
            emit_to_main(
                &app_for_uri,
                EVENT_LINKING_URI,
                &SignalLinkingUriEvent { uri, qr_svg },
            );
            if let Some(tx) = reply_opt.take() {
                let _ = tx.send(Ok(()));
            }
        }
        reply_opt
    };

    let outcome = tokio::select! {
        _ = shutdown_rx.changed() => return,
        result = future::join(link_fut, uri_fut) => result,
    };

    if current_generation(&inner) != generation {
        return;
    }

    match outcome {
        (Ok(mut manager), remaining_reply) => {
            if let Some(tx) = remaining_reply {
                let _ = tx.send(Ok(()));
            }
            let ephemeral_key = manager.registration_data().ephemeral_backup_key();
            let receive_rx = {
                let mut guard = inner.lock().unwrap();
                if guard.generation != generation {
                    return;
                }
                let (tx, rx) = watch::channel(false);
                guard.shutdown_tx = Some(tx);
                guard.manager = Some(manager.clone());
                guard.device_name = Some(device_name);
                guard.status = SignalConnectionStatus::Connected;
                guard.error = None;
                rx
            };
            emit_to_main(
                &app,
                EVENT_STATUS_CHANGED,
                &SignalStatusChangedEvent {
                    status: SignalConnectionStatus::Connected,
                    error: None,
                },
            );

            // `link_secondary_device` already ran `sync_from_storage_service()`;
            // only read pins/archive/hidden + missing profile names here.
            run_metadata_and_profile_sync(&app, &inner, &mut manager, false).await;

            if let Some(key) = ephemeral_key {
                let app_hist = app.clone();
                let inner_hist = Arc::clone(&inner);
                let mut manager_hist = manager.clone();
                let mut hist_shutdown_rx = receive_rx.clone();
                tokio::task::spawn_local(async move {
                    let Ok(dir) = signal_dir(&app_hist) else {
                        return;
                    };
                    let mut meta_copy = inner_hist.lock().unwrap().meta.clone();
                    match history::import_link_and_sync_history(
                        &app_hist,
                        &dir,
                        &manager_hist,
                        key,
                        &mut meta_copy,
                        &mut hist_shutdown_rx,
                    )
                    .await
                    {
                        Ok(Some(_)) if current_generation(&inner_hist) == generation => {
                            let blocked = load_blocked_thread_ids(manager_hist.store()).await;
                            let hidden_snapshot = {
                                let mut guard = inner_hist.lock().unwrap();
                                for (tid, order) in meta_copy.pinned_order {
                                    guard.meta.pinned_order.entry(tid).or_insert(order);
                                }
                                guard.meta.archived.extend(meta_copy.archived);
                                guard.meta.hidden.extend(meta_copy.hidden);
                                guard.meta.marked_unread.extend(meta_copy.marked_unread);
                                for (tid, cnt) in meta_copy.unread_counts {
                                    *guard.meta.unread_counts.entry(tid).or_insert(0) += cnt;
                                }
                                for (tid, ts) in meta_copy.outgoing_delivered {
                                    guard.meta.record_delivered(&tid, ts);
                                }
                                for (tid, ts) in meta_copy.outgoing_read {
                                    guard.meta.record_read(&tid, ts);
                                }
                                for (tid, by_msg) in meta_copy.reactions {
                                    let target_thread =
                                        guard.meta.reactions.entry(tid).or_default();
                                    for (ts, by_author) in by_msg {
                                        let target_msg = target_thread.entry(ts).or_default();
                                        for (author, emoji) in by_author {
                                            target_msg.entry(author).or_insert(emoji);
                                        }
                                    }
                                }
                                for (tid, set) in meta_copy.deleted_by_me {
                                    guard.meta.deleted_by_me.entry(tid).or_default().extend(set);
                                }
                                for (tid, by_msg) in meta_copy.expirations {
                                    let target_thread =
                                        guard.meta.expirations.entry(tid).or_default();
                                    for (ts, expires_at) in by_msg {
                                        target_thread.entry(ts).or_insert(expires_at);
                                    }
                                }
                                guard.blocked = blocked.clone();
                                guard.latest_cache.clear();
                                guard.meta.hidden.clone()
                            };
                            let _ = refresh_missing_profile_names(
                                &mut manager_hist,
                                &hidden_snapshot,
                                &blocked,
                            )
                            .await;
                            persist_meta(&app_hist, &inner_hist);
                            sync_tauridium_unread(&app_hist, &inner_hist);
                            emit_to_main(&app_hist, EVENT_THREADS_UPDATED, &serde_json::json!({}));
                        }
                        Ok(_) => {}
                        Err(error) => {
                            eprintln!("Signal history transfer skipped: {error}");
                        }
                    }
                });
            }

            start_receive_loop(app, inner, manager, generation, receive_rx, true);
        }
        (Err(error), remaining_reply) => {
            let message = format!("Signal linking failed: {error}");
            if let Some(tx) = remaining_reply {
                let _ = tx.send(Err(message.clone()));
            }
            set_status(&app, &inner, SignalConnectionStatus::Error, Some(message));
        }
    }
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

async fn purge_expired_messages(
    app: &AppHandle,
    inner: &Arc<Mutex<SignalInner>>,
    manager: &SignalManager<SqliteStore, Registered>,
) {
    let now = now_millis();
    let due: Vec<(String, u64)> = {
        let guard = inner.lock().unwrap();
        let mut out = Vec::new();
        for (tid, by_msg) in &guard.meta.expirations {
            for (&ts, &expires_at) in by_msg {
                if expires_at <= now {
                    out.push((tid.clone(), ts));
                }
            }
        }
        out
    };
    if due.is_empty() {
        return;
    }

    let mut store = manager.store().clone();
    let mut touched_threads = HashSet::new();
    for (tid, ts) in due {
        if let Ok(thread) = parse_thread_id(&tid) {
            let _ = store.delete_message(&thread, ts).await;
        }
        delete_cached_message_files(app, &tid, ts);
        {
            let mut guard = inner.lock().unwrap();
            guard.meta.purge_message_records(&tid, ts);
            guard.latest_cache.remove(&tid);
        }
        touched_threads.insert(tid.clone());
        emit_to_main(
            app,
            EVENT_MESSAGE_DELETED,
            &SignalMessageDeletedEvent {
                thread_id: tid,
                timestamp: ts,
                deleted_by_me: false,
                hard_delete: true,
            },
        );
    }

    if !touched_threads.is_empty() {
        persist_meta(app, inner);
        emit_to_main(app, EVENT_THREADS_UPDATED, &serde_json::json!({}));
    }
}

async fn receive_loop(
    app: AppHandle,
    inner: Arc<Mutex<SignalInner>>,
    mut manager: SignalManager<SqliteStore, Registered>,
    generation: u64,
    mut shutdown_rx: watch::Receiver<bool>,
    mut synced_storage: bool,
) {
    let mut backoff_secs = 2u64;
    let mut expiry_interval = tokio::time::interval(Duration::from_secs(EXPIRY_SWEEP_SECS));
    expiry_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        if *shutdown_rx.borrow() || current_generation(&inner) != generation {
            break;
        }

        let stream_result = tokio::select! {
            _ = shutdown_rx.changed() => break,
            res = manager.receive_messages() => res,
        };

        let messages = match stream_result {
            Ok(stream) => {
                backoff_secs = 2;
                if current_generation(&inner) == generation {
                    set_status(&app, &inner, SignalConnectionStatus::Connected, None);
                }
                stream
            }
            Err(error) => {
                if *shutdown_rx.borrow() || current_generation(&inner) != generation {
                    break;
                }
                set_status(
                    &app,
                    &inner,
                    SignalConnectionStatus::Error,
                    Some(format!("Signal connection error: {error}")),
                );
                let sleep = tokio::time::sleep(Duration::from_secs(backoff_secs));
                backoff_secs = (backoff_secs * 2).min(30);
                tokio::select! {
                    _ = shutdown_rx.changed() => break,
                    _ = sleep => continue,
                }
            }
        };

        pin_mut!(messages);
        loop {
            tokio::select! {
                _ = shutdown_rx.changed() => return,
                _ = expiry_interval.tick() => {
                    purge_expired_messages(&app, &inner, &manager).await;
                }
                next_item = messages.next() => {
                    match next_item {
                        Some(Received::QueueEmpty) => {
                            purge_expired_messages(&app, &inner, &manager).await;
                            if !synced_storage {
                                synced_storage = true;
                                let mut sync_mgr = manager.clone();
                                let app_sync = app.clone();
                                let inner_sync = Arc::clone(&inner);
                                tokio::task::spawn_local(async move {
                                    run_metadata_and_profile_sync(
                                        &app_sync,
                                        &inner_sync,
                                        &mut sync_mgr,
                                        true,
                                    )
                                    .await;
                                });
                            }
                        }
                        Some(Received::Content(content)) => {
                            process_received_content(&app, &inner, &manager, &content).await;
                        }
                        Some(Received::DecryptionError(sender)) => {
                            eprintln!(
                                "Signal decryption error from {}",
                                sender.service_id_string()
                            );
                        }
                        None => break,
                    }
                }
            }
        }

        if *shutdown_rx.borrow() || current_generation(&inner) != generation {
            break;
        }
        let sleep = tokio::time::sleep(Duration::from_secs(backoff_secs));
        backoff_secs = (backoff_secs * 2).min(30);
        tokio::select! {
            _ = shutdown_rx.changed() => break,
            _ = sleep => {}
        }
    }
}

async fn resolve_group_by_id(store: &SqliteStore, group_id: &[u8]) -> Option<Thread> {
    let Ok(groups) = store.groups().await else {
        return None;
    };
    for (master_key, _) in groups.flatten() {
        let params = GroupSecretParams::derive_from_master_key(GroupMasterKey::new(master_key));
        let gid = params.get_public_params().get_group_identifier();
        if gid.as_slice() == group_id {
            return Some(Thread::Group(master_key));
        }
    }
    None
}

async fn resolve_body_ranges_names(
    manager: &SignalManager<SqliteStore, Registered>,
    ranges: &mut [SignalBodyRange],
) {
    for range in ranges {
        if let Some(ref mention_id) = range.mention_id {
            if let Some(sid) = ServiceId::parse_from_service_id_string(mention_id) {
                range.mention_name = Some(resolve_sender_name(manager, &sid).await);
            }
        }
    }
}

async fn resolve_quote_dto(
    manager: &SignalManager<SqliteStore, Registered>,
    quote: Option<types::ExtractedQuote>,
) -> Option<SignalQuote> {
    let q = quote?;
    let author_name = if let Some(sid) = ServiceId::parse_from_service_id_string(&q.author_id) {
        resolve_sender_name(manager, &sid).await
    } else if !q.author_id.is_empty() {
        q.author_id.clone()
    } else {
        "Message".to_string()
    };
    Some(SignalQuote {
        id: q.id,
        author_id: q.author_id,
        author_name,
        text: q.text,
        attachment_label: q.attachment_label,
    })
}

fn delete_cached_message_files(app: &AppHandle, thread_id: &str, timestamp: u64) {
    let Ok(cache_dir) = signal_dir(app).map(|d| d.join("cache")) else {
        return;
    };
    for index in 0..MAX_ATTACHMENTS_PER_MESSAGE {
        let digest = Sha256::digest(format!("{thread_id}:{timestamp}:{index}").as_bytes());
        let key = encode_hex(&digest[..12]);
        let path = cache_dir.join(format!("att_{key}.bin"));
        if path.exists() {
            let _ = std::fs::remove_file(path);
        }
    }
    for kind in ["sticker", "preview:0"] {
        let digest = Sha256::digest(format!("{thread_id}:{timestamp}:{kind}").as_bytes());
        let key = encode_hex(&digest[..12]);
        let path = cache_dir.join(format!("special_{key}.bin"));
        if path.exists() {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn build_poll_dto(poll: &StoredPoll, own_id: &str) -> SignalPoll {
    let mut counts = vec![0usize; poll.options.len()];
    let mut my_votes = Vec::new();
    let mut total_voters = 0usize;
    for (voter_id, vote) in &poll.votes {
        if !vote.option_indexes.is_empty() {
            total_voters += 1;
        }
        if voter_id == own_id {
            my_votes = vote.option_indexes.clone();
        }
        for &idx in &vote.option_indexes {
            if let Some(slot) = counts.get_mut(idx as usize) {
                *slot += 1;
            }
        }
    }
    let options = poll
        .options
        .iter()
        .enumerate()
        .map(|(i, text)| SignalPollOption {
            index: i as u32,
            text: text.clone(),
            count: counts[i],
        })
        .collect();
    SignalPoll {
        question: poll.question.clone(),
        allow_multiple: poll.allow_multiple,
        closed: poll.closed,
        options,
        my_votes,
        total_voters,
    }
}

async fn resolve_conversation_identifier(
    store: &SqliteStore,
    conv: Option<&ConversationIdentifier>,
) -> Option<Thread> {
    match conv.and_then(|c| c.identifier.as_ref()) {
        Some(conversation_identifier::Identifier::ThreadServiceId(s)) => {
            ServiceId::parse_from_service_id_string(s).map(Thread::Contact)
        }
        Some(conversation_identifier::Identifier::ThreadServiceIdBinary(b)) => {
            ServiceId::parse_from_service_id_binary(b).map(Thread::Contact)
        }
        Some(conversation_identifier::Identifier::ThreadGroupId(gid)) => {
            resolve_group_by_id(store, gid).await
        }
        _ => None,
    }
}

async fn resolve_pinned_dtos(
    manager: &SignalManager<SqliteStore, Registered>,
    entries: &[StoredPinnedMessage],
    thread: &Thread,
    own_id: ServiceId,
) -> Vec<SignalPinnedMessage> {
    let mut out = Vec::with_capacity(entries.len());
    for entry in entries {
        let (preview_text, sender_name) = match manager
            .store()
            .message(thread, entry.target_timestamp)
            .await
            .ok()
            .flatten()
        {
            Some(content) => {
                let name = if content.metadata.sender == own_id {
                    "You".to_string()
                } else {
                    resolve_sender_name(manager, &content.metadata.sender).await
                };
                let text = extract_display_message_in_thread(&content, Some(own_id), Some(thread))
                    .map(|m| {
                        if m.is_deleted {
                            "Message deleted".to_string()
                        } else if !m.body.is_empty() {
                            m.body
                        } else if let Some(ref pc) = m.poll_create {
                            format!("Poll: {}", pc.question)
                        } else if m.sticker.is_some() {
                            "Sticker".to_string()
                        } else {
                            attachment_preview_label(&m.attachments)
                                .unwrap_or_else(|| "Message".to_string())
                        }
                    })
                    .unwrap_or_else(|| "Pinned message".to_string());
                (text, name)
            }
            None => ("Pinned message".to_string(), String::new()),
        };
        out.push(SignalPinnedMessage {
            target_author_id: entry.target_author_id.clone(),
            target_timestamp: entry.target_timestamp,
            preview_text,
            sender_name,
            expires_at: entry.expires_at,
        });
    }
    out
}

async fn clear_thread_messages_local(
    app: &AppHandle,
    inner: &Arc<Mutex<SignalInner>>,
    store: &SqliteStore,
    thread: &Thread,
    thread_id: &str,
) -> Result<(), String> {
    use presage::store::ContentExt;
    let mut timestamps = Vec::new();
    let iter = store
        .messages(thread, MessagesQueryParams::from(..))
        .await
        .map_err(|error| format!("Unable to list thread messages for clearing: {error}"))?;
    for content in iter.flatten() {
        timestamps.push(content.timestamp());
    }
    let mut writable = store.clone();
    for ts in timestamps {
        let _ = writable.delete_message(thread, ts).await;
        delete_cached_message_files(app, thread_id, ts);
    }
    {
        let mut guard = inner.lock().unwrap();
        guard.meta.clear_thread_messages(thread_id);
        guard.latest_cache.remove(thread_id);
    }
    Ok(())
}

async fn process_received_content(
    app: &AppHandle,
    inner: &Arc<Mutex<SignalInner>>,
    manager: &SignalManager<SqliteStore, Registered>,
    content: &Content,
) {
    let own_aci: ServiceId = manager.registration_data().service_ids.aci().into();

    // 0. Handle ephemeral typing indicators.
    if let ContentBody::TypingMessage(typing) = &content.body {
        if content.metadata.sender == own_aci {
            return;
        }
        let thread = if let Some(ref gid) = typing.group_id {
            match resolve_group_by_id(manager.store(), gid).await {
                Some(t) => t,
                None => return,
            }
        } else {
            Thread::Contact(content.metadata.sender)
        };
        let thread_id = encode_thread_id(&thread);
        if inner.lock().unwrap().blocked.contains(&thread_id) {
            return;
        }
        let sender_name = resolve_sender_name(manager, &content.metadata.sender).await;
        let started = typing.action() == typing_message::Action::Started;
        emit_to_main(
            app,
            EVENT_TYPING_UPDATED,
            &SignalTypingUpdatedEvent {
                thread_id,
                sender_id: content.metadata.sender.service_id_string(),
                sender_name,
                started,
            },
        );
        return;
    }

    // 1. Handle delivery / read receipts for our outgoing 1:1 or group messages.
    if let ContentBody::ReceiptMessage(receipt) = &content.body {
        let max_ts = receipt.timestamp.iter().copied().max().unwrap_or(0);
        if max_ts > 0 {
            let thread = manager
                .store()
                .thread_for_sender_and_timestamp(&own_aci, max_ts)
                .await
                .ok()
                .flatten()
                .unwrap_or(Thread::Contact(content.metadata.sender));
            let thread_id = encode_thread_id(&thread);
            let rtype = receipt.r#type();
            let sender_id = content.metadata.sender.service_id_string();
            let is_read = matches!(
                rtype,
                receipt_message::Type::Read | receipt_message::Type::Viewed
            );
            let at_ms = now_millis();
            let (changed, delivered_until, read_until) = {
                let mut guard = inner.lock().unwrap();
                for &ts in &receipt.timestamp {
                    guard
                        .meta
                        .record_recipient_receipt(&thread_id, ts, &sender_id, is_read, at_ms);
                }
                let changed = if is_read {
                    guard.meta.record_read(&thread_id, max_ts)
                } else {
                    guard.meta.record_delivered(&thread_id, max_ts)
                };
                (
                    changed || !receipt.timestamp.is_empty(),
                    guard
                        .meta
                        .outgoing_delivered
                        .get(&thread_id)
                        .copied()
                        .unwrap_or(0),
                    guard
                        .meta
                        .outgoing_read
                        .get(&thread_id)
                        .copied()
                        .unwrap_or(0),
                )
            };
            if changed {
                persist_meta(app, inner);
                emit_to_main(
                    app,
                    EVENT_RECEIPT_UPDATED,
                    &SignalReceiptUpdatedEvent {
                        thread_id,
                        delivered_until,
                        read_until,
                    },
                );
            }
        }
        return;
    }

    // 2. Handle cross-device sync control messages (read, storage updates, deletes, blocks).
    if let ContentBody::SynchronizeMessage(sync_msg) = &content.body {
        if !sync_msg.read.is_empty() {
            let mut updated_any = false;
            for read_entry in &sync_msg.read {
                let Some(ts) = read_entry.timestamp else {
                    continue;
                };
                let sender = read_entry
                    .sender_aci_binary
                    .as_deref()
                    .and_then(ServiceId::parse_from_service_id_binary)
                    .or_else(|| {
                        read_entry
                            .sender_aci
                            .as_deref()
                            .and_then(ServiceId::parse_from_service_id_string)
                    });
                let Some(sender_id) = sender else {
                    continue;
                };
                let thread = manager
                    .store()
                    .thread_for_sender_and_timestamp(&sender_id, ts)
                    .await
                    .ok()
                    .flatten()
                    .unwrap_or(Thread::Contact(sender_id));
                let tid = encode_thread_id(&thread);
                let mut guard = inner.lock().unwrap();
                let wm = guard.meta.read_watermarks.entry(tid.clone()).or_insert(0);
                if ts >= *wm {
                    *wm = ts;
                    guard.meta.unread_counts.remove(&tid);
                    guard.meta.marked_unread.remove(&tid);
                    updated_any = true;
                }
            }
            if updated_any {
                persist_meta(app, inner);
                sync_tauridium_unread(app, inner);
                emit_to_main(app, EVENT_THREADS_UPDATED, &serde_json::json!({}));
            }
            return;
        }

        match &sync_msg.content {
            Some(SyncContent::FetchLatest(fetch))
                if fetch.r#type() == sync_message::fetch_latest::Type::StorageManifest =>
            {
                let mut sync_mgr = manager.clone();
                let app_sync = app.clone();
                let inner_sync = Arc::clone(inner);
                tokio::task::spawn_local(async move {
                    run_metadata_and_profile_sync(&app_sync, &inner_sync, &mut sync_mgr, false)
                        .await;
                });
                return;
            }
            Some(SyncContent::DeleteForMe(delete_for_me)) => {
                for md in &delete_for_me.message_deletes {
                    let conv_thread =
                        resolve_conversation_identifier(manager.store(), md.conversation.as_ref())
                            .await;
                    for target in &md.messages {
                        let Some(ts) = target.sent_timestamp else {
                            continue;
                        };
                        let resolved_thread = if let Some(ref t) = conv_thread {
                            Some(t.clone())
                        } else {
                            let author = match &target.author {
                                Some(addressable_message::Author::AuthorServiceId(s)) => {
                                    ServiceId::parse_from_service_id_string(s)
                                }
                                Some(addressable_message::Author::AuthorServiceIdBinary(b)) => {
                                    ServiceId::parse_from_service_id_binary(b)
                                }
                                _ => None,
                            };
                            match author {
                                Some(a) => manager
                                    .store()
                                    .thread_for_sender_and_timestamp(&a, ts)
                                    .await
                                    .ok()
                                    .flatten(),
                                None => None,
                            }
                        };
                        if let Some(t) = resolved_thread {
                            let tid = encode_thread_id(&t);
                            inner.lock().unwrap().meta.purge_message_records(&tid, ts);
                            delete_cached_message_files(app, &tid, ts);
                            emit_to_main(
                                app,
                                EVENT_MESSAGE_DELETED,
                                &SignalMessageDeletedEvent {
                                    thread_id: tid,
                                    timestamp: ts,
                                    deleted_by_me: true,
                                    hard_delete: true,
                                },
                            );
                        }
                    }
                }
                for conv_del in &delete_for_me.conversation_deletes {
                    if let Some(t) = resolve_conversation_identifier(
                        manager.store(),
                        conv_del.conversation.as_ref(),
                    )
                    .await
                    {
                        let tid = encode_thread_id(&t);
                        let _ = clear_thread_messages_local(app, inner, manager.store(), &t, &tid)
                            .await;
                    }
                }
                for local_del in &delete_for_me.local_only_conversation_deletes {
                    if let Some(t) = resolve_conversation_identifier(
                        manager.store(),
                        local_del.conversation.as_ref(),
                    )
                    .await
                    {
                        let tid = encode_thread_id(&t);
                        let _ = clear_thread_messages_local(app, inner, manager.store(), &t, &tid)
                            .await;
                    }
                }
                inner.lock().unwrap().latest_cache.clear();
                persist_meta(app, inner);
                sync_tauridium_unread(app, inner);
                emit_to_main(app, EVENT_THREADS_UPDATED, &serde_json::json!({}));
                return;
            }
            Some(SyncContent::MessageRequestResponse(req)) => {
                let target_thread = if let Some(ref gid) = req.group_id {
                    resolve_group_by_id(manager.store(), gid).await
                } else {
                    req.thread_aci_binary
                        .as_deref()
                        .and_then(ServiceId::parse_from_service_id_binary)
                        .or_else(|| {
                            req.thread_aci
                                .as_deref()
                                .and_then(ServiceId::parse_from_service_id_string)
                        })
                        .map(Thread::Contact)
                };
                if let Some(thread) = target_thread {
                    let tid = encode_thread_id(&thread);
                    match req.r#type() {
                        message_request_response::Type::Accept => {
                            inner.lock().unwrap().meta.whitelisted.insert(tid);
                        }
                        message_request_response::Type::Delete
                        | message_request_response::Type::Spam => {
                            let _ = clear_thread_messages_local(
                                app,
                                inner,
                                manager.store(),
                                &thread,
                                &tid,
                            )
                            .await;
                        }
                        message_request_response::Type::Block => {
                            let mut store = manager.store().clone();
                            let _ = store.set_blocked(&thread, true).await;
                            let blocked = load_blocked_thread_ids(manager.store()).await;
                            inner.lock().unwrap().blocked = blocked;
                        }
                        message_request_response::Type::BlockAndDelete
                        | message_request_response::Type::BlockAndSpam => {
                            let mut store = manager.store().clone();
                            let _ = store.set_blocked(&thread, true).await;
                            let blocked = load_blocked_thread_ids(manager.store()).await;
                            inner.lock().unwrap().blocked = blocked;
                            let _ = clear_thread_messages_local(
                                app,
                                inner,
                                manager.store(),
                                &thread,
                                &tid,
                            )
                            .await;
                        }
                        message_request_response::Type::Unknown => {}
                    }
                    persist_meta(app, inner);
                    sync_tauridium_unread(app, inner);
                    emit_to_main(app, EVENT_THREADS_UPDATED, &serde_json::json!({}));
                }
                return;
            }
            Some(SyncContent::Verified(verified)) => {
                let target_sid = verified
                    .destination_aci_binary
                    .as_deref()
                    .and_then(ServiceId::parse_from_service_id_binary)
                    .or_else(|| {
                        verified
                            .destination_aci
                            .as_deref()
                            .and_then(ServiceId::parse_from_service_id_string)
                    });
                if let Some(sid) = target_sid {
                    let tid = encode_thread_id(&Thread::Contact(sid));
                    let is_verified = verified.state() == VerifiedState::Verified;
                    {
                        let mut guard = inner.lock().unwrap();
                        if is_verified {
                            guard.meta.verified_contacts.insert(tid.clone());
                        } else {
                            guard.meta.verified_contacts.remove(&tid);
                        }
                        guard.meta.safety_changed.remove(&tid);
                    }
                    persist_meta(app, inner);
                    emit_to_main(
                        app,
                        EVENT_SAFETY_CHANGED,
                        &SignalSafetyChangedEvent {
                            thread_id: tid,
                            changed: false,
                            is_verified,
                        },
                    );
                    emit_to_main(app, EVENT_THREADS_UPDATED, &serde_json::json!({}));
                }
                return;
            }
            Some(SyncContent::Blocked(_)) => {
                let blocked = load_blocked_thread_ids(manager.store()).await;
                inner.lock().unwrap().blocked = blocked;
                sync_tauridium_unread(app, inner);
                emit_to_main(app, EVENT_THREADS_UPDATED, &serde_json::json!({}));
                return;
            }
            Some(SyncContent::AttachmentBackfillResponse(resp)) => {
                if let Some(ts) = resp.target_message.as_ref().and_then(|m| m.sent_timestamp) {
                    let mut guard = inner.lock().unwrap();
                    if let Some(waiters) = guard.backfill_waiters.get_mut(&ts) {
                        waiters.retain(|tx| tx.send(resp.clone()).is_ok());
                        if waiters.is_empty() {
                            guard.backfill_waiters.remove(&ts);
                        }
                    }
                }
                return;
            }
            _ => {}
        }
    }

    // 3. Handle remote delete ("Delete for everyone") so open chats immediately show tombstone.
    if let Some(remote_del) = extract_remote_delete(content, Some(own_aci)) {
        let thread_id = encode_thread_id(&remote_del.thread);
        {
            let mut guard = inner.lock().unwrap();
            if remote_del.is_outgoing {
                guard
                    .meta
                    .mark_deleted_by_me(&thread_id, remote_del.target_timestamp);
            } else {
                guard
                    .meta
                    .clear_message_overlays(&thread_id, remote_del.target_timestamp);
            }
            guard.latest_cache.remove(&thread_id);
        }
        delete_cached_message_files(app, &thread_id, remote_del.target_timestamp);
        persist_meta(app, inner);
        emit_to_main(
            app,
            EVENT_MESSAGE_DELETED,
            &SignalMessageDeletedEvent {
                thread_id,
                timestamp: remote_del.target_timestamp,
                deleted_by_me: remote_del.is_outgoing,
                hard_delete: false,
            },
        );
        emit_to_main(app, EVENT_THREADS_UPDATED, &serde_json::json!({}));
        return;
    }

    // 4. Handle incoming or synced-outgoing message edits.
    if let Some(mut edit) = extract_edit_message(content) {
        let thread_id = encode_thread_id(&edit.thread);
        resolve_body_ranges_names(manager, &mut edit.body_ranges).await;
        let stored = StoredMessageEdit {
            edit_timestamp: edit.edit_timestamp,
            body: edit.body.clone(),
            body_ranges: edit.body_ranges.clone(),
        };
        let changed =
            inner
                .lock()
                .unwrap()
                .meta
                .apply_edit(&thread_id, edit.target_timestamp, stored);
        if changed {
            inner.lock().unwrap().latest_cache.remove(&thread_id);
            persist_meta(app, inner);
        }
        emit_to_main(
            app,
            EVENT_MESSAGE_EDITED,
            &SignalMessageEditedEvent {
                thread_id,
                target_timestamp: edit.target_timestamp,
                body: edit.body,
                body_ranges: edit.body_ranges,
            },
        );
        emit_to_main(app, EVENT_THREADS_UPDATED, &serde_json::json!({}));
        return;
    }

    // 5. Handle incoming or synced-outgoing message reactions.
    if let Some(reaction) = extract_reaction(content) {
        let thread_id = encode_thread_id(&reaction.thread);
        let changed = inner.lock().unwrap().meta.apply_reaction(
            &thread_id,
            reaction.target_timestamp,
            &reaction.author_id,
            &reaction.emoji,
            reaction.remove,
        );
        if changed {
            persist_meta(app, inner);
        }
        let reactions =
            resolve_reactions_for_message(manager, inner, &thread_id, reaction.target_timestamp)
                .await;
        emit_to_main(
            app,
            EVENT_REACTION_UPDATED,
            &SignalReactionUpdatedEvent {
                thread_id,
                target_timestamp: reaction.target_timestamp,
                reactions,
            },
        );
        return;
    }

    // 5b. Handle incoming or synced poll votes / closes.
    if let Some(vote) = extract_poll_vote(content) {
        let thread_id = encode_thread_id(&vote.thread);
        let updated_poll = {
            let mut guard = inner.lock().unwrap();
            let changed = guard.meta.apply_poll_vote(
                &thread_id,
                vote.target_timestamp,
                &vote.voter_id,
                vote.vote_count,
                vote.option_indexes,
            );
            changed.then(|| {
                guard
                    .meta
                    .polls
                    .get(&thread_id)
                    .and_then(|m| m.get(&vote.target_timestamp))
                    .cloned()
            })
        }
        .flatten();
        if let Some(poll) = updated_poll {
            persist_meta(app, inner);
            let dto = build_poll_dto(&poll, &own_aci.service_id_string());
            emit_to_main(
                app,
                EVENT_POLL_UPDATED,
                &SignalPollUpdatedEvent {
                    thread_id,
                    target_timestamp: vote.target_timestamp,
                    poll: dto,
                },
            );
        }
        return;
    }

    if let Some(term) = extract_poll_terminate(content) {
        let thread_id = encode_thread_id(&term.thread);
        let updated_poll = {
            let mut guard = inner.lock().unwrap();
            if guard.meta.terminate_poll(&thread_id, term.target_timestamp) {
                guard
                    .meta
                    .polls
                    .get(&thread_id)
                    .and_then(|m| m.get(&term.target_timestamp))
                    .cloned()
            } else {
                None
            }
        };
        if let Some(poll) = updated_poll {
            persist_meta(app, inner);
            let dto = build_poll_dto(&poll, &own_aci.service_id_string());
            emit_to_main(
                app,
                EVENT_POLL_UPDATED,
                &SignalPollUpdatedEvent {
                    thread_id,
                    target_timestamp: term.target_timestamp,
                    poll: dto,
                },
            );
        }
        return;
    }

    // 5c. Handle incoming or synced pin / unpin messages.
    if let Some(pin) = extract_pin_message(content, now_millis()) {
        let thread_id = encode_thread_id(&pin.thread);
        let active = {
            let mut guard = inner.lock().unwrap();
            guard.meta.pin_message(
                &thread_id,
                StoredPinnedMessage {
                    target_author_id: pin.target_author_id,
                    target_timestamp: pin.target_timestamp,
                    pinned_at: now_millis(),
                    expires_at: pin.expires_at,
                },
            );
            guard.meta.active_pinned_messages(&thread_id, now_millis())
        };
        persist_meta(app, inner);
        let pinned_messages = resolve_pinned_dtos(manager, &active, &pin.thread, own_aci).await;
        emit_to_main(
            app,
            EVENT_PINNED_UPDATED,
            &SignalPinnedUpdatedEvent {
                thread_id,
                pinned_messages,
            },
        );
        emit_to_main(app, EVENT_THREADS_UPDATED, &serde_json::json!({}));
        return;
    }

    if let Some(unpin) = extract_unpin_message(content) {
        let thread_id = encode_thread_id(&unpin.thread);
        let (removed, active) = {
            let mut guard = inner.lock().unwrap();
            let removed = guard.meta.unpin_message(&thread_id, unpin.target_timestamp);
            let active = guard.meta.active_pinned_messages(&thread_id, now_millis());
            (removed, active)
        };
        if removed {
            persist_meta(app, inner);
            let pinned_messages =
                resolve_pinned_dtos(manager, &active, &unpin.thread, own_aci).await;
            emit_to_main(
                app,
                EVENT_PINNED_UPDATED,
                &SignalPinnedUpdatedEvent {
                    thread_id,
                    pinned_messages,
                },
            );
            emit_to_main(app, EVENT_THREADS_UPDATED, &serde_json::json!({}));
        }
        return;
    }

    // 6. Refresh thread timer metadata on standalone expiration timer updates.
    if let Some((dm, _)) = extract_data_message(content) {
        if (dm.flags.unwrap_or(0) & (DataMessageFlags::ExpirationTimerUpdate as u32)) != 0 {
            emit_to_main(app, EVENT_THREADS_UPDATED, &serde_json::json!({}));
        }
    }

    // 7. Handle incoming or synced-outgoing display messages.
    let Some(mut extracted) = extract_display_message(content, Some(own_aci)) else {
        return;
    };

    let thread_id = encode_thread_id(&extracted.thread);
    if !extracted.is_outgoing && matches!(extracted.thread, Thread::Contact(_)) {
        let mut meta_clone = inner.lock().unwrap().meta.clone();
        if let Some(changed) =
            safety::check_identity_key_change(manager, &mut meta_clone, &thread_id).await
        {
            let mut guard = inner.lock().unwrap();
            if let Some(key) = meta_clone.known_identity_keys.get(&thread_id) {
                guard
                    .meta
                    .known_identity_keys
                    .insert(thread_id.clone(), key.clone());
            }
            if changed {
                guard.meta.safety_changed.insert(thread_id.clone());
                guard.meta.verified_contacts.remove(&thread_id);
            }
            drop(guard);
            persist_meta(app, inner);
            if changed {
                emit_to_main(
                    app,
                    EVENT_SAFETY_CHANGED,
                    &SignalSafetyChangedEvent {
                        thread_id: thread_id.clone(),
                        changed: true,
                        is_verified: false,
                    },
                );
                emit_to_main(app, EVENT_THREADS_UPDATED, &serde_json::json!({}));
            }
        }
    }

    let sender_name = resolve_sender_name(manager, &content.metadata.sender).await;
    resolve_body_ranges_names(manager, &mut extracted.body_ranges).await;
    let quote = resolve_quote_dto(manager, extracted.quote).await;

    let poll_dto = if let Some(ref pc) = extracted.poll_create {
        let stored_poll = StoredPoll {
            question: pc.question.clone(),
            allow_multiple: pc.allow_multiple,
            options: pc.options.clone(),
            votes: HashMap::new(),
            closed: false,
        };
        let mut guard = inner.lock().unwrap();
        let entry = guard
            .meta
            .polls
            .entry(thread_id.clone())
            .or_default()
            .entry(extracted.timestamp)
            .or_insert_with(|| stored_poll.clone());
        let dto = build_poll_dto(entry, &own_aci.service_id_string());
        drop(guard);
        persist_meta(app, inner);
        Some(dto)
    } else {
        None
    };

    let now = now_millis();
    let (delivered_until, read_until, is_muted) = {
        let guard = inner.lock().unwrap();
        (
            guard
                .meta
                .outgoing_delivered
                .get(&thread_id)
                .copied()
                .unwrap_or(0),
            guard
                .meta
                .outgoing_read
                .get(&thread_id)
                .copied()
                .unwrap_or(0),
            guard.meta.is_thread_muted(&thread_id, now),
        )
    };
    let delivery_status = delivery_status_for(
        extracted.is_outgoing,
        extracted.timestamp,
        delivered_until,
        read_until,
    );

    let mut expires_at = None;
    if extracted.expires_in_seconds > 0 && extracted.is_outgoing {
        let exp = now.saturating_add(u64::from(extracted.expires_in_seconds) * 1000);
        if inner
            .lock()
            .unwrap()
            .meta
            .schedule_expiration(&thread_id, extracted.timestamp, exp)
        {
            persist_meta(app, inner);
        }
        expires_at = Some(exp);
    }

    let preview = if !extracted.body.is_empty() {
        extracted.body.clone()
    } else if let Some(ref pc) = extracted.poll_create {
        format!("Poll: {}", pc.question)
    } else if extracted.is_view_once {
        "View once media".to_string()
    } else if let Some(ref sticker) = extracted.sticker {
        sticker
            .emoji
            .as_deref()
            .map(|e| format!("Sticker {e}"))
            .unwrap_or_else(|| "Sticker".to_string())
    } else {
        attachment_preview_label(&extracted.attachments)
            .unwrap_or_else(|| "New message".to_string())
    };

    let reactions =
        resolve_reactions_for_message(manager, inner, &thread_id, extracted.timestamp).await;
    let message = SignalMessage {
        id: make_message_id(extracted.timestamp, &extracted.sender_id),
        thread_id: thread_id.clone(),
        sender_id: extracted.sender_id,
        sender_name: sender_name.clone(),
        body: extracted.body,
        timestamp: extracted.timestamp,
        is_outgoing: extracted.is_outgoing,
        delivery_status,
        attachments: extracted.attachments,
        reactions,
        is_edited: false,
        is_deleted: false,
        deleted_by_me: false,
        quote,
        body_ranges: extracted.body_ranges,
        previews: extracted.previews,
        sticker: extracted.sticker,
        poll: poll_dto,
        is_pinned: false,
        is_view_once: extracted.is_view_once,
        is_view_once_viewed: false,
        expires_in_seconds: extracted.expires_in_seconds,
        expires_at,
    };

    if !message.is_outgoing {
        let should_count = {
            let mut guard = inner.lock().unwrap();
            guard.latest_cache.insert(
                thread_id.clone(),
                Some((preview.clone(), message.timestamp)),
            );
            let already_read = guard
                .meta
                .read_watermarks
                .get(&thread_id)
                .is_some_and(|wm| message.timestamp <= *wm);
            if !already_read && !guard.blocked.contains(&thread_id) {
                guard.meta.archived.remove(&thread_id);
                *guard
                    .meta
                    .unread_counts
                    .entry(thread_id.clone())
                    .or_insert(0) += 1;
                true
            } else {
                false
            }
        };
        if should_count {
            persist_meta(app, inner);
            sync_tauridium_unread(app, inner);
            if !is_muted {
                let thread_title = resolve_thread_title(manager, &extracted.thread).await;
                let notif_title = match &extracted.thread {
                    Thread::Group(_) => format!("{sender_name} ({thread_title})"),
                    Thread::Contact(_) => thread_title,
                };
                notify_signal_incoming(app, &notif_title, &preview);
            }
        }
    } else {
        mark_thread_active_on_send(app, inner, &thread_id, preview, message.timestamp);
    }

    emit_to_main(
        app,
        EVENT_MESSAGE_RECEIVED,
        &SignalMessageReceivedEvent { thread_id, message },
    );
}

fn mark_thread_active_on_send(
    app: &AppHandle,
    inner: &Arc<Mutex<SignalInner>>,
    thread_id: &str,
    preview: String,
    timestamp: u64,
) {
    let mut meta_changed = false;
    {
        let mut guard = inner.lock().unwrap();
        guard
            .latest_cache
            .insert(thread_id.to_owned(), Some((preview, timestamp)));
        meta_changed |= guard.meta.archived.remove(thread_id);
        meta_changed |= guard.meta.unread_counts.remove(thread_id).is_some();
        meta_changed |= guard.meta.marked_unread.remove(thread_id);
        meta_changed |= guard.meta.whitelisted.insert(thread_id.to_owned());
    }
    if meta_changed {
        persist_meta(app, inner);
        sync_tauridium_unread(app, inner);
    }
}

async fn resolve_contact_name(
    store: &SqliteStore,
    contact: &presage::model::contacts::Contact,
) -> Option<String> {
    if !contact.name.trim().is_empty() {
        return Some(contact.name.clone());
    }
    if let Some(profile_name) = stored_profile_name(store, contact.uuid, &contact.profile_key).await
    {
        return Some(profile_name);
    }
    contact.phone_number.as_ref().map(ToString::to_string)
}

async fn resolve_sender_name(
    manager: &SignalManager<SqliteStore, Registered>,
    sender: &ServiceId,
) -> String {
    let own_aci: ServiceId = manager.registration_data().service_ids.aci().into();
    if *sender == own_aci {
        return "You".to_string();
    }
    if let Ok(Some(contact)) = manager.store().contact_by_id(sender).await {
        if let Some(name) = resolve_contact_name(manager.store(), &contact).await {
            return name;
        }
    }
    sender.service_id_string()
}

async fn resolve_thread_title(
    manager: &SignalManager<SqliteStore, Registered>,
    thread: &Thread,
) -> String {
    let own_aci: ServiceId = manager.registration_data().service_ids.aci().into();
    match thread {
        Thread::Contact(id) if *id == own_aci => "Note to Self".to_string(),
        Thread::Contact(id) => resolve_sender_name(manager, id).await,
        Thread::Group(key) => manager
            .store()
            .group(*key)
            .await
            .ok()
            .flatten()
            .map(|g| g.title)
            .filter(|title| !title.trim().is_empty())
            .unwrap_or_else(|| "Group".to_string()),
    }
}

fn require_manager(
    inner: &Arc<Mutex<SignalInner>>,
) -> Result<SignalManager<SqliteStore, Registered>, String> {
    inner
        .lock()
        .unwrap()
        .manager
        .clone()
        .ok_or_else(|| "Signal device is not linked".to_string())
}

async fn latest_preview_cached(
    inner: &Arc<Mutex<SignalInner>>,
    store: &SqliteStore,
    thread: &Thread,
    thread_id: &str,
    own_id: Option<ServiceId>,
) -> ThreadLatest {
    if let Some(cached) = inner.lock().unwrap().latest_cache.get(thread_id).cloned() {
        return cached;
    }
    let edits_snapshot = inner
        .lock()
        .unwrap()
        .meta
        .edits
        .get(thread_id)
        .cloned()
        .unwrap_or_default();
    let mut found = None;
    let params = MessagesQueryParams::from(..).limit(10);
    if let Ok(iter) = store.messages(thread, params).await {
        for content in iter.flatten() {
            if let Some(msg) = extract_display_message_in_thread(&content, own_id, Some(thread)) {
                let preview = if msg.is_deleted {
                    Some("Message deleted".to_string())
                } else if let Some(edit) = edits_snapshot.get(&msg.timestamp) {
                    if !edit.body.is_empty() {
                        Some(edit.body.clone())
                    } else {
                        attachment_preview_label(&msg.attachments)
                    }
                } else if !msg.body.is_empty() {
                    Some(msg.body)
                } else if msg.is_view_once {
                    Some("View once media".to_string())
                } else if let Some(ref sticker) = msg.sticker {
                    Some(
                        sticker
                            .emoji
                            .as_deref()
                            .map(|e| format!("Sticker {e}"))
                            .unwrap_or_else(|| "Sticker".to_string()),
                    )
                } else {
                    attachment_preview_label(&msg.attachments)
                };
                if let Some(text) = preview {
                    found = Some((text, msg.timestamp));
                    break;
                }
            }
        }
    }
    inner
        .lock()
        .unwrap()
        .latest_cache
        .insert(thread_id.to_owned(), found.clone());
    found
}

async fn thread_has_only_incoming(store: &SqliteStore, thread: &Thread, own_id: ServiceId) -> bool {
    let params = MessagesQueryParams::from(..).limit(20);
    let Ok(iter) = store.messages(thread, params).await else {
        return false;
    };
    let mut saw_incoming = false;
    for content in iter.flatten() {
        if let Some(msg) = extract_display_message_in_thread(&content, Some(own_id), Some(thread)) {
            if msg.is_deleted {
                continue;
            }
            if msg.is_outgoing {
                return false;
            }
            saw_incoming = true;
        }
    }
    saw_incoming
}

async fn handle_list_threads(
    inner: Arc<Mutex<SignalInner>>,
) -> Result<Vec<SignalThreadSummary>, String> {
    let manager = require_manager(&inner)?;
    let store = manager.store();
    let own_aci: ServiceId = manager.registration_data().service_ids.aci().into();
    let own_id = Some(own_aci);
    let now_ms = now_millis();
    let (mut meta_snapshot, blocked) = {
        let guard = inner.lock().unwrap();
        (guard.meta.clone(), guard.blocked.clone())
    };
    let has_whitelist = !meta_snapshot.whitelisted.is_empty();

    let mut threads = Vec::new();
    let mut seen_thread_ids = HashSet::new();

    if let Ok(contacts) = store.contacts().await {
        for contact in contacts.flatten() {
            let service_id = ServiceId::from(Aci::from(contact.uuid));
            let thread = Thread::Contact(service_id);
            let thread_id = encode_thread_id(&thread);
            if !seen_thread_ids.insert(thread_id.clone()) {
                continue;
            }
            let is_blocked = blocked.contains(&thread_id);
            let is_note_to_self = service_id == own_aci;
            let latest = latest_preview_cached(&inner, store, &thread, &thread_id, own_id).await;
            let unread_count = meta_snapshot
                .unread_counts
                .get(&thread_id)
                .copied()
                .unwrap_or(0);
            let marked_unread = meta_snapshot.marked_unread.contains(&thread_id);
            let pin_order = meta_snapshot.pinned_order.get(&thread_id).copied();
            let is_pinned = pin_order.is_some();
            let is_archived = meta_snapshot.archived.contains(&thread_id);
            let muted_until = meta_snapshot.muted_until_for(&thread_id, now_ms);
            let is_muted = muted_until.is_some();

            if !is_blocked
                && meta_snapshot.hidden.contains(&thread_id)
                && latest.is_none()
                && !is_pinned
                && unread_count == 0
                && !marked_unread
            {
                continue;
            }

            let nick = meta_snapshot.nicknames.get(&thread_id).cloned();
            let nickname = nick.as_ref().and_then(|n| n.display_name());
            let note = nick
                .as_ref()
                .map(|n| n.note.trim().to_owned())
                .filter(|n| !n.is_empty());

            let title = if is_note_to_self {
                "Note to Self".to_string()
            } else if let Some(ref nick_name) = nickname {
                nick_name.clone()
            } else if let Some(name) = resolve_contact_name(store, &contact).await {
                name
            } else if latest.is_none() && !is_pinned && !is_blocked {
                continue;
            } else {
                service_id.service_id_string()
            };

            let is_message_request = !is_note_to_self
                && !is_blocked
                && has_whitelist
                && !meta_snapshot.whitelisted.contains(&thread_id)
                && latest.is_some()
                && thread_has_only_incoming(store, &thread, own_aci).await;
            let active_pins = meta_snapshot.active_pinned_messages(&thread_id, now_ms);
            let pinned_messages = if active_pins.is_empty() {
                Vec::new()
            } else {
                resolve_pinned_dtos(&manager, &active_pins, &thread, own_aci).await
            };
            let chat_theme = meta_snapshot
                .chat_themes
                .get(&thread_id)
                .cloned()
                .unwrap_or_else(|| "default".to_string());
            let safety_number_changed = meta_snapshot.safety_changed.contains(&thread_id);
            let is_verified = meta_snapshot.verified_contacts.contains(&thread_id);

            let has_avatar = contact.profile_key.len() == 32;
            threads.push(SignalThreadSummary {
                thread_id,
                title,
                is_group: false,
                is_note_to_self,
                is_pinned,
                pin_order,
                is_archived,
                is_muted,
                muted_until,
                is_blocked,
                is_message_request,
                nickname,
                note,
                chat_theme,
                safety_number_changed,
                is_verified,
                pinned_messages,
                expire_timer: contact.expire_timer,
                last_message: latest.as_ref().map(|(body, _)| body.clone()),
                last_timestamp: latest.map(|(_, ts)| ts),
                unread_count,
                marked_unread,
                has_avatar,
            });
        }
    }

    let self_thread = Thread::Contact(own_aci);
    let self_thread_id = encode_thread_id(&self_thread);
    if seen_thread_ids.insert(self_thread_id.clone()) {
        let latest =
            latest_preview_cached(&inner, store, &self_thread, &self_thread_id, own_id).await;
        let pin_order = meta_snapshot.pinned_order.get(&self_thread_id).copied();
        let muted_until = meta_snapshot.muted_until_for(&self_thread_id, now_ms);
        let active_pins = meta_snapshot.active_pinned_messages(&self_thread_id, now_ms);
        let pinned_messages = if active_pins.is_empty() {
            Vec::new()
        } else {
            resolve_pinned_dtos(&manager, &active_pins, &self_thread, own_aci).await
        };
        let chat_theme = meta_snapshot
            .chat_themes
            .get(&self_thread_id)
            .cloned()
            .unwrap_or_else(|| "default".to_string());
        let self_timer = store
            .expire_timer(&self_thread)
            .await
            .ok()
            .flatten()
            .map(|(t, _)| t)
            .unwrap_or(0);
        threads.push(SignalThreadSummary {
            thread_id: self_thread_id.clone(),
            title: "Note to Self".to_string(),
            is_group: false,
            is_note_to_self: true,
            is_pinned: pin_order.is_some(),
            pin_order,
            is_archived: meta_snapshot.archived.contains(&self_thread_id),
            is_muted: muted_until.is_some(),
            muted_until,
            is_blocked: false,
            is_message_request: false,
            nickname: None,
            note: None,
            chat_theme,
            safety_number_changed: false,
            is_verified: false,
            pinned_messages,
            expire_timer: self_timer,
            last_message: latest.as_ref().map(|(body, _)| body.clone()),
            last_timestamp: latest.map(|(_, ts)| ts),
            unread_count: 0,
            marked_unread: meta_snapshot.marked_unread.contains(&self_thread_id),
            has_avatar: false,
        });
    }

    if let Ok(groups) = store.groups().await {
        for (master_key, group) in groups.flatten() {
            if store.is_group_left(master_key).await.unwrap_or(false) {
                continue;
            }
            let thread = Thread::Group(master_key);
            let thread_id = encode_thread_id(&thread);
            if !seen_thread_ids.insert(thread_id.clone()) {
                continue;
            }
            let is_blocked = blocked.contains(&thread_id);
            let title = if group.title.trim().is_empty() {
                "Group".to_string()
            } else {
                group.title.clone()
            };
            let latest = latest_preview_cached(&inner, store, &thread, &thread_id, own_id).await;
            let unread_count = meta_snapshot
                .unread_counts
                .get(&thread_id)
                .copied()
                .unwrap_or(0);
            let marked_unread = meta_snapshot.marked_unread.contains(&thread_id);
            let pin_order = meta_snapshot.pinned_order.get(&thread_id).copied();
            let muted_until = meta_snapshot.muted_until_for(&thread_id, now_ms);
            let is_message_request = !is_blocked
                && has_whitelist
                && !meta_snapshot.whitelisted.contains(&thread_id)
                && latest.is_some()
                && thread_has_only_incoming(store, &thread, own_aci).await;
            let active_pins = meta_snapshot.active_pinned_messages(&thread_id, now_ms);
            let pinned_messages = if active_pins.is_empty() {
                Vec::new()
            } else {
                resolve_pinned_dtos(&manager, &active_pins, &thread, own_aci).await
            };
            let chat_theme = meta_snapshot
                .chat_themes
                .get(&thread_id)
                .cloned()
                .unwrap_or_else(|| "default".to_string());
            let has_avatar = !group.avatar.is_empty();
            let expire_timer = group
                .disappearing_messages_timer
                .map(|t| t.duration)
                .unwrap_or(0);
            threads.push(SignalThreadSummary {
                thread_id: thread_id.clone(),
                title,
                is_group: true,
                is_note_to_self: false,
                is_pinned: pin_order.is_some(),
                pin_order,
                is_archived: meta_snapshot.archived.contains(&thread_id),
                is_muted: muted_until.is_some(),
                muted_until,
                is_blocked,
                is_message_request,
                nickname: None,
                note: None,
                chat_theme,
                safety_number_changed: false,
                is_verified: false,
                pinned_messages,
                expire_timer,
                last_message: latest.as_ref().map(|(body, _)| body.clone()),
                last_timestamp: latest.map(|(_, ts)| ts),
                unread_count,
                marked_unread,
                has_avatar,
            });
        }
    }

    threads.sort_by(|left, right| {
        left.is_blocked
            .cmp(&right.is_blocked)
            .then_with(|| right.is_pinned.cmp(&left.is_pinned))
            .then_with(|| left.pin_order.cmp(&right.pin_order))
            .then_with(|| left.is_archived.cmp(&right.is_archived))
            .then_with(|| right.last_timestamp.cmp(&left.last_timestamp))
            .then_with(|| left.title.to_lowercase().cmp(&right.title.to_lowercase()))
    });

    Ok(threads)
}

async fn handle_get_messages(
    app: AppHandle,
    inner: Arc<Mutex<SignalInner>>,
    thread_id: &str,
    limit: usize,
    before_timestamp: Option<u64>,
) -> Result<Vec<SignalMessage>, String> {
    let manager = require_manager(&inner)?;
    purge_expired_messages(&app, &inner, &manager).await;

    let thread = parse_thread_id(thread_id)?;
    let store = manager.store();
    let own_aci = ServiceId::from(manager.registration_data().service_ids.aci());
    let own_id = Some(own_aci);
    let own_id_str = own_aci.service_id_string();
    let limit = limit.clamp(1, MAX_MESSAGES_LIMIT);
    let fetch_limit = (limit.saturating_mul(3)).min(600) as u64;

    let now_ms = now_millis();
    let (
        delivered_until,
        read_until,
        meta_edits,
        meta_deleted_by_me,
        meta_viewed,
        meta_expirations,
        meta_polls,
        pinned_timestamps,
    ) = {
        let mut guard = inner.lock().unwrap();
        let active_pins = guard.meta.active_pinned_messages(thread_id, now_ms);
        let pinned_ts: HashSet<u64> = active_pins
            .into_iter()
            .map(|p| p.target_timestamp)
            .collect();
        (
            guard
                .meta
                .outgoing_delivered
                .get(thread_id)
                .copied()
                .unwrap_or(0),
            guard
                .meta
                .outgoing_read
                .get(thread_id)
                .copied()
                .unwrap_or(0),
            guard.meta.edits.get(thread_id).cloned().unwrap_or_default(),
            guard
                .meta
                .deleted_by_me
                .get(thread_id)
                .cloned()
                .unwrap_or_default(),
            guard
                .meta
                .viewed_once
                .get(thread_id)
                .cloned()
                .unwrap_or_default(),
            guard
                .meta
                .expirations
                .get(thread_id)
                .cloned()
                .unwrap_or_default(),
            guard.meta.polls.get(thread_id).cloned().unwrap_or_default(),
            pinned_ts,
        )
    };

    let mut contact_names = HashMap::new();
    contact_names.insert(own_id_str.clone(), "You".to_string());
    if let Ok(contacts) = store.contacts().await {
        for contact in contacts.flatten() {
            let sid = ServiceId::from(Aci::from(contact.uuid));
            let label = resolve_contact_name(store, &contact)
                .await
                .unwrap_or_else(|| sid.service_id_string());
            contact_names.insert(sid.service_id_string(), label);
        }
    }

    let raw_iter = match before_timestamp {
        Some(before) => {
            store
                .messages(
                    &thread,
                    MessagesQueryParams {
                        range: ..before,
                        limit: Some(fetch_limit),
                        order: MessageIterationOrder::TimestampDescending,
                    },
                )
                .await
        }
        None => {
            store
                .messages(
                    &thread,
                    MessagesQueryParams {
                        range: ..,
                        limit: Some(fetch_limit),
                        order: MessageIterationOrder::TimestampDescending,
                    },
                )
                .await
        }
    }
    .map_err(|error| format!("Unable to load Signal messages: {error}"))?;

    let raw_contents: Vec<Content> = raw_iter.flatten().collect();

    // Fold reactions and edits stored in SQLite chronologically, then overlay meta snapshots.
    let mut reactions_by_ts: HashMap<u64, HashMap<String, String>> = HashMap::new();
    let mut edits_by_ts: HashMap<u64, StoredMessageEdit> = meta_edits;
    for content in raw_contents.iter().rev() {
        if let Some(reaction) = extract_reaction(content) {
            if reaction.remove || reaction.emoji.is_empty() {
                if let Some(by_author) = reactions_by_ts.get_mut(&reaction.target_timestamp) {
                    by_author.remove(&reaction.author_id);
                }
            } else {
                reactions_by_ts
                    .entry(reaction.target_timestamp)
                    .or_default()
                    .insert(reaction.author_id, reaction.emoji);
            }
            continue;
        }
        if let Some(edit) = extract_edit_message(content) {
            let entry = StoredMessageEdit {
                edit_timestamp: edit.edit_timestamp,
                body: edit.body,
                body_ranges: edit.body_ranges,
            };
            let replace = edits_by_ts
                .get(&edit.target_timestamp)
                .is_none_or(|prev| entry.edit_timestamp >= prev.edit_timestamp);
            if replace {
                edits_by_ts.insert(edit.target_timestamp, entry);
            }
        }
    }
    if let Some(meta_thread_reactions) = inner.lock().unwrap().meta.reactions.get(thread_id) {
        for (ts, by_author) in meta_thread_reactions {
            let entry = reactions_by_ts.entry(*ts).or_default();
            for (author, emoji) in by_author {
                entry.insert(author.clone(), emoji.clone());
            }
        }
    }

    let mut messages = Vec::with_capacity(limit);
    for content in &raw_contents {
        let Some(extracted) = extract_display_message_in_thread(content, own_id, Some(&thread))
        else {
            continue;
        };

        if extracted.is_deleted {
            let deleted_by_me =
                meta_deleted_by_me.contains(&extracted.timestamp) || extracted.is_outgoing;
            let sender_name = if deleted_by_me {
                "You".to_string()
            } else {
                String::new()
            };
            messages.push(SignalMessage {
                id: format!("{}:deleted", extracted.timestamp),
                thread_id: thread_id.to_owned(),
                sender_id: extracted.sender_id,
                sender_name,
                body: String::new(),
                timestamp: extracted.timestamp,
                is_outgoing: deleted_by_me,
                delivery_status: "received".to_string(),
                attachments: Vec::new(),
                reactions: Vec::new(),
                is_edited: false,
                is_deleted: true,
                deleted_by_me,
                quote: None,
                body_ranges: Vec::new(),
                previews: Vec::new(),
                sticker: None,
                poll: None,
                is_pinned: false,
                is_view_once: false,
                is_view_once_viewed: false,
                expires_in_seconds: 0,
                expires_at: None,
            });
            if messages.len() >= limit {
                break;
            }
            continue;
        }

        let sender_name = if extracted.is_outgoing {
            "You".to_string()
        } else {
            contact_names
                .get(&extracted.sender_id)
                .cloned()
                .unwrap_or_else(|| extracted.sender_id.clone())
        };
        let delivery_status = delivery_status_for(
            extracted.is_outgoing,
            extracted.timestamp,
            delivered_until,
            read_until,
        );
        let reactions = reactions_by_ts
            .get(&extracted.timestamp)
            .map(|by_author| summarize_reactions(by_author, Some(&own_id_str), &contact_names))
            .unwrap_or_default();

        let (body, mut body_ranges, is_edited) =
            if let Some(edit) = edits_by_ts.get(&extracted.timestamp) {
                (edit.body.clone(), edit.body_ranges.clone(), true)
            } else {
                (extracted.body, extracted.body_ranges, false)
            };
        for range in &mut body_ranges {
            if let Some(ref mid) = range.mention_id {
                if range.mention_name.is_none() {
                    range.mention_name = contact_names
                        .get(mid)
                        .cloned()
                        .or_else(|| Some(mid.clone()));
                }
            }
        }

        let quote = extracted.quote.map(|q| {
            let author_name = contact_names.get(&q.author_id).cloned().unwrap_or_else(|| {
                if q.author_id.is_empty() {
                    "Message".to_string()
                } else {
                    q.author_id.clone()
                }
            });
            SignalQuote {
                id: q.id,
                author_id: q.author_id,
                author_name,
                text: q.text,
                attachment_label: q.attachment_label,
            }
        });

        let poll = meta_polls
            .get(&extracted.timestamp)
            .map(|p| build_poll_dto(p, &own_id_str))
            .or_else(|| {
                extracted.poll_create.as_ref().map(|pc| {
                    let stored = StoredPoll {
                        question: pc.question.clone(),
                        allow_multiple: pc.allow_multiple,
                        options: pc.options.clone(),
                        votes: HashMap::new(),
                        closed: false,
                    };
                    build_poll_dto(&stored, &own_id_str)
                })
            });
        let is_pinned = pinned_timestamps.contains(&extracted.timestamp);

        let is_view_once_viewed =
            extracted.is_view_once && meta_viewed.contains(&extracted.timestamp);
        let expires_at = meta_expirations.get(&extracted.timestamp).copied();

        messages.push(SignalMessage {
            id: make_message_id(extracted.timestamp, &extracted.sender_id),
            thread_id: thread_id.to_owned(),
            sender_id: extracted.sender_id,
            sender_name,
            body,
            timestamp: extracted.timestamp,
            is_outgoing: extracted.is_outgoing,
            delivery_status,
            attachments: if is_view_once_viewed {
                Vec::new()
            } else {
                extracted.attachments
            },
            reactions,
            is_edited,
            is_deleted: false,
            deleted_by_me: false,
            quote,
            body_ranges,
            previews: extracted.previews,
            sticker: extracted.sticker,
            poll,
            is_pinned,
            is_view_once: extracted.is_view_once,
            is_view_once_viewed,
            expires_in_seconds: extracted.expires_in_seconds,
            expires_at,
        });
        if messages.len() >= limit {
            break;
        }
    }

    messages.reverse();
    Ok(messages)
}

fn build_proto_quote(quote: Option<SendQuoteInput>) -> Option<ProtoQuote> {
    let q = quote?;
    let sid = ServiceId::parse_from_service_id_string(q.author_id.trim());
    let author_aci_binary = match sid {
        Some(ServiceId::Aci(aci)) => Some(ServiceId::from(aci).service_id_binary()),
        _ => None,
    };
    let author_aci = sid
        .map(|s| s.service_id_string())
        .or_else(|| (!q.author_id.trim().is_empty()).then(|| q.author_id.trim().to_owned()));
    Some(ProtoQuote {
        id: Some(q.id),
        author_aci,
        author_aci_binary,
        text: q.text.filter(|t| !t.trim().is_empty()),
        ..Default::default()
    })
}

fn build_proto_body_ranges(inputs: &[SendBodyRangeInput]) -> Vec<BodyRange> {
    inputs
        .iter()
        .filter_map(|input| {
            if input.length == 0 {
                return None;
            }
            let associated_value = if let Some(ref mention) = input.mention_id {
                let sid = ServiceId::parse_from_service_id_string(mention.trim())?;
                match sid {
                    ServiceId::Aci(aci) => Some(AssociatedValue::MentionAci(
                        ServiceId::from(aci).service_id_string(),
                    )),
                    ServiceId::Pni(_) => None,
                }
            } else if let Some(ref style) = input.style {
                let s = match style.trim().to_ascii_lowercase().as_str() {
                    "bold" => BodyRangeStyle::Bold as i32,
                    "italic" => BodyRangeStyle::Italic as i32,
                    "spoiler" => BodyRangeStyle::Spoiler as i32,
                    "strikethrough" => BodyRangeStyle::Strikethrough as i32,
                    "monospace" => BodyRangeStyle::Monospace as i32,
                    _ => return None,
                };
                Some(AssociatedValue::Style(s))
            } else {
                None
            }?;
            Some(BodyRange {
                start: Some(input.start),
                length: Some(input.length),
                associated_value: Some(associated_value),
            })
        })
        .collect()
}

async fn handle_send_message(
    app: AppHandle,
    inner: Arc<Mutex<SignalInner>>,
    thread_id: &str,
    body: String,
    quote_input: Option<SendQuoteInput>,
    body_ranges_input: Vec<SendBodyRangeInput>,
    skip_link_preview: bool,
) -> Result<SignalMessage, String> {
    let body = body.trim().to_string();
    if body.is_empty() {
        return Err("Message body cannot be empty".to_string());
    }

    let mut manager = require_manager(&inner)?;
    let thread = parse_thread_id(thread_id)?;
    let timestamp = now_millis();

    let proto_quote = build_proto_quote(quote_input);
    let proto_ranges = build_proto_body_ranges(&body_ranges_input);
    let data_message = DataMessage {
        body: Some(body.clone()),
        quote: proto_quote,
        body_ranges: proto_ranges,
        timestamp: Some(timestamp),
        ..Default::default()
    };

    let restore_previews = skip_link_preview && manager.settings().link_previews;
    if restore_previews {
        let _ = manager.set_link_previews(false).await;
    }

    let send_res = match &thread {
        Thread::Contact(service_id) => manager
            .send_message(*service_id, data_message, timestamp)
            .await
            .map_err(|error| format!("Unable to send Signal message: {error}")),
        Thread::Group(master_key) => manager
            .send_message_to_group(master_key, data_message, timestamp)
            .await
            .map_err(|error| format!("Unable to send Signal group message: {error}")),
    };

    if restore_previews {
        let _ = manager.set_link_previews(true).await;
    }
    let sent = send_res?;

    let own_aci = Some(ServiceId::from(
        manager.registration_data().service_ids.aci(),
    ));
    let extracted = extract_display_message_in_thread(&sent, own_aci, Some(&thread));
    let mut resolved_ranges = extracted
        .as_ref()
        .map(|e| e.body_ranges.clone())
        .unwrap_or_default();
    resolve_body_ranges_names(&manager, &mut resolved_ranges).await;
    let resolved_quote = match extracted.as_ref().and_then(|e| e.quote.as_ref()) {
        Some(q) => {
            let author_name =
                if let Some(sid) = ServiceId::parse_from_service_id_string(&q.author_id) {
                    resolve_sender_name(&manager, &sid).await
                } else {
                    "Message".to_string()
                };
            Some(SignalQuote {
                id: q.id,
                author_id: q.author_id.clone(),
                author_name,
                text: q.text.clone(),
                attachment_label: q.attachment_label.clone(),
            })
        }
        None => None,
    };
    let previews = extracted
        .as_ref()
        .map(|e| e.previews.clone())
        .unwrap_or_default();
    let expires_in_seconds = extracted
        .as_ref()
        .map(|e| e.expires_in_seconds)
        .unwrap_or(0);
    let mut expires_at = None;
    if expires_in_seconds > 0 {
        let exp = now_millis().saturating_add(u64::from(expires_in_seconds) * 1000);
        inner
            .lock()
            .unwrap()
            .meta
            .schedule_expiration(thread_id, timestamp, exp);
        persist_meta(&app, &inner);
        expires_at = Some(exp);
    }

    mark_thread_active_on_send(&app, &inner, thread_id, body.clone(), timestamp);

    let sender_id = sent.metadata.sender.service_id_string();
    Ok(SignalMessage {
        id: make_message_id(timestamp, &sender_id),
        thread_id: thread_id.to_owned(),
        sender_id,
        sender_name: "You".to_string(),
        body,
        timestamp,
        is_outgoing: true,
        delivery_status: "sent".to_string(),
        attachments: Vec::new(),
        reactions: Vec::new(),
        is_edited: false,
        is_deleted: false,
        deleted_by_me: false,
        quote: resolved_quote,
        body_ranges: resolved_ranges,
        previews,
        sticker: None,
        poll: None,
        is_pinned: false,
        is_view_once: false,
        is_view_once_viewed: false,
        expires_in_seconds,
        expires_at,
    })
}

async fn resolve_reactions_for_message(
    manager: &SignalManager<SqliteStore, Registered>,
    inner: &Arc<Mutex<SignalInner>>,
    thread_id: &str,
    target_timestamp: u64,
) -> Vec<SignalReaction> {
    let by_author = inner
        .lock()
        .unwrap()
        .meta
        .reactions
        .get(thread_id)
        .and_then(|m| m.get(&target_timestamp))
        .cloned()
        .unwrap_or_default();
    if by_author.is_empty() {
        return Vec::new();
    }
    let own_id = ServiceId::from(manager.registration_data().service_ids.aci()).service_id_string();
    let mut names = HashMap::with_capacity(by_author.len());
    for author_id in by_author.keys() {
        if author_id == &own_id {
            continue;
        }
        if let Some(sid) = ServiceId::parse_from_service_id_string(author_id) {
            let name = resolve_sender_name(manager, &sid).await;
            names.insert(author_id.clone(), name);
        }
    }
    summarize_reactions(&by_author, Some(&own_id), &names)
}

async fn handle_send_attachment(
    app: AppHandle,
    inner: Arc<Mutex<SignalInner>>,
    args: SendAttachmentArgs,
) -> Result<SignalMessage, String> {
    if args.attachments.is_empty() {
        return Err("No attachment file or data provided".to_string());
    }
    if args.attachments.len() > MAX_ATTACHMENTS_PER_MESSAGE {
        return Err(format!(
            "At most {MAX_ATTACHMENTS_PER_MESSAGE} attachments can be sent in one message"
        ));
    }
    if args.is_view_once && args.attachments.len() != 1 {
        return Err("View-once messages must contain exactly one photo or video".to_string());
    }

    let mut manager = require_manager(&inner)?;
    let thread = parse_thread_id(&args.thread_id)?;

    let mut prepared: Vec<(AttachmentSpec, Vec<u8>, bool, bool)> =
        Vec::with_capacity(args.attachments.len());
    for item in args.attachments {
        let (bytes, file_name, content_type) = if let Some(bytes) = item.raw_bytes {
            let mime = item
                .content_type
                .filter(|c| !c.trim().is_empty())
                .unwrap_or_else(|| detect_media_mime(&bytes).to_string());
            (bytes, item.file_name, mime)
        } else if let Some(path_str) = item.file_path {
            let path = PathBuf::from(&path_str);
            let bytes = tokio::task::spawn_blocking(move || std::fs::read(&path))
                .await
                .map_err(|error| format!("Attachment reader failed: {error}"))?
                .map_err(|error| format!("Unable to read selected attachment file: {error}"))?;
            let name = item.file_name.or_else(|| {
                PathBuf::from(&path_str)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(str::to_owned)
            });
            let mime = item
                .content_type
                .filter(|c| !c.trim().is_empty())
                .unwrap_or_else(|| {
                    let guessed = name
                        .as_deref()
                        .map(guess_mime_type)
                        .unwrap_or_else(|| "application/octet-stream".to_string());
                    if guessed == "application/octet-stream" {
                        detect_media_mime(&bytes).to_string()
                    } else {
                        guessed
                    }
                });
            (bytes, name, mime)
        } else if let Some(b64) = item.data_base64 {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(b64.trim())
                .map_err(|error| format!("Unable to decode attachment bytes: {error}"))?;
            let name = item.file_name;
            let mime = item
                .content_type
                .filter(|c| !c.trim().is_empty())
                .unwrap_or_else(|| {
                    let guessed = name
                        .as_deref()
                        .map(guess_mime_type)
                        .unwrap_or_else(|| "application/octet-stream".to_string());
                    if guessed == "application/octet-stream" {
                        detect_media_mime(&bytes).to_string()
                    } else {
                        guessed
                    }
                });
            let name = name.or_else(|| {
                Some(
                    match mime.as_str() {
                        "image/gif" => "attachment.gif",
                        "video/mp4" => "attachment.mp4",
                        "video/webm" => "attachment.webm",
                        "audio/ogg" => "voice-note.ogg",
                        "audio/webm" => "voice-note.webm",
                        _ => "attachment.png",
                    }
                    .to_string(),
                )
            });
            (bytes, name, mime)
        } else {
            return Err("No attachment file or data provided".to_string());
        };

        if bytes.is_empty() {
            return Err("Attachment file is empty".to_string());
        }
        if bytes.len() > MAX_ATTACHMENT_BYTES {
            return Err("Attachment exceeds the 100 MB limit".to_string());
        }

        let is_gif = item.is_gif || content_type.eq_ignore_ascii_case("image/gif");
        let is_voice_note = item.is_voice_note;
        let spec = AttachmentSpec {
            content_type,
            length: bytes.len(),
            file_name,
            preview: None,
            voice_note: is_voice_note.then_some(true),
            borderless: None,
            width: None,
            height: None,
            caption: None,
            blur_hash: None,
        };
        prepared.push((spec, bytes, is_gif, is_voice_note));
    }

    let media_flags: Vec<(bool, bool)> = prepared
        .iter()
        .map(|(_, _, is_gif, is_voice)| (*is_gif, *is_voice))
        .collect();
    let cacheable_bytes: Vec<Option<Vec<u8>>> = prepared
        .iter()
        .map(|(_, bytes, _, _)| {
            (!args.is_view_once && bytes.len() <= MAX_CACHED_ATTACHMENT_BYTES)
                .then(|| bytes.clone())
        })
        .collect();
    let upload_items: Vec<(AttachmentSpec, Vec<u8>)> = prepared
        .into_iter()
        .map(|(spec, bytes, _, _)| (spec, bytes))
        .collect();

    let upload_results = manager
        .upload_attachments(upload_items)
        .await
        .map_err(|error| format!("Unable to upload Signal attachments: {error}"))?;

    let mut pointers = Vec::with_capacity(upload_results.len());
    for (upload, (is_gif, is_voice)) in upload_results.into_iter().zip(media_flags) {
        let mut pointer = upload
            .map_err(|error| format!("Unable to finalize Signal attachment upload: {error}"))?;
        let mut flags = pointer.flags.unwrap_or(0);
        if is_gif {
            flags |= AttachmentPointerFlags::Gif as u32;
        }
        if is_voice {
            flags |= AttachmentPointerFlags::VoiceMessage as u32;
        }
        if flags != 0 {
            pointer.flags = Some(flags);
        }
        pointers.push(pointer);
    }
    let attachments_dto = map_attachments(&pointers);

    let timestamp = now_millis();
    let body_trimmed = if args.is_view_once {
        None
    } else {
        args.body
            .map(|b| b.trim().to_string())
            .filter(|b| !b.is_empty())
    };

    let proto_quote = build_proto_quote(args.quote);
    let proto_ranges = build_proto_body_ranges(&args.body_ranges);

    let data_message = DataMessage {
        body: body_trimmed.clone(),
        attachments: pointers,
        quote: proto_quote,
        body_ranges: proto_ranges,
        is_view_once: args.is_view_once.then_some(true),
        timestamp: Some(timestamp),
        ..Default::default()
    };

    let sent = match &thread {
        Thread::Contact(service_id) => manager
            .send_message(*service_id, data_message, timestamp)
            .await
            .map_err(|error| format!("Unable to send Signal attachment message: {error}"))?,
        Thread::Group(master_key) => manager
            .send_message_to_group(master_key, data_message, timestamp)
            .await
            .map_err(|error| format!("Unable to send Signal group attachment: {error}"))?,
    };

    for (index, bytes_opt) in cacheable_bytes.into_iter().enumerate() {
        if let (Some(bytes), Some(cache_path)) = (
            bytes_opt,
            attachment_cache_path(&app, &args.thread_id, timestamp, index),
        ) {
            tokio::task::spawn_blocking(move || {
                if let Some(parent) = cache_path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let _ = std::fs::write(cache_path, bytes);
            });
        }
    }

    let own_aci = Some(ServiceId::from(
        manager.registration_data().service_ids.aci(),
    ));
    let extracted = extract_display_message_in_thread(&sent, own_aci, Some(&thread));
    let mut resolved_ranges = extracted
        .as_ref()
        .map(|e| e.body_ranges.clone())
        .unwrap_or_default();
    resolve_body_ranges_names(&manager, &mut resolved_ranges).await;
    let resolved_quote = match extracted.as_ref().and_then(|e| e.quote.as_ref()) {
        Some(q) => {
            let author_name =
                if let Some(sid) = ServiceId::parse_from_service_id_string(&q.author_id) {
                    resolve_sender_name(&manager, &sid).await
                } else {
                    "Message".to_string()
                };
            Some(SignalQuote {
                id: q.id,
                author_id: q.author_id.clone(),
                author_name,
                text: q.text.clone(),
                attachment_label: q.attachment_label.clone(),
            })
        }
        None => None,
    };
    let expires_in_seconds = extracted
        .as_ref()
        .map(|e| e.expires_in_seconds)
        .unwrap_or(0);
    let mut expires_at = None;
    if expires_in_seconds > 0 {
        let exp = now_millis().saturating_add(u64::from(expires_in_seconds) * 1000);
        inner
            .lock()
            .unwrap()
            .meta
            .schedule_expiration(&args.thread_id, timestamp, exp);
        persist_meta(&app, &inner);
        expires_at = Some(exp);
    }

    let preview = if args.is_view_once {
        "View once media".to_string()
    } else {
        body_trimmed
            .clone()
            .or_else(|| attachment_preview_label(&attachments_dto))
            .unwrap_or_else(|| "Attachment".to_string())
    };
    mark_thread_active_on_send(&app, &inner, &args.thread_id, preview, timestamp);

    let sender_id = sent.metadata.sender.service_id_string();
    Ok(SignalMessage {
        id: make_message_id(timestamp, &sender_id),
        thread_id: args.thread_id,
        sender_id,
        sender_name: "You".to_string(),
        body: body_trimmed.unwrap_or_default(),
        timestamp,
        is_outgoing: true,
        delivery_status: "sent".to_string(),
        attachments: attachments_dto,
        reactions: Vec::new(),
        is_edited: false,
        is_deleted: false,
        deleted_by_me: false,
        quote: resolved_quote,
        body_ranges: resolved_ranges,
        previews: Vec::new(),
        sticker: None,
        poll: None,
        is_pinned: false,
        is_view_once: args.is_view_once,
        is_view_once_viewed: false,
        expires_in_seconds,
        expires_at,
    })
}

async fn handle_send_reaction(
    app: AppHandle,
    inner: Arc<Mutex<SignalInner>>,
    args: SendReactionArgs,
) -> Result<Vec<SignalReaction>, String> {
    let mut manager = require_manager(&inner)?;
    let thread = parse_thread_id(&args.thread_id)?;
    let target_author = ServiceId::parse_from_service_id_string(&args.target_author_id)
        .ok_or_else(|| {
            format!(
                "Invalid reaction target author id: {}",
                args.target_author_id
            )
        })?;

    let own_id = ServiceId::from(manager.registration_data().service_ids.aci()).service_id_string();
    let mut emoji = args.emoji.trim().to_string();
    if emoji.is_empty() && args.remove {
        emoji = inner
            .lock()
            .unwrap()
            .meta
            .reactions
            .get(&args.thread_id)
            .and_then(|m| m.get(&args.target_timestamp))
            .and_then(|authors| authors.get(&own_id))
            .cloned()
            .unwrap_or_default();
    }
    if emoji.is_empty() {
        return Err("Reaction emoji cannot be empty".to_string());
    }

    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| format!("System clock error: {error}"))?
        .as_millis() as u64;

    let target_author_aci_binary = match target_author {
        ServiceId::Aci(aci) => Some(ServiceId::from(aci).service_id_binary()),
        _ => None,
    };

    let data_message = DataMessage {
        reaction: Some(Reaction {
            emoji: Some(emoji.clone()),
            remove: Some(args.remove),
            target_author_aci: Some(target_author.service_id_string()),
            target_author_aci_binary,
            target_sent_timestamp: Some(args.target_timestamp),
        }),
        timestamp: Some(timestamp),
        ..Default::default()
    };

    match &thread {
        Thread::Contact(service_id) => {
            manager
                .send_message(*service_id, data_message, timestamp)
                .await
                .map_err(|error| format!("Unable to send Signal reaction: {error}"))?;
        }
        Thread::Group(master_key) => {
            manager
                .send_message_to_group(master_key, data_message, timestamp)
                .await
                .map_err(|error| format!("Unable to send Signal group reaction: {error}"))?;
        }
    }

    let changed = inner.lock().unwrap().meta.apply_reaction(
        &args.thread_id,
        args.target_timestamp,
        &own_id,
        &emoji,
        args.remove,
    );
    if changed {
        persist_meta(&app, &inner);
    }

    let reactions =
        resolve_reactions_for_message(&manager, &inner, &args.thread_id, args.target_timestamp)
            .await;
    emit_to_main(
        &app,
        EVENT_REACTION_UPDATED,
        &SignalReactionUpdatedEvent {
            thread_id: args.thread_id,
            target_timestamp: args.target_timestamp,
            reactions: reactions.clone(),
        },
    );
    Ok(reactions)
}

async fn handle_get_avatar(
    inner: Arc<Mutex<SignalInner>>,
    thread_id: &str,
) -> Result<Option<String>, String> {
    let mut manager = require_manager(&inner)?;
    let thread = parse_thread_id(thread_id)?;

    let bytes = match thread {
        Thread::Contact(service_id) => {
            let contact = manager
                .store()
                .contact_by_id(&service_id)
                .await
                .ok()
                .flatten();
            let Some(contact) = contact else {
                return Ok(None);
            };
            let Ok(key_bytes) = <[u8; 32]>::try_from(contact.profile_key.as_slice()) else {
                return Ok(None);
            };
            let profile_key = ProfileKey::create(key_bytes);
            manager
                .retrieve_profile_avatar_by_uuid(contact.uuid, profile_key)
                .await
                .ok()
                .flatten()
        }
        Thread::Group(master_key) => {
            let revision = manager
                .store()
                .group(master_key)
                .await
                .ok()
                .flatten()
                .map(|group| group.revision)
                .unwrap_or(0);
            let ctx = GroupContextV2 {
                master_key: Some(master_key.to_vec()),
                revision: Some(revision),
                group_change: None,
            };
            manager.retrieve_group_avatar(ctx).await.ok().flatten()
        }
    };

    Ok(bytes.filter(|b| !b.is_empty()).map(|b| {
        let mime = detect_image_mime(&b);
        let b64 = base64::engine::general_purpose::STANDARD.encode(&b);
        format!("data:{mime};base64,{b64}")
    }))
}

fn attachment_cache_path(
    app: &AppHandle,
    thread_id: &str,
    timestamp: u64,
    attachment_index: usize,
) -> Option<PathBuf> {
    let dir = signal_dir(app).ok()?.join("cache");
    let digest = Sha256::digest(format!("{thread_id}:{timestamp}:{attachment_index}").as_bytes());
    let key = encode_hex(&digest[..12]);
    Some(dir.join(format!("att_{key}.bin")))
}

async fn download_attachment_pointer(
    manager: &SignalManager<SqliteStore, Registered>,
    pointer: &AttachmentPointer,
) -> Result<Vec<u8>, String> {
    if pointer.attachment_identifier.is_none() {
        return Err("Attachment has no active CDN locator".to_string());
    }
    if pointer.digest.is_some() {
        return manager
            .get_attachment(pointer)
            .await
            .map_err(|error| format!("Unable to download Signal attachment: {error}"));
    }

    // Recent backup attachments verified via plaintextHash omit encryptedDigest;
    // download through PushService and authenticate ciphertext with HMAC-SHA256 in decrypt_in_place.
    let key: [u8; 64] = pointer
        .key
        .as_deref()
        .ok_or_else(|| "Attachment key is missing".to_string())?
        .try_into()
        .map_err(|_| "Attachment key has invalid length".to_string())?;
    let mut push_service = build_push_service(manager)?;
    let mut download = push_service
        .get_attachment(pointer)
        .await
        .map_err(|error| format!("Unable to download Signal attachment from CDN: {error}"))?;
    let plaintext_len = pointer.size.and_then(|len| usize::try_from(len).ok());
    let mut ciphertext = Vec::with_capacity(plaintext_len.unwrap_or(0));
    download
        .stream
        .read_to_end(&mut ciphertext)
        .await
        .map_err(|error| format!("Unable to read Signal attachment stream: {error}"))?;

    const DECRYPT_OFFLOAD_THRESHOLD: usize = 100 * 1024;
    if ciphertext.len() > DECRYPT_OFFLOAD_THRESHOLD {
        ciphertext = tokio::task::spawn_blocking(move || {
            decrypt_in_place(key, &mut ciphertext).map(|_| ciphertext)
        })
        .await
        .map_err(|error| format!("Attachment decryption task failed: {error}"))?
        .map_err(|error| format!("Unable to decrypt Signal attachment: {error}"))?;
    } else {
        decrypt_in_place(key, &mut ciphertext)
            .map_err(|error| format!("Unable to decrypt Signal attachment: {error}"))?;
    }

    if let Some(len) = plaintext_len {
        if len < ciphertext.len() {
            ciphertext.truncate(len);
        }
    }
    Ok(ciphertext)
}

fn merge_backfilled_attachments(
    content: &mut Content,
    backfilled: &[sync_message::attachment_backfill_response::AttachmentData],
) -> bool {
    let dm = match &mut content.body {
        ContentBody::DataMessage(dm) => dm,
        ContentBody::SynchronizeMessage(SyncMessage {
            content: Some(SyncContent::Sent(sent)),
            ..
        }) => match sent.message.as_mut() {
            Some(dm) => dm,
            None => return false,
        },
        _ => return false,
    };

    let mut changed = false;
    for (idx, item) in backfilled.iter().enumerate() {
        let Some(sync_message::attachment_backfill_response::attachment_data::Data::Attachment(
            fresh,
        )) = &item.data
        else {
            continue;
        };
        if let Some(slot) = dm.attachments.get_mut(idx) {
            let mut merged = fresh.clone();
            if merged.file_name.is_none() {
                merged.file_name = slot.file_name.clone();
            }
            if merged.content_type.is_none() {
                merged.content_type = slot.content_type.clone();
            }
            *slot = merged;
            changed = true;
        } else if idx == dm.attachments.len() {
            dm.attachments.push(fresh.clone());
            changed = true;
        }
    }
    changed
}

async fn request_attachment_backfill(
    inner: &Arc<Mutex<SignalInner>>,
    manager: &mut SignalManager<SqliteStore, Registered>,
    thread: &Thread,
    content: &Content,
    timestamp: u64,
    attachment_index: usize,
) -> Result<AttachmentPointer, String> {
    let own_aci: ServiceId = manager.registration_data().service_ids.aci().into();
    let target_message = AddressableMessage {
        author: Some(addressable_message::Author::AuthorServiceIdBinary(
            content.metadata.sender.service_id_binary(),
        )),
        sent_timestamp: Some(timestamp),
    };
    let target_conversation = match thread {
        Thread::Contact(sid) => ConversationIdentifier {
            identifier: Some(conversation_identifier::Identifier::ThreadServiceIdBinary(
                sid.service_id_binary(),
            )),
        },
        Thread::Group(master_key) => {
            let group_id =
                GroupSecretParams::derive_from_master_key(GroupMasterKey::new(*master_key))
                    .get_group_identifier()
                    .to_vec();
            ConversationIdentifier {
                identifier: Some(conversation_identifier::Identifier::ThreadGroupId(group_id)),
            }
        }
    };

    let (tx, mut rx) = mpsc::unbounded_channel();
    let should_send_request = {
        let mut guard = inner.lock().unwrap();
        let entry = guard.backfill_waiters.entry(timestamp).or_default();
        let first = entry.is_empty();
        entry.push(tx);
        first
    };

    if should_send_request {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let req_msg = ContentBody::SynchronizeMessage(SyncMessage {
            content: Some(SyncContent::AttachmentBackfillRequest(
                sync_message::AttachmentBackfillRequest {
                    target_message: Some(target_message),
                    target_conversation: Some(target_conversation),
                },
            )),
            ..Default::default()
        });
        if let Err(error) = manager.send_message(own_aci, req_msg, now).await {
            inner.lock().unwrap().backfill_waiters.remove(&timestamp);
            return Err(format!(
                "Unable to request historical attachment from phone: {error}"
            ));
        }
    }

    use sync_message::attachment_backfill_response::{attachment_data, Data as RespData};
    let mut updated_content = content.clone();
    let wait_result = tokio::time::timeout(Duration::from_secs(BACKFILL_TIMEOUT_SECS), async {
        while let Some(resp) = rx.recv().await {
            match resp.data {
                Some(RespData::Error(_)) => {
                    return Err(
                        "Original attachment is no longer available on your phone".to_string()
                    );
                }
                Some(RespData::Attachments(list)) => {
                    if merge_backfilled_attachments(&mut updated_content, &list.attachments) {
                        let _ = manager
                            .store()
                            .save_message(thread, updated_content.clone())
                            .await;
                    }
                    match list
                        .attachments
                        .get(attachment_index)
                        .and_then(|a| a.data.as_ref())
                    {
                        Some(attachment_data::Data::Attachment(fresh)) => {
                            return Ok(fresh.clone());
                        }
                        Some(attachment_data::Data::Status(status))
                            if *status == attachment_data::Status::TerminalError as i32 =>
                        {
                            return Err(
                                "Attachment could not be restored from your phone".to_string()
                            );
                        }
                        Some(attachment_data::Data::Status(_)) => {
                            // Pending upload on primary phone; keep waiting for completion update.
                            continue;
                        }
                        None => {
                            return Err(
                                "Phone did not return this attachment in backfill response"
                                    .to_string(),
                            );
                        }
                    }
                }
                None => {}
            }
        }
        Err("Signal connection closed while waiting for attachment from phone".to_string())
    })
    .await;

    drop(rx);
    {
        let mut guard = inner.lock().unwrap();
        if let Some(waiters) = guard.backfill_waiters.get_mut(&timestamp) {
            waiters.retain(|sender| !sender.is_closed());
            if waiters.is_empty() {
                guard.backfill_waiters.remove(&timestamp);
            }
        }
    }

    match wait_result {
        Ok(res) => res,
        Err(_) => Err(
            "Timed out waiting for phone to upload older attachment — open Signal on your phone and retry"
                .to_string(),
        ),
    }
}

async fn handle_get_attachment(
    app: AppHandle,
    inner: Arc<Mutex<SignalInner>>,
    thread_id: &str,
    timestamp: u64,
    attachment_index: usize,
) -> Result<SignalAttachmentData, String> {
    let mut manager = require_manager(&inner)?;
    let thread = parse_thread_id(thread_id)?;
    let content = manager
        .store()
        .message(&thread, timestamp)
        .await
        .map_err(|error| format!("Unable to load Signal message for attachment: {error}"))?
        .ok_or_else(|| "Signal message not found".to_string())?;
    let (dm, _) = extract_data_message(&content)
        .ok_or_else(|| "Message does not contain attachments".to_string())?;
    let pointer = dm
        .attachments
        .get(attachment_index)
        .ok_or_else(|| "Attachment index out of range".to_string())?
        .clone();

    let content_type = pointer
        .content_type
        .clone()
        .unwrap_or_else(|| "application/octet-stream".to_string());
    let file_name = pointer.file_name.clone();
    let cache_path = attachment_cache_path(&app, thread_id, timestamp, attachment_index);

    if let Some(path) = cache_path.clone() {
        if let Some(data) = tokio::task::spawn_blocking(move || std::fs::read(path).ok())
            .await
            .ok()
            .flatten()
            .filter(|d| !d.is_empty())
        {
            return Ok(SignalAttachmentData {
                content_type,
                file_name,
                data_base64: base64::engine::general_purpose::STANDARD.encode(&data),
            });
        }
    }

    let bytes = match download_attachment_pointer(&manager, &pointer).await {
        Ok(data) => data,
        Err(_) => {
            let fresh_pointer = request_attachment_backfill(
                &inner,
                &mut manager,
                &thread,
                &content,
                timestamp,
                attachment_index,
            )
            .await?;
            download_attachment_pointer(&manager, &fresh_pointer).await?
        }
    };

    if bytes.len() <= MAX_CACHED_ATTACHMENT_BYTES {
        if let Some(save_path) = cache_path {
            let to_save = bytes.clone();
            tokio::task::spawn_blocking(move || {
                if let Some(parent) = save_path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let _ = std::fs::write(&save_path, &to_save);
            });
        }
    }

    Ok(SignalAttachmentData {
        content_type,
        file_name,
        data_base64: base64::engine::general_purpose::STANDARD.encode(&bytes),
    })
}

async fn handle_set_unread(
    app: AppHandle,
    inner: Arc<Mutex<SignalInner>>,
    thread_id: &str,
    unread: bool,
) -> Result<(), String> {
    if unread {
        {
            let mut guard = inner.lock().unwrap();
            guard.meta.marked_unread.insert(thread_id.to_owned());
        }
        persist_meta(&app, &inner);
        sync_tauridium_unread(&app, &inner);
        emit_to_main(&app, EVENT_THREADS_UPDATED, &serde_json::json!({}));
        return Ok(());
    }

    let previous_watermark = {
        let mut guard = inner.lock().unwrap();
        guard.meta.unread_counts.remove(thread_id);
        guard.meta.marked_unread.remove(thread_id);
        guard
            .meta
            .read_watermarks
            .get(thread_id)
            .copied()
            .unwrap_or(0)
    };

    if let (Ok(mut manager), Ok(thread)) = (require_manager(&inner), parse_thread_id(thread_id)) {
        let own_aci: ServiceId = manager.registration_data().service_ids.aci().into();
        let send_peer_read_receipts = manager
            .store()
            .load_settings()
            .await
            .ok()
            .flatten()
            .map(|settings| settings.read_receipts)
            .unwrap_or(true);
        let params = MessagesQueryParams::from(..).limit(25);
        if let Ok(iter) = manager.store().messages(&thread, params).await {
            let mut read_sync_entries = Vec::new();
            let mut by_sender: HashMap<ServiceId, Vec<u64>> = HashMap::new();
            let mut newest_ts = previous_watermark;
            let now = now_millis();

            for content in iter.flatten() {
                let Some(extracted) =
                    extract_display_message_in_thread(&content, Some(own_aci), Some(&thread))
                else {
                    continue;
                };
                if extracted.is_deleted || extracted.is_outgoing {
                    continue;
                }
                if extracted.expires_in_seconds > 0 && now > 0 {
                    let exp = now.saturating_add(u64::from(extracted.expires_in_seconds) * 1000);
                    inner.lock().unwrap().meta.schedule_expiration(
                        thread_id,
                        extracted.timestamp,
                        exp,
                    );
                }
                if extracted.timestamp <= previous_watermark {
                    continue;
                }
                newest_ts = newest_ts.max(extracted.timestamp);
                let sender = content.metadata.sender;
                read_sync_entries.push(sync_message::Read {
                    sender_aci: Some(sender.service_id_string()),
                    sender_aci_binary: Some(sender.service_id_binary()),
                    timestamp: Some(extracted.timestamp),
                });
                by_sender
                    .entry(sender)
                    .or_default()
                    .push(extracted.timestamp);
            }

            if newest_ts > previous_watermark {
                inner
                    .lock()
                    .unwrap()
                    .meta
                    .read_watermarks
                    .insert(thread_id.to_owned(), newest_ts);
            }

            if !read_sync_entries.is_empty() && now > 0 {
                let sync_read = ContentBody::SynchronizeMessage(SyncMessage {
                    read: read_sync_entries,
                    ..Default::default()
                });
                let _ = manager.send_message(own_aci, sync_read, now).await;

                if send_peer_read_receipts {
                    for (sender, timestamps) in by_sender {
                        let receipt = ContentBody::ReceiptMessage(ReceiptMessage {
                            r#type: Some(receipt_message::Type::Read.into()),
                            timestamp: timestamps,
                        });
                        let _ = manager.send_message(sender, receipt, now).await;
                    }
                }
            }
        }
    }

    persist_meta(&app, &inner);
    sync_tauridium_unread(&app, &inner);
    Ok(())
}

fn conversation_identifier_for(thread: &Thread) -> ConversationIdentifier {
    match thread {
        Thread::Contact(sid) => ConversationIdentifier {
            identifier: Some(conversation_identifier::Identifier::ThreadServiceIdBinary(
                sid.service_id_binary(),
            )),
        },
        Thread::Group(master_key) => {
            let secret =
                GroupSecretParams::derive_from_master_key(GroupMasterKey::new(*master_key));
            let group_id = secret.get_public_params().get_group_identifier().to_vec();
            ConversationIdentifier {
                identifier: Some(conversation_identifier::Identifier::ThreadGroupId(group_id)),
            }
        }
    }
}

async fn handle_delete_message(
    app: AppHandle,
    inner: Arc<Mutex<SignalInner>>,
    thread_id: &str,
    timestamp: u64,
    for_everyone: bool,
) -> Result<(), String> {
    let mut manager = require_manager(&inner)?;
    let thread = parse_thread_id(thread_id)?;
    let own_aci: ServiceId = manager.registration_data().service_ids.aci().into();
    let existing = manager
        .store()
        .message(&thread, timestamp)
        .await
        .map_err(|error| format!("Unable to load Signal message for deletion: {error}"))?;

    if for_everyone {
        let Some(mut msg) = existing else {
            return Err("Signal message not found".to_string());
        };
        let is_own = msg.metadata.sender == own_aci
            || matches!(
                &msg.body,
                ContentBody::SynchronizeMessage(SyncMessage {
                    content: Some(SyncContent::Sent(_)),
                    ..
                })
            );
        if !is_own {
            return Err("Only your own messages can be deleted for everyone".to_string());
        }

        let now = now_millis();
        let delete_dm = DataMessage {
            delete: Some(data_message::Delete {
                target_sent_timestamp: Some(timestamp),
            }),
            timestamp: Some(now),
            ..Default::default()
        };
        match &thread {
            Thread::Contact(service_id) => {
                manager
                    .send_message(*service_id, delete_dm, now)
                    .await
                    .map_err(|error| {
                        format!("Unable to delete Signal message for everyone: {error}")
                    })?;
            }
            Thread::Group(master_key) => {
                manager
                    .send_message_to_group(master_key, delete_dm, now)
                    .await
                    .map_err(|error| {
                        format!("Unable to delete Signal group message for everyone: {error}")
                    })?;
            }
        }

        // Ensure the tombstone exists locally even if `presage` didn't already rewrite it.
        msg.metadata.sender = Aci::from(Uuid::nil()).into();
        msg.body = ContentBody::NullMessage(NullMessage::default());
        let _ = manager.store().save_message(&thread, msg).await;

        {
            let mut guard = inner.lock().unwrap();
            guard.meta.mark_deleted_by_me(thread_id, timestamp);
            guard.latest_cache.remove(thread_id);
        }
        delete_cached_message_files(&app, thread_id, timestamp);
        persist_meta(&app, &inner);
        emit_to_main(
            &app,
            EVENT_MESSAGE_DELETED,
            &SignalMessageDeletedEvent {
                thread_id: thread_id.to_owned(),
                timestamp,
                deleted_by_me: true,
                hard_delete: false,
            },
        );
        emit_to_main(&app, EVENT_THREADS_UPDATED, &serde_json::json!({}));
        return Ok(());
    }

    // Delete for me: sync `DeleteForMe` to our own devices and remove from local SQLite store.
    if let Some(ref existing_msg) = existing {
        let sender = existing_msg.metadata.sender;
        if sender != ServiceId::from(Aci::from(Uuid::nil())) {
            let now = now_millis();
            let sync_delete = ContentBody::SynchronizeMessage(SyncMessage {
                content: Some(SyncContent::DeleteForMe(DeleteForMe {
                    message_deletes: vec![delete_for_me::MessageDeletes {
                        conversation: Some(conversation_identifier_for(&thread)),
                        messages: vec![AddressableMessage {
                            author: Some(addressable_message::Author::AuthorServiceIdBinary(
                                sender.service_id_binary(),
                            )),
                            sent_timestamp: Some(timestamp),
                        }],
                    }],
                    ..Default::default()
                })),
                ..Default::default()
            });
            let _ = manager.send_message(own_aci, sync_delete, now).await;
        }
    }

    let mut store = manager.store().clone();
    let _ = store.delete_message(&thread, timestamp).await;
    delete_cached_message_files(&app, thread_id, timestamp);
    {
        let mut guard = inner.lock().unwrap();
        guard.meta.purge_message_records(thread_id, timestamp);
        guard.latest_cache.remove(thread_id);
    }
    persist_meta(&app, &inner);
    emit_to_main(
        &app,
        EVENT_MESSAGE_DELETED,
        &SignalMessageDeletedEvent {
            thread_id: thread_id.to_owned(),
            timestamp,
            deleted_by_me: true,
            hard_delete: true,
        },
    );
    emit_to_main(&app, EVENT_THREADS_UPDATED, &serde_json::json!({}));
    Ok(())
}

async fn handle_edit_message(
    app: AppHandle,
    inner: Arc<Mutex<SignalInner>>,
    thread_id: &str,
    target_timestamp: u64,
    body: String,
    body_ranges_input: Vec<SendBodyRangeInput>,
) -> Result<SignalMessageEditedEvent, String> {
    let trimmed = body.trim().to_string();
    if trimmed.is_empty() {
        return Err("Edited message cannot be empty".to_string());
    }

    let mut manager = require_manager(&inner)?;
    let thread = parse_thread_id(thread_id)?;
    let own_aci: ServiceId = manager.registration_data().service_ids.aci().into();
    let original = manager
        .store()
        .message(&thread, target_timestamp)
        .await
        .map_err(|error| format!("Unable to load Signal message for edit: {error}"))?
        .ok_or_else(|| "Original Signal message not found".to_string())?;
    let (orig_dm, is_sync_sent) = extract_data_message(&original)
        .ok_or_else(|| "This Signal message cannot be edited".to_string())?;
    if !is_sync_sent && original.metadata.sender != own_aci {
        return Err("Only your own messages can be edited".to_string());
    }

    let now = now_millis();
    let proto_ranges = build_proto_body_ranges(&body_ranges_input);
    let mut edited_dm = orig_dm.clone();
    edited_dm.body = Some(trimmed.clone());
    edited_dm.body_ranges = proto_ranges.clone();
    edited_dm.timestamp = Some(now);
    edited_dm.reaction = None;
    edited_dm.delete = None;

    if let Thread::Group(master_key) = &thread {
        let revision = manager
            .store()
            .group(*master_key)
            .await
            .ok()
            .flatten()
            .map(|g| g.revision)
            .unwrap_or(0);
        edited_dm.group_v2 = Some(GroupContextV2 {
            master_key: Some(master_key.to_vec()),
            revision: Some(revision),
            group_change: None,
        });
    }

    let edit_body = ContentBody::EditMessage(EditMessage {
        target_sent_timestamp: Some(target_timestamp),
        data_message: Some(edited_dm),
    });

    match &thread {
        Thread::Contact(service_id) => {
            manager
                .send_message(*service_id, edit_body, now)
                .await
                .map_err(|error| format!("Unable to send Signal message edit: {error}"))?;
        }
        Thread::Group(master_key) => {
            manager
                .send_message_to_group(master_key, edit_body, now)
                .await
                .map_err(|error| format!("Unable to send Signal group edit: {error}"))?;
        }
    }

    let mut resolved_ranges = map_body_ranges(&proto_ranges);
    resolve_body_ranges_names(&manager, &mut resolved_ranges).await;

    let stored = StoredMessageEdit {
        edit_timestamp: now,
        body: trimmed.clone(),
        body_ranges: resolved_ranges.clone(),
    };
    {
        let mut guard = inner.lock().unwrap();
        guard.meta.apply_edit(thread_id, target_timestamp, stored);
        guard.latest_cache.remove(thread_id);
    }
    persist_meta(&app, &inner);

    let event = SignalMessageEditedEvent {
        thread_id: thread_id.to_owned(),
        target_timestamp,
        body: trimmed,
        body_ranges: resolved_ranges,
    };
    emit_to_main(&app, EVENT_MESSAGE_EDITED, &event);
    emit_to_main(&app, EVENT_THREADS_UPDATED, &serde_json::json!({}));
    Ok(event)
}

async fn handle_send_typing(
    inner: Arc<Mutex<SignalInner>>,
    thread_id: &str,
    started: bool,
) -> Result<(), String> {
    let mut manager = require_manager(&inner)?;
    if !manager.settings().typing_indicators {
        return Ok(());
    }
    let thread = parse_thread_id(thread_id)?;
    let own_aci: ServiceId = manager.registration_data().service_ids.aci().into();
    if matches!(&thread, Thread::Contact(sid) if *sid == own_aci) {
        return Ok(());
    }
    let now = now_millis();
    let action = if started {
        typing_message::Action::Started
    } else {
        typing_message::Action::Stopped
    };
    match &thread {
        Thread::Contact(service_id) => {
            let msg = TypingMessage {
                timestamp: Some(now),
                action: Some(action.into()),
                group_id: None,
            };
            let _ = manager.send_message(*service_id, msg, now).await;
        }
        Thread::Group(master_key) => {
            let params =
                GroupSecretParams::derive_from_master_key(GroupMasterKey::new(*master_key));
            let group_id = params.get_public_params().get_group_identifier().to_vec();
            let msg = TypingMessage {
                timestamp: Some(now),
                action: Some(action.into()),
                group_id: Some(group_id),
            };
            let _ = manager.send_message_to_group(master_key, msg, now).await;
        }
    }
    Ok(())
}

async fn handle_search_messages(
    inner: Arc<Mutex<SignalInner>>,
    query: &str,
    thread_id_filter: Option<String>,
    limit: usize,
) -> Result<Vec<SignalSearchResult>, String> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return Ok(Vec::new());
    }
    let max_results = limit.clamp(1, 100);
    let manager = require_manager(&inner)?;
    let store = manager.store();
    let own_aci = ServiceId::from(manager.registration_data().service_ids.aci());
    let own_id = Some(own_aci);
    let (meta_edits, blocked) = {
        let guard = inner.lock().unwrap();
        (guard.meta.edits.clone(), guard.blocked.clone())
    };

    let mut contact_names = HashMap::new();
    contact_names.insert(own_aci.service_id_string(), "You".to_string());
    let mut candidate_threads: Vec<(Thread, String, String)> = Vec::new();
    if let Some(ref tid) = thread_id_filter {
        let thread = parse_thread_id(tid)?;
        let title = resolve_thread_title(&manager, &thread).await;
        candidate_threads.push((thread, tid.clone(), title));
    } else {
        let mut seen = HashSet::new();
        if let Ok(contacts) = store.contacts().await {
            for contact in contacts.flatten() {
                let sid = ServiceId::from(Aci::from(contact.uuid));
                let name = resolve_contact_name(store, &contact)
                    .await
                    .unwrap_or_else(|| sid.service_id_string());
                contact_names.insert(sid.service_id_string(), name.clone());
                let thread = Thread::Contact(sid);
                let tid = encode_thread_id(&thread);
                if seen.insert(tid.clone()) && !blocked.contains(&tid) {
                    let title = if sid == own_aci {
                        "Note to Self".to_string()
                    } else {
                        name
                    };
                    candidate_threads.push((thread, tid, title));
                }
            }
        }
        let self_thread = Thread::Contact(own_aci);
        let self_tid = encode_thread_id(&self_thread);
        if seen.insert(self_tid.clone()) {
            candidate_threads.push((self_thread, self_tid, "Note to Self".to_string()));
        }
        if let Ok(groups) = store.groups().await {
            for (master_key, group) in groups.flatten() {
                let thread = Thread::Group(master_key);
                let tid = encode_thread_id(&thread);
                if seen.insert(tid.clone()) && !blocked.contains(&tid) {
                    let title = if group.title.trim().is_empty() {
                        "Group".to_string()
                    } else {
                        group.title
                    };
                    candidate_threads.push((thread, tid, title));
                }
            }
        }
    }

    if thread_id_filter.is_some() {
        if let Ok(contacts) = store.contacts().await {
            for contact in contacts.flatten() {
                let sid = ServiceId::from(Aci::from(contact.uuid));
                let name = resolve_contact_name(store, &contact)
                    .await
                    .unwrap_or_else(|| sid.service_id_string());
                contact_names.insert(sid.service_id_string(), name);
            }
        }
    }

    let per_thread_scan: u64 = if thread_id_filter.is_some() {
        1000
    } else {
        200
    };
    let mut results = Vec::new();
    for (thread, tid, thread_title) in candidate_threads {
        let Ok(iter) = store
            .messages(
                &thread,
                MessagesQueryParams {
                    range: ..,
                    limit: Some(per_thread_scan),
                    order: MessageIterationOrder::TimestampDescending,
                },
            )
            .await
        else {
            continue;
        };
        let thread_edits = meta_edits.get(&tid);
        for content in iter.flatten() {
            let Some(extracted) =
                extract_display_message_in_thread(&content, own_id, Some(&thread))
            else {
                continue;
            };
            if extracted.is_deleted {
                continue;
            }
            let effective_body = thread_edits
                .and_then(|map| map.get(&extracted.timestamp))
                .map(|e| e.body.as_str())
                .unwrap_or(&extracted.body);
            if effective_body.is_empty() || !effective_body.to_lowercase().contains(&needle) {
                continue;
            }
            let sender_name = if extracted.is_outgoing {
                "You".to_string()
            } else {
                contact_names
                    .get(&extracted.sender_id)
                    .cloned()
                    .unwrap_or_else(|| extracted.sender_id.clone())
            };
            results.push(SignalSearchResult {
                thread_id: tid.clone(),
                thread_title: thread_title.clone(),
                timestamp: extracted.timestamp,
                sender_name,
                body: effective_body.to_owned(),
                is_outgoing: extracted.is_outgoing,
            });
            if results.len() >= max_results * 2 {
                break;
            }
        }
    }

    results.sort_by_key(|item| std::cmp::Reverse(item.timestamp));
    results.truncate(max_results);
    Ok(results)
}

async fn handle_update_thread_state(
    app: AppHandle,
    inner: Arc<Mutex<SignalInner>>,
    args: UpdateThreadStateArgs,
) -> Result<(), String> {
    let mut manager = require_manager(&inner)?;
    let thread = parse_thread_id(&args.thread_id)?;

    if let Some(blocked_flag) = args.blocked {
        let mut store = manager.store().clone();
        store
            .set_blocked(&thread, blocked_flag)
            .await
            .map_err(|error| format!("Unable to update Signal block status: {error}"))?;

        let all_blocked = load_blocked_thread_ids(manager.store()).await;
        let mut numbers = Vec::new();
        let mut acis = Vec::new();
        let mut acis_binary = Vec::new();
        let mut group_ids = Vec::new();
        if let Ok(blocked_threads) = manager.store().blocked().await {
            for bt in blocked_threads {
                match bt {
                    Thread::Contact(sid) => {
                        acis.push(sid.service_id_string());
                        acis_binary.push(sid.service_id_binary());
                        if let Ok(Some(c)) = manager.store().contact_by_id(&sid).await {
                            if let Some(phone) = c.phone_number {
                                numbers.push(phone.to_string());
                            }
                        }
                    }
                    Thread::Group(master_key) => {
                        let params = GroupSecretParams::derive_from_master_key(
                            GroupMasterKey::new(master_key),
                        );
                        group_ids.push(params.get_public_params().get_group_identifier().to_vec());
                    }
                }
            }
        }
        let own_aci: ServiceId = manager.registration_data().service_ids.aci().into();
        let sync_blocked = ContentBody::SynchronizeMessage(SyncMessage {
            content: Some(SyncContent::Blocked(SyncBlocked {
                numbers,
                acis,
                acis_binary,
                group_ids,
            })),
            ..Default::default()
        });
        let _ = manager
            .send_message(own_aci, sync_blocked, now_millis())
            .await;

        inner.lock().unwrap().blocked = all_blocked;
    }

    let now_ms = now_millis();
    let effective_muted_until = if let Some(until) = args.muted_until {
        Some(until)
    } else {
        args.muted.map(|muted| if muted { u64::MAX } else { 0 })
    };
    let should_sync_storage =
        args.pinned.is_some() || args.archived.is_some() || effective_muted_until.is_some();

    {
        let mut guard = inner.lock().unwrap();
        if let Some(pinned) = args.pinned {
            guard.meta.set_pinned(&args.thread_id, pinned);
        }
        if let Some(archived) = args.archived {
            if archived {
                guard.meta.archived.insert(args.thread_id.clone());
                guard.meta.pinned_order.remove(&args.thread_id);
            } else {
                guard.meta.archived.remove(&args.thread_id);
            }
        }
        if let Some(until) = effective_muted_until {
            guard.meta.set_muted_until(&args.thread_id, until, now_ms);
        }
    }

    if should_sync_storage {
        let update = ThreadStorageUpdate {
            thread_id: args.thread_id.clone(),
            pinned: args.pinned,
            archived: args.archived,
            muted_until: effective_muted_until,
            marked_unread: None,
            whitelisted: None,
        };
        if let Err(error) =
            apply_storage_mutation(&mut manager, StorageMutation::Thread(update)).await
        {
            eprintln!("Signal thread state storage sync failed: {error}");
        }
    }

    persist_meta(&app, &inner);
    sync_tauridium_unread(&app, &inner);
    emit_to_main(&app, EVENT_THREADS_UPDATED, &serde_json::json!({}));
    Ok(())
}

async fn handle_set_expire_timer(
    app: AppHandle,
    inner: Arc<Mutex<SignalInner>>,
    thread_id: &str,
    seconds: u32,
) -> Result<u32, String> {
    let mut manager = require_manager(&inner)?;
    let thread = parse_thread_id(thread_id)?;

    match &thread {
        Thread::Contact(service_id) => {
            let now = now_millis();
            let dm = DataMessage {
                flags: Some(DataMessageFlags::ExpirationTimerUpdate as u32),
                expire_timer: Some(seconds),
                timestamp: Some(now),
                ..Default::default()
            };
            manager
                .send_message(*service_id, dm, now)
                .await
                .map_err(|error| format!("Unable to update disappearing message timer: {error}"))?;
        }
        Thread::Group(master_key) => {
            let known_ann = inner
                .lock()
                .unwrap()
                .meta
                .group_announcements_only
                .contains(thread_id);
            let spec = groups::GroupUpdateSpec {
                expire_timer: Some(seconds),
                ..Default::default()
            };
            groups::modify_group(&mut manager, *master_key, spec, known_ann).await?;
        }
    }

    emit_to_main(&app, EVENT_THREADS_UPDATED, &serde_json::json!({}));
    Ok(seconds)
}

async fn handle_mark_view_once_viewed(
    app: AppHandle,
    inner: Arc<Mutex<SignalInner>>,
    thread_id: &str,
    timestamp: u64,
) -> Result<(), String> {
    let mut manager = require_manager(&inner)?;
    let thread = parse_thread_id(thread_id)?;
    let changed = inner
        .lock()
        .unwrap()
        .meta
        .mark_viewed_once(thread_id, timestamp);
    delete_cached_message_files(&app, thread_id, timestamp);
    if changed {
        persist_meta(&app, &inner);
    }

    if let Ok(Some(content)) = manager.store().message(&thread, timestamp).await {
        let own_aci: ServiceId = manager.registration_data().service_ids.aci().into();
        let sender = content.metadata.sender;
        if sender != own_aci && sender != ServiceId::from(Aci::from(Uuid::nil())) {
            let now = now_millis();
            let receipt = ContentBody::ReceiptMessage(ReceiptMessage {
                r#type: Some(receipt_message::Type::Viewed.into()),
                timestamp: vec![timestamp],
            });
            let _ = manager.send_message(sender, receipt, now).await;
            let sync_viewed = ContentBody::SynchronizeMessage(SyncMessage {
                viewed: vec![sync_message::Viewed {
                    sender_aci: Some(sender.service_id_string()),
                    sender_aci_binary: Some(sender.service_id_binary()),
                    timestamp: Some(timestamp),
                }],
                ..Default::default()
            });
            let _ = manager.send_message(own_aci, sync_viewed, now).await;
        }
    }

    Ok(())
}

fn special_media_cache_path(
    app: &AppHandle,
    thread_id: &str,
    timestamp: u64,
    kind: &str,
) -> Option<PathBuf> {
    let dir = signal_dir(app).ok()?.join("cache");
    let digest = Sha256::digest(format!("{thread_id}:{timestamp}:{kind}").as_bytes());
    let key = encode_hex(&digest[..12]);
    Some(dir.join(format!("special_{key}.bin")))
}

async fn handle_get_special_media(
    app: AppHandle,
    inner: Arc<Mutex<SignalInner>>,
    thread_id: &str,
    timestamp: u64,
    kind: &str,
) -> Result<SignalAttachmentData, String> {
    let manager = require_manager(&inner)?;
    let thread = parse_thread_id(thread_id)?;
    let content = manager
        .store()
        .message(&thread, timestamp)
        .await
        .map_err(|error| format!("Unable to load Signal message media: {error}"))?
        .ok_or_else(|| "Signal message not found".to_string())?;
    let (dm, _) = extract_data_message(&content)
        .ok_or_else(|| "Message does not contain special media".to_string())?;

    let pointer = if kind == "sticker" {
        dm.sticker
            .as_ref()
            .and_then(|s| s.data.clone())
            .ok_or_else(|| "Sticker data not found".to_string())?
    } else if let Some(idx_str) = kind.strip_prefix("preview:") {
        let idx: usize = idx_str
            .parse()
            .map_err(|_| "Invalid preview media index".to_string())?;
        dm.preview
            .get(idx)
            .and_then(|p| p.image.clone())
            .ok_or_else(|| "Link preview image not found".to_string())?
    } else {
        return Err(format!("Unsupported media kind: {kind}"));
    };

    let content_type = pointer
        .content_type
        .clone()
        .unwrap_or_else(|| "image/webp".to_string());
    let file_name = pointer.file_name.clone();
    let cache_path = special_media_cache_path(&app, thread_id, timestamp, kind);

    if let Some(path) = cache_path.clone() {
        if let Some(data) = tokio::task::spawn_blocking(move || std::fs::read(path).ok())
            .await
            .ok()
            .flatten()
            .filter(|d| !d.is_empty())
        {
            return Ok(SignalAttachmentData {
                content_type,
                file_name,
                data_base64: base64::engine::general_purpose::STANDARD.encode(&data),
            });
        }
    }

    let bytes = download_attachment_pointer(&manager, &pointer).await?;
    if bytes.len() <= MAX_CACHED_ATTACHMENT_BYTES {
        if let Some(save_path) = cache_path {
            let to_save = bytes.clone();
            tokio::task::spawn_blocking(move || {
                if let Some(parent) = save_path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let _ = std::fs::write(&save_path, &to_save);
            });
        }
    }

    Ok(SignalAttachmentData {
        content_type,
        file_name,
        data_base64: base64::engine::general_purpose::STANDARD.encode(&bytes),
    })
}

async fn handle_forward_message(
    app: AppHandle,
    inner: Arc<Mutex<SignalInner>>,
    from_thread_id: &str,
    timestamp: u64,
    to_thread_id: &str,
) -> Result<SignalMessage, String> {
    let manager = require_manager(&inner)?;
    let from_thread = parse_thread_id(from_thread_id)?;
    let content = manager
        .store()
        .message(&from_thread, timestamp)
        .await
        .map_err(|error| format!("Unable to load Signal message to forward: {error}"))?
        .ok_or_else(|| "Signal message not found".to_string())?;
    let (dm, _) = extract_data_message(&content)
        .ok_or_else(|| "This message cannot be forwarded".to_string())?;
    if dm.is_view_once.unwrap_or(false) {
        return Err("View-once messages cannot be forwarded".to_string());
    }

    let edited_body = inner
        .lock()
        .unwrap()
        .meta
        .edits
        .get(from_thread_id)
        .and_then(|map| map.get(&timestamp))
        .map(|e| e.body.clone());
    let body = edited_body
        .or_else(|| dm.body.clone())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let mapped_atts = map_attachments(&dm.attachments);
    if mapped_atts.is_empty() {
        let text =
            body.ok_or_else(|| "Message has no text or attachments to forward".to_string())?;
        return handle_send_message(app, inner, to_thread_id, text, None, Vec::new(), false).await;
    }

    let mut inputs = Vec::with_capacity(mapped_atts.len());
    for att in mapped_atts {
        let data = handle_get_attachment(
            app.clone(),
            Arc::clone(&inner),
            from_thread_id,
            timestamp,
            att.index,
        )
        .await?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(data.data_base64.trim())
            .map_err(|error| format!("Unable to decode attachment for forwarding: {error}"))?;
        inputs.push(AttachmentInput {
            file_path: None,
            file_name: data.file_name.or(att.file_name),
            content_type: Some(data.content_type),
            data_base64: None,
            is_gif: att.is_gif,
            is_voice_note: att.is_voice_note,
            raw_bytes: Some(bytes),
        });
    }

    handle_send_attachment(
        app,
        inner,
        SendAttachmentArgs {
            thread_id: to_thread_id.to_owned(),
            body,
            attachments: inputs,
            quote: None,
            body_ranges: Vec::new(),
            is_view_once: false,
        },
    )
    .await
}

async fn handle_get_group_info(
    inner: Arc<Mutex<SignalInner>>,
    thread_id: &str,
) -> Result<SignalGroupInfo, String> {
    let manager = require_manager(&inner)?;
    let Thread::Group(master_key) = parse_thread_id(thread_id)? else {
        return Err("Selected conversation is not a group".to_string());
    };
    let ann_only = inner
        .lock()
        .unwrap()
        .meta
        .group_announcements_only
        .contains(thread_id);
    groups::get_group_info(&manager, master_key, ann_only).await
}

async fn handle_create_group(
    app: AppHandle,
    inner: Arc<Mutex<SignalInner>>,
    title: String,
    member_ids: Vec<String>,
) -> Result<SignalThreadSummary, String> {
    let mut manager = require_manager(&inner)?;
    let summary = groups::create_group(&mut manager, title, member_ids).await?;
    inner.lock().unwrap().latest_cache.clear();
    emit_to_main(&app, EVENT_THREADS_UPDATED, &serde_json::json!({}));
    Ok(summary)
}

async fn handle_update_group(
    app: AppHandle,
    inner: Arc<Mutex<SignalInner>>,
    args: UpdateGroupArgs,
) -> Result<SignalGroupInfo, String> {
    let mut manager = require_manager(&inner)?;
    let Thread::Group(master_key) = parse_thread_id(&args.thread_id)? else {
        return Err("Selected conversation is not a group".to_string());
    };
    let known_ann = inner
        .lock()
        .unwrap()
        .meta
        .group_announcements_only
        .contains(&args.thread_id);
    let spec = groups::GroupUpdateSpec {
        title: args.title,
        description: args.description,
        add_member_ids: args.add_member_ids,
        remove_member_ids: args.remove_member_ids,
        expire_timer: args.expire_timer,
        role_changes: args
            .role_changes
            .into_iter()
            .map(|r| (r.member_id, r.role))
            .collect(),
        avatar_file_path: args.avatar_file_path,
        clear_avatar: args.clear_avatar,
        invite_link_mode: args.invite_link_mode,
        reset_invite_link: args.reset_invite_link,
        attributes_access: args.attributes_access,
        members_access: args.members_access,
        announcements_only: args.announcements_only,
        approve_requesting_ids: args.approve_requesting_ids,
        reject_requesting_ids: args.reject_requesting_ids,
    };
    let info = groups::modify_group(&mut manager, master_key, spec, known_ann).await?;
    {
        let mut guard = inner.lock().unwrap();
        if info.announcements_only {
            guard
                .meta
                .group_announcements_only
                .insert(args.thread_id.clone());
        } else {
            guard.meta.group_announcements_only.remove(&args.thread_id);
        }
    }
    persist_meta(&app, &inner);
    emit_to_main(&app, EVENT_THREADS_UPDATED, &serde_json::json!({}));
    Ok(info)
}

async fn handle_leave_group(
    app: AppHandle,
    inner: Arc<Mutex<SignalInner>>,
    thread_id: &str,
) -> Result<(), String> {
    let mut manager = require_manager(&inner)?;
    let Thread::Group(master_key) = parse_thread_id(thread_id)? else {
        return Err("Selected conversation is not a group".to_string());
    };
    groups::leave_group(&mut manager, master_key).await?;
    {
        let mut guard = inner.lock().unwrap();
        guard.meta.pinned_order.remove(thread_id);
        guard.meta.unread_counts.remove(thread_id);
        guard.meta.marked_unread.remove(thread_id);
        guard.latest_cache.remove(thread_id);
    }
    persist_meta(&app, &inner);
    sync_tauridium_unread(&app, &inner);
    emit_to_main(&app, EVENT_THREADS_UPDATED, &serde_json::json!({}));
    Ok(())
}

async fn handle_mutate_folders(
    app: AppHandle,
    inner: Arc<Mutex<SignalInner>>,
    mutation: FolderMutation,
) -> Result<Vec<SignalChatFolder>, String> {
    let mut manager = require_manager(&inner)?;
    let folders = mutate_storage_folders(&mut manager, mutation).await?;
    {
        let mut guard = inner.lock().unwrap();
        guard.meta.folders = folders.clone();
    }
    persist_meta(&app, &inner);
    emit_to_main(&app, EVENT_FOLDERS_UPDATED, &folders);
    Ok(folders)
}

async fn handle_save_folder(
    app: AppHandle,
    inner: Arc<Mutex<SignalInner>>,
    args: SaveFolderArgs,
) -> Result<Vec<SignalChatFolder>, String> {
    handle_mutate_folders(
        app,
        inner,
        FolderMutation::Save(SaveFolderInput {
            id: args.id,
            name: args.name,
            show_only_unread: args.show_only_unread,
            show_muted_chats: args.show_muted_chats,
            include_all_individual_chats: args.include_all_individual_chats,
            include_all_group_chats: args.include_all_group_chats,
            included_thread_ids: args.included_thread_ids,
            excluded_thread_ids: args.excluded_thread_ids,
        }),
    )
    .await
}

async fn handle_delete_folder(
    app: AppHandle,
    inner: Arc<Mutex<SignalInner>>,
    id: String,
) -> Result<Vec<SignalChatFolder>, String> {
    handle_mutate_folders(
        app,
        inner,
        FolderMutation::Delete {
            id,
            now_ms: now_millis(),
        },
    )
    .await
}

async fn handle_reorder_folders(
    app: AppHandle,
    inner: Arc<Mutex<SignalInner>>,
    ordered_ids: Vec<String>,
) -> Result<Vec<SignalChatFolder>, String> {
    handle_mutate_folders(app, inner, FolderMutation::Reorder(ordered_ids)).await
}

async fn handle_sync_contacts(
    app: AppHandle,
    inner: Arc<Mutex<SignalInner>>,
) -> Result<(), String> {
    let mut manager = require_manager(&inner)?;
    inner.lock().unwrap().latest_cache.clear();
    run_metadata_and_profile_sync(&app, &inner, &mut manager, true).await;
    Ok(())
}

async fn handle_unlink(app: AppHandle, inner: Arc<Mutex<SignalInner>>) -> Result<(), String> {
    let previous_manager = {
        let mut guard = inner.lock().unwrap();
        guard.generation = guard.generation.wrapping_add(1);
        if let Some(tx) = guard.shutdown_tx.take() {
            let _ = tx.send(true);
        }
        guard.device_name = None;
        guard.error = None;
        guard.meta = SignalMeta::default();
        guard.blocked.clear();
        guard.latest_cache.clear();
        guard.backfill_waiters.clear();
        guard.status = SignalConnectionStatus::Unlinked;
        guard.manager.take()
    };

    if let Some(manager) = previous_manager {
        let _ = manager.unlink_self().await;
        let _ = manager.store().close().await;
    }

    if let Ok(dir) = signal_dir(&app) {
        let _ = tokio::task::spawn_blocking(move || {
            for suffix in [
                "signal.db",
                "signal.db-wal",
                "signal.db-shm",
                "meta.json",
                "transfer.tmp",
            ] {
                let file = dir.join(suffix);
                if file.exists() {
                    let _ = std::fs::remove_file(&file);
                }
            }
            let cache_dir = dir.join("cache");
            if cache_dir.exists() {
                let _ = std::fs::remove_dir_all(&cache_dir);
            }
        })
        .await;
    }

    sync_tauridium_unread(&app, &inner);
    emit_to_main(&app, EVENT_FOLDERS_UPDATED, &Vec::<SignalChatFolder>::new());
    emit_to_main(
        &app,
        EVENT_STATUS_CHANGED,
        &SignalStatusChangedEvent {
            status: SignalConnectionStatus::Unlinked,
            error: None,
        },
    );
    Ok(())
}

async fn request_worker<T>(
    app: AppHandle,
    state: &State<'_, SignalState>,
    make_cmd: impl FnOnce(oneshot::Sender<Result<T, String>>) -> WorkerCommand,
) -> Result<T, String> {
    let (reply_tx, reply_rx) = oneshot::channel();
    state
        .ensure_worker(app)
        .send(make_cmd(reply_tx))
        .map_err(|_| "Signal worker is unavailable".to_string())?;
    reply_rx
        .await
        .map_err(|_| "Signal worker closed unexpectedly".to_string())?
}

#[tauri::command]
pub(crate) fn signal_get_status(state: State<'_, SignalState>) -> SignalStatusResponse {
    state.status_snapshot()
}

#[tauri::command]
pub(crate) async fn signal_start_linking(
    app: AppHandle,
    state: State<'_, SignalState>,
    device_name: String,
) -> Result<(), String> {
    request_worker(app, &state, |reply| WorkerCommand::StartLinking {
        device_name,
        reply,
    })
    .await
}

#[tauri::command]
pub(crate) async fn signal_list_threads(
    app: AppHandle,
    state: State<'_, SignalState>,
) -> Result<Vec<SignalThreadSummary>, String> {
    request_worker(app, &state, |reply| WorkerCommand::ListThreads { reply }).await
}

#[tauri::command]
pub(crate) async fn signal_get_messages(
    app: AppHandle,
    state: State<'_, SignalState>,
    thread_id: String,
    limit: usize,
    before_timestamp: Option<u64>,
) -> Result<Vec<SignalMessage>, String> {
    request_worker(app, &state, |reply| WorkerCommand::GetMessages {
        thread_id,
        limit,
        before_timestamp,
        reply,
    })
    .await
}

#[tauri::command]
pub(crate) async fn signal_send_message(
    app: AppHandle,
    state: State<'_, SignalState>,
    thread_id: String,
    body: String,
    quote: Option<SendQuoteInput>,
    body_ranges: Option<Vec<SendBodyRangeInput>>,
    skip_link_preview: Option<bool>,
) -> Result<SignalMessage, String> {
    request_worker(app, &state, |reply| WorkerCommand::SendMessage {
        thread_id,
        body,
        quote,
        body_ranges: body_ranges.unwrap_or_default(),
        skip_link_preview: skip_link_preview.unwrap_or(false),
        reply,
    })
    .await
}

#[tauri::command]
pub(crate) async fn signal_send_attachment(
    app: AppHandle,
    state: State<'_, SignalState>,
    payload: SendAttachmentArgs,
) -> Result<SignalMessage, String> {
    request_worker(app, &state, |reply| WorkerCommand::SendAttachment {
        args: payload,
        reply,
    })
    .await
}

#[tauri::command]
pub(crate) async fn signal_send_reaction(
    app: AppHandle,
    state: State<'_, SignalState>,
    payload: SendReactionArgs,
) -> Result<Vec<SignalReaction>, String> {
    request_worker(app, &state, |reply| WorkerCommand::SendReaction {
        args: payload,
        reply,
    })
    .await
}

#[tauri::command]
pub(crate) async fn signal_delete_message(
    app: AppHandle,
    state: State<'_, SignalState>,
    thread_id: String,
    timestamp: u64,
    for_everyone: bool,
) -> Result<(), String> {
    request_worker(app, &state, |reply| WorkerCommand::DeleteMessage {
        thread_id,
        timestamp,
        for_everyone,
        reply,
    })
    .await
}

#[tauri::command]
pub(crate) async fn signal_edit_message(
    app: AppHandle,
    state: State<'_, SignalState>,
    thread_id: String,
    target_timestamp: u64,
    body: String,
    body_ranges: Option<Vec<SendBodyRangeInput>>,
) -> Result<SignalMessageEditedEvent, String> {
    request_worker(app, &state, |reply| WorkerCommand::EditMessage {
        thread_id,
        target_timestamp,
        body,
        body_ranges: body_ranges.unwrap_or_default(),
        reply,
    })
    .await
}

#[tauri::command]
pub(crate) async fn signal_send_typing(
    app: AppHandle,
    state: State<'_, SignalState>,
    thread_id: String,
    started: bool,
) -> Result<(), String> {
    request_worker(app, &state, |reply| WorkerCommand::SendTyping {
        thread_id,
        started,
        reply,
    })
    .await
}

#[tauri::command]
pub(crate) async fn signal_search_messages(
    app: AppHandle,
    state: State<'_, SignalState>,
    query: String,
    thread_id: Option<String>,
    limit: Option<usize>,
) -> Result<Vec<SignalSearchResult>, String> {
    request_worker(app, &state, |reply| WorkerCommand::SearchMessages {
        query,
        thread_id,
        limit: limit.unwrap_or(40),
        reply,
    })
    .await
}

#[tauri::command]
pub(crate) async fn signal_update_thread_state(
    app: AppHandle,
    state: State<'_, SignalState>,
    payload: UpdateThreadStateArgs,
) -> Result<(), String> {
    request_worker(app, &state, |reply| WorkerCommand::UpdateThreadState {
        args: payload,
        reply,
    })
    .await
}

#[tauri::command]
pub(crate) async fn signal_set_expire_timer(
    app: AppHandle,
    state: State<'_, SignalState>,
    thread_id: String,
    seconds: u32,
) -> Result<u32, String> {
    request_worker(app, &state, |reply| WorkerCommand::SetExpireTimer {
        thread_id,
        seconds,
        reply,
    })
    .await
}

#[tauri::command]
pub(crate) async fn signal_mark_view_once_viewed(
    app: AppHandle,
    state: State<'_, SignalState>,
    thread_id: String,
    timestamp: u64,
) -> Result<(), String> {
    request_worker(app, &state, |reply| WorkerCommand::MarkViewOnceViewed {
        thread_id,
        timestamp,
        reply,
    })
    .await
}

#[tauri::command]
pub(crate) async fn signal_get_special_media(
    app: AppHandle,
    state: State<'_, SignalState>,
    thread_id: String,
    timestamp: u64,
    kind: String,
) -> Result<SignalAttachmentData, String> {
    request_worker(app, &state, |reply| WorkerCommand::GetSpecialMedia {
        thread_id,
        timestamp,
        kind,
        reply,
    })
    .await
}

#[tauri::command]
pub(crate) async fn signal_forward_message(
    app: AppHandle,
    state: State<'_, SignalState>,
    from_thread_id: String,
    timestamp: u64,
    to_thread_id: String,
) -> Result<SignalMessage, String> {
    request_worker(app, &state, |reply| WorkerCommand::ForwardMessage {
        from_thread_id,
        timestamp,
        to_thread_id,
        reply,
    })
    .await
}

#[tauri::command]
pub(crate) async fn signal_get_group_info(
    app: AppHandle,
    state: State<'_, SignalState>,
    thread_id: String,
) -> Result<SignalGroupInfo, String> {
    request_worker(app, &state, |reply| WorkerCommand::GetGroupInfo {
        thread_id,
        reply,
    })
    .await
}

#[tauri::command]
pub(crate) async fn signal_create_group(
    app: AppHandle,
    state: State<'_, SignalState>,
    title: String,
    member_ids: Vec<String>,
) -> Result<SignalThreadSummary, String> {
    request_worker(app, &state, |reply| WorkerCommand::CreateGroup {
        title,
        member_ids,
        reply,
    })
    .await
}

#[tauri::command]
pub(crate) async fn signal_update_group(
    app: AppHandle,
    state: State<'_, SignalState>,
    payload: UpdateGroupArgs,
) -> Result<SignalGroupInfo, String> {
    request_worker(app, &state, |reply| WorkerCommand::UpdateGroup {
        args: payload,
        reply,
    })
    .await
}

#[tauri::command]
pub(crate) async fn signal_leave_group(
    app: AppHandle,
    state: State<'_, SignalState>,
    thread_id: String,
) -> Result<(), String> {
    request_worker(app, &state, |reply| WorkerCommand::LeaveGroup {
        thread_id,
        reply,
    })
    .await
}

#[tauri::command]
pub(crate) async fn signal_get_avatar(
    app: AppHandle,
    state: State<'_, SignalState>,
    thread_id: String,
) -> Result<Option<String>, String> {
    request_worker(app, &state, |reply| WorkerCommand::GetAvatar {
        thread_id,
        reply,
    })
    .await
}

#[tauri::command]
pub(crate) async fn signal_get_attachment(
    app: AppHandle,
    state: State<'_, SignalState>,
    thread_id: String,
    timestamp: u64,
    attachment_index: usize,
) -> Result<SignalAttachmentData, String> {
    request_worker(app, &state, |reply| WorkerCommand::GetAttachment {
        thread_id,
        timestamp,
        attachment_index,
        reply,
    })
    .await
}

#[tauri::command]
pub(crate) async fn signal_mark_read(
    app: AppHandle,
    state: State<'_, SignalState>,
    thread_id: String,
) -> Result<(), String> {
    request_worker(app, &state, |reply| WorkerCommand::SetUnread {
        thread_id,
        unread: false,
        reply,
    })
    .await
}

#[tauri::command]
pub(crate) async fn signal_set_unread(
    app: AppHandle,
    state: State<'_, SignalState>,
    thread_id: String,
    unread: bool,
) -> Result<(), String> {
    request_worker(app, &state, |reply| WorkerCommand::SetUnread {
        thread_id,
        unread,
        reply,
    })
    .await
}

#[tauri::command]
pub(crate) async fn signal_sync_contacts(
    app: AppHandle,
    state: State<'_, SignalState>,
) -> Result<(), String> {
    request_worker(app, &state, |reply| WorkerCommand::SyncContacts { reply }).await
}

#[tauri::command]
pub(crate) async fn signal_unlink(
    app: AppHandle,
    state: State<'_, SignalState>,
) -> Result<(), String> {
    request_worker(app, &state, |reply| WorkerCommand::Unlink { reply }).await
}

fn gif_config_from_meta(meta: &SignalMeta) -> SignalGifConfig {
    let provider = meta
        .gif_provider
        .as_deref()
        .and_then(|raw| normalize_gif_provider(raw).ok())
        .unwrap_or(DEFAULT_GIF_PROVIDER)
        .to_owned();
    SignalGifConfig {
        provider,
        klipy_api_key: meta.gif_klipy_api_key.clone().unwrap_or_default(),
        giphy_api_key: meta.gif_giphy_api_key.clone().unwrap_or_default(),
    }
}

#[tauri::command]
pub(crate) fn signal_get_gif_config(state: State<'_, SignalState>) -> SignalGifConfig {
    let guard = state.inner.lock().unwrap();
    gif_config_from_meta(&guard.meta)
}

#[tauri::command]
pub(crate) async fn signal_set_gif_config(
    app: AppHandle,
    state: State<'_, SignalState>,
    payload: SetGifConfigArgs,
) -> Result<SignalGifConfig, String> {
    let provider = normalize_gif_provider(&payload.provider)?;
    let dir = signal_dir(&app)?;
    let (config, io_lock, inner) = {
        let mut guard = state.inner.lock().unwrap();
        guard.meta.gif_provider = Some(provider.to_owned());
        if let Some(key) = payload.klipy_api_key {
            let trimmed = key.trim().to_owned();
            guard.meta.gif_klipy_api_key = (!trimmed.is_empty()).then_some(trimmed);
        }
        if let Some(key) = payload.giphy_api_key {
            let trimmed = key.trim().to_owned();
            guard.meta.gif_giphy_api_key = (!trimmed.is_empty()).then_some(trimmed);
        }
        (
            gif_config_from_meta(&guard.meta),
            Arc::clone(&guard.meta_io_lock),
            Arc::clone(&state.inner),
        )
    };

    tokio::task::spawn_blocking(move || {
        let _io = io_lock.lock().unwrap();
        let snapshot = inner.lock().unwrap().meta.clone();
        snapshot.save(&dir)
    })
    .await
    .map_err(|error| format!("Unable to persist Signal GIF settings: {error}"))??;

    Ok(config)
}

#[tauri::command]
pub(crate) async fn signal_search_gifs(
    state: State<'_, SignalState>,
    query: String,
    limit: Option<usize>,
) -> Result<Vec<SignalGifItem>, String> {
    let (provider, api_key) = {
        let guard = state.inner.lock().unwrap();
        let config = gif_config_from_meta(&guard.meta);
        let key = if config.provider == "giphy" {
            config.giphy_api_key
        } else {
            config.klipy_api_key
        };
        (config.provider, key)
    };
    search_gifs(&provider, &api_key, &query, limit).await
}

#[tauri::command]
pub(crate) async fn signal_send_gif(
    app: AppHandle,
    state: State<'_, SignalState>,
    thread_id: String,
    media_url: String,
    title: Option<String>,
) -> Result<SignalMessage, String> {
    parse_thread_id(&thread_id)?;
    let downloaded = download_gif_media(&media_url, title.as_deref()).await?;
    let args = SendAttachmentArgs {
        thread_id,
        body: None,
        attachments: vec![AttachmentInput {
            file_path: None,
            file_name: Some(downloaded.file_name),
            content_type: Some(downloaded.content_type),
            data_base64: None,
            is_gif: true,
            is_voice_note: false,
            raw_bytes: Some(downloaded.bytes),
        }],
        quote: None,
        body_ranges: Vec::new(),
        is_view_once: false,
    };
    request_worker(app, &state, |reply| WorkerCommand::SendAttachment {
        args,
        reply,
    })
    .await
}

#[tauri::command]
pub(crate) fn signal_list_folders(state: State<'_, SignalState>) -> Vec<SignalChatFolder> {
    let mut folders = state.inner.lock().unwrap().meta.folders.clone();
    sort_folders(&mut folders);
    folders
}

#[tauri::command]
pub(crate) async fn signal_save_folder(
    app: AppHandle,
    state: State<'_, SignalState>,
    payload: SaveFolderArgs,
) -> Result<Vec<SignalChatFolder>, String> {
    request_worker(app, &state, |reply| WorkerCommand::SaveFolder {
        args: payload,
        reply,
    })
    .await
}

#[tauri::command]
pub(crate) async fn signal_delete_folder(
    app: AppHandle,
    state: State<'_, SignalState>,
    id: String,
) -> Result<Vec<SignalChatFolder>, String> {
    request_worker(app, &state, |reply| WorkerCommand::DeleteFolder {
        id,
        reply,
    })
    .await
}

#[tauri::command]
pub(crate) async fn signal_reorder_folders(
    app: AppHandle,
    state: State<'_, SignalState>,
    ordered_ids: Vec<String>,
) -> Result<Vec<SignalChatFolder>, String> {
    request_worker(app, &state, |reply| WorkerCommand::ReorderFolders {
        ordered_ids,
        reply,
    })
    .await
}

fn parse_target_author_bytes(author_id: &str) -> Option<Vec<u8>> {
    ServiceId::parse_from_service_id_string(author_id.trim()).map(|sid| sid.service_id_binary())
}

fn extract_urls_from_text(text: &str) -> Vec<String> {
    let mut urls = Vec::new();
    for token in text.split_whitespace() {
        let trimmed = token.trim_matches(|c: char| {
            matches!(
                c,
                '(' | ')' | '[' | ']' | '<' | '>' | '"' | '\'' | ',' | ';'
            )
        });
        let cleaned = trimmed.trim_end_matches('.');
        if (cleaned.starts_with("https://") || cleaned.starts_with("http://"))
            && cleaned.len() > 10
            && !urls.contains(&cleaned.to_owned())
        {
            urls.push(cleaned.to_owned());
        }
    }
    urls
}

async fn handle_pin_message(
    app: AppHandle,
    inner: Arc<Mutex<SignalInner>>,
    thread_id: &str,
    target_author_id: &str,
    target_timestamp: u64,
    duration_seconds: Option<u32>,
) -> Result<Vec<SignalPinnedMessage>, String> {
    use data_message::pin_message::PinDuration;
    let mut manager = require_manager(&inner)?;
    let thread = parse_thread_id(thread_id)?;
    let own_aci: ServiceId = manager.registration_data().service_ids.aci().into();
    let now = now_millis();
    let pin_duration = match duration_seconds {
        Some(secs) if secs > 0 => PinDuration::PinDurationSeconds(secs),
        _ => PinDuration::PinDurationForever(true),
    };
    let expires_at = duration_seconds
        .filter(|&s| s > 0)
        .map(|s| now.saturating_add(u64::from(s).saturating_mul(1000)));
    let dm = DataMessage {
        pin_message: Some(data_message::PinMessage {
            target_author_aci_binary: parse_target_author_bytes(target_author_id),
            target_sent_timestamp: Some(target_timestamp),
            pin_duration: Some(pin_duration),
        }),
        timestamp: Some(now),
        ..Default::default()
    };
    match &thread {
        Thread::Contact(sid) => {
            manager
                .send_message(*sid, dm, now)
                .await
                .map_err(|error| format!("Unable to pin Signal message: {error}"))?;
        }
        Thread::Group(master_key) => {
            manager
                .send_message_to_group(master_key, dm, now)
                .await
                .map_err(|error| format!("Unable to pin Signal group message: {error}"))?;
        }
    }
    let active = {
        let mut guard = inner.lock().unwrap();
        guard.meta.pin_message(
            thread_id,
            StoredPinnedMessage {
                target_author_id: target_author_id.to_owned(),
                target_timestamp,
                pinned_at: now,
                expires_at,
            },
        );
        guard.meta.active_pinned_messages(thread_id, now)
    };
    persist_meta(&app, &inner);
    let pinned_messages = resolve_pinned_dtos(&manager, &active, &thread, own_aci).await;
    emit_to_main(
        &app,
        EVENT_PINNED_UPDATED,
        &SignalPinnedUpdatedEvent {
            thread_id: thread_id.to_owned(),
            pinned_messages: pinned_messages.clone(),
        },
    );
    emit_to_main(&app, EVENT_THREADS_UPDATED, &serde_json::json!({}));
    Ok(pinned_messages)
}

async fn handle_unpin_message(
    app: AppHandle,
    inner: Arc<Mutex<SignalInner>>,
    thread_id: &str,
    target_author_id: &str,
    target_timestamp: u64,
) -> Result<Vec<SignalPinnedMessage>, String> {
    let mut manager = require_manager(&inner)?;
    let thread = parse_thread_id(thread_id)?;
    let own_aci: ServiceId = manager.registration_data().service_ids.aci().into();
    let now = now_millis();
    let dm = DataMessage {
        unpin_message: Some(data_message::UnpinMessage {
            target_author_aci_binary: parse_target_author_bytes(target_author_id),
            target_sent_timestamp: Some(target_timestamp),
        }),
        timestamp: Some(now),
        ..Default::default()
    };
    match &thread {
        Thread::Contact(sid) => {
            manager
                .send_message(*sid, dm, now)
                .await
                .map_err(|error| format!("Unable to unpin Signal message: {error}"))?;
        }
        Thread::Group(master_key) => {
            manager
                .send_message_to_group(master_key, dm, now)
                .await
                .map_err(|error| format!("Unable to unpin Signal group message: {error}"))?;
        }
    }
    let active = {
        let mut guard = inner.lock().unwrap();
        guard.meta.unpin_message(thread_id, target_timestamp);
        guard.meta.active_pinned_messages(thread_id, now)
    };
    persist_meta(&app, &inner);
    let pinned_messages = resolve_pinned_dtos(&manager, &active, &thread, own_aci).await;
    emit_to_main(
        &app,
        EVENT_PINNED_UPDATED,
        &SignalPinnedUpdatedEvent {
            thread_id: thread_id.to_owned(),
            pinned_messages: pinned_messages.clone(),
        },
    );
    emit_to_main(&app, EVENT_THREADS_UPDATED, &serde_json::json!({}));
    Ok(pinned_messages)
}

async fn handle_create_poll(
    app: AppHandle,
    inner: Arc<Mutex<SignalInner>>,
    thread_id: &str,
    question: String,
    options: Vec<String>,
    allow_multiple: bool,
) -> Result<SignalMessage, String> {
    let clean_q = question.trim().to_owned();
    let clean_opts: Vec<String> = options
        .into_iter()
        .map(|o| o.trim().to_owned())
        .filter(|o| !o.is_empty())
        .take(10)
        .collect();
    if clean_q.is_empty() {
        return Err("Poll question cannot be empty".to_string());
    }
    if clean_opts.len() < 2 {
        return Err("A poll requires at least 2 options".to_string());
    }
    let mut manager = require_manager(&inner)?;
    let thread = parse_thread_id(thread_id)?;
    let timestamp = now_millis();
    let dm = DataMessage {
        poll_create: Some(data_message::PollCreate {
            question: Some(clean_q.clone()),
            allow_multiple: Some(allow_multiple),
            options: clean_opts.clone(),
        }),
        timestamp: Some(timestamp),
        ..Default::default()
    };
    let sent = match &thread {
        Thread::Contact(sid) => manager
            .send_message(*sid, dm, timestamp)
            .await
            .map_err(|error| format!("Unable to create Signal poll: {error}"))?,
        Thread::Group(master_key) => manager
            .send_message_to_group(master_key, dm, timestamp)
            .await
            .map_err(|error| format!("Unable to create Signal group poll: {error}"))?,
    };
    let own_id = sent.metadata.sender.service_id_string();
    let stored = StoredPoll {
        question: clean_q.clone(),
        allow_multiple,
        options: clean_opts,
        votes: HashMap::new(),
        closed: false,
    };
    let poll_dto = build_poll_dto(&stored, &own_id);
    {
        let mut guard = inner.lock().unwrap();
        guard
            .meta
            .polls
            .entry(thread_id.to_owned())
            .or_default()
            .insert(timestamp, stored);
    }
    persist_meta(&app, &inner);
    mark_thread_active_on_send(
        &app,
        &inner,
        thread_id,
        format!("Poll: {clean_q}"),
        timestamp,
    );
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
        sticker: None,
        poll: Some(poll_dto),
        is_pinned: false,
        is_view_once: false,
        is_view_once_viewed: false,
        expires_in_seconds: 0,
        expires_at: None,
    })
}

async fn handle_vote_poll(
    app: AppHandle,
    inner: Arc<Mutex<SignalInner>>,
    thread_id: &str,
    target_author_id: &str,
    target_timestamp: u64,
    option_indexes: Vec<u32>,
) -> Result<SignalPoll, String> {
    let mut manager = require_manager(&inner)?;
    let thread = parse_thread_id(thread_id)?;
    let own_id = ServiceId::from(manager.registration_data().service_ids.aci()).service_id_string();
    let (next_count, allow_multiple, max_idx) = {
        let guard = inner.lock().unwrap();
        let poll = guard
            .meta
            .polls
            .get(thread_id)
            .and_then(|m| m.get(&target_timestamp))
            .ok_or_else(|| "Poll not found".to_string())?;
        if poll.closed {
            return Err("This poll is closed".to_string());
        }
        let prev = poll.votes.get(&own_id).map(|v| v.vote_count).unwrap_or(0);
        (
            prev.saturating_add(1),
            poll.allow_multiple,
            poll.options.len() as u32,
        )
    };
    let mut clean_indexes: Vec<u32> = option_indexes
        .into_iter()
        .filter(|&i| i < max_idx)
        .collect();
    clean_indexes.sort_unstable();
    clean_indexes.dedup();
    if !allow_multiple && clean_indexes.len() > 1 {
        clean_indexes.truncate(1);
    }

    let now = now_millis();
    let dm = DataMessage {
        poll_vote: Some(data_message::PollVote {
            target_author_aci_binary: parse_target_author_bytes(target_author_id),
            target_sent_timestamp: Some(target_timestamp),
            option_indexes: clean_indexes.clone(),
            vote_count: Some(next_count),
        }),
        timestamp: Some(now),
        ..Default::default()
    };
    match &thread {
        Thread::Contact(sid) => {
            manager
                .send_message(*sid, dm, now)
                .await
                .map_err(|error| format!("Unable to send poll vote: {error}"))?;
        }
        Thread::Group(master_key) => {
            manager
                .send_message_to_group(master_key, dm, now)
                .await
                .map_err(|error| format!("Unable to send group poll vote: {error}"))?;
        }
    }
    let dto = {
        let mut guard = inner.lock().unwrap();
        guard.meta.apply_poll_vote(
            thread_id,
            target_timestamp,
            &own_id,
            next_count,
            clean_indexes,
        );
        let poll = guard
            .meta
            .polls
            .get(thread_id)
            .and_then(|m| m.get(&target_timestamp))
            .ok_or_else(|| "Poll not found".to_string())?;
        build_poll_dto(poll, &own_id)
    };
    persist_meta(&app, &inner);
    emit_to_main(
        &app,
        EVENT_POLL_UPDATED,
        &SignalPollUpdatedEvent {
            thread_id: thread_id.to_owned(),
            target_timestamp,
            poll: dto.clone(),
        },
    );
    Ok(dto)
}

async fn handle_terminate_poll(
    app: AppHandle,
    inner: Arc<Mutex<SignalInner>>,
    thread_id: &str,
    target_timestamp: u64,
) -> Result<SignalPoll, String> {
    let mut manager = require_manager(&inner)?;
    let thread = parse_thread_id(thread_id)?;
    let own_id = ServiceId::from(manager.registration_data().service_ids.aci()).service_id_string();
    let now = now_millis();
    let dm = DataMessage {
        poll_terminate: Some(data_message::PollTerminate {
            target_sent_timestamp: Some(target_timestamp),
        }),
        timestamp: Some(now),
        ..Default::default()
    };
    match &thread {
        Thread::Contact(sid) => {
            manager
                .send_message(*sid, dm, now)
                .await
                .map_err(|error| format!("Unable to close poll: {error}"))?;
        }
        Thread::Group(master_key) => {
            manager
                .send_message_to_group(master_key, dm, now)
                .await
                .map_err(|error| format!("Unable to close group poll: {error}"))?;
        }
    }
    let dto = {
        let mut guard = inner.lock().unwrap();
        guard.meta.terminate_poll(thread_id, target_timestamp);
        let poll = guard
            .meta
            .polls
            .get(thread_id)
            .and_then(|m| m.get(&target_timestamp))
            .ok_or_else(|| "Poll not found".to_string())?;
        build_poll_dto(poll, &own_id)
    };
    persist_meta(&app, &inner);
    emit_to_main(
        &app,
        EVENT_POLL_UPDATED,
        &SignalPollUpdatedEvent {
            thread_id: thread_id.to_owned(),
            target_timestamp,
            poll: dto.clone(),
        },
    );
    Ok(dto)
}

async fn handle_list_thread_media(
    inner: Arc<Mutex<SignalInner>>,
    thread_id: &str,
    kind: &str,
    limit: usize,
) -> Result<Vec<SignalThreadMediaItem>, String> {
    let manager = require_manager(&inner)?;
    let thread = parse_thread_id(thread_id)?;
    let own_id = Some(ServiceId::from(
        manager.registration_data().service_ids.aci(),
    ));
    let limit = limit.clamp(1, 500);
    let kind_norm = kind.trim().to_ascii_lowercase();
    let iter = manager
        .store()
        .messages(
            &thread,
            MessagesQueryParams {
                range: ..,
                limit: Some(1000),
                order: MessageIterationOrder::TimestampDescending,
            },
        )
        .await
        .map_err(|error| format!("Unable to scan thread media: {error}"))?;

    let mut items = Vec::new();
    let mut name_cache: HashMap<String, String> = HashMap::new();
    for content in iter.flatten() {
        let Some(msg) = extract_display_message_in_thread(&content, own_id, Some(&thread)) else {
            continue;
        };
        if msg.is_deleted || msg.is_view_once {
            continue;
        }
        let sender_name = if msg.is_outgoing {
            "You".to_string()
        } else if let Some(cached) = name_cache.get(&msg.sender_id) {
            cached.clone()
        } else {
            let name = resolve_sender_name(&manager, &content.metadata.sender).await;
            name_cache.insert(msg.sender_id.clone(), name.clone());
            name
        };

        match kind_norm.as_str() {
            "media" => {
                for att in msg.attachments {
                    if att.is_image || att.is_video || att.is_gif {
                        items.push(SignalThreadMediaItem {
                            kind: "media".to_string(),
                            timestamp: msg.timestamp,
                            sender_name: sender_name.clone(),
                            attachment_index: Some(att.index),
                            content_type: Some(att.content_type),
                            file_name: att.file_name,
                            size: att.size,
                            is_video: att.is_video,
                            is_gif: att.is_gif,
                            url: None,
                            title: None,
                        });
                    }
                }
            }
            "files" => {
                for att in msg.attachments {
                    if !att.is_image && !att.is_video && !att.is_gif {
                        items.push(SignalThreadMediaItem {
                            kind: "files".to_string(),
                            timestamp: msg.timestamp,
                            sender_name: sender_name.clone(),
                            attachment_index: Some(att.index),
                            content_type: Some(att.content_type),
                            file_name: att.file_name,
                            size: att.size,
                            is_video: false,
                            is_gif: false,
                            url: None,
                            title: None,
                        });
                    }
                }
            }
            "links" => {
                let mut seen_urls = HashSet::new();
                for preview in msg.previews {
                    if seen_urls.insert(preview.url.clone()) {
                        items.push(SignalThreadMediaItem {
                            kind: "links".to_string(),
                            timestamp: msg.timestamp,
                            sender_name: sender_name.clone(),
                            attachment_index: None,
                            content_type: None,
                            file_name: None,
                            size: None,
                            is_video: false,
                            is_gif: false,
                            url: Some(preview.url),
                            title: Some(preview.title),
                        });
                    }
                }
                for url in extract_urls_from_text(&msg.body) {
                    if seen_urls.insert(url.clone()) {
                        items.push(SignalThreadMediaItem {
                            kind: "links".to_string(),
                            timestamp: msg.timestamp,
                            sender_name: sender_name.clone(),
                            attachment_index: None,
                            content_type: None,
                            file_name: None,
                            size: None,
                            is_video: false,
                            is_gif: false,
                            url: Some(url),
                            title: None,
                        });
                    }
                }
            }
            _ => return Err(format!("Unsupported media gallery kind: {kind}")),
        }
        if items.len() >= limit {
            items.truncate(limit);
            break;
        }
    }
    Ok(items)
}

async fn handle_save_attachment_file(
    app: AppHandle,
    inner: Arc<Mutex<SignalInner>>,
    thread_id: &str,
    timestamp: u64,
    attachment_index: usize,
    destination_path: &str,
) -> Result<(), String> {
    let dest = destination_path.trim();
    if dest.is_empty() {
        return Err("Destination path cannot be empty".to_string());
    }
    let data = handle_get_attachment(app, inner, thread_id, timestamp, attachment_index).await?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data.data_base64.trim())
        .map_err(|error| format!("Unable to decode attachment bytes: {error}"))?;
    std::fs::write(dest, bytes).map_err(|error| format!("Unable to save attachment file: {error}"))
}

async fn handle_lookup_recipient(
    inner: Arc<Mutex<SignalInner>>,
    query: &str,
) -> Result<Vec<SignalRecipientLookup>, String> {
    let mut manager = require_manager(&inner)?;
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let mut results = Vec::new();
    let mut seen = HashSet::new();

    // Exact @username lookup via Signal unidentified websocket.
    let maybe_username = trimmed.strip_prefix('@').unwrap_or(trimmed);
    if !maybe_username.contains(' ')
        && (trimmed.starts_with('@') || maybe_username.contains('.'))
        && maybe_username.len() >= 3
    {
        if let Ok(Some(aci)) = manager.lookup_username(maybe_username).await {
            let sid = ServiceId::from(aci);
            let thread_id = encode_thread_id(&Thread::Contact(sid));
            let display_name = match manager.store().contact_by_id(&sid).await.ok().flatten() {
                Some(c) => resolve_contact_name(manager.store(), &c)
                    .await
                    .unwrap_or_else(|| format!("@{maybe_username}")),
                None => format!("@{maybe_username}"),
            };
            seen.insert(thread_id.clone());
            results.push(SignalRecipientLookup {
                thread_id,
                display_name,
                phone_number: None,
                matched_by: "username".to_string(),
            });
        }
    }

    let query_lower = trimmed.to_lowercase();
    let query_digits: String = trimmed.chars().filter(|c| c.is_ascii_digit()).collect();
    let nicknames = inner.lock().unwrap().meta.nicknames.clone();
    let store = manager.store();
    if let Ok(contacts) = store.contacts().await {
        for contact in contacts.flatten() {
            let sid = ServiceId::from(Aci::from(contact.uuid));
            let thread_id = encode_thread_id(&Thread::Contact(sid));
            if seen.contains(&thread_id) {
                continue;
            }
            let phone = contact.phone_number.as_ref().map(ToString::to_string);
            let nick_display = nicknames.get(&thread_id).and_then(|n| n.display_name());
            let base_name = resolve_contact_name(store, &contact)
                .await
                .unwrap_or_default();
            let display_name = nick_display
                .clone()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| {
                    if base_name.is_empty() {
                        phone.clone().unwrap_or_else(|| sid.service_id_string())
                    } else {
                        base_name.clone()
                    }
                });
            let phone_match = !query_digits.is_empty()
                && query_digits.len() >= 4
                && phone.as_ref().is_some_and(|p| {
                    let p_digits: String = p.chars().filter(|c| c.is_ascii_digit()).collect();
                    p_digits.contains(&query_digits)
                });
            let name_match = display_name.to_lowercase().contains(&query_lower)
                || base_name.to_lowercase().contains(&query_lower);
            if phone_match || name_match {
                seen.insert(thread_id.clone());
                results.push(SignalRecipientLookup {
                    thread_id,
                    display_name,
                    phone_number: phone,
                    matched_by: if phone_match { "phone" } else { "contact" }.to_string(),
                });
            }
            if results.len() >= 20 {
                break;
            }
        }
    }
    Ok(results)
}

async fn handle_respond_message_request(
    app: AppHandle,
    inner: Arc<Mutex<SignalInner>>,
    thread_id: &str,
    action: &str,
) -> Result<(), String> {
    let mut manager = require_manager(&inner)?;
    let thread = parse_thread_id(thread_id)?;
    let own_aci: ServiceId = manager.registration_data().service_ids.aci().into();
    let (resp_type, block, clear, whitelist) = match action.trim().to_ascii_lowercase().as_str() {
        "accept" => (message_request_response::Type::Accept, false, false, true),
        "delete" => (message_request_response::Type::Delete, false, true, false),
        "block" => (message_request_response::Type::Block, true, false, false),
        "block_and_delete" => (
            message_request_response::Type::BlockAndDelete,
            true,
            true,
            false,
        ),
        other => return Err(format!("Unsupported message request action: {other}")),
    };

    if whitelist {
        inner
            .lock()
            .unwrap()
            .meta
            .whitelisted
            .insert(thread_id.to_owned());
        let _ = apply_storage_mutation(
            &mut manager,
            StorageMutation::Thread(ThreadStorageUpdate {
                thread_id: thread_id.to_owned(),
                whitelisted: Some(true),
                ..Default::default()
            }),
        )
        .await;
    }

    if block {
        let mut store = manager.store().clone();
        store
            .set_blocked(&thread, true)
            .await
            .map_err(|error| format!("Unable to block sender: {error}"))?;
        let blocked = load_blocked_thread_ids(manager.store()).await;
        inner.lock().unwrap().blocked = blocked;
    }

    if clear {
        clear_thread_messages_local(&app, &inner, manager.store(), &thread, thread_id).await?;
    }

    let (thread_aci, thread_aci_binary, group_id) = match &thread {
        Thread::Contact(sid) => (
            Some(sid.service_id_string()),
            Some(sid.service_id_binary()),
            None,
        ),
        Thread::Group(master_key) => {
            let params =
                GroupSecretParams::derive_from_master_key(GroupMasterKey::new(*master_key));
            (
                None,
                None,
                Some(params.get_public_params().get_group_identifier().to_vec()),
            )
        }
    };
    let sync = ContentBody::SynchronizeMessage(SyncMessage {
        content: Some(SyncContent::MessageRequestResponse(
            sync_message::MessageRequestResponse {
                thread_aci,
                thread_aci_binary,
                group_id,
                r#type: Some(resp_type as i32),
            },
        )),
        ..Default::default()
    });
    let _ = manager.send_message(own_aci, sync, now_millis()).await;

    persist_meta(&app, &inner);
    sync_tauridium_unread(&app, &inner);
    emit_to_main(&app, EVENT_THREADS_UPDATED, &serde_json::json!({}));
    Ok(())
}

async fn handle_get_safety_number(
    inner: Arc<Mutex<SignalInner>>,
    thread_id: &str,
) -> Result<SignalSafetyNumber, String> {
    let manager = require_manager(&inner)?;
    let meta = inner.lock().unwrap().meta.clone();
    safety::get_safety_number(&manager, &meta, thread_id).await
}

async fn handle_set_identity_verified(
    app: AppHandle,
    inner: Arc<Mutex<SignalInner>>,
    thread_id: &str,
    verified: bool,
) -> Result<SignalSafetyNumber, String> {
    let mut manager = require_manager(&inner)?;
    safety::set_identity_verified(&mut manager, thread_id, verified).await?;
    let meta = {
        let mut guard = inner.lock().unwrap();
        if verified {
            guard.meta.verified_contacts.insert(thread_id.to_owned());
        } else {
            guard.meta.verified_contacts.remove(thread_id);
        }
        guard.meta.safety_changed.remove(thread_id);
        guard.meta.clone()
    };
    persist_meta(&app, &inner);
    let result = safety::get_safety_number(&manager, &meta, thread_id).await?;
    emit_to_main(
        &app,
        EVENT_SAFETY_CHANGED,
        &SignalSafetyChangedEvent {
            thread_id: thread_id.to_owned(),
            changed: false,
            is_verified: verified,
        },
    );
    emit_to_main(&app, EVENT_THREADS_UPDATED, &serde_json::json!({}));
    Ok(result)
}

async fn handle_get_message_info(
    inner: Arc<Mutex<SignalInner>>,
    thread_id: &str,
    timestamp: u64,
) -> Result<SignalMessageInfo, String> {
    let manager = require_manager(&inner)?;
    let thread = parse_thread_id(thread_id)?;
    let own_aci = ServiceId::from(manager.registration_data().service_ids.aci());
    let content = manager
        .store()
        .message(&thread, timestamp)
        .await
        .map_err(|error| format!("Unable to load Signal message: {error}"))?
        .ok_or_else(|| "Signal message not found".to_string())?;
    let extracted = extract_display_message_in_thread(&content, Some(own_aci), Some(&thread))
        .ok_or_else(|| "Message metadata is unavailable".to_string())?;
    let sender_name = if extracted.is_outgoing {
        "You".to_string()
    } else {
        resolve_sender_name(&manager, &content.metadata.sender).await
    };

    let (delivered_until, read_until, receipt_map) = {
        let guard = inner.lock().unwrap();
        (
            guard
                .meta
                .outgoing_delivered
                .get(thread_id)
                .copied()
                .unwrap_or(0),
            guard
                .meta
                .outgoing_read
                .get(thread_id)
                .copied()
                .unwrap_or(0),
            guard
                .meta
                .message_receipts
                .get(thread_id)
                .and_then(|m| m.get(&timestamp))
                .cloned()
                .unwrap_or_default(),
        )
    };
    let delivery_status = delivery_status_for(
        extracted.is_outgoing,
        timestamp,
        delivered_until,
        read_until,
    );

    let mut recipients = Vec::new();
    if extracted.is_outgoing {
        match &thread {
            Thread::Contact(sid) if *sid != own_aci => {
                let rid = sid.service_id_string();
                let r = receipt_map.get(&rid);
                let name = resolve_sender_name(&manager, sid).await;
                recipients.push(SignalMessageRecipientStatus {
                    recipient_id: rid,
                    recipient_name: name,
                    delivered_at: r
                        .and_then(|x| x.delivered_at)
                        .or_else(|| (delivered_until >= timestamp).then_some(0)),
                    read_at: r
                        .and_then(|x| x.read_at)
                        .or_else(|| (read_until >= timestamp).then_some(0)),
                });
            }
            Thread::Group(master_key) => {
                if let Ok(Some(group)) = manager.store().group(*master_key).await {
                    for member in group.members {
                        let msid = ServiceId::from(member.aci);
                        if msid == own_aci {
                            continue;
                        }
                        let rid = msid.service_id_string();
                        let r = receipt_map.get(&rid);
                        let name = resolve_sender_name(&manager, &msid).await;
                        recipients.push(SignalMessageRecipientStatus {
                            recipient_id: rid,
                            recipient_name: name,
                            delivered_at: r.and_then(|x| x.delivered_at),
                            read_at: r.and_then(|x| x.read_at),
                        });
                    }
                    recipients.sort_by(|a, b| {
                        b.read_at
                            .is_some()
                            .cmp(&a.read_at.is_some())
                            .then_with(|| b.delivered_at.is_some().cmp(&a.delivered_at.is_some()))
                            .then_with(|| {
                                a.recipient_name
                                    .to_lowercase()
                                    .cmp(&b.recipient_name.to_lowercase())
                            })
                    });
                }
            }
            Thread::Contact(_) => {}
        }
    }

    Ok(SignalMessageInfo {
        thread_id: thread_id.to_owned(),
        timestamp,
        sender_name,
        is_outgoing: extracted.is_outgoing,
        delivery_status,
        body_length: extracted.body.chars().count(),
        attachment_count: extracted.attachments.len(),
        recipients,
    })
}

async fn handle_update_contact_nickname(
    app: AppHandle,
    inner: Arc<Mutex<SignalInner>>,
    thread_id: &str,
    given: String,
    family: String,
    note: String,
) -> Result<(), String> {
    let mut manager = require_manager(&inner)?;
    if !matches!(parse_thread_id(thread_id)?, Thread::Contact(_)) {
        return Err("Nicknames and notes are only available for contacts".to_string());
    }
    let nick = StoredContactNickname {
        given: given.trim().to_owned(),
        family: family.trim().to_owned(),
        note: note.trim().to_owned(),
    };
    {
        let mut guard = inner.lock().unwrap();
        if nick.is_empty() {
            guard.meta.nicknames.remove(thread_id);
        } else {
            guard
                .meta
                .nicknames
                .insert(thread_id.to_owned(), nick.clone());
        }
    }
    persist_meta(&app, &inner);
    if let Err(error) = apply_storage_mutation(
        &mut manager,
        StorageMutation::ContactNickname {
            thread_id: thread_id.to_owned(),
            given: nick.given,
            family: nick.family,
            note: nick.note,
        },
    )
    .await
    {
        eprintln!("Signal nickname storage sync failed: {error}");
    }
    emit_to_main(&app, EVENT_THREADS_UPDATED, &serde_json::json!({}));
    Ok(())
}

async fn handle_clear_conversation(
    app: AppHandle,
    inner: Arc<Mutex<SignalInner>>,
    thread_id: &str,
    sync_to_devices: bool,
) -> Result<(), String> {
    let mut manager = require_manager(&inner)?;
    let thread = parse_thread_id(thread_id)?;
    clear_thread_messages_local(&app, &inner, manager.store(), &thread, thread_id).await?;
    let own_aci: ServiceId = manager.registration_data().service_ids.aci().into();
    let conv = conversation_identifier_for(&thread);
    let sync = if sync_to_devices {
        DeleteForMe {
            conversation_deletes: vec![delete_for_me::ConversationDelete {
                conversation: Some(conv),
                most_recent_messages: Vec::new(),
                is_full_delete: Some(true),
                most_recent_non_expiring_messages: Vec::new(),
            }],
            ..Default::default()
        }
    } else {
        DeleteForMe {
            local_only_conversation_deletes: vec![delete_for_me::LocalOnlyConversationDelete {
                conversation: Some(conv),
            }],
            ..Default::default()
        }
    };
    let _ = manager
        .send_message(
            own_aci,
            ContentBody::SynchronizeMessage(SyncMessage {
                content: Some(SyncContent::DeleteForMe(sync)),
                ..Default::default()
            }),
            now_millis(),
        )
        .await;
    persist_meta(&app, &inner);
    sync_tauridium_unread(&app, &inner);
    emit_to_main(&app, EVENT_THREADS_UPDATED, &serde_json::json!({}));
    Ok(())
}

async fn handle_get_account_settings(
    inner: Arc<Mutex<SignalInner>>,
) -> Result<SignalAccountSettings, String> {
    let manager = require_manager(&inner)?;
    let reg = manager.registration_data().clone();
    let own_aci = reg.service_ids.aci();
    let profile = manager
        .store()
        .profile(own_aci.into(), reg.profile_key())
        .await
        .ok()
        .flatten();
    let (given_name, family_name) = match profile.as_ref().and_then(|p| p.name.as_ref()) {
        Some(name) => (
            name.given_name.clone(),
            name.family_name.clone().unwrap_or_default(),
        ),
        None => (String::new(), String::new()),
    };
    let about = profile
        .as_ref()
        .and_then(|p| p.about.clone())
        .unwrap_or_default();
    let about_emoji = profile
        .as_ref()
        .and_then(|p| p.about_emoji.clone())
        .unwrap_or_default();
    let settings = manager.settings();
    let (device_name, username) = {
        let guard = inner.lock().unwrap();
        (
            guard
                .device_name
                .clone()
                .unwrap_or_else(|| DEFAULT_DEVICE_NAME.to_string()),
            guard.meta.account_username.clone(),
        )
    };
    Ok(SignalAccountSettings {
        given_name,
        family_name,
        about,
        about_emoji,
        username,
        phone_number: Some(reg.phone_number.to_string()),
        device_name,
        read_receipts: settings.read_receipts,
        typing_indicators: settings.typing_indicators,
        link_previews: settings.link_previews,
        unidentified_delivery_indicators: settings.unidentified_delivery_indicators,
    })
}

async fn handle_update_account_settings(
    app: AppHandle,
    inner: Arc<Mutex<SignalInner>>,
    update: SignalAccountSettingsUpdateRequest,
) -> Result<SignalAccountSettings, String> {
    use presage::libsignal_service::profile_name::ProfileName;
    use presage::libsignal_service::AccountManager;

    let mut manager = require_manager(&inner)?;
    let current = handle_get_account_settings(Arc::clone(&inner)).await?;

    let profile_changed = update.given_name.is_some()
        || update.family_name.is_some()
        || update.about.is_some()
        || update.about_emoji.is_some();
    let next_given = update
        .given_name
        .clone()
        .unwrap_or(current.given_name.clone())
        .trim()
        .to_owned();
    let next_family = update
        .family_name
        .clone()
        .unwrap_or(current.family_name.clone())
        .trim()
        .to_owned();
    let next_about = update
        .about
        .clone()
        .unwrap_or(current.about.clone())
        .trim()
        .to_owned();
    let next_emoji = update
        .about_emoji
        .clone()
        .unwrap_or(current.about_emoji.clone())
        .trim()
        .to_owned();
    let profile_name = ProfileName {
        given_name: next_given.clone(),
        family_name: (!next_family.is_empty()).then(|| next_family.clone()),
    };
    let about_opt = (!next_about.is_empty()).then_some(next_about);
    let emoji_opt = (!next_emoji.is_empty()).then_some(next_emoji);

    if update.remove_avatar {
        let reg = manager.registration_data().clone();
        let aci = reg.service_ids.aci();
        let credentials = meta::build_service_credentials(&manager)?;
        let mut ws_push = build_push_service(&manager)?;
        let ws = ws_push
            .ws("/v1/websocket/", "/v1/keepalive", &[], Some(credentials))
            .await
            .map_err(|error| format!("Unable to open Signal profile websocket: {error}"))?;
        let mut account_manager =
            AccountManager::new(build_push_service(&manager)?, ws, Some(reg.profile_key()));
        account_manager
            .upload_versioned_profile_without_avatar::<_, String>(
                aci,
                profile_name,
                about_opt,
                emoji_opt,
                false,
                &mut rand::rng(),
            )
            .await
            .map_err(|error| format!("Unable to remove Signal profile avatar: {error}"))?;
        if let Ok(profile) = account_manager.retrieve_profile(aci).await {
            let mut store = manager.store().clone();
            let _ = store
                .save_profile(aci.into(), reg.profile_key(), profile, chrono::Utc::now())
                .await;
        }
    } else if profile_changed {
        manager
            .update_profile(profile_name, about_opt, emoji_opt)
            .await
            .map_err(|error| format!("Unable to update Signal profile: {error}"))?;
    }

    if let Some(val) = update.read_receipts {
        manager
            .set_read_receipts(val)
            .await
            .map_err(|error| format!("Unable to update read receipts: {error}"))?;
    }
    if let Some(val) = update.typing_indicators {
        manager
            .set_typing_indicators(val)
            .await
            .map_err(|error| format!("Unable to update typing indicators: {error}"))?;
    }
    if let Some(val) = update.link_previews {
        manager
            .set_link_previews(val)
            .await
            .map_err(|error| format!("Unable to update link previews: {error}"))?;
    }
    if let Some(val) = update.unidentified_delivery_indicators {
        manager
            .set_unidentified_delivery_indicators(val)
            .await
            .map_err(|error| format!("Unable to update sealed sender indicators: {error}"))?;
    }

    if let Err(error) = apply_storage_mutation(
        &mut manager,
        StorageMutation::AccountSettings(AccountSettingsStorageUpdate {
            read_receipts: update.read_receipts,
            typing_indicators: update.typing_indicators,
            link_previews: update.link_previews,
            sealed_sender_indicators: update.unidentified_delivery_indicators,
            given_name: update.given_name,
            family_name: update.family_name,
        }),
    )
    .await
    {
        eprintln!("Signal account settings storage sync failed: {error}");
    }

    emit_to_main(&app, EVENT_THREADS_UPDATED, &serde_json::json!({}));
    handle_get_account_settings(inner).await
}

async fn handle_generate_link_preview(
    inner: Arc<Mutex<SignalInner>>,
    body: &str,
) -> Result<Option<SignalLinkPreview>, String> {
    let manager = require_manager(&inner)?;
    if !manager.settings().link_previews {
        return Ok(None);
    }
    let preview = manager
        .link_preview(body)
        .await
        .map_err(|error| format!("Unable to generate link preview: {error}"))?;
    Ok(preview.and_then(|p| {
        let url = p.url?.trim().to_owned();
        if !(url.starts_with("https://") || url.starts_with("http://")) {
            return None;
        }
        let title = p.title.unwrap_or_default().trim().to_owned();
        Some(SignalLinkPreview {
            title: if title.is_empty() { url.clone() } else { title },
            description: p.description.unwrap_or_default().trim().to_owned(),
            url,
            has_image: p
                .image
                .as_ref()
                .and_then(|img| img.attachment_identifier.as_ref())
                .is_some(),
        })
    }))
}

async fn handle_list_sticker_packs(
    inner: Arc<Mutex<SignalInner>>,
) -> Result<Vec<SignalStickerPackSummary>, String> {
    let manager = require_manager(&inner)?;
    stickers::list_installed_packs(&manager).await
}

async fn handle_get_sticker_image(
    app: AppHandle,
    inner: Arc<Mutex<SignalInner>>,
    pack_id: &str,
    pack_key: &str,
    sticker_id: u32,
) -> Result<SignalAttachmentData, String> {
    let manager = require_manager(&inner)?;
    let dir = signal_dir(&app)?;
    stickers::get_sticker_image(&manager, &dir, pack_id, pack_key, sticker_id).await
}

async fn handle_install_sticker_pack(
    inner: Arc<Mutex<SignalInner>>,
    input: &str,
) -> Result<SignalStickerPackSummary, String> {
    let mut manager = require_manager(&inner)?;
    stickers::install_pack(&mut manager, input).await
}

async fn handle_remove_sticker_pack(
    app: AppHandle,
    inner: Arc<Mutex<SignalInner>>,
    pack_id: &str,
) -> Result<(), String> {
    let mut manager = require_manager(&inner)?;
    let dir = signal_dir(&app)?;
    stickers::remove_pack(&mut manager, &dir, pack_id).await
}

async fn handle_send_sticker(
    app: AppHandle,
    inner: Arc<Mutex<SignalInner>>,
    thread_id: &str,
    pack_id: &str,
    pack_key: &str,
    sticker_id: u32,
) -> Result<SignalMessage, String> {
    let mut manager = require_manager(&inner)?;
    let dir = signal_dir(&app)?;
    let msg = stickers::send_sticker(&mut manager, &dir, thread_id, pack_id, pack_key, sticker_id)
        .await?;
    let label = msg
        .sticker
        .as_ref()
        .and_then(|s| s.emoji.as_deref())
        .map(|e| format!("Sticker {e}"))
        .unwrap_or_else(|| "Sticker".to_string());
    mark_thread_active_on_send(&app, &inner, thread_id, label, msg.timestamp);
    emit_to_main(&app, EVENT_THREADS_UPDATED, &serde_json::json!({}));
    Ok(msg)
}

#[tauri::command]
pub(crate) async fn signal_pin_message(
    app: AppHandle,
    state: State<'_, SignalState>,
    thread_id: String,
    target_author_id: String,
    target_timestamp: u64,
    duration_seconds: Option<u32>,
) -> Result<Vec<SignalPinnedMessage>, String> {
    request_worker(app, &state, |reply| WorkerCommand::PinMessage {
        thread_id,
        target_author_id,
        target_timestamp,
        duration_seconds,
        reply,
    })
    .await
}

#[tauri::command]
pub(crate) async fn signal_unpin_message(
    app: AppHandle,
    state: State<'_, SignalState>,
    thread_id: String,
    target_author_id: String,
    target_timestamp: u64,
) -> Result<Vec<SignalPinnedMessage>, String> {
    request_worker(app, &state, |reply| WorkerCommand::UnpinMessage {
        thread_id,
        target_author_id,
        target_timestamp,
        reply,
    })
    .await
}

#[tauri::command]
pub(crate) async fn signal_create_poll(
    app: AppHandle,
    state: State<'_, SignalState>,
    thread_id: String,
    question: String,
    options: Vec<String>,
    allow_multiple: bool,
) -> Result<SignalMessage, String> {
    request_worker(app, &state, |reply| WorkerCommand::CreatePoll {
        thread_id,
        question,
        options,
        allow_multiple,
        reply,
    })
    .await
}

#[tauri::command]
pub(crate) async fn signal_vote_poll(
    app: AppHandle,
    state: State<'_, SignalState>,
    thread_id: String,
    target_author_id: String,
    target_timestamp: u64,
    option_indexes: Vec<u32>,
) -> Result<SignalPoll, String> {
    request_worker(app, &state, |reply| WorkerCommand::VotePoll {
        thread_id,
        target_author_id,
        target_timestamp,
        option_indexes,
        reply,
    })
    .await
}

#[tauri::command]
pub(crate) async fn signal_terminate_poll(
    app: AppHandle,
    state: State<'_, SignalState>,
    thread_id: String,
    target_timestamp: u64,
) -> Result<SignalPoll, String> {
    request_worker(app, &state, |reply| WorkerCommand::TerminatePoll {
        thread_id,
        target_timestamp,
        reply,
    })
    .await
}

#[tauri::command]
pub(crate) async fn signal_list_thread_media(
    app: AppHandle,
    state: State<'_, SignalState>,
    thread_id: String,
    kind: String,
    limit: Option<usize>,
) -> Result<Vec<SignalThreadMediaItem>, String> {
    request_worker(app, &state, |reply| WorkerCommand::ListThreadMedia {
        thread_id,
        kind,
        limit: limit.unwrap_or(200),
        reply,
    })
    .await
}

#[tauri::command]
pub(crate) async fn signal_save_attachment_file(
    app: AppHandle,
    state: State<'_, SignalState>,
    thread_id: String,
    timestamp: u64,
    attachment_index: usize,
    destination_path: String,
) -> Result<(), String> {
    request_worker(app, &state, |reply| WorkerCommand::SaveAttachmentFile {
        thread_id,
        timestamp,
        attachment_index,
        destination_path,
        reply,
    })
    .await
}

#[tauri::command]
pub(crate) async fn signal_lookup_recipient(
    app: AppHandle,
    state: State<'_, SignalState>,
    query: String,
) -> Result<Vec<SignalRecipientLookup>, String> {
    request_worker(app, &state, |reply| WorkerCommand::LookupRecipient {
        query,
        reply,
    })
    .await
}

#[tauri::command]
pub(crate) async fn signal_respond_message_request(
    app: AppHandle,
    state: State<'_, SignalState>,
    thread_id: String,
    action: String,
) -> Result<(), String> {
    request_worker(app, &state, |reply| WorkerCommand::RespondMessageRequest {
        thread_id,
        action,
        reply,
    })
    .await
}

#[tauri::command]
pub(crate) async fn signal_get_safety_number(
    app: AppHandle,
    state: State<'_, SignalState>,
    thread_id: String,
) -> Result<SignalSafetyNumber, String> {
    request_worker(app, &state, |reply| WorkerCommand::GetSafetyNumber {
        thread_id,
        reply,
    })
    .await
}

#[tauri::command]
pub(crate) async fn signal_set_identity_verified(
    app: AppHandle,
    state: State<'_, SignalState>,
    thread_id: String,
    verified: bool,
) -> Result<SignalSafetyNumber, String> {
    request_worker(app, &state, |reply| WorkerCommand::SetIdentityVerified {
        thread_id,
        verified,
        reply,
    })
    .await
}

#[tauri::command]
pub(crate) async fn signal_dismiss_safety_change(
    app: AppHandle,
    state: State<'_, SignalState>,
    thread_id: String,
) -> Result<(), String> {
    let dir = signal_dir(&app)?;
    let (is_verified, io_lock, inner) = {
        let mut guard = state.inner.lock().unwrap();
        guard.meta.safety_changed.remove(&thread_id);
        (
            guard.meta.verified_contacts.contains(&thread_id),
            Arc::clone(&guard.meta_io_lock),
            Arc::clone(&state.inner),
        )
    };
    tokio::task::spawn_blocking(move || {
        let _io = io_lock.lock().unwrap();
        let snapshot = inner.lock().unwrap().meta.clone();
        snapshot.save(&dir)
    })
    .await
    .map_err(|error| format!("Unable to persist Signal safety dismissal: {error}"))??;
    emit_to_main(
        &app,
        EVENT_SAFETY_CHANGED,
        &SignalSafetyChangedEvent {
            thread_id,
            changed: false,
            is_verified,
        },
    );
    emit_to_main(&app, EVENT_THREADS_UPDATED, &serde_json::json!({}));
    Ok(())
}

#[tauri::command]
pub(crate) async fn signal_get_message_info(
    app: AppHandle,
    state: State<'_, SignalState>,
    thread_id: String,
    timestamp: u64,
) -> Result<SignalMessageInfo, String> {
    request_worker(app, &state, |reply| WorkerCommand::GetMessageInfo {
        thread_id,
        timestamp,
        reply,
    })
    .await
}

#[tauri::command]
pub(crate) async fn signal_update_contact_nickname(
    app: AppHandle,
    state: State<'_, SignalState>,
    thread_id: String,
    given: String,
    family: String,
    note: String,
) -> Result<(), String> {
    request_worker(app, &state, |reply| WorkerCommand::UpdateContactNickname {
        thread_id,
        given,
        family,
        note,
        reply,
    })
    .await
}

#[tauri::command]
pub(crate) async fn signal_clear_conversation(
    app: AppHandle,
    state: State<'_, SignalState>,
    thread_id: String,
    sync_to_devices: bool,
) -> Result<(), String> {
    request_worker(app, &state, |reply| WorkerCommand::ClearConversation {
        thread_id,
        sync_to_devices,
        reply,
    })
    .await
}

#[tauri::command]
pub(crate) async fn signal_get_account_settings(
    app: AppHandle,
    state: State<'_, SignalState>,
) -> Result<SignalAccountSettings, String> {
    request_worker(app, &state, |reply| WorkerCommand::GetAccountSettings {
        reply,
    })
    .await
}

#[tauri::command]
pub(crate) async fn signal_update_account_settings(
    app: AppHandle,
    state: State<'_, SignalState>,
    update: SignalAccountSettingsUpdateRequest,
) -> Result<SignalAccountSettings, String> {
    request_worker(app, &state, |reply| WorkerCommand::UpdateAccountSettings {
        update,
        reply,
    })
    .await
}

#[tauri::command]
pub(crate) async fn signal_generate_link_preview(
    app: AppHandle,
    state: State<'_, SignalState>,
    body: String,
) -> Result<Option<SignalLinkPreview>, String> {
    request_worker(app, &state, |reply| WorkerCommand::GenerateLinkPreview {
        body,
        reply,
    })
    .await
}

#[tauri::command]
pub(crate) async fn signal_list_sticker_packs(
    app: AppHandle,
    state: State<'_, SignalState>,
) -> Result<Vec<SignalStickerPackSummary>, String> {
    request_worker(app, &state, |reply| WorkerCommand::ListStickerPacks {
        reply,
    })
    .await
}

#[tauri::command]
pub(crate) async fn signal_get_sticker_image(
    app: AppHandle,
    state: State<'_, SignalState>,
    pack_id: String,
    pack_key: String,
    sticker_id: u32,
) -> Result<SignalAttachmentData, String> {
    request_worker(app, &state, |reply| WorkerCommand::GetStickerImage {
        pack_id,
        pack_key,
        sticker_id,
        reply,
    })
    .await
}

#[tauri::command]
pub(crate) async fn signal_install_sticker_pack(
    app: AppHandle,
    state: State<'_, SignalState>,
    input: String,
) -> Result<SignalStickerPackSummary, String> {
    request_worker(app, &state, |reply| WorkerCommand::InstallStickerPack {
        input,
        reply,
    })
    .await
}

#[tauri::command]
pub(crate) async fn signal_remove_sticker_pack(
    app: AppHandle,
    state: State<'_, SignalState>,
    pack_id: String,
) -> Result<(), String> {
    request_worker(app, &state, |reply| WorkerCommand::RemoveStickerPack {
        pack_id,
        reply,
    })
    .await
}

#[tauri::command]
pub(crate) async fn signal_send_sticker(
    app: AppHandle,
    state: State<'_, SignalState>,
    thread_id: String,
    pack_id: String,
    pack_key: String,
    sticker_id: u32,
) -> Result<SignalMessage, String> {
    request_worker(app, &state, |reply| WorkerCommand::SendSticker {
        thread_id,
        pack_id,
        pack_key,
        sticker_id,
        reply,
    })
    .await
}

#[tauri::command]
pub(crate) async fn signal_set_chat_theme(
    app: AppHandle,
    state: State<'_, SignalState>,
    thread_id: String,
    theme: String,
) -> Result<String, String> {
    let clean = theme.trim().to_ascii_lowercase();
    if !is_valid_chat_theme(&clean) {
        return Err(format!("Unsupported chat theme: {theme}"));
    }
    let dir = signal_dir(&app)?;
    let (io_lock, inner) = {
        let mut guard = state.inner.lock().unwrap();
        if clean == "default" {
            guard.meta.chat_themes.remove(&thread_id);
        } else {
            guard.meta.chat_themes.insert(thread_id, clean.clone());
        }
        (Arc::clone(&guard.meta_io_lock), Arc::clone(&state.inner))
    };
    tokio::task::spawn_blocking(move || {
        let _io = io_lock.lock().unwrap();
        let snapshot = inner.lock().unwrap().meta.clone();
        snapshot.save(&dir)
    })
    .await
    .map_err(|error| format!("Unable to persist Signal chat theme: {error}"))??;
    emit_to_main(&app, EVENT_THREADS_UPDATED, &serde_json::json!({}));
    Ok(clean)
}
