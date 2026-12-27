import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export const SIGNAL_RECIPE_ID = "tauridium-signal";

export type SignalConnectionStatus = "unlinked" | "linking" | "connected" | "error";

export interface SignalStatusResponse {
    status: SignalConnectionStatus;
    device_name: string | null;
    error: string | null;
}

export interface SignalLinkingUriEvent {
    uri: string;
    qr_svg: string;
}

export interface SignalStatusChangedEvent {
    status: SignalConnectionStatus;
    error: string | null;
}

export interface SignalSyncProgressEvent {
    stage: string;
    detail: string | null;
}

export interface SignalReceiptUpdatedEvent {
    thread_id: string;
    delivered_until: number;
    read_until: number;
}

export interface SignalReaction {
    emoji: string;
    count: number;
    reacted_by_me: boolean;
    senders: string[];
}

export interface SignalReactionUpdatedEvent {
    thread_id: string;
    target_timestamp: number;
    reactions: SignalReaction[];
}

export interface SignalAttachment {
    index: number;
    content_type: string;
    file_name: string | null;
    size: number | null;
    is_image: boolean;
    is_video: boolean;
    is_gif: boolean;
    width: number | null;
    height: number | null;
}

export interface SignalAttachmentData {
    content_type: string;
    file_name: string | null;
    data_base64: string;
}

export interface SignalThreadSummary {
    thread_id: string;
    title: string;
    is_group: boolean;
    is_note_to_self: boolean;
    is_pinned: boolean;
    pin_order: number | null;
    is_archived: boolean;
    last_message: string | null;
    last_timestamp: number | null;
    unread_count: number;
    marked_unread: boolean;
    has_avatar: boolean;
}

export interface SignalMessage {
    id: string;
    thread_id: string;
    sender_id: string;
    sender_name: string;
    body: string;
    timestamp: number;
    is_outgoing: boolean;
    delivery_status: "sent" | "delivered" | "read" | "received" | string;
    attachments: SignalAttachment[];
    reactions: SignalReaction[];
}

export interface SignalMessageReceivedEvent {
    thread_id: string;
    message: SignalMessage;
}

export interface SendAttachmentItem {
    filePath?: string | null;
    fileName?: string | null;
    contentType?: string | null;
    dataBase64?: string | null;
    isGif?: boolean;
}

export interface SendAttachmentParams {
    threadId: string;
    body?: string | null;
    attachments: SendAttachmentItem[];
}

export interface SendReactionParams {
    threadId: string;
    targetAuthorId: string;
    targetTimestamp: number;
    emoji: string;
    remove?: boolean;
}

export type SignalGifProvider = "klipy" | "giphy";

export interface SignalGifConfig {
    provider: SignalGifProvider;
    klipy_api_key: string;
    giphy_api_key: string;
}

export interface SignalGifItem {
    id: string;
    title: string;
    preview_url: string;
    media_url: string;
    content_type: string;
    width: number | null;
    height: number | null;
    provider: SignalGifProvider | string;
}

export interface SetGifConfigParams {
    provider: SignalGifProvider;
    klipyApiKey?: string | null;
    giphyApiKey?: string | null;
}

export function signalGetStatus(): Promise<SignalStatusResponse> {
    return invoke<SignalStatusResponse>("signal_get_status");
}

export function signalStartLinking(deviceName: string): Promise<void> {
    return invoke<void>("signal_start_linking", { deviceName });
}

export function signalListThreads(): Promise<SignalThreadSummary[]> {
    return invoke<SignalThreadSummary[]>("signal_list_threads");
}

export function signalGetMessages(
    threadId: string,
    limit: number,
    beforeTimestamp: number | null = null,
): Promise<SignalMessage[]> {
    return invoke<SignalMessage[]>("signal_get_messages", {
        threadId,
        limit,
        beforeTimestamp,
    });
}

export function signalSendMessage(threadId: string, body: string): Promise<SignalMessage> {
    return invoke<SignalMessage>("signal_send_message", { threadId, body });
}

export function signalSendAttachment(params: SendAttachmentParams): Promise<SignalMessage> {
    return invoke<SignalMessage>("signal_send_attachment", {
        payload: {
            threadId: params.threadId,
            body: params.body ?? null,
            attachments: params.attachments.map((att) => ({
                filePath: att.filePath ?? null,
                fileName: att.fileName ?? null,
                contentType: att.contentType ?? null,
                dataBase64: att.dataBase64 ?? null,
                isGif: att.isGif ?? false,
            })),
        },
    });
}

export function signalSendReaction(params: SendReactionParams): Promise<SignalReaction[]> {
    return invoke<SignalReaction[]>("signal_send_reaction", {
        payload: {
            threadId: params.threadId,
            targetAuthorId: params.targetAuthorId,
            targetTimestamp: params.targetTimestamp,
            emoji: params.emoji,
            remove: params.remove ?? false,
        },
    });
}

export function signalGetAvatar(threadId: string): Promise<string | null> {
    return invoke<string | null>("signal_get_avatar", { threadId });
}

export function signalGetAttachment(
    threadId: string,
    timestamp: number,
    attachmentIndex: number,
): Promise<SignalAttachmentData> {
    return invoke<SignalAttachmentData>("signal_get_attachment", {
        threadId,
        timestamp,
        attachmentIndex,
    });
}

export function signalMarkRead(threadId: string): Promise<void> {
    return invoke<void>("signal_mark_read", { threadId });
}

export function signalSetUnread(threadId: string, unread: boolean): Promise<void> {
    return invoke<void>("signal_set_unread", { threadId, unread });
}

export function signalSyncContacts(): Promise<void> {
    return invoke<void>("signal_sync_contacts");
}

export function signalUnlink(): Promise<void> {
    return invoke<void>("signal_unlink");
}

export function signalGetGifConfig(): Promise<SignalGifConfig> {
    return invoke<SignalGifConfig>("signal_get_gif_config");
}

export function signalSetGifConfig(params: SetGifConfigParams): Promise<SignalGifConfig> {
    return invoke<SignalGifConfig>("signal_set_gif_config", {
        payload: {
            provider: params.provider,
            klipyApiKey: params.klipyApiKey ?? null,
            giphyApiKey: params.giphyApiKey ?? null,
        },
    });
}

export function signalSearchGifs(query: string, limit = 24): Promise<SignalGifItem[]> {
    return invoke<SignalGifItem[]>("signal_search_gifs", { query, limit });
}

export function signalSendGif(
    threadId: string,
    mediaUrl: string,
    title: string | null = null,
): Promise<SignalMessage> {
    return invoke<SignalMessage>("signal_send_gif", { threadId, mediaUrl, title });
}

export function onSignalLinkingUri(
    handler: (payload: SignalLinkingUriEvent) => void,
): Promise<UnlistenFn> {
    return listen<SignalLinkingUriEvent>("signal_linking_uri", (event) => handler(event.payload));
}

export function onSignalStatusChanged(
    handler: (payload: SignalStatusChangedEvent) => void,
): Promise<UnlistenFn> {
    return listen<SignalStatusChangedEvent>("signal_status_changed", (event) =>
        handler(event.payload),
    );
}

export function onSignalMessageReceived(
    handler: (payload: SignalMessageReceivedEvent) => void,
): Promise<UnlistenFn> {
    return listen<SignalMessageReceivedEvent>("signal_message_received", (event) =>
        handler(event.payload),
    );
}

export function onSignalThreadsUpdated(handler: () => void): Promise<UnlistenFn> {
    return listen("signal_threads_updated", () => handler());
}

export function onSignalReceiptUpdated(
    handler: (payload: SignalReceiptUpdatedEvent) => void,
): Promise<UnlistenFn> {
    return listen<SignalReceiptUpdatedEvent>("signal_receipt_updated", (event) =>
        handler(event.payload),
    );
}

export function onSignalReactionUpdated(
    handler: (payload: SignalReactionUpdatedEvent) => void,
): Promise<UnlistenFn> {
    return listen<SignalReactionUpdatedEvent>("signal_reaction_updated", (event) =>
        handler(event.payload),
    );
}

export function onSignalSyncProgress(
    handler: (payload: SignalSyncProgressEvent) => void,
): Promise<UnlistenFn> {
    return listen<SignalSyncProgressEvent>("signal_sync_progress", (event) =>
        handler(event.payload),
    );
}
