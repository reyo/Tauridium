import type {
    SaveFolderParams,
    SendBodyRangeInput,
    SignalBodyRange,
    SignalChatFolder,
    SignalTextStyle,
    SignalThreadSummary,
} from "./signalApi";

export interface TextSegment {
    text: string;
    href?: string;
    mentionName?: string;
    mentionId?: string;
    bold?: boolean;
    italic?: boolean;
    spoiler?: boolean;
    strikethrough?: boolean;
    monospace?: boolean;
}

export interface DraftMention {
    id: string;
    name: string;
}

export interface DraftStyleRange {
    start: number;
    length: number;
    style: SignalTextStyle;
}

export interface ChatThemePreset {
    id: string;
    label: string;
    accent: string;
    bubble: string;
    bubbleText: string;
}

export const CHAT_THEMES: ChatThemePreset[] = [
    { id: "default", label: "Signal Blue", accent: "#2c6bed", bubble: "#2c6bed", bubbleText: "#ffffff" },
    { id: "ocean", label: "Ocean", accent: "#0284c7", bubble: "#0369a1", bubbleText: "#ffffff" },
    { id: "emerald", label: "Emerald", accent: "#059669", bubble: "#047857", bubbleText: "#ffffff" },
    { id: "plum", label: "Plum", accent: "#9333ea", bubble: "#7e22ce", bubbleText: "#ffffff" },
    { id: "sunset", label: "Sunset", accent: "#ea580c", bubble: "#c2410c", bubbleText: "#ffffff" },
    { id: "slate", label: "Slate", accent: "#475569", bubble: "#334155", bubbleText: "#f8fafc" },
    { id: "rose", label: "Rose", accent: "#e11d48", bubble: "#be123c", bubbleText: "#ffffff" },
    { id: "amber", label: "Amber", accent: "#d97706", bubble: "#b45309", bubbleText: "#ffffff" },
];

export function getChatTheme(themeId?: string | null): ChatThemePreset {
    return CHAT_THEMES.find((t) => t.id === themeId) ?? CHAT_THEMES[0];
}

const URL_REGEX = /https?:\/\/[^\s<>()]+/gi;
const TRAILING_PUNCT_REGEX = /[.,!?;:'"\]}]+$/;

function splitLinks(
    text: string,
    styles: Omit<TextSegment, "text" | "href" | "mentionName" | "mentionId">,
): TextSegment[] {
    if (!text) return [];
    const out: TextSegment[] = [];
    let cursor = 0;
    URL_REGEX.lastIndex = 0;
    let match: RegExpExecArray | null;
    while ((match = URL_REGEX.exec(text)) !== null) {
        const start = match.index;
        let rawUrl = match[0];
        let trailing = "";
        const punctMatch = rawUrl.match(TRAILING_PUNCT_REGEX);
        if (punctMatch) {
            trailing = punctMatch[0];
            rawUrl = rawUrl.slice(0, rawUrl.length - trailing.length);
        }
        if (start > cursor) {
            out.push({ text: text.slice(cursor, start), ...styles });
        }
        if (rawUrl.length > 8) {
            out.push({ text: rawUrl, href: rawUrl, ...styles });
            if (trailing) {
                out.push({ text: trailing, ...styles });
            }
        } else {
            out.push({ text: match[0], ...styles });
        }
        cursor = start + match[0].length;
    }
    if (cursor < text.length) {
        out.push({ text: text.slice(cursor), ...styles });
    }
    return out;
}

export function extractFirstUrl(text: string): string | null {
    if (!text) return null;
    URL_REGEX.lastIndex = 0;
    const match = URL_REGEX.exec(text);
    if (!match) return null;
    let raw = match[0];
    const punct = raw.match(TRAILING_PUNCT_REGEX);
    if (punct) {
        raw = raw.slice(0, raw.length - punct[0].length);
    }
    return raw.length > 10 ? raw : null;
}

export function formatMessageSegments(
    body: string,
    bodyRanges: SignalBodyRange[] = [],
): TextSegment[] {
    if (!body) return [];
    const len = body.length;
    if (!bodyRanges || bodyRanges.length === 0) {
        return splitLinks(body, {});
    }

    const clamped = bodyRanges
        .map((range) => {
            const start = Math.max(0, Math.min(len, range.start));
            const end = Math.max(start, Math.min(len, range.start + range.length));
            return { ...range, start, end };
        })
        .filter((range) => range.end > range.start);

    if (clamped.length === 0) {
        return splitLinks(body, {});
    }

    const mentions = clamped
        .filter((range) => !!range.mention_id)
        .sort((a, b) => a.start - b.start);
    const styles = clamped.filter((range) => !!range.style && !range.mention_id);

    const boundaries = new Set<number>([0, len]);
    for (const r of clamped) {
        boundaries.add(r.start);
        boundaries.add(r.end);
    }
    const sortedPoints = Array.from(boundaries).sort((a, b) => a - b);

    const segments: TextSegment[] = [];
    const emittedMentions = new Set<number>();

    for (let i = 0; i < sortedPoints.length - 1; i++) {
        const a = sortedPoints[i];
        const b = sortedPoints[i + 1];
        if (b <= a) continue;

        const styleFlags: Omit<TextSegment, "text" | "href" | "mentionName" | "mentionId"> = {};
        for (const s of styles) {
            if (s.start <= a && s.end >= b) {
                switch (s.style) {
                    case "bold":
                        styleFlags.bold = true;
                        break;
                    case "italic":
                        styleFlags.italic = true;
                        break;
                    case "spoiler":
                        styleFlags.spoiler = true;
                        break;
                    case "strikethrough":
                        styleFlags.strikethrough = true;
                        break;
                    case "monospace":
                        styleFlags.monospace = true;
                        break;
                }
            }
        }

        const mentionIdx = mentions.findIndex((m) => m.start <= a && m.end >= b);
        if (mentionIdx >= 0) {
            if (!emittedMentions.has(mentionIdx)) {
                emittedMentions.add(mentionIdx);
                const m = mentions[mentionIdx];
                const label = (m.mention_name ?? "").trim() || "user";
                segments.push({
                    text: `@${label}`,
                    mentionName: label,
                    mentionId: m.mention_id ?? undefined,
                    ...styleFlags,
                });
            }
            continue;
        }

        const slice = body.slice(a, b);
        if (styleFlags.monospace) {
            segments.push({ text: slice, ...styleFlags });
        } else {
            segments.push(...splitLinks(slice, styleFlags));
        }
    }

    return segments;
}

export function adjustRangesForEdit(
    ranges: DraftStyleRange[],
    prevText: string,
    nextText: string,
): DraftStyleRange[] {
    if (ranges.length === 0 || prevText === nextText) return ranges;
    let prefix = 0;
    const minLen = Math.min(prevText.length, nextText.length);
    while (prefix < minLen && prevText[prefix] === nextText[prefix]) {
        prefix += 1;
    }
    let suffix = 0;
    while (
        suffix < prevText.length - prefix &&
        suffix < nextText.length - prefix &&
        prevText[prevText.length - 1 - suffix] === nextText[nextText.length - 1 - suffix]
    ) {
        suffix += 1;
    }
    const oldEnd = prevText.length - suffix;
    const delta = nextText.length - prevText.length;

    const updated: DraftStyleRange[] = [];
    for (const r of ranges) {
        let start = r.start;
        let end = r.start + r.length;
        if (end <= prefix) {
            // Entirely before the edit.
        } else if (start >= oldEnd) {
            start += delta;
            end += delta;
        } else {
            if (start > prefix) {
                start = Math.max(prefix, start + Math.min(delta, 0));
            }
            end = Math.max(start, end + delta);
        }
        start = Math.max(0, Math.min(nextText.length, start));
        end = Math.max(start, Math.min(nextText.length, end));
        if (end > start) {
            updated.push({ start, length: end - start, style: r.style });
        }
    }
    return updated;
}

export function toggleStyleRange(
    ranges: DraftStyleRange[],
    start: number,
    end: number,
    style: SignalTextStyle,
): DraftStyleRange[] {
    const lo = Math.min(start, end);
    const hi = Math.max(start, end);
    if (hi <= lo) return ranges;

    const fullyCovered = ranges.some(
        (r) => r.style === style && r.start <= lo && r.start + r.length >= hi,
    );
    if (fullyCovered) {
        const next: DraftStyleRange[] = [];
        for (const r of ranges) {
            if (r.style !== style) {
                next.push(r);
                continue;
            }
            const rEnd = r.start + r.length;
            if (rEnd <= lo || r.start >= hi) {
                next.push(r);
                continue;
            }
            if (r.start < lo) {
                next.push({ start: r.start, length: lo - r.start, style });
            }
            if (rEnd > hi) {
                next.push({ start: hi, length: rEnd - hi, style });
            }
        }
        return next;
    }

    const others = ranges.filter((r) => r.style !== style);
    const same = [...ranges.filter((r) => r.style === style), { start: lo, length: hi - lo, style }].sort(
        (a, b) => a.start - b.start,
    );
    const merged: DraftStyleRange[] = [];
    for (const r of same) {
        const prev = merged[merged.length - 1];
        if (prev && r.start <= prev.start + prev.length) {
            const endPos = Math.max(prev.start + prev.length, r.start + r.length);
            prev.length = endPos - prev.start;
        } else {
            merged.push({ ...r });
        }
    }
    return [...others, ...merged];
}

export function encodeBodyRangesForSend(
    text: string,
    mentions: DraftMention[],
    styleRanges: DraftStyleRange[] = [],
): { body: string; bodyRanges: SendBodyRangeInput[] } {
    if (!text) {
        return { body: text, bodyRanges: [] };
    }
    const unique = new Map<string, DraftMention>();
    for (const m of mentions) {
        const cleanName = m.name.trim();
        if (cleanName && m.id) {
            unique.set(cleanName.toLowerCase(), { id: m.id, name: cleanName });
        }
    }
    const sorted = Array.from(unique.values()).sort((a, b) => b.name.length - a.name.length);

    let out = "";
    const ranges: SendBodyRangeInput[] = [];
    const indexMap = new Array<number>(text.length + 1);
    let i = 0;
    while (i < text.length) {
        indexMap[i] = out.length;
        if (sorted.length > 0 && text[i] === "@") {
            let matched: DraftMention | null = null;
            for (const m of sorted) {
                const candidate = `@${m.name}`;
                if (text.startsWith(candidate, i)) {
                    const after = text[i + candidate.length];
                    if (!after || /[\s.,!?;:)\]}]/.test(after)) {
                        matched = m;
                        break;
                    }
                }
            }
            if (matched) {
                const spanLen = matched.name.length + 1;
                for (let k = 0; k < spanLen; k++) {
                    indexMap[i + k] = out.length;
                }
                ranges.push({
                    start: out.length,
                    length: 1,
                    mentionId: matched.id,
                });
                out += "\uFFFC";
                i += spanLen;
                continue;
            }
        }
        out += text[i];
        i += 1;
    }
    indexMap[text.length] = out.length;

    const trimLead = out.length - out.trimStart().length;
    const trimmed = out.trim();
    const mappedRanges: SendBodyRangeInput[] = [];
    for (const r of ranges) {
        const start = r.start - trimLead;
        if (start >= 0 && start + r.length <= trimmed.length) {
            mappedRanges.push({ ...r, start });
        }
    }
    for (const s of styleRanges) {
        const rawStart = Math.max(0, Math.min(text.length, s.start));
        const rawEnd = Math.max(rawStart, Math.min(text.length, s.start + s.length));
        const mappedStart = indexMap[rawStart] - trimLead;
        const mappedEnd = indexMap[rawEnd] - trimLead;
        const start = Math.max(0, mappedStart);
        const end = Math.min(trimmed.length, mappedEnd);
        if (end > start) {
            mappedRanges.push({ start, length: end - start, style: s.style });
        }
    }
    return { body: trimmed, bodyRanges: mappedRanges };
}

export function encodeMentionsForSend(
    text: string,
    mentions: DraftMention[],
): { body: string; bodyRanges: SendBodyRangeInput[] } {
    if (!text || mentions.length === 0) {
        return { body: text, bodyRanges: [] };
    }
    return encodeBodyRangesForSend(text, mentions, []);
}

export function isSameCalendarDay(a: number, b: number): boolean {
    const da = new Date(a);
    const db = new Date(b);
    return (
        da.getFullYear() === db.getFullYear() &&
        da.getMonth() === db.getMonth() &&
        da.getDate() === db.getDate()
    );
}

export function formatDateSeparator(timestamp: number, now: number = Date.now()): string {
    const target = new Date(timestamp);
    const current = new Date(now);
    if (isSameCalendarDay(timestamp, now)) {
        return "Today";
    }
    const yesterday = new Date(current);
    yesterday.setDate(current.getDate() - 1);
    if (isSameCalendarDay(timestamp, yesterday.getTime())) {
        return "Yesterday";
    }
    const includeYear = target.getFullYear() !== current.getFullYear();
    return target.toLocaleDateString(undefined, {
        weekday: "short",
        month: "short",
        day: "numeric",
        ...(includeYear ? { year: "numeric" } : {}),
    });
}

export function formatExpireTimer(seconds: number): string {
    if (!seconds || seconds <= 0) return "Off";
    if (seconds < 60) return `${seconds}s`;
    if (seconds < 3600) {
        const mins = Math.round(seconds / 60);
        return `${mins}m`;
    }
    if (seconds < 86400) {
        const hours = Math.round(seconds / 3600);
        return `${hours}h`;
    }
    if (seconds % 604800 === 0) {
        return `${seconds / 604800}w`;
    }
    const days = Math.round(seconds / 86400);
    return `${days}d`;
}

export function formatMuteRemaining(mutedUntil: number | null | undefined, now = Date.now()): string | null {
    if (!mutedUntil || mutedUntil <= 0) return null;
    if (mutedUntil >= 9_000_000_000_000) return "Muted forever";
    const diffMs = mutedUntil - now;
    if (diffMs <= 0) return null;
    const mins = Math.ceil(diffMs / 60_000);
    if (mins < 60) return `Muted (${mins}m)`;
    const hours = Math.ceil(diffMs / 3_600_000);
    if (hours < 24) return `Muted (${hours}h)`;
    const days = Math.ceil(diffMs / 86_400_000);
    return `Muted (${days}d)`;
}

export function formatDuration(seconds: number): string {
    const safe = Math.max(0, Math.floor(seconds));
    const mins = Math.floor(safe / 60);
    const secs = safe % 60;
    return `${mins}:${secs.toString().padStart(2, "0")}`;
}

export function isThreadInFolderMembership(
    thread: SignalThreadSummary,
    folder: SignalChatFolder,
): boolean {
    if (folder.is_all_chats) return true;
    if (folder.excluded_thread_ids.includes(thread.thread_id)) {
        return false;
    }
    if (folder.included_thread_ids.includes(thread.thread_id)) {
        return true;
    }
    return thread.is_group
        ? folder.include_all_group_chats
        : folder.include_all_individual_chats;
}

export function threadMatchesFolder(
    thread: SignalThreadSummary,
    folder: SignalChatFolder,
): boolean {
    if (thread.is_blocked || thread.is_archived) return false;
    if (folder.is_all_chats) return true;
    if (folder.show_only_unread && thread.unread_count <= 0 && !thread.marked_unread) {
        return false;
    }
    if (!folder.show_muted_chats && thread.is_muted) {
        return false;
    }
    if (folder.excluded_thread_ids.includes(thread.thread_id)) {
        return false;
    }
    if (folder.included_thread_ids.includes(thread.thread_id)) {
        return true;
    }
    const isActiveChat =
        thread.is_pinned ||
        thread.last_timestamp !== null ||
        thread.unread_count > 0 ||
        thread.marked_unread;
    if (!isActiveChat) return false;
    return thread.is_group
        ? folder.include_all_group_chats
        : folder.include_all_individual_chats;
}

export function countFolderUnread(
    threads: SignalThreadSummary[],
    folder: SignalChatFolder,
): number {
    let count = 0;
    for (const thread of threads) {
        if (
            (thread.unread_count > 0 || thread.marked_unread) &&
            threadMatchesFolder(thread, folder)
        ) {
            count += 1;
        }
    }
    return count;
}

export function toggleThreadInFolderParams(
    folder: SignalChatFolder,
    thread: SignalThreadSummary,
): SaveFolderParams {
    const tid = thread.thread_id;
    const matchedByType = thread.is_group
        ? folder.include_all_group_chats
        : folder.include_all_individual_chats;
    const currentlyIncluded = isThreadInFolderMembership(thread, folder);

    let included = folder.included_thread_ids.filter((id) => id !== tid);
    let excluded = folder.excluded_thread_ids.filter((id) => id !== tid);

    if (currentlyIncluded) {
        if (matchedByType) {
            excluded = [...excluded, tid];
        }
    } else if (!matchedByType) {
        included = [...included, tid];
    }

    return {
        id: folder.id,
        name: folder.name,
        showOnlyUnread: folder.show_only_unread,
        showMutedChats: folder.show_muted_chats,
        includeAllIndividualChats: folder.include_all_individual_chats,
        includeAllGroupChats: folder.include_all_group_chats,
        includedThreadIds: included,
        excludedThreadIds: excluded,
    };
}
