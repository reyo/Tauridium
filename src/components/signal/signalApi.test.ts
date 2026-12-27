import { beforeEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import {
    SIGNAL_RECIPE_ID,
    onSignalFoldersUpdated,
    onSignalLinkingUri,
    onSignalMessageDeleted,
    onSignalMessageEdited,
    onSignalMessageReceived,
    onSignalPinnedUpdated,
    onSignalPollUpdated,
    onSignalReactionUpdated,
    onSignalReceiptUpdated,
    onSignalSafetyChanged,
    onSignalStatusChanged,
    onSignalSyncProgress,
    onSignalThreadsUpdated,
    onSignalTypingUpdated,
    signalClearConversation,
    signalCreateGroup,
    signalCreatePoll,
    signalDeleteFolder,
    signalDeleteMessage,
    signalDismissSafetyChange,
    signalEditMessage,
    signalForwardMessage,
    signalGenerateLinkPreview,
    signalGetAccountSettings,
    signalGetAttachment,
    signalGetAvatar,
    signalGetGifConfig,
    signalGetGroupInfo,
    signalGetMessageInfo,
    signalGetMessages,
    signalGetSafetyNumber,
    signalGetSpecialMedia,
    signalGetStatus,
    signalGetStickerImage,
    signalInstallStickerPack,
    signalLeaveGroup,
    signalListFolders,
    signalListStickerPacks,
    signalListThreadMedia,
    signalListThreads,
    signalLookupRecipient,
    signalMarkRead,
    signalMarkViewOnceViewed,
    signalPinMessage,
    signalRemoveStickerPack,
    signalReorderFolders,
    signalRespondMessageRequest,
    signalSaveAttachmentFile,
    signalSaveFolder,
    signalSearchGifs,
    signalSearchMessages,
    signalSendAttachment,
    signalSendGif,
    signalSendMessage,
    signalSendReaction,
    signalSendSticker,
    signalSendTyping,
    signalSetChatTheme,
    signalSetExpireTimer,
    signalSetGifConfig,
    signalSetIdentityVerified,
    signalSetUnread,
    signalStartLinking,
    signalSyncContacts,
    signalTerminatePoll,
    signalUnlink,
    signalUnpinMessage,
    signalUpdateAccountSettings,
    signalUpdateContactNickname,
    signalUpdateGroup,
    signalUpdateThreadState,
    signalVotePoll,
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

        await signalSendMessage("group:deadbeef", "Hello Signal", {
            quote: { id: 100, authorId: "abc", text: "Original" },
            bodyRanges: [{ start: 0, length: 1, mentionId: "abc" }],
        });
        expect(invoke).toHaveBeenCalledWith("signal_send_message", {
            threadId: "group:deadbeef",
            body: "Hello Signal",
            quote: { id: 100, authorId: "abc", text: "Original" },
            bodyRanges: [{ start: 0, length: 1, style: null, mentionId: "abc" }],
            skipLinkPreview: false,
        });

        await signalSendAttachment({
            threadId: "contact:abc",
            body: "Photos & Voice",
            isViewOnce: false,
            attachments: [
                { filePath: "/tmp/a.png", fileName: "a.png" },
                {
                    filePath: "/tmp/loop.mp4",
                    fileName: "loop.mp4",
                    contentType: "video/mp4",
                    isGif: true,
                },
                {
                    fileName: "voice.ogg",
                    contentType: "audio/ogg",
                    dataBase64: "T2dn",
                    isVoiceNote: true,
                },
            ],
        });
        expect(invoke).toHaveBeenCalledWith("signal_send_attachment", {
            payload: {
                threadId: "contact:abc",
                body: "Photos & Voice",
                quote: null,
                bodyRanges: [],
                isViewOnce: false,
                attachments: [
                    {
                        filePath: "/tmp/a.png",
                        fileName: "a.png",
                        contentType: null,
                        dataBase64: null,
                        isGif: false,
                        isVoiceNote: false,
                    },
                    {
                        filePath: "/tmp/loop.mp4",
                        fileName: "loop.mp4",
                        contentType: "video/mp4",
                        dataBase64: null,
                        isGif: true,
                        isVoiceNote: false,
                    },
                    {
                        filePath: null,
                        fileName: "voice.ogg",
                        contentType: "audio/ogg",
                        dataBase64: "T2dn",
                        isGif: false,
                        isVoiceNote: true,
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

        await signalDeleteMessage("contact:abc", 1700000000000, true);
        expect(invoke).toHaveBeenCalledWith("signal_delete_message", {
            threadId: "contact:abc",
            timestamp: 1700000000000,
            forEveryone: true,
        });

        await signalEditMessage("contact:abc", 1700000000000, "Fixed");
        expect(invoke).toHaveBeenCalledWith("signal_edit_message", {
            threadId: "contact:abc",
            targetTimestamp: 1700000000000,
            body: "Fixed",
            bodyRanges: null,
        });

        await signalSendTyping("contact:abc", true);
        expect(invoke).toHaveBeenCalledWith("signal_send_typing", {
            threadId: "contact:abc",
            started: true,
        });

        await signalSearchMessages("meeting", "contact:abc", 20);
        expect(invoke).toHaveBeenCalledWith("signal_search_messages", {
            query: "meeting",
            threadId: "contact:abc",
            limit: 20,
        });

        await signalUpdateThreadState({
            threadId: "contact:abc",
            pinned: true,
            muted: true,
        });
        expect(invoke).toHaveBeenCalledWith("signal_update_thread_state", {
            payload: {
                threadId: "contact:abc",
                pinned: true,
                archived: null,
                muted: true,
                mutedUntil: null,
                blocked: null,
            },
        });

        await signalSetExpireTimer("contact:abc", 3600);
        expect(invoke).toHaveBeenCalledWith("signal_set_expire_timer", {
            threadId: "contact:abc",
            seconds: 3600,
        });

        await signalMarkViewOnceViewed("contact:abc", 1700000000001);
        expect(invoke).toHaveBeenCalledWith("signal_mark_view_once_viewed", {
            threadId: "contact:abc",
            timestamp: 1700000000001,
        });

        await signalGetSpecialMedia("contact:abc", 1700000000002, "sticker");
        expect(invoke).toHaveBeenCalledWith("signal_get_special_media", {
            threadId: "contact:abc",
            timestamp: 1700000000002,
            kind: "sticker",
        });

        await signalForwardMessage("contact:abc", 1700000000003, "group:deadbeef");
        expect(invoke).toHaveBeenCalledWith("signal_forward_message", {
            fromThreadId: "contact:abc",
            timestamp: 1700000000003,
            toThreadId: "group:deadbeef",
        });

        await signalGetGroupInfo("group:deadbeef");
        expect(invoke).toHaveBeenCalledWith("signal_get_group_info", {
            threadId: "group:deadbeef",
        });

        await signalCreateGroup("Team", ["contact:abc"]);
        expect(invoke).toHaveBeenCalledWith("signal_create_group", {
            title: "Team",
            memberIds: ["contact:abc"],
        });

        await signalUpdateGroup({
            threadId: "group:deadbeef",
            title: "Renamed",
            addMemberIds: ["contact:def"],
        });
        expect(invoke).toHaveBeenCalledWith("signal_update_group", {
            payload: {
                threadId: "group:deadbeef",
                title: "Renamed",
                description: null,
                addMemberIds: ["contact:def"],
                removeMemberIds: [],
                expireTimer: null,
                roleChanges: [],
                avatarFilePath: null,
                clearAvatar: false,
                inviteLinkMode: null,
                resetInviteLink: false,
                attributesAccess: null,
                membersAccess: null,
                announcementsOnly: null,
                approveRequestingIds: [],
                rejectRequestingIds: [],
            },
        });

        await signalLeaveGroup("group:deadbeef");
        expect(invoke).toHaveBeenCalledWith("signal_leave_group", {
            threadId: "group:deadbeef",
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

        await signalListFolders();
        expect(invoke).toHaveBeenCalledWith("signal_list_folders");

        await signalSaveFolder({
            name: "Work",
            includeAllGroupChats: true,
            includedThreadIds: ["contact:abc"],
        });
        expect(invoke).toHaveBeenCalledWith("signal_save_folder", {
            payload: {
                id: null,
                name: "Work",
                showOnlyUnread: false,
                showMutedChats: true,
                includeAllIndividualChats: false,
                includeAllGroupChats: true,
                includedThreadIds: ["contact:abc"],
                excludedThreadIds: [],
            },
        });

        await signalDeleteFolder("f1");
        expect(invoke).toHaveBeenCalledWith("signal_delete_folder", { id: "f1" });

        await signalReorderFolders(["f2", "f1"]);
        expect(invoke).toHaveBeenCalledWith("signal_reorder_folders", {
            orderedIds: ["f2", "f1"],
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
        const onDeleted = vi.fn();
        const onEdited = vi.fn();
        const onTyping = vi.fn();
        const onThreads = vi.fn();
        const onFolders = vi.fn();
        const onReceipt = vi.fn();
        const onReaction = vi.fn();
        const onProgress = vi.fn();

        await onSignalLinkingUri(onUri);
        await onSignalStatusChanged(onStatus);
        await onSignalMessageReceived(onMsg);
        await onSignalMessageDeleted(onDeleted);
        await onSignalMessageEdited(onEdited);
        await onSignalTypingUpdated(onTyping);
        await onSignalThreadsUpdated(onThreads);
        await onSignalFoldersUpdated(onFolders);
        await onSignalReceiptUpdated(onReceipt);
        await onSignalReactionUpdated(onReaction);
        await onSignalSyncProgress(onProgress);

        listeners.get("signal_linking_uri")?.({ payload: { uri: "sgnl://linkdevice?uuid=1", qr_svg: "<svg/>" } });
        listeners.get("signal_status_changed")?.({ payload: { status: "connected", error: null } });
        listeners.get("signal_threads_updated")?.({ payload: {} });
        listeners.get("signal_folders_updated")?.({
            payload: [
                {
                    id: "f1",
                    name: "Work",
                    position: 1,
                    is_all_chats: false,
                    show_only_unread: false,
                    show_muted_chats: true,
                    include_all_individual_chats: false,
                    include_all_group_chats: true,
                    included_thread_ids: [],
                    excluded_thread_ids: [],
                },
            ],
        });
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
        listeners.get("signal_message_deleted")?.({
            payload: {
                thread_id: "contact:abc",
                timestamp: 1,
                deleted_by_me: false,
                hard_delete: false,
            },
        });
        listeners.get("signal_message_edited")?.({
            payload: {
                thread_id: "contact:abc",
                target_timestamp: 1,
                body: "Updated",
                body_ranges: [],
            },
        });
        listeners.get("signal_typing_updated")?.({
            payload: {
                thread_id: "contact:abc",
                sender_id: "abc",
                sender_name: "Alice",
                started: true,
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
                    is_edited: false,
                    is_deleted: false,
                    deleted_by_me: false,
                    quote: null,
                    body_ranges: [],
                    previews: [],
                    sticker: null,
                    poll: null,
                    is_pinned: false,
                    is_view_once: false,
                    is_view_once_viewed: false,
                    expires_in_seconds: 0,
                    expires_at: null,
                },
            },
        });

        expect(onUri).toHaveBeenCalledWith({ uri: "sgnl://linkdevice?uuid=1", qr_svg: "<svg/>" });
        expect(onStatus).toHaveBeenCalledWith({ status: "connected", error: null });
        expect(onThreads).toHaveBeenCalledTimes(1);
        expect(onFolders).toHaveBeenCalledWith([
            {
                id: "f1",
                name: "Work",
                position: 1,
                is_all_chats: false,
                show_only_unread: false,
                show_muted_chats: true,
                include_all_individual_chats: false,
                include_all_group_chats: true,
                included_thread_ids: [],
                excluded_thread_ids: [],
            },
        ]);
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
        expect(onDeleted).toHaveBeenCalledWith({
            thread_id: "contact:abc",
            timestamp: 1,
            deleted_by_me: false,
            hard_delete: false,
        });
        expect(onEdited).toHaveBeenCalledWith({
            thread_id: "contact:abc",
            target_timestamp: 1,
            body: "Updated",
            body_ranges: [],
        });
        expect(onTyping).toHaveBeenCalledWith({
            thread_id: "contact:abc",
            sender_id: "abc",
            sender_name: "Alice",
            started: true,
        });
        expect(onProgress).toHaveBeenCalledWith({
            stage: "importing_history",
            detail: "Importing…",
        });
        expect(onMsg).toHaveBeenCalledTimes(1);
    });

    it("invokes all Signal 1.5.0 parity commands and subscribes to new events", async () => {
        const listeners = new Map<string, (event: { payload: unknown }) => void>();
        vi.mocked(listen).mockImplementation(async (eventName, cb) => {
            listeners.set(eventName, cb as (event: { payload: unknown }) => void);
            return () => {};
        });

        await signalPinMessage("contact:a", "a", 10, 3600);
        expect(invoke).toHaveBeenCalledWith("signal_pin_message", {
            threadId: "contact:a",
            targetAuthorId: "a",
            targetTimestamp: 10,
            durationSeconds: 3600,
        });
        await signalUnpinMessage("contact:a", "a", 10);
        expect(invoke).toHaveBeenCalledWith("signal_unpin_message", {
            threadId: "contact:a",
            targetAuthorId: "a",
            targetTimestamp: 10,
        });
        await signalCreatePoll("group:g", "Lunch?", ["Pizza", "Sushi"], true);
        expect(invoke).toHaveBeenCalledWith("signal_create_poll", {
            threadId: "group:g",
            question: "Lunch?",
            options: ["Pizza", "Sushi"],
            allowMultiple: true,
        });
        await signalVotePoll("group:g", "a", 20, [1]);
        expect(invoke).toHaveBeenCalledWith("signal_vote_poll", {
            threadId: "group:g",
            targetAuthorId: "a",
            targetTimestamp: 20,
            optionIndexes: [1],
        });
        await signalTerminatePoll("group:g", 20);
        expect(invoke).toHaveBeenCalledWith("signal_terminate_poll", {
            threadId: "group:g",
            targetTimestamp: 20,
        });
        await signalListThreadMedia("group:g", "media", 50);
        expect(invoke).toHaveBeenCalledWith("signal_list_thread_media", {
            threadId: "group:g",
            kind: "media",
            limit: 50,
        });
        await signalSaveAttachmentFile("group:g", 30, 0, "/tmp/out.png");
        expect(invoke).toHaveBeenCalledWith("signal_save_attachment_file", {
            threadId: "group:g",
            timestamp: 30,
            attachmentIndex: 0,
            destinationPath: "/tmp/out.png",
        });
        await signalLookupRecipient("@alice.01");
        expect(invoke).toHaveBeenCalledWith("signal_lookup_recipient", { query: "@alice.01" });
        await signalRespondMessageRequest("contact:r", "accept");
        expect(invoke).toHaveBeenCalledWith("signal_respond_message_request", {
            threadId: "contact:r",
            action: "accept",
        });
        await signalGetSafetyNumber("contact:a");
        expect(invoke).toHaveBeenCalledWith("signal_get_safety_number", { threadId: "contact:a" });
        await signalSetIdentityVerified("contact:a", true);
        expect(invoke).toHaveBeenCalledWith("signal_set_identity_verified", {
            threadId: "contact:a",
            verified: true,
        });
        await signalDismissSafetyChange("contact:a");
        expect(invoke).toHaveBeenCalledWith("signal_dismiss_safety_change", {
            threadId: "contact:a",
        });
        await signalGetMessageInfo("contact:a", 10);
        expect(invoke).toHaveBeenCalledWith("signal_get_message_info", {
            threadId: "contact:a",
            timestamp: 10,
        });
        await signalUpdateContactNickname("contact:a", "Ali", "Ops", "On-call");
        expect(invoke).toHaveBeenCalledWith("signal_update_contact_nickname", {
            threadId: "contact:a",
            given: "Ali",
            family: "Ops",
            note: "On-call",
        });
        await signalClearConversation("contact:a", true);
        expect(invoke).toHaveBeenCalledWith("signal_clear_conversation", {
            threadId: "contact:a",
            syncToDevices: true,
        });
        await signalGetAccountSettings();
        expect(invoke).toHaveBeenCalledWith("signal_get_account_settings");
        await signalUpdateAccountSettings({ givenName: "Reyo", readReceipts: false });
        expect(invoke).toHaveBeenCalledWith("signal_update_account_settings", {
            update: {
                givenName: "Reyo",
                familyName: null,
                about: null,
                aboutEmoji: null,
                removeAvatar: false,
                readReceipts: false,
                typingIndicators: null,
                linkPreviews: null,
                unidentifiedDeliveryIndicators: null,
            },
        });
        await signalGenerateLinkPreview("https://signal.org");
        expect(invoke).toHaveBeenCalledWith("signal_generate_link_preview", {
            body: "https://signal.org",
        });
        await signalListStickerPacks();
        expect(invoke).toHaveBeenCalledWith("signal_list_sticker_packs");
        await signalGetStickerImage("id", "key", 1);
        expect(invoke).toHaveBeenCalledWith("signal_get_sticker_image", {
            packId: "id",
            packKey: "key",
            stickerId: 1,
        });
        await signalInstallStickerPack("id:key");
        expect(invoke).toHaveBeenCalledWith("signal_install_sticker_pack", { input: "id:key" });
        await signalRemoveStickerPack("id");
        expect(invoke).toHaveBeenCalledWith("signal_remove_sticker_pack", { packId: "id" });
        await signalSendSticker("contact:a", "id", "key", 2);
        expect(invoke).toHaveBeenCalledWith("signal_send_sticker", {
            threadId: "contact:a",
            packId: "id",
            packKey: "key",
            stickerId: 2,
        });
        await signalSetChatTheme("contact:a", "emerald");
        expect(invoke).toHaveBeenCalledWith("signal_set_chat_theme", {
            threadId: "contact:a",
            theme: "emerald",
        });

        const onPinned = vi.fn();
        const onPoll = vi.fn();
        const onSafety = vi.fn();
        await onSignalPinnedUpdated(onPinned);
        await onSignalPollUpdated(onPoll);
        await onSignalSafetyChanged(onSafety);
        listeners.get("signal_pinned_updated")?.({
            payload: { thread_id: "contact:a", pinned_messages: [] },
        });
        listeners.get("signal_poll_updated")?.({
            payload: {
                thread_id: "group:g",
                target_timestamp: 20,
                poll: {
                    question: "Lunch?",
                    allow_multiple: false,
                    closed: false,
                    options: [],
                    my_votes: [],
                    total_voters: 0,
                },
            },
        });
        listeners.get("signal_safety_changed")?.({
            payload: { thread_id: "contact:a", changed: true, is_verified: false },
        });
        expect(onPinned).toHaveBeenCalledTimes(1);
        expect(onPoll).toHaveBeenCalledTimes(1);
        expect(onSafety).toHaveBeenCalledTimes(1);
    });
});
