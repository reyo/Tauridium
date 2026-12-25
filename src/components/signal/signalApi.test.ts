import { beforeEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import {
    SIGNAL_RECIPE_ID,
    onSignalLinkingUri,
    onSignalMessageReceived,
    onSignalStatusChanged,
    signalGetMessages,
    signalGetStatus,
    signalListThreads,
    signalMarkRead,
    signalSendMessage,
    signalStartLinking,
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

        await signalMarkRead("contact:abc");
        expect(invoke).toHaveBeenCalledWith("signal_mark_read", { threadId: "contact:abc" });

        await signalUnlink();
        expect(invoke).toHaveBeenCalledWith("signal_unlink");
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

        await onSignalLinkingUri(onUri);
        await onSignalStatusChanged(onStatus);
        await onSignalMessageReceived(onMsg);

        listeners.get("signal_linking_uri")?.({ payload: { uri: "tsdevice:/?uuid=1", qr_svg: "<svg/>" } });
        listeners.get("signal_status_changed")?.({ payload: { status: "connected", error: null } });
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
                },
            },
        });

        expect(onUri).toHaveBeenCalledWith({ uri: "tsdevice:/?uuid=1", qr_svg: "<svg/>" });
        expect(onStatus).toHaveBeenCalledWith({ status: "connected", error: null });
        expect(onMsg).toHaveBeenCalledTimes(1);
    });
});
