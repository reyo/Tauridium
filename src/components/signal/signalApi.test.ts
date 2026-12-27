import { beforeEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import {
    SIGNAL_RECIPE_ID,
    onSignalLinkingUri,
    onSignalMessageReceived,
    onSignalReactionUpdated,
    onSignalReceiptUpdated,
    onSignalStatusChanged,
    onSignalSyncProgress,
    onSignalThreadsUpdated,
    signalGetAttachment,
    signalGetAvatar,
    signalGetGifConfig,
    signalGetMessages,
    signalGetStatus,
    signalListThreads,
    signalMarkRead,
    signalSearchGifs,
    signalSendAttachment,
    signalSendGif,
    signalSendMessage,
    signalSendReaction,
    signalSetGifConfig,
    signalSetUnread,
    signalStartLinking,
    signalSyncContacts,
    signalUnlink,
} from "./signalApi";

vi.mock("@tauri-apps/api/core", () => ({
    invoke: vi.fn(),
}));

vi.mock("@tauri-apps/api/event", () => ({
    listen: vi.fn(),
}));

describe("signalApi", () => {
    beforeEach(() => {
        vi.clearAllMocks();
    });

    it("invokes all Signal IPC commands with expected arguments", async () => {
        expect(SIGNAL_RECIPE_ID).toBe("tauridium-signal");

        await signalGetStatus();
        expect(invoke).toHaveBeenCalledWith("signal_get_status");

        await signalStartLinking("Tauridium");
        expect(invoke).toHaveBeenCalledWith("signal_start_linking", { deviceName: "Tauridium" });

        await signalListThreads();
        expect(invoke).toHaveBeenCalledWith("signal_list_threads");

        await signalGetMessages("contact:abc", 50, 1700000000000);
        expect(invoke).toHaveBeenCalledWith("signal_get_messages", {
            threadId: "contact:abc",
            limit: 50,
            beforeTimestamp: 1700000000000,
        });

        await signalSendMessage("group:deadbeef", "Hello Signal");
        expect(invoke).toHaveBeenCalledWith("signal_send_message", {
            threadId: "group:deadbeef",
            body: "Hello Signal",
        });

        await signalSendAttachment({
            threadId: "contact:abc",
            body: "Photos & GIF",
            attachments: [
                { filePath: "/tmp/a.png", fileName: "a.png" },
                {
                    filePath: "/tmp/loop.mp4",
                    fileName: "loop.mp4",
                    contentType: "video/mp4",
                    isGif: true,
                },
            ],
        });
        expect(invoke).toHaveBeenCalledWith("signal_send_attachment", {
            payload: {
                threadId: "contact:abc",
                body: "Photos & GIF",
                attachments: [
                    {
                        filePath: "/tmp/a.png",
                        fileName: "a.png",
                        contentType: null,
                        dataBase64: null,
                        isGif: false,
                    },
                    {
                        filePath: "/tmp/loop.mp4",
                        fileName: "loop.mp4",
                        contentType: "video/mp4",
                        dataBase64: null,
                        isGif: true,
                    },
                ],
            },
        });

        await signalSendReaction({
            threadId: "contact:abc",
            targetAuthorId: "abc",
            targetTimestamp: 1700000000000,
            emoji: "👍",
        });
        expect(invoke).toHaveBeenCalledWith("signal_send_reaction", {
            payload: {
                threadId: "contact:abc",
                targetAuthorId: "abc",
                targetTimestamp: 1700000000000,
                emoji: "👍",
                remove: false,
            },
        });

        await signalGetAvatar("contact:abc");
        expect(invoke).toHaveBeenCalledWith("signal_get_avatar", { threadId: "contact:abc" });

        await signalGetAttachment("contact:abc", 1700000000000, 0);
        expect(invoke).toHaveBeenCalledWith("signal_get_attachment", {
            threadId: "contact:abc",
            timestamp: 1700000000000,
            attachmentIndex: 0,
        });

        await signalMarkRead("contact:abc");
        expect(invoke).toHaveBeenCalledWith("signal_mark_read", { threadId: "contact:abc" });

        await signalSetUnread("contact:abc", true);
        expect(invoke).toHaveBeenCalledWith("signal_set_unread", {
            threadId: "contact:abc",
            unread: true,
        });

        await signalSyncContacts();
        expect(invoke).toHaveBeenCalledWith("signal_sync_contacts");

        await signalUnlink();
        expect(invoke).toHaveBeenCalledWith("signal_unlink");

        await signalGetGifConfig();
        expect(invoke).toHaveBeenCalledWith("signal_get_gif_config");

        await signalSetGifConfig({
            provider: "klipy",
            klipyApiKey: "demo-key",
        });
        expect(invoke).toHaveBeenCalledWith("signal_set_gif_config", {
            payload: {
                provider: "klipy",
                klipyApiKey: "demo-key",
                giphyApiKey: null,
            },
        });

        await signalSearchGifs("cat", 16);
        expect(invoke).toHaveBeenCalledWith("signal_search_gifs", {
            query: "cat",
            limit: 16,
        });

        await signalSendGif("contact:abc", "https://static.klipy.com/cat.mp4", "Cat");
        expect(invoke).toHaveBeenCalledWith("signal_send_gif", {
            threadId: "contact:abc",
            mediaUrl: "https://static.klipy.com/cat.mp4",
            title: "Cat",
        });
    });

    it("subscribes to Signal events and forwards payloads", async () => {
        const listeners = new Map<string, (event: { payload: unknown }) => void>();
        vi.mocked(listen).mockImplementation(async (eventName, cb) => {
            listeners.set(eventName, cb as (event: { payload: unknown }) => void);
            return () => {};
        });

        const onUri = vi.fn();
        const onStatus = vi.fn();
        const onMsg = vi.fn();
        const onThreads = vi.fn();
        const onReceipt = vi.fn();
        const onReaction = vi.fn();
        const onProgress = vi.fn();

        await onSignalLinkingUri(onUri);
        await onSignalStatusChanged(onStatus);
        await onSignalMessageReceived(onMsg);
        await onSignalThreadsUpdated(onThreads);
        await onSignalReceiptUpdated(onReceipt);
        await onSignalReactionUpdated(onReaction);
        await onSignalSyncProgress(onProgress);

        listeners.get("signal_linking_uri")?.({ payload: { uri: "sgnl://linkdevice?uuid=1", qr_svg: "<svg/>" } });
        listeners.get("signal_status_changed")?.({ payload: { status: "connected", error: null } });
        listeners.get("signal_threads_updated")?.({ payload: {} });
        listeners.get("signal_receipt_updated")?.({
            payload: { thread_id: "contact:abc", delivered_until: 10, read_until: 10 },
        });
        listeners.get("signal_reaction_updated")?.({
            payload: {
                thread_id: "contact:abc",
                target_timestamp: 1,
                reactions: [{ emoji: "👍", count: 1, reacted_by_me: true, senders: ["You"] }],
            },
        });
        listeners.get("signal_sync_progress")?.({
            payload: { stage: "importing_history", detail: "Importing…" },
        });
        listeners.get("signal_message_received")?.({
            payload: {
                thread_id: "contact:abc",
                message: {
                    id: "1:abc",
                    thread_id: "contact:abc",
                    sender_id: "abc",
                    sender_name: "Alice",
                    body: "Hi",
                    timestamp: 1,
                    is_outgoing: false,
                    delivery_status: "received",
                    attachments: [],
                    reactions: [],
                },
            },
        });

        expect(onUri).toHaveBeenCalledWith({ uri: "sgnl://linkdevice?uuid=1", qr_svg: "<svg/>" });
        expect(onStatus).toHaveBeenCalledWith({ status: "connected", error: null });
        expect(onThreads).toHaveBeenCalledTimes(1);
        expect(onReceipt).toHaveBeenCalledWith({
            thread_id: "contact:abc",
            delivered_until: 10,
            read_until: 10,
        });
        expect(onReaction).toHaveBeenCalledWith({
            thread_id: "contact:abc",
            target_timestamp: 1,
            reactions: [{ emoji: "👍", count: 1, reacted_by_me: true, senders: ["You"] }],
        });
        expect(onProgress).toHaveBeenCalledWith({
            stage: "importing_history",
            detail: "Importing…",
        });
        expect(onMsg).toHaveBeenCalledTimes(1);
    });
});
