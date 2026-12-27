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

export interface SignalMessageDeletedEvent {
    thread_id: string;
    timestamp: number;
    deleted_by_me: boolean;
    hard_delete: boolean;
}

export interface SignalBodyRange {
    start: number;
    length: number;
    style: "bold" | "italic" | "spoiler" | "strikethrough" | "monospace" | string | null;
    mention_id: string | null;
    mention_name: string | null;
}

export interface SignalMessageEditedEvent {
    thread_id: string;
    target_timestamp: number;
    body: string;
    body_ranges: SignalBodyRange[];
}

export interface SignalTypingUpdatedEvent {
    thread_id: string;
    sender_id: string;
    sender_name: string;
    started: boolean;
}

export interface SignalQuote {
    id: number;
    author_id: string;
    author_name: string;
    text: string;
    attachment_label: string | null;
}

export interface SignalLinkPreview {
    url: string;
    title: string;
    description: string;
    has_image: boolean;
}

export interface SignalSticker {
    emoji: string | null;
    content_type: string;
    has_data: boolean;
}

export interface SignalAttachment {
    index: number;
    content_type: string;
    file_name: string | null;
    size: number | null;
    is_image: boolean;
    is_video: boolean;
    is_gif: boolean;
    is_audio: boolean;
    is_voice_note: boolean;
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
    is_muted: boolean;
    is_blocked: boolean;
    expire_timer: number;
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
    is_edited: boolean;
    is_deleted: boolean;
    deleted_by_me: boolean;
    quote: SignalQuote | null;
    body_ranges: SignalBodyRange[];
    previews: SignalLinkPreview[];
    sticker: SignalSticker | null;
    is_view_once: boolean;
    is_view_once_viewed: boolean;
    expires_in_seconds: number;
    expires_at: number | null;
}

export interface SignalMessageReceivedEvent {
    thread_id: string;
    message: SignalMessage;
}

export interface SignalSearchResult {
    thread_id: string;
    thread_title: string;
    timestamp: number;
    sender_name: string;
    body: string;
    is_outgoing: boolean;
}

export interface SignalGroupMember {
    id: string;
    name: string;
    role: "admin" | "member" | string;
    is_self: boolean;
}

export interface SignalGroupInfo {
    thread_id: string;
    title: string;
    description: string | null;
    expire_timer: number;
    is_admin: boolean;
    members: SignalGroupMember[];
    pending_count: number;
}

export interface SendQuoteInput {
    id: number;
    authorId: string;
    text?: string | null;
}

export interface SendBodyRangeInput {
    start: number;
    length: number;
    style?: string | null;
    mentionId?: string | null;
}

export interface SendMessageOptions {
    quote?: SendQuoteInput | null;
    bodyRanges?: SendBodyRangeInput[];
}

export interface SendAttachmentItem {
    filePath?: string | null;
    fileName?: string | null;
    contentType?: string | null;
    dataBase64?: string | null;
    isGif?: boolean;
    isVoiceNote?: boolean;
}

export interface SendAttachmentParams {
    threadId: string;
    body?: string | null;
    attachments: SendAttachmentItem[];
    quote?: SendQuoteInput | null;
    bodyRanges?: SendBodyRangeInput[];
    isViewOnce?: boolean;
}

export interface SendReactionParams {
    threadId: string;
    targetAuthorId: string;
    targetTimestamp: number;
    emoji: string;
    remove?: boolean;
}

export interface UpdateThreadStateParams {
    threadId: string;
    pinned?: boolean | null;
    archived?: boolean | null;
    muted?: boolean | null;
    blocked?: boolean | null;
}

export interface UpdateGroupParams {
    threadId: string;
    title?: string | null;
    description?: string | null;
    addMemberIds?: string[];
    removeMemberIds?: string[];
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

export interface SignalChatFolder {
    id: string;
    name: string;
    position: number;
    is_all_chats: boolean;
    show_only_unread: boolean;
    show_muted_chats: boolean;
    include_all_individual_chats: boolean;
    include_all_group_chats: boolean;
    included_thread_ids: string[];
    excluded_thread_ids: string[];
}

export interface SaveFolderParams {
    id?: string | null;
    name: string;
    showOnlyUnread?: boolean;
    showMutedChats?: boolean;
    includeAllIndividualChats?: boolean;
    includeAllGroupChats?: boolean;
    includedThreadIds?: string[];
    excludedThreadIds?: string[];
}

function mapQuoteInput(quote?: SendQuoteInput | null) {
    if (!quote) return null;
    return {
        id: quote.id,
        authorId: quote.authorId,
        text: quote.text ?? null,
    };
}

function mapBodyRangesInput(ranges?: SendBodyRangeInput[]) {
    if (!ranges || ranges.length === 0) return [];
    return ranges.map((r) => ({
        start: r.start,
        length: r.length,
        style: r.style ?? null,
        mentionId: r.mentionId ?? null,
    }));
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

export function signalSendMessage(
    threadId: string,
    body: string,
    options?: SendMessageOptions,
): Promise<SignalMessage> {
    return invoke<SignalMessage>("signal_send_message", {
        threadId,
        body,
        quote: mapQuoteInput(options?.quote),
        bodyRanges: options?.bodyRanges?.length ? mapBodyRangesInput(options.bodyRanges) : null,
    });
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
                isVoiceNote: att.isVoiceNote ?? false,
            })),
            quote: mapQuoteInput(params.quote),
            bodyRanges: mapBodyRangesInput(params.bodyRanges),
            isViewOnce: params.isViewOnce ?? false,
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

export function signalDeleteMessage(
    threadId: string,
    timestamp: number,
    forEveryone: boolean,
): Promise<void> {
    return invoke<void>("signal_delete_message", { threadId, timestamp, forEveryone });
}

export function signalEditMessage(
    threadId: string,
    targetTimestamp: number,
    body: string,
    bodyRanges?: SendBodyRangeInput[],
): Promise<SignalMessageEditedEvent> {
    return invoke<SignalMessageEditedEvent>("signal_edit_message", {
        threadId,
        targetTimestamp,
        body,
        bodyRanges: bodyRanges?.length ? mapBodyRangesInput(bodyRanges) : null,
    });
}

export function signalSendTyping(threadId: string, started: boolean): Promise<void> {
    return invoke<void>("signal_send_typing", { threadId, started });
}

export function signalSearchMessages(
    query: string,
    threadId: string | null = null,
    limit = 40,
): Promise<SignalSearchResult[]> {
    return invoke<SignalSearchResult[]>("signal_search_messages", {
        query,
        threadId,
        limit,
    });
}

export function signalUpdateThreadState(params: UpdateThreadStateParams): Promise<void> {
    return invoke<void>("signal_update_thread_state", {
        payload: {
            threadId: params.threadId,
            pinned: params.pinned ?? null,
            archived: params.archived ?? null,
            muted: params.muted ?? null,
            blocked: params.blocked ?? null,
        },
    });
}

export function signalSetExpireTimer(threadId: string, seconds: number): Promise<number> {
    return invoke<number>("signal_set_expire_timer", { threadId, seconds });
}

export function signalMarkViewOnceViewed(threadId: string, timestamp: number): Promise<void> {
    return invoke<void>("signal_mark_view_once_viewed", { threadId, timestamp });
}

export function signalGetSpecialMedia(
    threadId: string,
    timestamp: number,
    kind: string,
): Promise<SignalAttachmentData> {
    return invoke<SignalAttachmentData>("signal_get_special_media", {
        threadId,
        timestamp,
        kind,
    });
}

export function signalForwardMessage(
    fromThreadId: string,
    timestamp: number,
    toThreadId: string,
): Promise<SignalMessage> {
    return invoke<SignalMessage>("signal_forward_message", {
        fromThreadId,
        timestamp,
        toThreadId,
    });
}

export function signalGetGroupInfo(threadId: string): Promise<SignalGroupInfo> {
    return invoke<SignalGroupInfo>("signal_get_group_info", { threadId });
}

export function signalCreateGroup(
    title: string,
    memberIds: string[],
): Promise<SignalThreadSummary> {
    return invoke<SignalThreadSummary>("signal_create_group", { title, memberIds });
}

export function signalUpdateGroup(params: UpdateGroupParams): Promise<SignalGroupInfo> {
    return invoke<SignalGroupInfo>("signal_update_group", {
        payload: {
            threadId: params.threadId,
            title: params.title ?? null,
            description: params.description ?? null,
            addMemberIds: params.addMemberIds ?? [],
            removeMemberIds: params.removeMemberIds ?? [],
        },
    });
}

export function signalLeaveGroup(threadId: string): Promise<void> {
    return invoke<void>("signal_leave_group", { threadId });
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

export function signalListFolders(): Promise<SignalChatFolder[]> {
    return invoke<SignalChatFolder[]>("signal_list_folders");
}

export function signalSaveFolder(params: SaveFolderParams): Promise<SignalChatFolder[]> {
    return invoke<SignalChatFolder[]>("signal_save_folder", {
        payload: {
            id: params.id ?? null,
            name: params.name,
            showOnlyUnread: params.showOnlyUnread ?? false,
            showMutedChats: params.showMutedChats ?? true,
            includeAllIndividualChats: params.includeAllIndividualChats ?? false,
            includeAllGroupChats: params.includeAllGroupChats ?? false,
            includedThreadIds: params.includedThreadIds ?? [],
            excludedThreadIds: params.excludedThreadIds ?? [],
        },
    });
}

export function signalDeleteFolder(id: string): Promise<SignalChatFolder[]> {
    return invoke<SignalChatFolder[]>("signal_delete_folder", { id });
}

export function signalReorderFolders(orderedIds: string[]): Promise<SignalChatFolder[]> {
    return invoke<SignalChatFolder[]>("signal_reorder_folders", { orderedIds });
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

export function onSignalMessageDeleted(
    handler: (payload: SignalMessageDeletedEvent) => void,
): Promise<UnlistenFn> {
    return listen<SignalMessageDeletedEvent>("signal_message_deleted", (event) =>
        handler(event.payload),
    );
}

export function onSignalMessageEdited(
    handler: (payload: SignalMessageEditedEvent) => void,
): Promise<UnlistenFn> {
    return listen<SignalMessageEditedEvent>("signal_message_edited", (event) =>
        handler(event.payload),
    );
}

export function onSignalTypingUpdated(
    handler: (payload: SignalTypingUpdatedEvent) => void,
): Promise<UnlistenFn> {
    return listen<SignalTypingUpdatedEvent>("signal_typing_updated", (event) =>
        handler(event.payload),
    );
}

export function onSignalThreadsUpdated(handler: () => void): Promise<UnlistenFn> {
    return listen("signal_threads_updated", () => handler());
}

export function onSignalFoldersUpdated(
    handler: (payload: SignalChatFolder[]) => void,
): Promise<UnlistenFn> {
    return listen<SignalChatFolder[]>("signal_folders_updated", (event) => handler(event.payload));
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
