import { describe, expect, it } from "vitest";
import {
    encodeMentionsForSend,
    formatDateSeparator,
    formatDuration,
    formatExpireTimer,
    formatMessageSegments,
    isSameCalendarDay,
} from "./signalFormat";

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
});
