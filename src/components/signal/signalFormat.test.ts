import { describe, expect, it } from "vitest";
import type { SignalChatFolder, SignalThreadSummary } from "./signalApi";
import {
    countFolderUnread,
    encodeMentionsForSend,
    formatDateSeparator,
    formatDuration,
    formatExpireTimer,
    formatMessageSegments,
    isSameCalendarDay,
    isThreadInFolderMembership,
    threadMatchesFolder,
    toggleThreadInFolderParams,
} from "./signalFormat";

function makeThread(overrides: Partial<SignalThreadSummary> = {}): SignalThreadSummary {
    return {
        thread_id: "contact:alice",
        title: "Alice",
        is_group: false,
        is_note_to_self: false,
        is_pinned: false,
        pin_order: null,
        is_archived: false,
        is_muted: false,
        is_blocked: false,
        expire_timer: 0,
        last_message: "Hey",
        last_timestamp: 1700000000000,
        unread_count: 0,
        marked_unread: false,
        has_avatar: false,
        ...overrides,
    };
}

function makeFolder(overrides: Partial<SignalChatFolder> = {}): SignalChatFolder {
    return {
        id: "folder-1",
        name: "Work",
        position: 1,
        is_all_chats: false,
        show_only_unread: false,
        show_muted_chats: true,
        include_all_individual_chats: false,
        include_all_group_chats: false,
        included_thread_ids: [],
        excluded_thread_ids: [],
        ...overrides,
    };
}

describe("signalFormat", () => {
    it("splits clickable HTTP/HTTPS links and trims trailing punctuation", () => {
        const segments = formatMessageSegments("Check https://signal.org/docs, okay?");
        expect(segments).toEqual([
            { text: "Check " },
            { text: "https://signal.org/docs", href: "https://signal.org/docs" },
            { text: "," },
            { text: " okay?" },
        ]);
    });

    it("renders overlapping styles and mentions using UTF-16 offsets", () => {
        const body = "Hey \uFFFC secret bold!";
        const segments = formatMessageSegments(body, [
            { start: 4, length: 1, style: null, mention_id: "u1", mention_name: "Alice" },
            { start: 6, length: 6, style: "spoiler", mention_id: null, mention_name: null },
            { start: 13, length: 4, style: "bold", mention_id: null, mention_name: null },
            { start: 13, length: 4, style: "italic", mention_id: null, mention_name: null },
        ]);
        expect(segments).toEqual([
            { text: "Hey " },
            { text: "@Alice", mentionName: "Alice", mentionId: "u1" },
            { text: " " },
            { text: "secret", spoiler: true },
            { text: " " },
            { text: "bold", bold: true, italic: true },
            { text: "!" },
        ]);
    });

    it("encodes group mentions into U+FFFC placeholders and UTF-16 ranges", () => {
        const result = encodeMentionsForSend("Hello @Alice Smith and @Bob!", [
            { id: "aci-1", name: "Alice Smith" },
            { id: "aci-2", name: "Bob" },
        ]);
        expect(result.body).toBe("Hello \uFFFC and \uFFFC!");
        expect(result.bodyRanges).toEqual([
            { start: 6, length: 1, mentionId: "aci-1" },
            { start: 12, length: 1, mentionId: "aci-2" },
        ]);
    });

    it("formats date separators, disappearing timers, and audio durations", () => {
        const now = new Date(2026, 11, 27, 15, 0, 0).getTime();
        const sameDay = new Date(2026, 11, 27, 9, 0, 0).getTime();
        const yesterday = new Date(2026, 11, 26, 20, 0, 0).getTime();
        expect(isSameCalendarDay(now, sameDay)).toBe(true);
        expect(isSameCalendarDay(now, yesterday)).toBe(false);
        expect(formatDateSeparator(sameDay, now)).toBe("Today");
        expect(formatDateSeparator(yesterday, now)).toBe("Yesterday");
        expect(formatExpireTimer(0)).toBe("Off");
        expect(formatExpireTimer(30)).toBe("30s");
        expect(formatExpireTimer(300)).toBe("5m");
        expect(formatExpireTimer(3600)).toBe("1h");
        expect(formatExpireTimer(86400)).toBe("1d");
        expect(formatExpireTimer(604800)).toBe("1w");
        expect(formatDuration(65)).toBe("1:05");
    });

    it("evaluates Signal chat folder rules, unread counts, and membership toggles", () => {
        const alice = makeThread({ thread_id: "contact:alice", unread_count: 2 });
        const bobMuted = makeThread({ thread_id: "contact:bob", is_muted: true, unread_count: 1 });
        const emptyContact = makeThread({
            thread_id: "contact:empty",
            last_message: null,
            last_timestamp: null,
        });
        const teamGroup = makeThread({
            thread_id: "group:team",
            title: "Team",
            is_group: true,
            marked_unread: true,
        });
        const archived = makeThread({
            thread_id: "contact:arch",
            is_archived: true,
            unread_count: 5,
        });
        const blocked = makeThread({
            thread_id: "contact:blk",
            is_blocked: true,
            unread_count: 3,
        });

        const workFolder = makeFolder({
            include_all_group_chats: true,
            included_thread_ids: ["contact:alice", "contact:empty"],
            excluded_thread_ids: ["contact:bob"],
            show_muted_chats: false,
            show_only_unread: false,
        });

        expect(threadMatchesFolder(alice, workFolder)).toBe(true);
        expect(threadMatchesFolder(emptyContact, workFolder)).toBe(true);
        expect(threadMatchesFolder(teamGroup, workFolder)).toBe(true);
        expect(threadMatchesFolder(bobMuted, workFolder)).toBe(false);
        expect(threadMatchesFolder(archived, workFolder)).toBe(false);
        expect(threadMatchesFolder(blocked, workFolder)).toBe(false);
        expect(
            countFolderUnread(
                [alice, bobMuted, emptyContact, teamGroup, archived, blocked],
                workFolder,
            ),
        ).toBe(2);

        const unreadOnly = makeFolder({
            include_all_individual_chats: true,
            show_only_unread: true,
            show_muted_chats: false,
        });
        expect(threadMatchesFolder(alice, unreadOnly)).toBe(true);
        expect(threadMatchesFolder(bobMuted, unreadOnly)).toBe(false);
        expect(threadMatchesFolder(emptyContact, unreadOnly)).toBe(false);

        // Toggling a group covered by include_all_group_chats adds/removes from excludedThreadIds.
        expect(isThreadInFolderMembership(teamGroup, workFolder)).toBe(true);
        const excludeGroupParams = toggleThreadInFolderParams(workFolder, teamGroup);
        expect(excludeGroupParams.excludedThreadIds).toContain("group:team");
        expect(excludeGroupParams.includedThreadIds).not.toContain("group:team");

        // Toggling an explicit 1:1 thread removes it from includedThreadIds.
        const removeAliceParams = toggleThreadInFolderParams(workFolder, alice);
        expect(removeAliceParams.includedThreadIds).not.toContain("contact:alice");
    });
});
