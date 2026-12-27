import type {
    SaveFolderParams,
    SendBodyRangeInput,
    SignalBodyRange,
    SignalChatFolder,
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

export function encodeMentionsForSend(
    text: string,
    mentions: DraftMention[],
): { body: string; bodyRanges: SendBodyRangeInput[] } {
    if (!text || mentions.length === 0) {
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
    if (sorted.length === 0) {
        return { body: text, bodyRanges: [] };
    }

    let out = "";
    const ranges: SendBodyRangeInput[] = [];
    let i = 0;
    while (i < text.length) {
        if (text[i] === "@") {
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
                ranges.push({
                    start: out.length,
                    length: 1,
                    mentionId: matched.id,
                });
                out += "\uFFFC";
                i += matched.name.length + 1;
                continue;
            }
        }
        out += text[i];
        i += 1;
    }
    return { body: out, bodyRanges: ranges };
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
