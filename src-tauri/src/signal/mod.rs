//! Native Signal Messenger client backed by `presage` and `presage-store-sqlite`.

pub(crate) mod types;

use crate::services::badges::notify_service_message;
use crate::AppState;
use futures::{future, pin_mut, StreamExt};
use presage::libsignal_service::configuration::SignalServers;
use presage::libsignal_service::content::{Content, DataMessage};
use presage::libsignal_service::protocol::ServiceId;
use presage::manager::Registered;
use presage::model::messages::Received;
use presage::store::{
    ContentsStore, MessageIterationOrder, MessagesQueryParams, StateStore, Store, Thread,
};
use presage::Manager as SignalManager;
use presage_store_sqlite::{OnNewIdentity, SqliteConnectOptions, SqliteStore};
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, EventTarget, Manager, State};
use tokio::sync::{mpsc, oneshot, watch};

use types::{
    encode_thread_id, extract_text_message, make_message_id, parse_thread_id, render_qr_svg,
    EVENT_LINKING_URI, EVENT_MESSAGE_RECEIVED, EVENT_STATUS_CHANGED,
};
pub(crate) use types::{
    SignalConnectionStatus, SignalLinkingUriEvent, SignalMessage, SignalMessageReceivedEvent,
    SignalStatusChangedEvent, SignalStatusResponse, SignalThreadSummary, SIGNAL_RECIPE_ID,
};

const DEFAULT_DEVICE_NAME: &str = "Tauridium";
const MAX_MESSAGES_LIMIT: usize = 200;

#[derive(Default)]
struct SignalInner {
    manager: Option<SignalManager<SqliteStore, Registered>>,
    status: SignalConnectionStatus,
    device_name: Option<String>,
    error: Option<String>,
    shutdown_tx: Option<watch::Sender<bool>>,
    unread_counts: HashMap<String, usize>,
    generation: u64,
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
        let sender = self.ensure_worker(app);
        let _ = sender.send(WorkerCommand::Startup);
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
            match command {
                WorkerCommand::Startup => {
                    let app = app.clone();
                    let inner = Arc::clone(&inner);
                    tokio::task::spawn_local(async move {
                        handle_startup(app, inner).await;
                    });
                }
                WorkerCommand::StartLinking { device_name, reply } => {
                    let app = app.clone();
                    let inner = Arc::clone(&inner);
                    tokio::task::spawn_local(async move {
                        handle_start_linking(app, inner, device_name, reply).await;
                    });
                }
                WorkerCommand::ListThreads { reply } => {
                    let inner = Arc::clone(&inner);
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
                    let inner = Arc::clone(&inner);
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
                    let inner = Arc::clone(&inner);
                    tokio::task::spawn_local(async move {
                        let _ = reply.send(handle_send_message(inner, &thread_id, body).await);
                    });
                }
                WorkerCommand::Unlink { reply } => {
                    let app = app.clone();
                    let inner = Arc::clone(&inner);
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

fn signal_db_path(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(signal_dir(app)?.join("signal.db"))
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
    let total: usize = inner.lock().unwrap().unread_counts.values().sum();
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
) {
    tokio::task::spawn_local(async move {
        receive_loop(app, inner, manager, generation, shutdown_rx).await;
    });
}

async fn handle_startup(app: AppHandle, inner: Arc<Mutex<SignalInner>>) {
    let Ok(db_path) = signal_db_path(&app) else {
        return;
    };
    if !db_path.exists() {
        return;
    }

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
                guard.status = SignalConnectionStatus::Connected;
                guard.error = None;
                (guard.generation, rx)
            };
            emit_to_main(
                &app,
                EVENT_STATUS_CHANGED,
                &SignalStatusChangedEvent {
                    status: SignalConnectionStatus::Connected,
                    error: None,
                },
            );
            start_receive_loop(app, inner, manager, generation, shutdown_rx);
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
        guard.unread_counts.clear();
        (guard.generation, rx, guard.manager.take())
    };
    if let Some(prev) = previous_manager {
        let _ = prev.store().close().await;
    }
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
            let uri = url.to_string();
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

    let link_and_uri = future::join(link_fut, uri_fut);
    let outcome = tokio::select! {
        _ = shutdown_rx.changed() => return,
        result = link_and_uri => result,
    };

    if current_generation(&inner) != generation {
        return;
    }

    match outcome {
        (Ok(manager), remaining_reply) => {
            if let Some(tx) = remaining_reply {
                let _ = tx.send(Ok(()));
            }
            let _ = manager.sync_from_storage_service().await;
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
            start_receive_loop(app, inner, manager, generation, receive_rx);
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
) {
    let mut backoff_secs = 2u64;
    let mut synced_storage = false;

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
                        let _ = manager.sync_from_storage_service().await;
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
    let own_id = Some(ServiceId::from(
        manager.registration_data().service_ids.aci(),
    ));
    let Some(extracted) = extract_text_message(content, own_id) else {
        return;
    };

    let thread_id = encode_thread_id(&extracted.thread);
    let sender_name = resolve_sender_name(manager, &content.metadata.sender).await;
    let message = SignalMessage {
        id: make_message_id(extracted.timestamp, &extracted.sender_id),
        thread_id: thread_id.clone(),
        sender_id: extracted.sender_id,
        sender_name: sender_name.clone(),
        body: extracted.body.clone(),
        timestamp: extracted.timestamp,
        is_outgoing: extracted.is_outgoing,
    };

    if !message.is_outgoing {
        {
            let mut guard = inner.lock().unwrap();
            *guard.unread_counts.entry(thread_id.clone()).or_insert(0) += 1;
        }
        sync_tauridium_unread(app, inner);
        let thread_title = resolve_thread_title(manager, &extracted.thread).await;
        let notif_title = match &extracted.thread {
            Thread::Group(_) => format!("{sender_name} ({thread_title})"),
            Thread::Contact(_) => thread_title,
        };
        notify_signal_incoming(app, &notif_title, &message.body);
    }

    emit_to_main(
        app,
        EVENT_MESSAGE_RECEIVED,
        &SignalMessageReceivedEvent { thread_id, message },
    );
}

async fn resolve_sender_name(
    manager: &SignalManager<SqliteStore, Registered>,
    sender: &ServiceId,
) -> String {
    if let Ok(Some(contact)) = manager.store().contact_by_id(sender).await {
        if !contact.name.trim().is_empty() {
            return contact.name;
        }
        if let Some(phone) = contact.phone_number {
            return phone.to_string();
        }
    }
    sender.service_id_string()
}

async fn resolve_thread_title(
    manager: &SignalManager<SqliteStore, Registered>,
    thread: &Thread,
) -> String {
    match thread {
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

async fn latest_text_in_thread(
    store: &SqliteStore,
    thread: &Thread,
    own_id: Option<ServiceId>,
) -> Option<(String, u64)> {
    let params = MessagesQueryParams::from(..).limit(20);
    let iter = store.messages(thread, params).await.ok()?;
    for content in iter.flatten() {
        if let Some(msg) = extract_text_message(&content, own_id) {
            return Some((msg.body, msg.timestamp));
        }
    }
    None
}

async fn handle_list_threads(
    inner: Arc<Mutex<SignalInner>>,
) -> Result<Vec<SignalThreadSummary>, String> {
    let manager = require_manager(&inner)?;
    let store = manager.store();
    let own_id = Some(ServiceId::from(
        manager.registration_data().service_ids.aci(),
    ));
    let unread_snapshot = inner.lock().unwrap().unread_counts.clone();

    let mut threads = Vec::new();

    if let Ok(contacts) = store.contacts().await {
        for contact in contacts.flatten() {
            let service_id = ServiceId::from(presage::libsignal_service::protocol::Aci::from(
                contact.uuid,
            ));
            let thread = Thread::Contact(service_id);
            let thread_id = encode_thread_id(&thread);
            let title = if !contact.name.trim().is_empty() {
                contact.name
            } else if let Some(phone) = contact.phone_number {
                phone.to_string()
            } else {
                service_id.service_id_string()
            };
            let latest = latest_text_in_thread(store, &thread, own_id).await;
            let unread_count = unread_snapshot.get(&thread_id).copied().unwrap_or(0);
            threads.push(SignalThreadSummary {
                thread_id,
                title,
                is_group: false,
                last_message: latest.as_ref().map(|(body, _)| body.clone()),
                last_timestamp: latest.map(|(_, ts)| ts),
                unread_count,
            });
        }
    }

    if let Ok(groups) = store.groups().await {
        for (master_key, group) in groups.flatten() {
            let thread = Thread::Group(master_key);
            let thread_id = encode_thread_id(&thread);
            let title = if group.title.trim().is_empty() {
                "Group".to_string()
            } else {
                group.title
            };
            let latest = latest_text_in_thread(store, &thread, own_id).await;
            let unread_count = unread_snapshot.get(&thread_id).copied().unwrap_or(0);
            threads.push(SignalThreadSummary {
                thread_id,
                title,
                is_group: true,
                last_message: latest.as_ref().map(|(body, _)| body.clone()),
                last_timestamp: latest.map(|(_, ts)| ts),
                unread_count,
            });
        }
    }

    threads.sort_by(|left, right| {
        right
            .last_timestamp
            .cmp(&left.last_timestamp)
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

    let mut contact_names = HashMap::new();
    if let Ok(contacts) = store.contacts().await {
        for contact in contacts.flatten() {
            let sid = ServiceId::from(presage::libsignal_service::protocol::Aci::from(
                contact.uuid,
            ));
            let label = if !contact.name.trim().is_empty() {
                contact.name
            } else if let Some(phone) = contact.phone_number {
                phone.to_string()
            } else {
                sid.service_id_string()
            };
            contact_names.insert(sid.service_id_string(), label);
        }
    }

    let raw_iter = match before_timestamp {
        Some(before) => {
            let params = MessagesQueryParams {
                range: ..before,
                limit: Some(fetch_limit),
                order: MessageIterationOrder::TimestampDescending,
            };
            store.messages(&thread, params).await
        }
        None => {
            let params = MessagesQueryParams {
                range: ..,
                limit: Some(fetch_limit),
                order: MessageIterationOrder::TimestampDescending,
            };
            store.messages(&thread, params).await
        }
    }
    .map_err(|error| format!("Unable to load Signal messages: {error}"))?;

    let mut messages = Vec::with_capacity(limit);
    for content in raw_iter.flatten() {
        let Some(extracted) = extract_text_message(&content, own_id) else {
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
        messages.push(SignalMessage {
            id: make_message_id(extracted.timestamp, &extracted.sender_id),
            thread_id: thread_id.to_owned(),
            sender_id: extracted.sender_id,
            sender_name,
            body: extracted.body,
            timestamp: extracted.timestamp,
            is_outgoing: extracted.is_outgoing,
        });
        if messages.len() >= limit {
            break;
        }
    }

    messages.reverse();
    Ok(messages)
}

async fn handle_send_message(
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

    let sender_id = sent.metadata.sender.service_id_string();
    Ok(SignalMessage {
        id: make_message_id(timestamp, &sender_id),
        thread_id: thread_id.to_owned(),
        sender_id,
        sender_name: "You".to_string(),
        body,
        timestamp,
        is_outgoing: true,
    })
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
        guard.unread_counts.clear();
        guard.status = SignalConnectionStatus::Unlinked;
        guard.manager.take()
    };

    if let Some(manager) = previous_manager {
        let _ = manager.unlink_self().await;
        let _ = manager.store().close().await;
    }

    if let Ok(dir) = signal_dir(&app) {
        for suffix in ["signal.db", "signal.db-wal", "signal.db-shm"] {
            let file = dir.join(suffix);
            if file.exists() {
                let _ = std::fs::remove_file(&file);
            }
        }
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
    let (reply_tx, reply_rx) = oneshot::channel();
    state
        .ensure_worker(app)
        .send(WorkerCommand::StartLinking {
            device_name,
            reply: reply_tx,
        })
        .map_err(|_| "Signal worker is unavailable".to_string())?;
    reply_rx
        .await
        .map_err(|_| "Signal linking was cancelled".to_string())?
}

#[tauri::command]
pub(crate) async fn signal_list_threads(
    app: AppHandle,
    state: State<'_, SignalState>,
) -> Result<Vec<SignalThreadSummary>, String> {
    let (reply_tx, reply_rx) = oneshot::channel();
    state
        .ensure_worker(app)
        .send(WorkerCommand::ListThreads { reply: reply_tx })
        .map_err(|_| "Signal worker is unavailable".to_string())?;
    reply_rx
        .await
        .map_err(|_| "Signal worker closed unexpectedly".to_string())?
}

#[tauri::command]
pub(crate) async fn signal_get_messages(
    app: AppHandle,
    state: State<'_, SignalState>,
    thread_id: String,
    limit: usize,
    before_timestamp: Option<u64>,
) -> Result<Vec<SignalMessage>, String> {
    let (reply_tx, reply_rx) = oneshot::channel();
    state
        .ensure_worker(app)
        .send(WorkerCommand::GetMessages {
            thread_id,
            limit,
            before_timestamp,
            reply: reply_tx,
        })
        .map_err(|_| "Signal worker is unavailable".to_string())?;
    reply_rx
        .await
        .map_err(|_| "Signal worker closed unexpectedly".to_string())?
}

#[tauri::command]
pub(crate) async fn signal_send_message(
    app: AppHandle,
    state: State<'_, SignalState>,
    thread_id: String,
    body: String,
) -> Result<SignalMessage, String> {
    let (reply_tx, reply_rx) = oneshot::channel();
    state
        .ensure_worker(app)
        .send(WorkerCommand::SendMessage {
            thread_id,
            body,
            reply: reply_tx,
        })
        .map_err(|_| "Signal worker is unavailable".to_string())?;
    reply_rx
        .await
        .map_err(|_| "Signal worker closed unexpectedly".to_string())?
}

#[tauri::command]
pub(crate) fn signal_mark_read(
    app: AppHandle,
    state: State<'_, SignalState>,
    thread_id: String,
) -> Result<(), String> {
    state.inner.lock().unwrap().unread_counts.remove(&thread_id);
    sync_tauridium_unread(&app, &state.inner);
    Ok(())
}

#[tauri::command]
pub(crate) async fn signal_unlink(
    app: AppHandle,
    state: State<'_, SignalState>,
) -> Result<(), String> {
    let (reply_tx, reply_rx) = oneshot::channel();
    state
        .ensure_worker(app)
        .send(WorkerCommand::Unlink { reply: reply_tx })
        .map_err(|_| "Signal worker is unavailable".to_string())?;
    reply_rx
        .await
        .map_err(|_| "Signal worker closed unexpectedly".to_string())?
}
