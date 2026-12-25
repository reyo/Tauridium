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

export interface SignalThreadSummary {
    thread_id: string;
    title: string;
    is_group: boolean;
    last_message: string | null;
    last_timestamp: number | null;
    unread_count: number;
}

export interface SignalMessage {
    id: string;
    thread_id: string;
    sender_id: string;
    sender_name: string;
    body: string;
    timestamp: number;
    is_outgoing: boolean;
}

export interface SignalMessageReceivedEvent {
    thread_id: string;
    message: SignalMessage;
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

export function signalMarkRead(threadId: string): Promise<void> {
    return invoke<void>("signal_mark_read", { threadId });
}

export function signalUnlink(): Promise<void> {
    return invoke<void>("signal_unlink");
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
