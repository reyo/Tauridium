//! Native Signal Messenger client backed by `presage` and `presage-store-sqlite`.

mod gif;
mod history;
mod meta;
pub(crate) mod types;

use crate::services::badges::notify_service_message;
use crate::AppState;
use base64::Engine;
use futures::{future, pin_mut, AsyncReadExt, StreamExt};
use gif::{
    download_gif_media, normalize_gif_provider, search_gifs, SignalGifConfig, SignalGifItem,
    DEFAULT_GIF_PROVIDER,
};
use meta::{
    build_push_service, load_blocked_thread_ids, refresh_missing_profile_names,
    stored_profile_name, sync_storage_metadata, SignalMeta,
};
use presage::libsignal_service::attachment_cipher::decrypt_in_place;
use presage::libsignal_service::configuration::SignalServers;
use presage::libsignal_service::content::{
    Content, ContentBody, DataMessage, GroupContextV2, Reaction, ReceiptMessage, SyncMessage,
};
use presage::libsignal_service::prelude::{GroupMasterKey, GroupSecretParams, ProfileKey};
use presage::libsignal_service::proto::attachment_pointer::Flags as AttachmentPointerFlags;
use presage::libsignal_service::proto::sync_message::Content as SyncContent;
use presage::libsignal_service::proto::{
    addressable_message, conversation_identifier, receipt_message, sync_message,
    AddressableMessage, AttachmentPointer, ConversationIdentifier,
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
use tauri::{AppHandle, Emitter, EventTarget, Manager, State};
use tokio::sync::{mpsc, oneshot, watch};

use types::{
    attachment_preview_label, delivery_status_for, detect_image_mime, detect_media_mime,
    encode_hex, encode_thread_id, extract_data_message, extract_display_message, extract_reaction,
    guess_mime_type, make_message_id, map_attachments, parse_thread_id, render_qr_svg,
    summarize_reactions, EVENT_LINKING_URI, EVENT_MESSAGE_RECEIVED, EVENT_REACTION_UPDATED,
    EVENT_RECEIPT_UPDATED, EVENT_STATUS_CHANGED, EVENT_THREADS_UPDATED,
};
pub(crate) use types::{
    SignalAttachmentData, SignalConnectionStatus, SignalLinkingUriEvent, SignalMessage,
    SignalMessageReceivedEvent, SignalReaction, SignalReactionUpdatedEvent,
    SignalReceiptUpdatedEvent, SignalStatusChangedEvent, SignalStatusResponse, SignalThreadSummary,
    SIGNAL_RECIPE_ID,
};

const DEFAULT_DEVICE_NAME: &str = "Tauridium";
const MAX_MESSAGES_LIMIT: usize = 200;
const MAX_ATTACHMENTS_PER_MESSAGE: usize = 32;
const MAX_ATTACHMENT_BYTES: usize = 100 * 1024 * 1024;
const MAX_CACHED_ATTACHMENT_BYTES: usize = 10 * 1024 * 1024;
const BACKFILL_TIMEOUT_SECS: u64 = 45;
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

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AttachmentInput {
    file_path: Option<String>,
    file_name: Option<String>,
    content_type: Option<String>,
    data_base64: Option<String>,
    #[serde(default)]
    is_gif: bool,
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
                            handle_get_messages(inner, &thread_id, limit, before_timestamp).await,
                        );
                    });
                }
                WorkerCommand::SendMessage {
                    thread_id,
                    body,
                    reply,
                } => {
                    tokio::task::spawn_local(async move {
                        let _ = reply.send(handle_send_message(app, inner, &thread_id, body).await);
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
    {
        let mut guard = inner.lock().unwrap();
        guard.blocked = blocked;
        guard.meta.pinned_order = meta_copy.pinned_order;
        guard.meta.archived = meta_copy.archived;
        guard.meta.hidden = meta_copy.hidden;
        guard.meta.marked_unread.extend(meta_copy.marked_unread);
    }
    persist_meta(app, inner);
    sync_tauridium_unread(app, inner);
    emit_to_main(app, EVENT_THREADS_UPDATED, &serde_json::json!({}));
}

async fn handle_startup(app: AppHandle, inner: Arc<Mutex<SignalInner>>) {
    let Ok(dir) = signal_dir(&app) else { return };
    if !dir.join("signal.db").exists() {
        return;
    }

    let loaded_meta = SignalMeta::load(&dir);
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

async fn receive_loop(
    app: AppHandle,
    inner: Arc<Mutex<SignalInner>>,
    mut manager: SignalManager<SqliteStore, Registered>,
    generation: u64,
    mut shutdown_rx: watch::Receiver<bool>,
    mut synced_storage: bool,
) {
    let mut backoff_secs = 2u64;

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
            let next_item = tokio::select! {
                _ = shutdown_rx.changed() => return,
                item = messages.next() => item,
            };

            match next_item {
                Some(Received::QueueEmpty) => {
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

async fn process_received_content(
    app: &AppHandle,
    inner: &Arc<Mutex<SignalInner>>,
    manager: &SignalManager<SqliteStore, Registered>,
    content: &Content,
) {
    let own_aci: ServiceId = manager.registration_data().service_ids.aci().into();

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
            let (changed, delivered_until, read_until) = {
                let mut guard = inner.lock().unwrap();
                let changed = match rtype {
                    receipt_message::Type::Delivery => {
                        guard.meta.record_delivered(&thread_id, max_ts)
                    }
                    receipt_message::Type::Read | receipt_message::Type::Viewed => {
                        guard.meta.record_read(&thread_id, max_ts)
                    }
                };
                (
                    changed,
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
                // `presage` already ran `sync_from_storage_service()` before yielding this content.
                let mut sync_mgr = manager.clone();
                let app_sync = app.clone();
                let inner_sync = Arc::clone(inner);
                tokio::task::spawn_local(async move {
                    run_metadata_and_profile_sync(&app_sync, &inner_sync, &mut sync_mgr, false)
                        .await;
                });
                return;
            }
            Some(SyncContent::DeleteForMe(_)) => {
                inner.lock().unwrap().latest_cache.clear();
                emit_to_main(app, EVENT_THREADS_UPDATED, &serde_json::json!({}));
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

    // 3. Handle incoming or synced-outgoing message reactions.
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

    // 4. Handle incoming or synced-outgoing display messages.
    let Some(extracted) = extract_display_message(content, Some(own_aci)) else {
        return;
    };

    let thread_id = encode_thread_id(&extracted.thread);
    let sender_name = resolve_sender_name(manager, &content.metadata.sender).await;
    let (delivered_until, read_until) = {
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
        )
    };
    let delivery_status = delivery_status_for(
        extracted.is_outgoing,
        extracted.timestamp,
        delivered_until,
        read_until,
    );

    let preview = if !extracted.body.is_empty() {
        extracted.body.clone()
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
            let thread_title = resolve_thread_title(manager, &extracted.thread).await;
            let notif_title = match &extracted.thread {
                Thread::Group(_) => format!("{sender_name} ({thread_title})"),
                Thread::Contact(_) => thread_title,
            };
            notify_signal_incoming(app, &notif_title, &preview);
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
    let mut found = None;
    let params = MessagesQueryParams::from(..).limit(5);
    if let Ok(iter) = store.messages(thread, params).await {
        for content in iter.flatten() {
            if let Some(msg) = extract_display_message(&content, own_id) {
                let preview = if !msg.body.is_empty() {
                    Some(msg.body)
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

async fn handle_list_threads(
    inner: Arc<Mutex<SignalInner>>,
) -> Result<Vec<SignalThreadSummary>, String> {
    let manager = require_manager(&inner)?;
    let store = manager.store();
    let own_aci: ServiceId = manager.registration_data().service_ids.aci().into();
    let own_id = Some(own_aci);
    let (meta_snapshot, blocked) = {
        let guard = inner.lock().unwrap();
        (guard.meta.clone(), guard.blocked.clone())
    };

    let mut threads = Vec::new();
    let mut seen_thread_ids = HashSet::new();

    if let Ok(contacts) = store.contacts().await {
        for contact in contacts.flatten() {
            let service_id = ServiceId::from(Aci::from(contact.uuid));
            let thread = Thread::Contact(service_id);
            let thread_id = encode_thread_id(&thread);
            if !seen_thread_ids.insert(thread_id.clone()) || blocked.contains(&thread_id) {
                continue;
            }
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

            if meta_snapshot.hidden.contains(&thread_id)
                && latest.is_none()
                && !is_pinned
                && unread_count == 0
                && !marked_unread
            {
                continue;
            }

            let title = if is_note_to_self {
                "Note to Self".to_string()
            } else if let Some(name) = resolve_contact_name(store, &contact).await {
                name
            } else if latest.is_none() && !is_pinned {
                continue;
            } else {
                service_id.service_id_string()
            };

            let has_avatar = contact.profile_key.len() == 32;
            threads.push(SignalThreadSummary {
                thread_id,
                title,
                is_group: false,
                is_note_to_self,
                is_pinned,
                pin_order,
                is_archived,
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
        threads.push(SignalThreadSummary {
            thread_id: self_thread_id.clone(),
            title: "Note to Self".to_string(),
            is_group: false,
            is_note_to_self: true,
            is_pinned: pin_order.is_some(),
            pin_order,
            is_archived: meta_snapshot.archived.contains(&self_thread_id),
            last_message: latest.as_ref().map(|(body, _)| body.clone()),
            last_timestamp: latest.map(|(_, ts)| ts),
            unread_count: 0,
            marked_unread: meta_snapshot.marked_unread.contains(&self_thread_id),
            has_avatar: false,
        });
    }

    if let Ok(groups) = store.groups().await {
        for (master_key, group) in groups.flatten() {
            let thread = Thread::Group(master_key);
            let thread_id = encode_thread_id(&thread);
            if !seen_thread_ids.insert(thread_id.clone()) || blocked.contains(&thread_id) {
                continue;
            }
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
            let has_avatar = !group.avatar.is_empty();
            threads.push(SignalThreadSummary {
                thread_id: thread_id.clone(),
                title,
                is_group: true,
                is_note_to_self: false,
                is_pinned: pin_order.is_some(),
                pin_order,
                is_archived: meta_snapshot.archived.contains(&thread_id),
                last_message: latest.as_ref().map(|(body, _)| body.clone()),
                last_timestamp: latest.map(|(_, ts)| ts),
                unread_count,
                marked_unread,
                has_avatar,
            });
        }
    }

    threads.sort_by(|left, right| {
        right
            .is_pinned
            .cmp(&left.is_pinned)
            .then_with(|| left.pin_order.cmp(&right.pin_order))
            .then_with(|| left.is_archived.cmp(&right.is_archived))
            .then_with(|| right.last_timestamp.cmp(&left.last_timestamp))
            .then_with(|| left.title.to_lowercase().cmp(&right.title.to_lowercase()))
    });

    Ok(threads)
}

async fn handle_get_messages(
    inner: Arc<Mutex<SignalInner>>,
    thread_id: &str,
    limit: usize,
    before_timestamp: Option<u64>,
) -> Result<Vec<SignalMessage>, String> {
    let manager = require_manager(&inner)?;
    let thread = parse_thread_id(thread_id)?;
    let store = manager.store();
    let own_id = Some(ServiceId::from(
        manager.registration_data().service_ids.aci(),
    ));
    let limit = limit.clamp(1, MAX_MESSAGES_LIMIT);
    let fetch_limit = (limit.saturating_mul(3)).min(600) as u64;

    let (delivered_until, read_until) = {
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
        )
    };

    let mut contact_names = HashMap::new();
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

    // Fold any reaction rows stored in SQLite chronologically, then overlay meta.reactions
    // (which includes backup-imported and live reactions outside the current page window).
    let mut reactions_by_ts: HashMap<u64, HashMap<String, String>> = HashMap::new();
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
    let own_id_str = own_id.map(|id| id.service_id_string());

    let mut messages = Vec::with_capacity(limit);
    for content in &raw_contents {
        let Some(extracted) = extract_display_message(content, own_id) else {
            continue;
        };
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
            .map(|by_author| summarize_reactions(by_author, own_id_str.as_deref(), &contact_names))
            .unwrap_or_default();
        messages.push(SignalMessage {
            id: make_message_id(extracted.timestamp, &extracted.sender_id),
            thread_id: thread_id.to_owned(),
            sender_id: extracted.sender_id,
            sender_name,
            body: extracted.body,
            timestamp: extracted.timestamp,
            is_outgoing: extracted.is_outgoing,
            delivery_status,
            attachments: extracted.attachments,
            reactions,
        });
        if messages.len() >= limit {
            break;
        }
    }

    messages.reverse();
    Ok(messages)
}

async fn handle_send_message(
    app: AppHandle,
    inner: Arc<Mutex<SignalInner>>,
    thread_id: &str,
    body: String,
) -> Result<SignalMessage, String> {
    let body = body.trim().to_string();
    if body.is_empty() {
        return Err("Message body cannot be empty".to_string());
    }

    let mut manager = require_manager(&inner)?;
    let thread = parse_thread_id(thread_id)?;
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| format!("System clock error: {error}"))?
        .as_millis() as u64;

    let data_message = DataMessage {
        body: Some(body.clone()),
        timestamp: Some(timestamp),
        ..Default::default()
    };

    let sent = match &thread {
        Thread::Contact(service_id) => manager
            .send_message(*service_id, data_message, timestamp)
            .await
            .map_err(|error| format!("Unable to send Signal message: {error}"))?,
        Thread::Group(master_key) => manager
            .send_message_to_group(master_key, data_message, timestamp)
            .await
            .map_err(|error| format!("Unable to send Signal group message: {error}"))?,
    };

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

    let mut manager = require_manager(&inner)?;
    let thread = parse_thread_id(&args.thread_id)?;

    let mut prepared: Vec<(AttachmentSpec, Vec<u8>, bool)> =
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
        let spec = AttachmentSpec {
            content_type,
            length: bytes.len(),
            file_name,
            preview: None,
            voice_note: None,
            borderless: None,
            width: None,
            height: None,
            caption: None,
            blur_hash: None,
        };
        prepared.push((spec, bytes, is_gif));
    }

    let gif_flags: Vec<bool> = prepared.iter().map(|(_, _, is_gif)| *is_gif).collect();
    let cacheable_bytes: Vec<Option<Vec<u8>>> = prepared
        .iter()
        .map(|(_, bytes, _)| (bytes.len() <= MAX_CACHED_ATTACHMENT_BYTES).then(|| bytes.clone()))
        .collect();
    let upload_items: Vec<(AttachmentSpec, Vec<u8>)> = prepared
        .into_iter()
        .map(|(spec, bytes, _)| (spec, bytes))
        .collect();

    let upload_results = manager
        .upload_attachments(upload_items)
        .await
        .map_err(|error| format!("Unable to upload Signal attachments: {error}"))?;

    let mut pointers = Vec::with_capacity(upload_results.len());
    for (upload, is_gif) in upload_results.into_iter().zip(gif_flags) {
        let mut pointer = upload
            .map_err(|error| format!("Unable to finalize Signal attachment upload: {error}"))?;
        if is_gif {
            pointer.flags = Some(pointer.flags.unwrap_or(0) | (AttachmentPointerFlags::Gif as u32));
        }
        pointers.push(pointer);
    }
    let attachments_dto = map_attachments(&pointers);

    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| format!("System clock error: {error}"))?
        .as_millis() as u64;

    let body_trimmed = args
        .body
        .map(|b| b.trim().to_string())
        .filter(|b| !b.is_empty());

    let data_message = DataMessage {
        body: body_trimmed.clone(),
        attachments: pointers,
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

    // Best-effort cache of sent media so reopening/reloading renders instantly without CDN roundtrips.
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

    let preview = body_trimmed
        .clone()
        .or_else(|| attachment_preview_label(&attachments_dto))
        .unwrap_or_else(|| "Attachment".to_string());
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

            for content in iter.flatten() {
                let Some(extracted) = extract_display_message(&content, Some(own_aci)) else {
                    continue;
                };
                if extracted.is_outgoing || extracted.timestamp <= previous_watermark {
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

            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0);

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
) -> Result<SignalMessage, String> {
    request_worker(app, &state, |reply| WorkerCommand::SendMessage {
        thread_id,
        body,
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
            raw_bytes: Some(downloaded.bytes),
        }],
    };
    request_worker(app, &state, |reply| WorkerCommand::SendAttachment {
        args,
        reply,
    })
    .await
}
