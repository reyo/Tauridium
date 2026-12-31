<script lang="ts">
    import { onDestroy, onMount, tick } from "svelte";
    import type { UnlistenFn } from "@tauri-apps/api/event";
    import { open as openFileDialog, save as saveFileDialog } from "@tauri-apps/plugin-dialog";
    import { openExternalUrl } from "../../lib/api";
    import SignalEmojiPicker from "./SignalEmojiPicker.svelte";
    import SignalFolderModal from "./SignalFolderModal.svelte";
    import SignalForwardModal from "./SignalForwardModal.svelte";
    import SignalGifPicker from "./SignalGifPicker.svelte";
    import SignalGroupModal from "./SignalGroupModal.svelte";
    import SignalInfoModal from "./SignalInfoModal.svelte";
    import SignalMediaGalleryModal from "./SignalMediaGalleryModal.svelte";
    import SignalMessageBody from "./SignalMessageBody.svelte";
    import SignalMessageInfoModal from "./SignalMessageInfoModal.svelte";
    import SignalNewChatModal from "./SignalNewChatModal.svelte";
    import SignalPollModal from "./SignalPollModal.svelte";
    import SignalSettingsModal from "./SignalSettingsModal.svelte";
    import SignalStickerPicker from "./SignalStickerPicker.svelte";
    import SignalVoicePlayer from "./SignalVoicePlayer.svelte";
    import { matchShortcodeAtCursor, searchEmojis, type EmojiEntry } from "./emojiData";
    import {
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
        signalCreatePoll,
        signalDeleteMessage,
        signalDismissSafetyChange,
        signalEditMessage,
        signalForwardMessage,
        signalGenerateLinkPreview,
        signalGetAttachment,
        signalGetAvatar,
        signalGetGroupInfo,
        signalGetMessages,
        signalGetSpecialMedia,
        signalGetStatus,
        signalListFolders,
        signalListThreads,
        signalMarkRead,
        signalMarkViewOnceViewed,
        signalPinMessage,
        signalRespondMessageRequest,
        signalSaveAttachmentFile,
        signalSaveFolder,
        signalSearchMessages,
        signalSendAttachment,
        signalSendGif,
        signalSendMessage,
        signalSendReaction,
        signalSendSticker,
        signalSendTyping,
        signalSetExpireTimer,
        signalSetUnread,
        signalStartLinking,
        signalSyncContacts,
        signalTerminatePoll,
        signalUnlink,
        signalUnpinMessage,
        signalUpdateThreadState,
        signalVotePoll,
        type SignalAttachment,
        type SignalChatFolder,
        type SignalConnectionStatus,
        type SignalGifItem,
        type SignalGroupInfo,
        type SignalGroupMember,
        type SignalLinkPreview,
        type SignalMessage,
        type SignalSearchResult,
        type SignalTextStyle,
        type SignalThreadSummary,
    } from "./signalApi";
    import {
        adjustRangesForEdit,
        countFolderUnread,
        encodeBodyRangesForSend,
        extractFirstUrl,
        formatDateSeparator,
        formatDuration,
        formatExpireTimer,
        formatMuteRemaining,
        getChatTheme,
        isSameCalendarDay,
        isThreadInFolderMembership,
        threadMatchesFolder,
        toggleStyleRange,
        toggleThreadInFolderParams,
        type DraftMention,
        type DraftStyleRange,
    } from "./signalFormat";

    interface Props {
        active?: boolean;
        confirmUnlink: () => Promise<boolean>;
    }

    interface PendingAttachment {
        id: string;
        filePath?: string;
        fileName: string;
        contentType?: string;
        dataBase64?: string;
        previewUrl?: string;
        isImage?: boolean;
        isVideo?: boolean;
        isAudio?: boolean;
        isGif?: boolean;
        isVoiceNote?: boolean;
    }

    interface LightboxMedia {
        url: string;
        isVideo: boolean;
        isGif: boolean;
        viewOnce?: { threadId: string; timestamp: number };
        meta?: { threadId: string; timestamp: number; attachmentIndex: number; fileName: string | null };
    }

    interface ReplyTarget {
        id: number;
        authorId: string;
        authorName: string;
        text: string;
    }

    interface EditTarget {
        timestamp: number;
        originalBody: string;
    }

    let { active = true, confirmUnlink }: Props = $props();

    const PAGE_SIZE = 50;
    const MAX_PENDING_ATTACHMENTS = 32;
    const MAX_AUTO_MEDIA_BYTES = 10 * 1024 * 1024;
    const MAX_AVATAR_CONCURRENCY = 3;
    const MAX_MEDIA_CONCURRENCY = 2;
    const QUICK_REACTIONS = ["👍", "❤️", "😂", "😮", "😢", "🙏", "🔥", "🎉"];
    const EXPIRE_OPTIONS = [
        { label: "Off", seconds: 0 },
        { label: "30s", seconds: 30 },
        { label: "5m", seconds: 300 },
        { label: "1h", seconds: 3600 },
        { label: "8h", seconds: 28800 },
        { label: "1d", seconds: 86400 },
        { label: "1w", seconds: 604800 },
        { label: "4w", seconds: 2419200 },
    ];
    const AVATAR_PALETTE = [
        "#3a76f0",
        "#635bff",
        "#1f8f63",
        "#c86d24",
        "#b83c6b",
        "#2a8099",
        "#7d4bc6",
        "#517b2c",
    ];

    let status = $state<SignalConnectionStatus>("unlinked");
    let deviceName = $state("Tauridium");
    let statusError = $state<string | null>(null);
    let actionError = $state<string | null>(null);
    let syncBanner = $state<string | null>(null);
    let headerSavedBadge = $state(false);
    let headerSavedTimer: ReturnType<typeof setTimeout> | null = null;

    let linkingUri = $state<string | null>(null);
    let linkingQrSvg = $state<string | null>(null);
    let linkingBusy = $state(false);
    let unlinkingBusy = $state(false);

    let threads = $state<SignalThreadSummary[]>([]);
    let folders = $state<SignalChatFolder[]>([]);
    let activeFolderId = $state<string | null>(null);
    let folderModalOpen = $state(false);
    let folderModalInitialId = $state<string | "__new__" | null>(null);
    let folderMenuBusy = $state(false);
    let threadsLoading = $state(false);
    let syncingContacts = $state(false);
    let filterQuery = $state("");
    let sidebarSearchMode = $state<"chats" | "messages">("chats");
    let globalSearchResults = $state<SignalSearchResult[]>([]);
    let globalSearching = $state(false);
    let globalSearchTimer: ReturnType<typeof setTimeout> | null = null;

    let showContactsDrawer = $state(false);
    let showArchived = $state(false);
    let showBlocked = $state(false);
    let selectedThreadId = $state<string | null>(null);

    let messages = $state<SignalMessage[]>([]);
    let messagesLoading = $state(false);
    let loadingOlder = $state(false);
    let hasMoreMessages = $state(false);
    let highlightedTs = $state<number | null>(null);
    let highlightTimer: ReturnType<typeof setTimeout> | null = null;

    let inChatSearchOpen = $state(false);
    let inChatQuery = $state("");
    let inChatResults = $state<SignalSearchResult[]>([]);
    let inChatSearching = $state(false);
    let inChatSearchTimer: ReturnType<typeof setTimeout> | null = null;

    let chatMenuOpen = $state(false);
    let groupModalMode = $state<"create" | "manage" | null>(null);
    let forwardTarget = $state<SignalMessage | null>(null);
    let forwardTargets = $state<SignalMessage[] | null>(null);
    let forwardingBusy = $state(false);

    // Signal 1.5.0 modals, pickers, banners, formatting & multi-select
    let searchInputEl = $state<HTMLInputElement | null>(null);
    let showNewChatModal = $state(false);
    let showSettingsModal = $state(false);
    let showInfoModal = $state(false);
    let showMediaGallery = $state(false);
    let showPollModal = $state(false);
    let pollBusy = $state(false);
    let messageInfoTimestamp = $state<number | null>(null);
    let showEmojiPicker = $state(false);
    let showStickerPicker = $state(false);
    let reactionEmojiPickerMsgId = $state<string | null>(null);
    let pinnedBannerIdx = $state(0);

    let draftStyleRanges = $state<DraftStyleRange[]>([]);
    let draftPrevText = "";
    let shortcodeStart = $state(-1);
    let shortcodeMatches = $state<EmojiEntry[]>([]);
    let shortcodeActiveIdx = $state(0);

    let draftLinkPreview = $state<SignalLinkPreview | null>(null);
    let draftLinkPreviewUrl = $state<string | null>(null);
    let draftLinkPreviewDismissed = $state(false);
    let linkPreviewTimer: ReturnType<typeof setTimeout> | null = null;

    let selectMode = $state(false);
    let selectedTimestamps = $state<number[]>([]);

    let draft = $state("");
    let draftsByThread: Record<string, string> = {};
    let draftMentions = $state<DraftMention[]>([]);
    let draftMentionsByThread: Record<string, DraftMention[]> = {};
    let replyTarget = $state<ReplyTarget | null>(null);
    let replyByThread: Record<string, ReplyTarget | null> = {};
    let editTarget = $state<EditTarget | null>(null);

    let pendingAttachments = $state<PendingAttachment[]>([]);
    let sendAsViewOnce = $state(false);
    let pendingSeq = 0;
    let sending = $state(false);
    let gifPickerOpen = $state(false);
    let dragActive = $state(false);
    let dragDepth = 0;

    // Voice note recorder
    let recordingVoice = $state(false);
    let recordingSeconds = $state(0);
    let mediaRecorder: MediaRecorder | null = null;
    let recordingStream: MediaStream | null = null;
    let recordingChunks: Blob[] = [];
    let recordingTimer: ReturnType<typeof setInterval> | null = null;
    let recordingCancelled = false;

    // Group mentions autocomplete
    let groupMembersByThread = $state<Record<string, SignalGroupMember[]>>({});
    let composerEl = $state<HTMLTextAreaElement | null>(null);
    let mentionOpen = $state(false);
    let mentionQuery = $state("");
    let mentionStartIdx = $state(-1);
    let mentionActiveIdx = $state(0);

    // Per-message popovers / feedback
    let reactionPickerMsgId = $state<string | null>(null);
    let deleteMenuMsgId = $state<string | null>(null);
    let deleteBusy = $state<Record<string, boolean>>({});
    let copiedMsgId = $state<string | null>(null);
    let copiedTimer: ReturnType<typeof setTimeout> | null = null;
    let customReactionInput = $state("");
    let reactionBusy = $state<Record<string, boolean>>({});

    // Typing indicators
    let typingByThread = $state<Record<string, Record<string, string>>>({});
    const typingExpiryTimers = new Map<string, ReturnType<typeof setTimeout>>();
    let lastTypingSentAt = 0;
    let typingSentThreadId: string | null = null;
    let typingStopTimer: ReturnType<typeof setTimeout> | null = null;

    // Avatars & media caches
    let avatars = $state<Record<string, string | null>>({});
    const avatarInFlight = new Set<string>();
    const avatarQueue: string[] = [];
    let avatarWorkers = 0;

    let attachmentPreviews = $state<Record<string, string>>({});
    let attachmentBusy = $state<Record<string, boolean>>({});
    const attachmentQueued = new Set<string>();
    const mediaQueue: {
        threadId: string;
        timestamp: number;
        index?: number;
        specialKind?: string;
        key: string;
    }[] = [];
    const objectUrls = new Set<string>();
    let mediaWorkers = 0;
    let lightbox = $state<LightboxMedia | null>(null);

    let messageListEl = $state<HTMLDivElement | null>(null);
    const unlisteners: UnlistenFn[] = [];

    function sortThreads(list: SignalThreadSummary[]): SignalThreadSummary[] {
        return [...list].sort((a, b) => {
            if (a.is_blocked !== b.is_blocked) return a.is_blocked ? 1 : -1;
            if (a.is_pinned !== b.is_pinned) return a.is_pinned ? -1 : 1;
            if (a.is_pinned && b.is_pinned) {
                const pinDiff = (a.pin_order ?? 9999) - (b.pin_order ?? 9999);
                if (pinDiff !== 0) return pinDiff;
            }
            if (a.is_archived !== b.is_archived) return a.is_archived ? 1 : -1;
            const tsDiff = (b.last_timestamp ?? 0) - (a.last_timestamp ?? 0);
            if (tsDiff !== 0) return tsDiff;
            return a.title.localeCompare(b.title);
        });
    }

    const customFolders = $derived(folders.filter((folder) => !folder.is_all_chats));

    const activeFolder = $derived(
        activeFolderId ? (customFolders.find((folder) => folder.id === activeFolderId) ?? null) : null,
    );

    const allChatsUnreadCount = $derived(
        threads.filter(
            (thread) =>
                !thread.is_blocked &&
                !thread.is_archived &&
                (thread.unread_count > 0 || thread.marked_unread),
        ).length,
    );

    const folderScopedThreads = $derived.by(() => {
        if (!activeFolder) return threads;
        return threads.filter((thread) => threadMatchesFolder(thread, activeFolder));
    });

    const filteredThreads = $derived.by(() => {
        const q = filterQuery.trim().toLowerCase();
        if (!q) return folderScopedThreads;
        return folderScopedThreads.filter(
            (thread) =>
                thread.title.toLowerCase().includes(q) ||
                (thread.last_message?.toLowerCase().includes(q) ?? false),
        );
    });

    const isSearching = $derived(filterQuery.trim().length > 0);

    const pinnedThreads = $derived(
        filteredThreads.filter((t) => !t.is_blocked && t.is_pinned && !t.is_archived),
    );

    const activeChats = $derived(
        filteredThreads.filter(
            (t) =>
                !t.is_blocked &&
                !t.is_pinned &&
                !t.is_archived &&
                (activeFolder !== null ||
                    t.last_timestamp !== null ||
                    t.unread_count > 0 ||
                    t.marked_unread),
        ),
    );

    const contactOnlyThreads = $derived(
        activeFolder
            ? []
            : filteredThreads.filter(
                  (t) =>
                      !t.is_blocked &&
                      !t.is_pinned &&
                      !t.is_archived &&
                      t.last_timestamp === null &&
                      t.unread_count === 0 &&
                      !t.marked_unread,
              ),
    );

    const archivedThreads = $derived(
        activeFolder ? [] : filteredThreads.filter((t) => !t.is_blocked && t.is_archived),
    );

    const blockedThreads = $derived(
        activeFolder ? [] : filteredThreads.filter((t) => t.is_blocked),
    );

    const selectedThread = $derived(
        threads.find((thread) => thread.thread_id === selectedThreadId) ?? null,
    );
    const activeTheme = $derived(getChatTheme(selectedThread?.chat_theme));
    const activePinnedList = $derived(selectedThread?.pinned_messages ?? []);
    const activePinnedBanner = $derived(
        activePinnedList.length > 0
            ? activePinnedList[pinnedBannerIdx % activePinnedList.length]
            : null,
    );
    const activeMuteLabel = $derived(formatMuteRemaining(selectedThread?.muted_until));
    const selectedMessages = $derived(
        messages.filter((m) => selectedTimestamps.includes(m.timestamp) && !m.is_deleted),
    );
    const selectedAllOutgoing = $derived(
        selectedMessages.length > 0 && selectedMessages.every((m) => m.is_outgoing),
    );

    const qrDataUri = $derived(
        linkingQrSvg ? `data:image/svg+xml;charset=utf-8,${encodeURIComponent(linkingQrSvg)}` : null,
    );

    const showChat = $derived(status === "connected" || (status === "error" && threads.length > 0));

    const canToggleViewOnce = $derived(
        pendingAttachments.length === 1 &&
            (!!pendingAttachments[0].isImage || !!pendingAttachments[0].isVideo) &&
            !pendingAttachments[0].isVoiceNote,
    );

    const activeTypersLabel = $derived.by(() => {
        if (!selectedThreadId) return "";
        const map = typingByThread[selectedThreadId];
        if (!map) return "";
        const names = Object.values(map);
        if (names.length === 0) return "";
        if (names.length === 1) return `${names[0]} is typing…`;
        if (names.length === 2) return `${names[0]} and ${names[1]} are typing…`;
        return `${names[0]} and ${names.length - 1} others are typing…`;
    });

    const mentionCandidates = $derived.by(() => {
        if (!mentionOpen || !selectedThread?.is_group) return [];
        const members = groupMembersByThread[selectedThread.thread_id] ?? [];
        const q = mentionQuery.trim().toLowerCase();
        return members
            .filter((m) => !m.is_self && (!q || m.name.toLowerCase().includes(q)))
            .slice(0, 8);
    });

    function flashHeaderSaved() {
        headerSavedBadge = true;
        if (headerSavedTimer) clearTimeout(headerSavedTimer);
        headerSavedTimer = setTimeout(() => {
            headerSavedBadge = false;
        }, 2200);
    }

    function initialsFor(title: string): string {
        const words = title.trim().split(/\s+/).filter(Boolean);
        if (words.length === 0) return "?";
        if (words.length === 1) return words[0].slice(0, 2).toUpperCase();
        return `${words[0][0]}${words[1][0]}`.toUpperCase();
    }

    function avatarBgFor(id: string): string {
        let hash = 0;
        for (let i = 0; i < id.length; i++) {
            hash = (hash * 31 + id.charCodeAt(i)) | 0;
        }
        return AVATAR_PALETTE[Math.abs(hash) % AVATAR_PALETTE.length];
    }

    function formatTime(timestamp: number | null): string {
        if (!timestamp) return "";
        const date = new Date(timestamp);
        const now = new Date();
        const sameDay = isSameCalendarDay(timestamp, now.getTime());
        return sameDay
            ? date.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })
            : date.toLocaleDateString([], { month: "short", day: "numeric" });
    }

    function formatClockOnly(timestamp: number): string {
        return new Date(timestamp).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
    }

    function formatSize(bytes: number | null): string {
        if (!bytes || bytes <= 0) return "";
        if (bytes < 1024) return `${bytes} B`;
        if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
        return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
    }

    function attachmentKey(threadId: string, timestamp: number, index: number): string {
        return `${threadId}:${timestamp}:${index}`;
    }

    function specialMediaKey(threadId: string, timestamp: number, kind: string): string {
        return `${threadId}:${timestamp}:special:${kind}`;
    }

    function trackObjectUrl(url: string): string {
        objectUrls.add(url);
        return url;
    }

    function revokeObjectUrl(url: string | undefined) {
        if (!url || !url.startsWith("blob:")) return;
        URL.revokeObjectURL(url);
        objectUrls.delete(url);
    }

    function revokeAllObjectUrls() {
        for (const url of objectUrls) {
            URL.revokeObjectURL(url);
        }
        objectUrls.clear();
    }

    function createBlobUrlFromBase64(base64: string, contentType: string): string {
        const binary = atob(base64);
        const bytes = new Uint8Array(binary.length);
        for (let i = 0; i < binary.length; i++) {
            bytes[i] = binary.charCodeAt(i);
        }
        return trackObjectUrl(URL.createObjectURL(new Blob([bytes], { type: contentType })));
    }

    function guessMimeFromFileName(fileName: string): string {
        const ext = fileName.split(".").pop()?.toLowerCase() ?? "";
        switch (ext) {
            case "gif":
                return "image/gif";
            case "png":
                return "image/png";
            case "jpg":
            case "jpeg":
                return "image/jpeg";
            case "webp":
                return "image/webp";
            case "avif":
                return "image/avif";
            case "mp4":
            case "m4v":
                return "video/mp4";
            case "webm":
                return "video/webm";
            case "mov":
                return "video/quicktime";
            case "ogg":
            case "opus":
                return "audio/ogg";
            case "mp3":
                return "audio/mpeg";
            case "m4a":
            case "aac":
                return "audio/mp4";
            case "wav":
                return "audio/wav";
            default:
                return "";
        }
    }

    function previewLabelForMessage(msg: SignalMessage): string {
        if (msg.is_deleted) {
            return msg.deleted_by_me ? "You deleted this message" : "This message was deleted";
        }
        if (msg.body) return msg.body;
        if (msg.sticker) return msg.sticker.emoji ? `${msg.sticker.emoji} Sticker` : "Sticker";
        if (msg.is_view_once) return "View-once media";
        const first = msg.attachments[0];
        if (!first) return "Message";
        const extra = msg.attachments.length - 1;
        if (first.is_voice_note) return "Voice message";
        if (first.is_audio) return extra > 0 ? `Audio (+${extra})` : "Audio";
        if (first.is_gif) return extra > 0 ? `GIF (+${extra})` : "GIF";
        if (first.is_image) return extra > 0 ? `Photo (+${extra})` : "Photo";
        if (first.is_video) return extra > 0 ? `Video (+${extra})` : "Video";
        if (extra > 0) return `Attachments (${msg.attachments.length})`;
        return first.file_name ? `Attachment: ${first.file_name}` : "Attachment";
    }

    function pumpAvatarQueue() {
        while (avatarWorkers < MAX_AVATAR_CONCURRENCY && avatarQueue.length > 0) {
            const threadId = avatarQueue.shift();
            if (!threadId || threadId in avatars) continue;
            avatarWorkers += 1;
            void signalGetAvatar(threadId)
                .then((uri) => {
                    avatars = { ...avatars, [threadId]: uri };
                })
                .catch(() => {
                    avatars = { ...avatars, [threadId]: null };
                })
                .finally(() => {
                    avatarInFlight.delete(threadId);
                    avatarWorkers -= 1;
                    pumpAvatarQueue();
                });
        }
    }

    function ensureAvatars(list: SignalThreadSummary[], limit = 25) {
        for (const thread of list.slice(0, limit)) {
            if (!thread.has_avatar) continue;
            if (thread.thread_id in avatars || avatarInFlight.has(thread.thread_id)) continue;
            avatarInFlight.add(thread.thread_id);
            avatarQueue.push(thread.thread_id);
        }
        pumpAvatarQueue();
    }

    function pumpMediaQueue() {
        while (mediaWorkers < MAX_MEDIA_CONCURRENCY && mediaQueue.length > 0) {
            const job = mediaQueue.shift();
            if (!job || job.key in attachmentPreviews) continue;
            mediaWorkers += 1;
            attachmentBusy = { ...attachmentBusy, [job.key]: true };
            const loader = job.specialKind
                ? signalGetSpecialMedia(job.threadId, job.timestamp, job.specialKind)
                : signalGetAttachment(job.threadId, job.timestamp, job.index ?? 0);
            void loader
                .then((data) => {
                    const ct = data.content_type.toLowerCase();
                    const uri =
                        ct.startsWith("video/") || ct.startsWith("audio/")
                            ? createBlobUrlFromBase64(data.data_base64, data.content_type)
                            : `data:${data.content_type};base64,${data.data_base64}`;
                    attachmentPreviews = { ...attachmentPreviews, [job.key]: uri };
                })
                .catch(() => {})
                .finally(() => {
                    attachmentQueued.delete(job.key);
                    const nextBusy = { ...attachmentBusy };
                    delete nextBusy[job.key];
                    attachmentBusy = nextBusy;
                    mediaWorkers -= 1;
                    pumpMediaQueue();
                });
        }
    }

    function ensureMediaAttachments(list: SignalMessage[]) {
        for (let i = list.length - 1; i >= 0; i--) {
            const msg = list[i];
            if (msg.is_deleted) continue;

            if (msg.sticker?.has_data) {
                const key = specialMediaKey(msg.thread_id, msg.timestamp, "sticker");
                if (!(key in attachmentPreviews) && !attachmentQueued.has(key)) {
                    attachmentQueued.add(key);
                    mediaQueue.push({
                        threadId: msg.thread_id,
                        timestamp: msg.timestamp,
                        specialKind: "sticker",
                        key,
                    });
                }
            }

            if (msg.previews && msg.previews.length > 0) {
                msg.previews.forEach((preview, pIdx) => {
                    if (!preview.has_image) return;
                    const kind = `preview:${pIdx}`;
                    const key = specialMediaKey(msg.thread_id, msg.timestamp, kind);
                    if (!(key in attachmentPreviews) && !attachmentQueued.has(key)) {
                        attachmentQueued.add(key);
                        mediaQueue.push({
                            threadId: msg.thread_id,
                            timestamp: msg.timestamp,
                            specialKind: kind,
                            key,
                        });
                    }
                });
            }

            // Never auto-load view-once media until the user explicitly opens it.
            if (msg.is_view_once) continue;

            for (const att of msg.attachments) {
                const shouldAutoLoad =
                    att.is_image ||
                    att.is_gif ||
                    ((att.is_video || att.is_audio || att.is_voice_note) &&
                        (att.size === null || att.size <= MAX_AUTO_MEDIA_BYTES));
                if (!shouldAutoLoad) continue;
                const key = attachmentKey(msg.thread_id, msg.timestamp, att.index);
                if (key in attachmentPreviews || attachmentQueued.has(key)) continue;
                attachmentQueued.add(key);
                mediaQueue.push({
                    threadId: msg.thread_id,
                    timestamp: msg.timestamp,
                    index: att.index,
                    key,
                });
            }
        }
        pumpMediaQueue();
    }

    async function scrollToBottom() {
        await tick();
        if (messageListEl) {
            messageListEl.scrollTop = messageListEl.scrollHeight;
        }
    }

    async function jumpToMessage(targetTimestamp: number) {
        if (!selectedThreadId) return;
        const threadId = selectedThreadId;
        let attempts = 0;
        while (
            !messages.some((m) => m.timestamp === targetTimestamp) &&
            hasMoreMessages &&
            attempts < 6
        ) {
            attempts += 1;
            await loadOlderMessages();
            if (selectedThreadId !== threadId) return;
        }
        await tick();
        const row = messageListEl?.querySelector<HTMLElement>(
            `[data-msg-ts="${targetTimestamp}"]`,
        );
        if (row) {
            row.scrollIntoView({ behavior: "smooth", block: "center" });
            highlightedTs = targetTimestamp;
            if (highlightTimer) clearTimeout(highlightTimer);
            highlightTimer = setTimeout(() => {
                if (highlightedTs === targetTimestamp) highlightedTs = null;
            }, 2200);
        }
    }

    async function ensureGroupMembersLoaded(threadId: string) {
        if (groupMembersByThread[threadId]) return;
        try {
            const info = await signalGetGroupInfo(threadId);
            groupMembersByThread = { ...groupMembersByThread, [threadId]: info.members };
        } catch {
            // Group info may not be locally populated yet.
        }
    }

    async function refreshThreads() {
        threadsLoading = true;
        try {
            const loaded = await signalListThreads();
            threads = sortThreads(loaded);
            ensureAvatars(
                threads.filter(
                    (t) =>
                        !t.is_archived &&
                        !t.is_blocked &&
                        (t.is_pinned || t.last_timestamp !== null || t.unread_count > 0 || t.marked_unread),
                ),
                25,
            );
            if (selectedThreadId && !threads.some((t) => t.thread_id === selectedThreadId)) {
                selectedThreadId = null;
                messages = [];
            }
        } catch (err) {
            actionError = `${err}`;
        } finally {
            threadsLoading = false;
        }
    }

    function applyFoldersList(next: SignalChatFolder[]) {
        folders = next;
        if (
            activeFolderId &&
            !next.some((folder) => !folder.is_all_chats && folder.id === activeFolderId)
        ) {
            activeFolderId = null;
        }
    }

    async function refreshFolders() {
        try {
            const loaded = await signalListFolders();
            applyFoldersList(loaded);
        } catch {
            // Keep existing local folders if unavailable.
        }
    }

    function openFolderModal(initialId: string | "__new__" | null = null) {
        chatMenuOpen = false;
        folderModalInitialId = initialId;
        folderModalOpen = true;
    }

    async function toggleSelectedThreadFolder(folder: SignalChatFolder) {
        if (!selectedThread || folderMenuBusy) return;
        folderMenuBusy = true;
        chatMenuOpen = false;
        actionError = null;
        try {
            const updated = await signalSaveFolder(
                toggleThreadInFolderParams(folder, selectedThread),
            );
            applyFoldersList(updated);
            flashHeaderSaved();
        } catch (err) {
            actionError = `${err}`;
        } finally {
            folderMenuBusy = false;
        }
    }

    async function handleSyncContacts() {
        if (syncingContacts) return;
        syncingContacts = true;
        actionError = null;
        try {
            await signalSyncContacts();
            await Promise.all([refreshThreads(), refreshFolders()]);
        } catch (err) {
            actionError = `${err}`;
        } finally {
            syncingContacts = false;
        }
    }

    function stopOutgoingTyping() {
        if (typingStopTimer) {
            clearTimeout(typingStopTimer);
            typingStopTimer = null;
        }
        if (typingSentThreadId) {
            const prev = typingSentThreadId;
            typingSentThreadId = null;
            lastTypingSentAt = 0;
            void signalSendTyping(prev, false).catch(() => {});
        }
    }

    function notifyTypingActivity() {
        const threadId = selectedThreadId;
        if (!threadId || editTarget || selectedThread?.is_blocked || selectedThread?.is_note_to_self) {
            return;
        }
        if (!draft.trim()) {
            stopOutgoingTyping();
            return;
        }
        const now = Date.now();
        if (typingSentThreadId !== threadId || now - lastTypingSentAt > 8000) {
            typingSentThreadId = threadId;
            lastTypingSentAt = now;
            void signalSendTyping(threadId, true).catch(() => {});
        }
        if (typingStopTimer) clearTimeout(typingStopTimer);
        typingStopTimer = setTimeout(() => {
            stopOutgoingTyping();
        }, 5000);
    }

    async function selectThread(threadId: string, jumpToTs: number | null = null) {
        if (selectedThreadId && selectedThreadId !== threadId) {
            if (!editTarget) {
                draftsByThread[selectedThreadId] = draft;
                draftMentionsByThread[selectedThreadId] = draftMentions;
            }
            replyByThread[selectedThreadId] = replyTarget;
            stopOutgoingTyping();
        }

        selectedThreadId = threadId;
        draft = draftsByThread[threadId] ?? "";
        draftMentions = draftMentionsByThread[threadId] ?? [];
        replyTarget = replyByThread[threadId] ?? null;
        editTarget = null;
        mentionOpen = false;
        reactionPickerMsgId = null;
        deleteMenuMsgId = null;
        chatMenuOpen = false;
        inChatSearchOpen = false;
        inChatQuery = "";
        inChatResults = [];
        customReactionInput = "";
        gifPickerOpen = false;
        showEmojiPicker = false;
        showStickerPicker = false;
        reactionEmojiPickerMsgId = null;
        pinnedBannerIdx = 0;
        draftPrevText = draft;
        draftStyleRanges = [];
        shortcodeStart = -1;
        shortcodeMatches = [];
        shortcodeActiveIdx = 0;
        draftLinkPreview = null;
        draftLinkPreviewUrl = null;
        draftLinkPreviewDismissed = false;
        if (linkPreviewTimer) clearTimeout(linkPreviewTimer);
        selectMode = false;
        selectedTimestamps = [];
        messageInfoTimestamp = null;
        showMediaGallery = false;
        showInfoModal = false;
        showPollModal = false;
        mediaQueue.length = 0;
        attachmentQueued.clear();
        actionError = null;
        messagesLoading = true;
        hasMoreMessages = false;

        const target = threads.find((t) => t.thread_id === threadId);
        if (target) {
            ensureAvatars([target]);
            if (target.is_group) {
                void ensureGroupMembersLoaded(threadId);
            }
        }

        try {
            const loaded = await signalGetMessages(threadId, PAGE_SIZE, null);
            if (selectedThreadId !== threadId) return;
            messages = loaded;
            hasMoreMessages = loaded.length >= PAGE_SIZE;
            ensureMediaAttachments(loaded);
            if (jumpToTs !== null) {
                await jumpToMessage(jumpToTs);
            } else {
                await scrollToBottom();
            }
            await signalMarkRead(threadId);
            threads = threads.map((t) =>
                t.thread_id === threadId ? { ...t, unread_count: 0, marked_unread: false } : t,
            );
        } catch (err) {
            actionError = `${err}`;
        } finally {
            if (selectedThreadId === threadId) messagesLoading = false;
        }
    }

    async function toggleSelectedUnread() {
        if (!selectedThread) return;
        const threadId = selectedThread.thread_id;
        const nextUnread = !(selectedThread.marked_unread || selectedThread.unread_count > 0);
        chatMenuOpen = false;
        try {
            await signalSetUnread(threadId, nextUnread);
            threads = threads.map((t) =>
                t.thread_id === threadId
                    ? { ...t, marked_unread: nextUnread, unread_count: nextUnread ? t.unread_count : 0 }
                    : t,
            );
            flashHeaderSaved();
        } catch (err) {
            actionError = `${err}`;
        }
    }

    async function updateSelectedThreadFlag(patch: {
        pinned?: boolean;
        archived?: boolean;
        muted?: boolean;
        mutedUntil?: number;
        blocked?: boolean;
    }) {
        if (!selectedThread) return;
        const threadId = selectedThread.thread_id;
        chatMenuOpen = false;
        actionError = null;
        try {
            await signalUpdateThreadState({ threadId, ...patch });
            threads = sortThreads(
                threads.map((t) => {
                    if (t.thread_id !== threadId) return t;
                    const nextMutedUntil =
                        patch.mutedUntil !== undefined
                            ? patch.mutedUntil > 0
                                ? patch.mutedUntil
                                : null
                            : patch.muted !== undefined
                              ? patch.muted
                                  ? Number.MAX_SAFE_INTEGER
                                  : null
                              : t.muted_until;
                    return {
                        ...t,
                        is_pinned: patch.pinned ?? t.is_pinned,
                        is_archived: patch.archived ?? t.is_archived,
                        is_muted:
                            patch.mutedUntil !== undefined
                                ? patch.mutedUntil > 0
                                : (patch.muted ?? t.is_muted),
                        muted_until: nextMutedUntil,
                        is_blocked: patch.blocked ?? t.is_blocked,
                    };
                }),
            );
            flashHeaderSaved();
        } catch (err) {
            actionError = `${err}`;
        }
    }

    async function handleExpireTimerChange(event: Event) {
        if (!selectedThread) return;
        const select = event.currentTarget as HTMLSelectElement;
        const seconds = Number(select.value) || 0;
        const threadId = selectedThread.thread_id;
        actionError = null;
        try {
            const applied = await signalSetExpireTimer(threadId, seconds);
            threads = threads.map((t) =>
                t.thread_id === threadId ? { ...t, expire_timer: applied } : t,
            );
            flashHeaderSaved();
        } catch (err) {
            actionError = `${err}`;
        }
    }

    async function loadOlderMessages() {
        if (!selectedThreadId || loadingOlder || messages.length === 0) return;
        const oldest = messages[0].timestamp;
        const threadId = selectedThreadId;
        loadingOlder = true;
        try {
            const older = await signalGetMessages(threadId, PAGE_SIZE, oldest);
            if (selectedThreadId !== threadId) return;
            const seen = new Set(messages.map((m) => m.id));
            const uniqueOlder = older.filter((m) => !seen.has(m.id));
            messages = [...uniqueOlder, ...messages];
            ensureMediaAttachments(uniqueOlder);
            hasMoreMessages = older.length >= PAGE_SIZE;
        } catch (err) {
            actionError = `${err}`;
        } finally {
            loadingOlder = false;
        }
    }

    function appendPendingAttachments(items: PendingAttachment[]) {
        if (items.length === 0) return;
        const remaining = MAX_PENDING_ATTACHMENTS - pendingAttachments.length;
        if (remaining <= 0) {
            for (const item of items) revokeObjectUrl(item.previewUrl);
            actionError = `At most ${MAX_PENDING_ATTACHMENTS} attachments can be sent in one message.`;
            return;
        }
        const accepted = items.slice(0, remaining);
        const rejected = items.slice(remaining);
        for (const item of rejected) revokeObjectUrl(item.previewUrl);
        if (rejected.length > 0) {
            actionError = `Only the first ${MAX_PENDING_ATTACHMENTS} attachments were kept.`;
        }
        pendingAttachments = [...pendingAttachments, ...accepted];
        if (!canToggleViewOnce) sendAsViewOnce = false;
    }

    function removePendingAttachment(id: string) {
        const target = pendingAttachments.find((att) => att.id === id);
        if (target) revokeObjectUrl(target.previewUrl);
        pendingAttachments = pendingAttachments.filter((att) => att.id !== id);
        if (!canToggleViewOnce) sendAsViewOnce = false;
    }

    function clearPendingAttachments() {
        for (const att of pendingAttachments) {
            revokeObjectUrl(att.previewUrl);
        }
        pendingAttachments = [];
        sendAsViewOnce = false;
    }

    function togglePendingGif(id: string) {
        pendingAttachments = pendingAttachments.map((att) =>
            att.id === id ? { ...att, isGif: !att.isGif } : att,
        );
    }

    function readFilesToPending(files: File[]) {
        if (files.length === 0) return;
        actionError = null;
        for (const file of files) {
            const seq = ++pendingSeq;
            const mime = file.type || guessMimeFromFileName(file.name) || "application/octet-stream";
            const ext = mime.split("/")[1]?.split(";")[0] || "bin";
            const isVideo = mime.startsWith("video/");
            const isImage = mime.startsWith("image/");
            const isAudio = mime.startsWith("audio/");
            const defaultName =
                !file.name || file.name === "image.png"
                    ? `${isVideo ? "clip" : isAudio ? "audio" : mime === "image/gif" ? "gif" : "file"}-${seq}.${ext}`
                    : file.name;
            const isGif = mime === "image/gif" || (isVideo && /gif/i.test(defaultName));
            const mediaPreviewUrl = isVideo ? trackObjectUrl(URL.createObjectURL(file)) : undefined;

            const reader = new FileReader();
            reader.onload = () => {
                const result = typeof reader.result === "string" ? reader.result : "";
                const comma = result.indexOf(",");
                if (comma < 0) {
                    revokeObjectUrl(mediaPreviewUrl);
                    return;
                }
                const b64 = result.slice(comma + 1);
                appendPendingAttachments([
                    {
                        id: `att-${seq}`,
                        fileName: defaultName,
                        contentType: mime,
                        dataBase64: b64,
                        previewUrl: isImage ? result : mediaPreviewUrl,
                        isImage,
                        isVideo,
                        isAudio,
                        isGif,
                    },
                ]);
            };
            reader.onerror = () => {
                revokeObjectUrl(mediaPreviewUrl);
                actionError = `Unable to read file "${defaultName}".`;
            };
            reader.readAsDataURL(file);
        }
    }

    async function handlePickAttachment(asGif = false) {
        if (!selectedThreadId || sending) return;
        actionError = null;
        try {
            const picked = await openFileDialog({
                multiple: true,
                directory: false,
                filters: asGif
                    ? [{ name: "GIFs & Videos", extensions: ["gif", "mp4", "webm", "webp", "mov", "m4v"] }]
                    : undefined,
            });
            if (!picked) return;
            const paths = Array.isArray(picked) ? picked : [picked];
            if (paths.length === 0) return;
            const nextItems: PendingAttachment[] = paths.map((filePath) => {
                const fileName = filePath.split(/[\\/]/).pop() || "attachment";
                const contentType = guessMimeFromFileName(fileName);
                const isVideo = contentType.startsWith("video/");
                const isImage = contentType.startsWith("image/");
                const isAudio = contentType.startsWith("audio/");
                const isGif =
                    asGif || contentType === "image/gif" || (isVideo && /gif/i.test(fileName));
                return {
                    id: `att-${++pendingSeq}`,
                    filePath,
                    fileName,
                    contentType: contentType || undefined,
                    isImage,
                    isVideo,
                    isAudio,
                    isGif,
                };
            });
            appendPendingAttachments(nextItems);
        } catch (err) {
            actionError = `${err}`;
        }
    }

    function handleComposerPaste(event: ClipboardEvent) {
        if (sending) return;
        const items = event.clipboardData?.items;
        if (!items) return;
        const files: File[] = [];
        for (const item of items) {
            if (item.kind === "file") {
                const file = item.getAsFile();
                if (file) files.push(file);
            }
        }
        if (files.length === 0) return;
        event.preventDefault();
        readFilesToPending(files);
    }

    function handleDragEnter(event: DragEvent) {
        if (!selectedThreadId || !event.dataTransfer?.types.includes("Files")) return;
        event.preventDefault();
        dragDepth += 1;
        dragActive = true;
    }

    function handleDragOver(event: DragEvent) {
        if (!selectedThreadId || !event.dataTransfer?.types.includes("Files")) return;
        event.preventDefault();
        event.dataTransfer.dropEffect = "copy";
    }

    function handleDragLeave(event: DragEvent) {
        if (!dragActive) return;
        event.preventDefault();
        dragDepth = Math.max(0, dragDepth - 1);
        if (dragDepth === 0) dragActive = false;
    }

    function handleDrop(event: DragEvent) {
        if (!selectedThreadId) return;
        event.preventDefault();
        dragDepth = 0;
        dragActive = false;
        const files = Array.from(event.dataTransfer?.files ?? []);
        if (files.length > 0) {
            readFilesToPending(files);
        }
    }

    // Voice note recording via MediaRecorder
    function cleanupRecorder() {
        if (recordingTimer) {
            clearInterval(recordingTimer);
            recordingTimer = null;
        }
        if (recordingStream) {
            for (const track of recordingStream.getTracks()) {
                track.stop();
            }
            recordingStream = null;
        }
        mediaRecorder = null;
        recordingVoice = false;
        recordingSeconds = 0;
    }

    async function startVoiceRecording() {
        if (!selectedThreadId || sending || recordingVoice) return;
        if (!navigator.mediaDevices?.getUserMedia || typeof MediaRecorder === "undefined") {
            actionError = "Microphone recording is not available in this WebView.";
            return;
        }
        actionError = null;
        try {
            const stream = await navigator.mediaDevices.getUserMedia({ audio: true });
            const preferredTypes = [
                "audio/ogg;codecs=opus",
                "audio/webm;codecs=opus",
                "audio/mp4",
                "audio/webm",
            ];
            const mimeType = preferredTypes.find((t) => MediaRecorder.isTypeSupported(t)) || "";
            const recorder = mimeType ? new MediaRecorder(stream, { mimeType }) : new MediaRecorder(stream);
            recordingStream = stream;
            mediaRecorder = recorder;
            recordingChunks = [];
            recordingCancelled = false;
            recordingSeconds = 0;
            recordingVoice = true;

            recorder.ondataavailable = (ev) => {
                if (ev.data.size > 0) recordingChunks.push(ev.data);
            };
            recorder.onstop = () => {
                const cancelled = recordingCancelled;
                const chunks = [...recordingChunks];
                const rawMime = recorder.mimeType || mimeType || "audio/ogg";
                const baseMime = rawMime.split(";")[0] || "audio/ogg";
                cleanupRecorder();
                if (cancelled || chunks.length === 0) return;

                const blob = new Blob(chunks, { type: baseMime });
                const ext = baseMime.includes("ogg")
                    ? "ogg"
                    : baseMime.includes("mp4")
                      ? "m4a"
                      : "webm";
                const seq = ++pendingSeq;
                const fileName = `voice-message-${seq}.${ext}`;
                const reader = new FileReader();
                reader.onload = () => {
                    const result = typeof reader.result === "string" ? reader.result : "";
                    const comma = result.indexOf(",");
                    if (comma < 0) return;
                    appendPendingAttachments([
                        {
                            id: `att-${seq}`,
                            fileName,
                            contentType: baseMime,
                            dataBase64: result.slice(comma + 1),
                            isAudio: true,
                            isVoiceNote: true,
                        },
                    ]);
                };
                reader.readAsDataURL(blob);
            };
            recorder.start(250);
            recordingTimer = setInterval(() => {
                recordingSeconds += 1;
            }, 1000);
        } catch (err) {
            cleanupRecorder();
            actionError = `Unable to access microphone: ${err}`;
        }
    }

    function stopVoiceRecording(cancel = false) {
        if (!mediaRecorder) {
            cleanupRecorder();
            return;
        }
        recordingCancelled = cancel;
        if (mediaRecorder.state !== "inactive") {
            mediaRecorder.stop();
        } else {
            cleanupRecorder();
        }
    }

    async function openViewOnceMedia(msg: SignalMessage) {
        if (msg.is_view_once_viewed) return;
        const att = msg.attachments[0];
        if (!att) return;
        const key = attachmentKey(msg.thread_id, msg.timestamp, att.index);
        if (attachmentBusy[key]) return;
        actionError = null;
        attachmentBusy = { ...attachmentBusy, [key]: true };
        try {
            const data = await signalGetAttachment(msg.thread_id, msg.timestamp, att.index);
            const isVideo = att.is_video || data.content_type.toLowerCase().startsWith("video/");
            const url = isVideo
                ? createBlobUrlFromBase64(data.data_base64, data.content_type)
                : `data:${data.content_type};base64,${data.data_base64}`;
            lightbox = {
                url,
                isVideo,
                isGif: att.is_gif,
                viewOnce: { threadId: msg.thread_id, timestamp: msg.timestamp },
            };
        } catch (err) {
            actionError = `${err}`;
        } finally {
            const nextBusy = { ...attachmentBusy };
            delete nextBusy[key];
            attachmentBusy = nextBusy;
        }
    }

    function closeLightbox() {
        const current = lightbox;
        lightbox = null;
        if (!current?.viewOnce) return;
        const { threadId, timestamp } = current.viewOnce;
        revokeObjectUrl(current.url);
        const key = attachmentKey(threadId, timestamp, 0);
        if (key in attachmentPreviews) {
            const next = { ...attachmentPreviews };
            revokeObjectUrl(next[key]);
            delete next[key];
            attachmentPreviews = next;
        }
        messages = messages.map((m) =>
            m.thread_id === threadId && m.timestamp === timestamp
                ? { ...m, is_view_once_viewed: true, attachments: [] }
                : m,
        );
        void signalMarkViewOnceViewed(threadId, timestamp).catch(() => {});
    }

    async function openOrDownloadAttachment(msg: SignalMessage, att: SignalAttachment) {
        const key = attachmentKey(msg.thread_id, msg.timestamp, att.index);
        if (attachmentBusy[key]) return;
        actionError = null;
        attachmentBusy = { ...attachmentBusy, [key]: true };
        try {
            const data = await signalGetAttachment(msg.thread_id, msg.timestamp, att.index);
            if (att.is_video || att.is_audio || att.is_voice_note) {
                const blobUrl = createBlobUrlFromBase64(data.data_base64, data.content_type);
                attachmentPreviews = { ...attachmentPreviews, [key]: blobUrl };
                return;
            }
            const dataUri = `data:${data.content_type};base64,${data.data_base64}`;
            if (att.is_image) {
                attachmentPreviews = { ...attachmentPreviews, [key]: dataUri };
                return;
            }
            const blob = await (await fetch(dataUri)).blob();
            const url = URL.createObjectURL(blob);
            const link = document.createElement("a");
            link.href = url;
            link.download = data.file_name || att.file_name || `signal-attachment-${msg.timestamp}`;
            document.body.appendChild(link);
            link.click();
            link.remove();
            setTimeout(() => URL.revokeObjectURL(url), 5000);
        } catch (err) {
            actionError = `${err}`;
        } finally {
            const nextBusy = { ...attachmentBusy };
            delete nextBusy[key];
            attachmentBusy = nextBusy;
        }
    }

    async function downloadAttachmentFile(msg: SignalMessage, att: SignalAttachment) {
        const key = attachmentKey(msg.thread_id, msg.timestamp, att.index);
        if (attachmentBusy[key]) return;
        actionError = null;
        attachmentBusy = { ...attachmentBusy, [key]: true };
        try {
            const data = await signalGetAttachment(msg.thread_id, msg.timestamp, att.index);
            const url = createBlobUrlFromBase64(data.data_base64, data.content_type);
            const link = document.createElement("a");
            link.href = url;
            link.download = data.file_name || att.file_name || `signal-media-${msg.timestamp}`;
            document.body.appendChild(link);
            link.click();
            link.remove();
            setTimeout(() => revokeObjectUrl(url), 5000);
        } catch (err) {
            actionError = `${err}`;
        } finally {
            const nextBusy = { ...attachmentBusy };
            delete nextBusy[key];
            attachmentBusy = nextBusy;
        }
    }

    async function handleToggleReaction(msg: SignalMessage, emoji: string) {
        const cleanEmoji = emoji.trim();
        if (!cleanEmoji || reactionBusy[msg.id]) return;
        const alreadyMine = msg.reactions.some((r) => r.emoji === cleanEmoji && r.reacted_by_me);
        reactionPickerMsgId = null;
        customReactionInput = "";
        actionError = null;
        reactionBusy = { ...reactionBusy, [msg.id]: true };
        try {
            const updated = await signalSendReaction({
                threadId: msg.thread_id,
                targetAuthorId: msg.sender_id,
                targetTimestamp: msg.timestamp,
                emoji: cleanEmoji,
                remove: alreadyMine,
            });
            messages = messages.map((m) =>
                m.thread_id === msg.thread_id && m.timestamp === msg.timestamp
                    ? { ...m, reactions: updated }
                    : m,
            );
        } catch (err) {
            actionError = `${err}`;
        } finally {
            const nextBusy = { ...reactionBusy };
            delete nextBusy[msg.id];
            reactionBusy = nextBusy;
        }
    }

    function submitCustomReaction(msg: SignalMessage) {
        const trimmed = customReactionInput.trim();
        if (!trimmed) return;
        const firstGrapheme = Array.from(trimmed).slice(0, 8).join("");
        void handleToggleReaction(msg, firstGrapheme);
    }

    function startReplyTo(msg: SignalMessage) {
        editTarget = null;
        reactionPickerMsgId = null;
        deleteMenuMsgId = null;
        replyTarget = {
            id: msg.timestamp,
            authorId: msg.sender_id,
            authorName: msg.is_outgoing ? "You" : msg.sender_name,
            text: previewLabelForMessage(msg).slice(0, 200),
        };
        if (selectedThreadId) {
            replyByThread[selectedThreadId] = replyTarget;
        }
        composerEl?.focus();
    }

    function startEditMessage(msg: SignalMessage) {
        if (!msg.is_outgoing || msg.is_deleted) return;
        replyTarget = null;
        reactionPickerMsgId = null;
        deleteMenuMsgId = null;
        editTarget = {
            timestamp: msg.timestamp,
            originalBody: msg.body,
        };
        draft = msg.body;
        draftMentions = [];
        void tick().then(() => composerEl?.focus());
    }

    function cancelEditOrReply() {
        if (editTarget) {
            editTarget = null;
            draft = selectedThreadId ? (draftsByThread[selectedThreadId] ?? "") : "";
            draftMentions = selectedThreadId ? (draftMentionsByThread[selectedThreadId] ?? []) : [];
        } else if (replyTarget) {
            replyTarget = null;
            if (selectedThreadId) replyByThread[selectedThreadId] = null;
        }
    }

    async function handleCopyMessage(msg: SignalMessage) {
        const text = msg.body.trim();
        if (!text) return;
        try {
            await navigator.clipboard.writeText(text);
            copiedMsgId = msg.id;
            if (copiedTimer) clearTimeout(copiedTimer);
            copiedTimer = setTimeout(() => {
                if (copiedMsgId === msg.id) copiedMsgId = null;
            }, 1500);
        } catch (err) {
            actionError = `Unable to copy text: ${err}`;
        }
    }

    async function handleDeleteMessage(msg: SignalMessage, forEveryone: boolean) {
        if (deleteBusy[msg.id]) return;
        deleteMenuMsgId = null;
        actionError = null;
        deleteBusy = { ...deleteBusy, [msg.id]: true };
        try {
            await signalDeleteMessage(msg.thread_id, msg.timestamp, forEveryone);
            if (!forEveryone) {
                messages = messages.filter(
                    (m) => !(m.thread_id === msg.thread_id && m.timestamp === msg.timestamp),
                );
            } else {
                messages = messages.map((m) =>
                    m.thread_id === msg.thread_id && m.timestamp === msg.timestamp
                        ? {
                              ...m,
                              id: `${m.timestamp}:deleted`,
                              body: "",
                              attachments: [],
                              reactions: [],
                              quote: null,
                              body_ranges: [],
                              previews: [],
                              sticker: null,
                              is_edited: false,
                              is_deleted: true,
                              deleted_by_me: true,
                              is_outgoing: true,
                          }
                        : m,
                );
            }
        } catch (err) {
            actionError = `${err}`;
        } finally {
            const next = { ...deleteBusy };
            delete next[msg.id];
            deleteBusy = next;
        }
    }

    async function handleForwardToThread(toThreadId: string) {
        const sources = forwardTargets && forwardTargets.length > 0
            ? forwardTargets
            : forwardTarget
              ? [forwardTarget]
              : [];
        if (sources.length === 0 || forwardingBusy) return;
        forwardingBusy = true;
        actionError = null;
        try {
            let lastSent: SignalMessage | null = null;
            for (const source of sources) {
                const sent = await signalForwardMessage(source.thread_id, source.timestamp, toThreadId);
                lastSent = sent;
                if (selectedThreadId === toThreadId && !messages.some((m) => m.id === sent.id)) {
                    messages = [...messages, sent];
                    ensureMediaAttachments([sent]);
                }
            }
            forwardTarget = null;
            forwardTargets = null;
            exitSelectMode();
            if (lastSent) {
                if (selectedThreadId === toThreadId) {
                    await scrollToBottom();
                }
                const preview = previewLabelForMessage(lastSent);
                threads = sortThreads(
                    threads.map((t) =>
                        t.thread_id === toThreadId
                            ? {
                                  ...t,
                                  is_archived: false,
                                  last_message: preview,
                                  last_timestamp: lastSent!.timestamp,
                              }
                            : t,
                    ),
                );
            }
            flashHeaderSaved();
        } catch (err) {
            actionError = `${err}`;
        } finally {
            forwardingBusy = false;
        }
    }

    async function handleStartLinking() {
        actionError = null;
        statusError = null;
        linkingUri = null;
        linkingQrSvg = null;
        linkingBusy = true;
        try {
            await signalStartLinking(deviceName.trim() || "Tauridium");
        } catch (err) {
            actionError = `${err}`;
        } finally {
            linkingBusy = false;
        }
    }

    function updateMentionPopupState() {
        if (!selectedThread?.is_group || !composerEl) {
            mentionOpen = false;
            return;
        }
        const cursor = composerEl.selectionStart ?? draft.length;
        const prefix = draft.slice(0, cursor);
        const atIdx = prefix.lastIndexOf("@");
        if (atIdx < 0) {
            mentionOpen = false;
            return;
        }
        if (atIdx > 0 && !/\s/.test(prefix[atIdx - 1])) {
            mentionOpen = false;
            return;
        }
        const query = prefix.slice(atIdx + 1);
        if (query.length > 32 || /[\r\n]/.test(query)) {
            mentionOpen = false;
            return;
        }
        mentionStartIdx = atIdx;
        mentionQuery = query;
        mentionActiveIdx = 0;
        mentionOpen = true;
    }

    function insertMention(member: SignalGroupMember) {
        if (!composerEl || mentionStartIdx < 0) return;
        const cursor = composerEl.selectionStart ?? draft.length;
        const before = draft.slice(0, mentionStartIdx);
        const after = draft.slice(cursor);
        const inserted = `@${member.name} `;
        draft = `${before}${inserted}${after}`;
        if (!draftMentions.some((m) => m.id === member.id && m.name === member.name)) {
            draftMentions = [...draftMentions, { id: member.id, name: member.name }];
        }
        mentionOpen = false;
        mentionStartIdx = -1;
        mentionQuery = "";
        const nextPos = before.length + inserted.length;
        void tick().then(() => {
            composerEl?.focus();
            composerEl?.setSelectionRange(nextPos, nextPos);
        });
    }

    function updateShortcodeState() {
        const cursor = composerEl?.selectionStart ?? draft.length;
        const match = matchShortcodeAtCursor(draft, cursor);
        if (!match) {
            shortcodeStart = -1;
            shortcodeMatches = [];
            return;
        }
        const hits = searchEmojis(match.query, undefined, 8);
        if (hits.length === 0) {
            shortcodeStart = -1;
            shortcodeMatches = [];
            return;
        }
        shortcodeStart = match.start;
        shortcodeMatches = hits;
        shortcodeActiveIdx = 0;
    }

    function insertShortcode(entry: EmojiEntry) {
        const cursor = composerEl?.selectionStart ?? draft.length;
        if (shortcodeStart < 0) return;
        const before = draft.slice(0, shortcodeStart);
        const after = draft.slice(cursor);
        const nextText = `${before}${entry.char} ${after}`;
        draftStyleRanges = adjustRangesForEdit(draftStyleRanges, draft, nextText);
        draft = nextText;
        draftPrevText = nextText;
        shortcodeStart = -1;
        shortcodeMatches = [];
        const nextPos = before.length + entry.char.length + 1;
        void tick().then(() => {
            composerEl?.focus();
            composerEl?.setSelectionRange(nextPos, nextPos);
        });
    }

    function insertEmoji(char: string) {
        const start = composerEl?.selectionStart ?? draft.length;
        const end = composerEl?.selectionEnd ?? start;
        const nextText = `${draft.slice(0, start)}${char}${draft.slice(end)}`;
        draftStyleRanges = adjustRangesForEdit(draftStyleRanges, draft, nextText);
        draft = nextText;
        draftPrevText = nextText;
        showEmojiPicker = false;
        const nextPos = start + char.length;
        void tick().then(() => {
            composerEl?.focus();
            composerEl?.setSelectionRange(nextPos, nextPos);
        });
    }

    function applyComposerStyle(style: SignalTextStyle) {
        if (!composerEl) return;
        const start = composerEl.selectionStart;
        const end = composerEl.selectionEnd;
        if (end <= start) return;
        draftStyleRanges = toggleStyleRange(draftStyleRanges, start, end, style);
        void tick().then(() => {
            composerEl?.focus();
            composerEl?.setSelectionRange(start, end);
        });
    }

    function scheduleDraftLinkPreview(text: string) {
        if (linkPreviewTimer) clearTimeout(linkPreviewTimer);
        if (editTarget || pendingAttachments.length > 0) {
            draftLinkPreview = null;
            draftLinkPreviewUrl = null;
            return;
        }
        const url = extractFirstUrl(text);
        if (!url) {
            draftLinkPreview = null;
            draftLinkPreviewUrl = null;
            draftLinkPreviewDismissed = false;
            return;
        }
        if (url === draftLinkPreviewUrl) return;
        draftLinkPreviewUrl = url;
        draftLinkPreviewDismissed = false;
        draftLinkPreview = null;
        linkPreviewTimer = setTimeout(async () => {
            try {
                const preview = await signalGenerateLinkPreview(text);
                if (draftLinkPreviewUrl === url && !draftLinkPreviewDismissed) {
                    draftLinkPreview = preview;
                }
            } catch {
                // Ignore preview fetch errors silently
            }
        }, 500);
    }

    function handleComposerInput() {
        draftStyleRanges = adjustRangesForEdit(draftStyleRanges, draftPrevText, draft);
        draftPrevText = draft;
        updateMentionPopupState();
        updateShortcodeState();
        scheduleDraftLinkPreview(draft);
        notifyTypingActivity();
    }

    function focusComposer() {
        void tick().then(() => {
            if (active && selectedThreadId && !recordingVoice) {
                composerEl?.focus();
            }
        });
    }

    async function handleSend() {
        const threadId = selectedThreadId;
        const rawDraft = draft;
        const rawBody = draft.trim();
        const currentEdit = editTarget;

        if (!threadId || sending) return;

        if (currentEdit) {
            if (!rawBody) return;
            actionError = null;
            sending = true;
            const encoded = encodeBodyRangesForSend(rawDraft, draftMentions, draftStyleRanges);
            try {
                const edited = await signalEditMessage(
                    threadId,
                    currentEdit.timestamp,
                    encoded.body,
                    encoded.bodyRanges,
                );
                messages = messages.map((m) =>
                    m.thread_id === threadId && m.timestamp === edited.target_timestamp
                        ? {
                              ...m,
                              body: edited.body,
                              body_ranges: edited.body_ranges,
                              is_edited: true,
                          }
                        : m,
                );
                editTarget = null;
                draft = draftsByThread[threadId] ?? "";
                draftPrevText = draft;
                draftStyleRanges = [];
                draftMentions = draftMentionsByThread[threadId] ?? [];
            } catch (err) {
                actionError = `${err}`;
            } finally {
                sending = false;
                focusComposer();
            }
            return;
        }

        const staged = [...pendingAttachments];
        const stagedViewOnce = sendAsViewOnce && canToggleViewOnce;
        const activeReply = replyTarget;
        const activeMentions = [...draftMentions];
        const activeStyles = [...draftStyleRanges];
        const skipPreview = draftLinkPreviewDismissed;

        if (!rawBody && staged.length === 0) return;
        actionError = null;
        sending = true;
        stopOutgoingTyping();
        draft = "";
        draftPrevText = "";
        draftStyleRanges = [];
        draftMentions = [];
        draftsByThread[threadId] = "";
        draftMentionsByThread[threadId] = [];
        replyTarget = null;
        replyByThread[threadId] = null;
        pendingAttachments = [];
        sendAsViewOnce = false;
        mentionOpen = false;
        shortcodeStart = -1;
        shortcodeMatches = [];
        showEmojiPicker = false;
        showStickerPicker = false;
        draftLinkPreview = null;
        draftLinkPreviewUrl = null;
        draftLinkPreviewDismissed = false;

        const encoded = encodeBodyRangesForSend(rawDraft, activeMentions, activeStyles);
        const quotePayload = activeReply
            ? {
                  id: activeReply.id,
                  authorId: activeReply.authorId,
                  text: activeReply.text,
              }
            : null;

        try {
            const sent =
                staged.length > 0
                    ? await signalSendAttachment({
                          threadId,
                          body: encoded.body || null,
                          quote: quotePayload,
                          bodyRanges: encoded.bodyRanges,
                          isViewOnce: stagedViewOnce,
                          attachments: staged.map((att) => ({
                              filePath: att.filePath ?? null,
                              fileName: att.fileName,
                              contentType: att.contentType ?? null,
                              dataBase64: att.dataBase64 ?? null,
                              isGif: !!att.isGif,
                              isVoiceNote: !!att.isVoiceNote,
                          })),
                      })
                    : await signalSendMessage(threadId, encoded.body, {
                          quote: quotePayload,
                          bodyRanges: encoded.bodyRanges,
                          skipLinkPreview: skipPreview,
                      });

            if (staged.length > 0 && !stagedViewOnce) {
                const preloaded: Record<string, string> = {};
                for (let idx = 0; idx < staged.length; idx++) {
                    const preview = staged[idx]?.previewUrl;
                    const sentAtt = sent.attachments[idx];
                    if (preview && sentAtt && (sentAtt.is_image || sentAtt.is_video)) {
                        preloaded[attachmentKey(sent.thread_id, sent.timestamp, sentAtt.index)] =
                            preview;
                    } else if (preview) {
                        revokeObjectUrl(preview);
                    }
                }
                if (Object.keys(preloaded).length > 0) {
                    attachmentPreviews = { ...attachmentPreviews, ...preloaded };
                }
            } else {
                for (const att of staged) revokeObjectUrl(att.previewUrl);
            }

            if (selectedThreadId === threadId && !messages.some((m) => m.id === sent.id)) {
                messages = [...messages, sent];
                ensureMediaAttachments([sent]);
                await scrollToBottom();
            }
            const preview = previewLabelForMessage(sent);
            threads = sortThreads(
                threads.map((t) =>
                    t.thread_id === threadId
                        ? {
                              ...t,
                              is_archived: false,
                              marked_unread: false,
                              unread_count: 0,
                              last_message: preview,
                              last_timestamp: sent.timestamp,
                          }
                        : t,
                ),
            );
        } catch (err) {
            draft = rawBody;
            draftMentions = activeMentions;
            replyTarget = activeReply;
            pendingAttachments = staged;
            sendAsViewOnce = stagedViewOnce;
            actionError = `${err}`;
        } finally {
            sending = false;
            focusComposer();
        }
    }

    async function handleSendGif(gif: SignalGifItem) {
        const threadId = selectedThreadId;
        if (!threadId || sending) return;
        actionError = null;
        sending = true;
        try {
            const sent = await signalSendGif(threadId, gif.media_url, gif.title);
            gifPickerOpen = false;
            if (selectedThreadId === threadId && !messages.some((m) => m.id === sent.id)) {
                messages = [...messages, sent];
                ensureMediaAttachments([sent]);
                await scrollToBottom();
            }
            const preview = previewLabelForMessage(sent);
            threads = sortThreads(
                threads.map((t) =>
                    t.thread_id === threadId
                        ? {
                              ...t,
                              is_archived: false,
                              marked_unread: false,
                              unread_count: 0,
                              last_message: preview,
                              last_timestamp: sent.timestamp,
                          }
                        : t,
                ),
            );
        } finally {
            sending = false;
            focusComposer();
        }
    }

    function onComposerKeydown(event: KeyboardEvent) {
        if (sending) return;
        if ((event.ctrlKey || event.metaKey) && !event.altKey) {
            const key = event.key.toLowerCase();
            if (!event.shiftKey && key === "b") {
                event.preventDefault();
                applyComposerStyle("bold");
                return;
            }
            if (!event.shiftKey && key === "i") {
                event.preventDefault();
                applyComposerStyle("italic");
                return;
            }
            if (event.shiftKey && key === "x") {
                event.preventDefault();
                applyComposerStyle("strikethrough");
                return;
            }
            if (event.shiftKey && key === "m") {
                event.preventDefault();
                applyComposerStyle("monospace");
                return;
            }
            if (event.shiftKey && key === "p") {
                event.preventDefault();
                applyComposerStyle("spoiler");
                return;
            }
        }
        if (shortcodeMatches.length > 0 && shortcodeStart >= 0) {
            if (event.key === "ArrowDown") {
                event.preventDefault();
                shortcodeActiveIdx = (shortcodeActiveIdx + 1) % shortcodeMatches.length;
                return;
            }
            if (event.key === "ArrowUp") {
                event.preventDefault();
                shortcodeActiveIdx =
                    (shortcodeActiveIdx - 1 + shortcodeMatches.length) % shortcodeMatches.length;
                return;
            }
            if (event.key === "Enter" || event.key === "Tab") {
                event.preventDefault();
                insertShortcode(shortcodeMatches[shortcodeActiveIdx]);
                return;
            }
            if (event.key === "Escape") {
                event.preventDefault();
                shortcodeStart = -1;
                shortcodeMatches = [];
                return;
            }
        }
        if (mentionOpen && mentionCandidates.length > 0) {
            if (event.key === "ArrowDown") {
                event.preventDefault();
                mentionActiveIdx = (mentionActiveIdx + 1) % mentionCandidates.length;
                return;
            }
            if (event.key === "ArrowUp") {
                event.preventDefault();
                mentionActiveIdx =
                    (mentionActiveIdx - 1 + mentionCandidates.length) % mentionCandidates.length;
                return;
            }
            if (event.key === "Enter" || event.key === "Tab") {
                event.preventDefault();
                insertMention(mentionCandidates[mentionActiveIdx]);
                return;
            }
            if (event.key === "Escape") {
                event.preventDefault();
                mentionOpen = false;
                return;
            }
        }
        if (event.key === "ArrowUp" && !draft && !editTarget && !replyTarget) {
            const lastEditable = [...messages]
                .reverse()
                .find((m) => m.is_outgoing && !m.is_deleted && !m.is_view_once && !m.sticker && !!m.body);
            if (lastEditable) {
                event.preventDefault();
                startEditMessage(lastEditable);
                return;
            }
        }
        if (event.key === "Escape" && (editTarget || replyTarget)) {
            event.preventDefault();
            cancelEditOrReply();
            return;
        }
        if (event.key === "Enter" && !event.shiftKey) {
            event.preventDefault();
            void handleSend();
        }
    }

    function handleGlobalKeydown(event: KeyboardEvent) {
        if (!active || !showChat) return;
        if ((event.ctrlKey || event.metaKey) && !event.shiftKey && !event.altKey && event.key.toLowerCase() === "k") {
            event.preventDefault();
            searchInputEl?.focus();
            searchInputEl?.select();
        }
    }

    async function handlePinToggle(msg: SignalMessage) {
        if (!selectedThreadId) return;
        actionError = null;
        try {
            const updatedPins = msg.is_pinned
                ? await signalUnpinMessage(selectedThreadId, msg.sender_id, msg.timestamp)
                : await signalPinMessage(selectedThreadId, msg.sender_id, msg.timestamp, null);
            const pinSet = new Set(updatedPins.map((p) => p.target_timestamp));
            messages = messages.map((m) => ({ ...m, is_pinned: pinSet.has(m.timestamp) }));
            threads = threads.map((t) =>
                t.thread_id === selectedThreadId ? { ...t, pinned_messages: updatedPins } : t,
            );
            flashHeaderSaved();
        } catch (err) {
            actionError = `${err}`;
        }
    }

    async function handleUnpinBannerItem(authorId: string, timestamp: number) {
        if (!selectedThreadId) return;
        try {
            const updatedPins = await signalUnpinMessage(selectedThreadId, authorId, timestamp);
            const pinSet = new Set(updatedPins.map((p) => p.target_timestamp));
            messages = messages.map((m) => ({ ...m, is_pinned: pinSet.has(m.timestamp) }));
            threads = threads.map((t) =>
                t.thread_id === selectedThreadId ? { ...t, pinned_messages: updatedPins } : t,
            );
            pinnedBannerIdx = 0;
        } catch (err) {
            actionError = `${err}`;
        }
    }

    async function handleCreatePollSubmit(
        question: string,
        options: string[],
        allowMultiple: boolean,
    ) {
        if (!selectedThreadId) return;
        pollBusy = true;
        try {
            const sent = await signalCreatePoll(selectedThreadId, question, options, allowMultiple);
            if (!messages.some((m) => m.id === sent.id)) {
                messages = [...messages, sent];
            }
            showPollModal = false;
            await scrollToBottom();
            flashHeaderSaved();
        } finally {
            pollBusy = false;
            focusComposer();
        }
    }

    async function handleVotePollOption(msg: SignalMessage, optionIndex: number) {
        if (!msg.poll || msg.poll.closed) return;
        actionError = null;
        const current = msg.poll.my_votes;
        let nextVotes: number[];
        if (msg.poll.allow_multiple) {
            nextVotes = current.includes(optionIndex)
                ? current.filter((i) => i !== optionIndex)
                : [...current, optionIndex];
        } else {
            nextVotes = current.includes(optionIndex) ? [] : [optionIndex];
        }
        try {
            const updated = await signalVotePoll(msg.thread_id, msg.sender_id, msg.timestamp, nextVotes);
            messages = messages.map((m) => (m.timestamp === msg.timestamp ? { ...m, poll: updated } : m));
        } catch (err) {
            actionError = `${err}`;
        }
    }

    async function handleClosePoll(msg: SignalMessage) {
        if (!msg.poll || msg.poll.closed) return;
        actionError = null;
        try {
            const updated = await signalTerminatePoll(msg.thread_id, msg.timestamp);
            messages = messages.map((m) => (m.timestamp === msg.timestamp ? { ...m, poll: updated } : m));
        } catch (err) {
            actionError = `${err}`;
        }
    }

    async function handleSendStickerItem(packId: string, packKey: string, stickerId: number) {
        if (!selectedThreadId) return;
        actionError = null;
        const sent = await signalSendSticker(selectedThreadId, packId, packKey, stickerId);
        if (!messages.some((m) => m.id === sent.id)) {
            messages = [...messages, sent];
            ensureMediaAttachments([sent]);
        }
        await scrollToBottom();
        focusComposer();
    }

    async function handleSaveAttachmentAs(
        threadId: string,
        timestamp: number,
        attachmentIndex: number,
        fileName: string | null,
    ) {
        try {
            const dest = await saveFileDialog({
                defaultPath: fileName || `signal-attachment-${timestamp}-${attachmentIndex}`,
            });
            if (!dest) return;
            await signalSaveAttachmentFile(threadId, timestamp, attachmentIndex, dest);
            flashHeaderSaved();
        } catch (err) {
            actionError = `${err}`;
        }
    }

    async function handleCopyImageUrl(url: string) {
        try {
            const res = await fetch(url);
            const blob = await res.blob();
            let pngBlob = blob;
            if (blob.type !== "image/png") {
                const bitmap = await createImageBitmap(blob);
                const canvas = document.createElement("canvas");
                canvas.width = bitmap.width;
                canvas.height = bitmap.height;
                const ctx = canvas.getContext("2d");
                if (!ctx) throw new Error("Unable to convert image to PNG");
                ctx.drawImage(bitmap, 0, 0);
                pngBlob = await new Promise<Blob>((resolve, reject) => {
                    canvas.toBlob(
                        (out) => (out ? resolve(out) : reject(new Error("Canvas export failed"))),
                        "image/png",
                    );
                });
            }
            await navigator.clipboard.write([new ClipboardItem({ "image/png": pngBlob })]);
            flashHeaderSaved();
        } catch (err) {
            actionError = `Copy image failed: ${err}`;
        }
    }

    async function handleRespondRequest(action: "accept" | "delete" | "block" | "block_and_delete") {
        if (!selectedThreadId) return;
        actionError = null;
        try {
            await signalRespondMessageRequest(selectedThreadId, action);
            if (action === "delete" || action === "block_and_delete") {
                messages = [];
            }
            await refreshThreads();
            flashHeaderSaved();
        } catch (err) {
            actionError = `${err}`;
        }
    }

    async function handleDismissSafetyBanner() {
        if (!selectedThreadId) return;
        try {
            await signalDismissSafetyChange(selectedThreadId);
            threads = threads.map((t) =>
                t.thread_id === selectedThreadId ? { ...t, safety_number_changed: false } : t,
            );
        } catch (err) {
            actionError = `${err}`;
        }
    }

    async function handleClearCurrentChat() {
        if (!selectedThreadId) return;
        chatMenuOpen = false;
        showInfoModal = true;
    }

    function toggleSelectMessage(timestamp: number) {
        if (!selectMode) {
            selectMode = true;
            selectedTimestamps = [timestamp];
            return;
        }
        if (selectedTimestamps.includes(timestamp)) {
            const next = selectedTimestamps.filter((ts) => ts !== timestamp);
            selectedTimestamps = next;
            if (next.length === 0) selectMode = false;
        } else {
            selectedTimestamps = [...selectedTimestamps, timestamp];
        }
    }

    function exitSelectMode() {
        selectMode = false;
        selectedTimestamps = [];
    }

    function openForwardSelected() {
        if (selectedMessages.length === 0) return;
        forwardTargets = [...selectedMessages];
        forwardTarget = selectedMessages[0];
    }

    async function handleBulkDelete(forEveryone: boolean) {
        if (!selectedThreadId || selectedMessages.length === 0) return;
        const targets = [...selectedMessages];
        exitSelectMode();
        for (const msg of targets) {
            await handleDeleteMessage(msg, forEveryone);
        }
    }

    async function handleOpenLookupThread(threadId: string) {
        await refreshThreads();
        await selectThread(threadId);
    }

    function scheduleGlobalMessageSearch() {
        if (globalSearchTimer) clearTimeout(globalSearchTimer);
        const q = filterQuery.trim();
        if (sidebarSearchMode !== "messages" || q.length < 2) {
            globalSearchResults = [];
            globalSearching = false;
            return;
        }
        globalSearching = true;
        globalSearchTimer = setTimeout(async () => {
            try {
                const hits = await signalSearchMessages(q, null, 40);
                if (filterQuery.trim() === q && sidebarSearchMode === "messages") {
                    globalSearchResults = hits;
                }
            } catch (err) {
                actionError = `${err}`;
            } finally {
                globalSearching = false;
            }
        }, 220);
    }

    function scheduleInChatSearch() {
        if (inChatSearchTimer) clearTimeout(inChatSearchTimer);
        const q = inChatQuery.trim();
        const threadId = selectedThreadId;
        if (!inChatSearchOpen || !threadId || q.length < 1) {
            inChatResults = [];
            inChatSearching = false;
            return;
        }
        inChatSearching = true;
        inChatSearchTimer = setTimeout(async () => {
            try {
                const hits = await signalSearchMessages(q, threadId, 30);
                if (inChatQuery.trim() === q && selectedThreadId === threadId) {
                    inChatResults = hits;
                }
            } catch (err) {
                actionError = `${err}`;
            } finally {
                inChatSearching = false;
            }
        }, 200);
    }

    async function handleGroupCreated(thread: SignalThreadSummary) {
        threads = sortThreads([thread, ...threads.filter((t) => t.thread_id !== thread.thread_id)]);
        await selectThread(thread.thread_id);
    }

    async function handleGroupUpdated(info: SignalGroupInfo) {
        groupMembersByThread = { ...groupMembersByThread, [info.thread_id]: info.members };
        threads = threads.map((t) =>
            t.thread_id === info.thread_id
                ? { ...t, title: info.title, expire_timer: info.expire_timer }
                : t,
        );
    }

    async function handleGroupLeft(threadId: string) {
        threads = threads.filter((t) => t.thread_id !== threadId);
        if (selectedThreadId === threadId) {
            selectedThreadId = null;
            messages = [];
        }
    }

    async function handleUnlink() {
        if (unlinkingBusy) return;
        const confirmed = await confirmUnlink();
        if (!confirmed) return;
        unlinkingBusy = true;
        actionError = null;
        try {
            stopVoiceRecording(true);
            stopOutgoingTyping();
            await signalUnlink();
            avatarQueue.length = 0;
            avatarInFlight.clear();
            mediaQueue.length = 0;
            attachmentQueued.clear();
            attachmentBusy = {};
            clearPendingAttachments();
            revokeAllObjectUrls();
            draft = "";
            draftsByThread = {};
            draftMentions = [];
            draftMentionsByThread = {};
            replyTarget = null;
            replyByThread = {};
            editTarget = null;
            gifPickerOpen = false;
            showNewChatModal = false;
            showSettingsModal = false;
            showInfoModal = false;
            showMediaGallery = false;
            showPollModal = false;
            messageInfoTimestamp = null;
            showEmojiPicker = false;
            showStickerPicker = false;
            reactionEmojiPickerMsgId = null;
            pinnedBannerIdx = 0;
            draftStyleRanges = [];
            draftPrevText = "";
            shortcodeStart = -1;
            shortcodeMatches = [];
            shortcodeActiveIdx = 0;
            draftLinkPreview = null;
            draftLinkPreviewUrl = null;
            draftLinkPreviewDismissed = false;
            if (linkPreviewTimer) clearTimeout(linkPreviewTimer);
            selectMode = false;
            selectedTimestamps = [];
            forwardTargets = null;
            reactionPickerMsgId = null;
            deleteMenuMsgId = null;
            customReactionInput = "";
            threads = [];
            folders = [];
            activeFolderId = null;
            folderModalOpen = false;
            messages = [];
            avatars = {};
            attachmentPreviews = {};
            typingByThread = {};
            groupMembersByThread = {};
            selectedThreadId = null;
            linkingUri = null;
            linkingQrSvg = null;
            syncBanner = null;
            status = "unlinked";
            statusError = null;
        } catch (err) {
            actionError = `${err}`;
        } finally {
            unlinkingBusy = false;
        }
    }

    $effect(() => {
        if (showContactsDrawer || isSearching) {
            ensureAvatars(contactOnlyThreads, 25);
        }
    });

    $effect(() => {
        if (!active || !selectedThread) return;
        if (selectedThread.unread_count > 0) {
            const threadId = selectedThread.thread_id;
            void signalMarkRead(threadId);
            threads = threads.map((t) =>
                t.thread_id === threadId ? { ...t, unread_count: 0, marked_unread: false } : t,
            );
            void scrollToBottom();
        }
    });

    onMount(async () => {
        try {
            unlisteners.push(
                await onSignalLinkingUri((payload) => {
                    linkingUri = payload.uri;
                    linkingQrSvg = payload.qr_svg || null;
                }),
            );
            unlisteners.push(
                await onSignalStatusChanged((payload) => {
                    status = payload.status;
                    statusError = payload.error;
                    if (payload.status === "connected") {
                        linkingUri = null;
                        linkingQrSvg = null;
                        void refreshThreads();
                        void refreshFolders();
                    } else if (payload.status === "unlinked") {
                        stopVoiceRecording(true);
                        stopOutgoingTyping();
                        avatarQueue.length = 0;
                        avatarInFlight.clear();
                        mediaQueue.length = 0;
                        attachmentQueued.clear();
                        attachmentBusy = {};
                        clearPendingAttachments();
                        revokeAllObjectUrls();
                        gifPickerOpen = false;
                        showNewChatModal = false;
                        showSettingsModal = false;
                        showInfoModal = false;
                        showMediaGallery = false;
                        showPollModal = false;
                        messageInfoTimestamp = null;
                        showEmojiPicker = false;
                        showStickerPicker = false;
                        reactionEmojiPickerMsgId = null;
                        pinnedBannerIdx = 0;
                        draftStyleRanges = [];
                        draftPrevText = "";
                        shortcodeStart = -1;
                        shortcodeMatches = [];
                        shortcodeActiveIdx = 0;
                        draftLinkPreview = null;
                        draftLinkPreviewUrl = null;
                        draftLinkPreviewDismissed = false;
                        if (linkPreviewTimer) clearTimeout(linkPreviewTimer);
                        selectMode = false;
                        selectedTimestamps = [];
                        forwardTargets = null;
                        threads = [];
                        folders = [];
                        activeFolderId = null;
                        folderModalOpen = false;
                        messages = [];
                        selectedThreadId = null;
                    }
                }),
            );
            unlisteners.push(
                await onSignalThreadsUpdated(() => {
                    void refreshThreads();
                }),
            );
            unlisteners.push(
                await onSignalFoldersUpdated((nextFolders) => {
                    applyFoldersList(nextFolders);
                }),
            );
            unlisteners.push(
                await onSignalSyncProgress((payload) => {
                    if (payload.stage === "idle") {
                        syncBanner = null;
                    } else if (payload.stage === "complete") {
                        syncBanner = payload.detail;
                        void refreshThreads();
                        void refreshFolders();
                        if (selectedThreadId) void selectThread(selectedThreadId);
                        setTimeout(() => {
                            if (syncBanner === payload.detail) syncBanner = null;
                        }, 6000);
                    } else {
                        syncBanner = payload.detail || "Syncing Signal chat history…";
                    }
                }),
            );
            unlisteners.push(
                await onSignalReceiptUpdated((payload) => {
                    if (selectedThreadId !== payload.thread_id) return;
                    messages = messages.map((m) => {
                        if (!m.is_outgoing) return m;
                        if (payload.read_until >= m.timestamp) return { ...m, delivery_status: "read" };
                        if (payload.delivered_until >= m.timestamp && m.delivery_status === "sent") {
                            return { ...m, delivery_status: "delivered" };
                        }
                        return m;
                    });
                }),
            );
            unlisteners.push(
                await onSignalReactionUpdated((payload) => {
                    if (selectedThreadId !== payload.thread_id) return;
                    messages = messages.map((m) =>
                        m.timestamp === payload.target_timestamp
                            ? { ...m, reactions: payload.reactions }
                            : m,
                    );
                }),
            );
            unlisteners.push(
                await onSignalMessageDeleted((payload) => {
                    if (selectedThreadId === payload.thread_id) {
                        if (payload.hard_delete) {
                            messages = messages.filter((m) => m.timestamp !== payload.timestamp);
                        } else {
                            messages = messages.map((m) =>
                                m.timestamp === payload.timestamp
                                    ? {
                                          ...m,
                                          id: `${m.timestamp}:deleted`,
                                          body: "",
                                          attachments: [],
                                          reactions: [],
                                          quote: null,
                                          body_ranges: [],
                                          previews: [],
                                          sticker: null,
                                          is_edited: false,
                                          is_deleted: true,
                                          deleted_by_me: payload.deleted_by_me,
                                          is_outgoing: payload.deleted_by_me,
                                      }
                                    : m,
                            );
                        }
                    }
                }),
            );
            unlisteners.push(
                await onSignalMessageEdited((payload) => {
                    if (selectedThreadId === payload.thread_id) {
                        messages = messages.map((m) =>
                            m.timestamp === payload.target_timestamp
                                ? {
                                      ...m,
                                      body: payload.body,
                                      body_ranges: payload.body_ranges,
                                      is_edited: true,
                                  }
                                : m,
                        );
                    }
                }),
            );
            unlisteners.push(
                await onSignalPinnedUpdated((payload) => {
                    threads = threads.map((t) =>
                        t.thread_id === payload.thread_id
                            ? { ...t, pinned_messages: payload.pinned_messages }
                            : t,
                    );
                    if (selectedThreadId === payload.thread_id) {
                        const pinSet = new Set(payload.pinned_messages.map((p) => p.target_timestamp));
                        messages = messages.map((m) => ({ ...m, is_pinned: pinSet.has(m.timestamp) }));
                    }
                }),
            );
            unlisteners.push(
                await onSignalPollUpdated((payload) => {
                    if (selectedThreadId === payload.thread_id) {
                        messages = messages.map((m) =>
                            m.timestamp === payload.target_timestamp ? { ...m, poll: payload.poll } : m,
                        );
                    }
                }),
            );
            unlisteners.push(
                await onSignalSafetyChanged((payload) => {
                    threads = threads.map((t) =>
                        t.thread_id === payload.thread_id
                            ? {
                                  ...t,
                                  safety_number_changed: payload.changed,
                                  is_verified: payload.is_verified,
                              }
                            : t,
                    );
                }),
            );
            unlisteners.push(
                await onSignalTypingUpdated((payload) => {
                    const timerKey = `${payload.thread_id}:${payload.sender_id}`;
                    const existing = typingExpiryTimers.get(timerKey);
                    if (existing) {
                        clearTimeout(existing);
                        typingExpiryTimers.delete(timerKey);
                    }
                    const current = { ...(typingByThread[payload.thread_id] ?? {}) };
                    if (payload.started) {
                        current[payload.sender_id] = payload.sender_name || "Someone";
                        typingByThread = { ...typingByThread, [payload.thread_id]: current };
                        const timer = setTimeout(() => {
                            typingExpiryTimers.delete(timerKey);
                            const nextThread = { ...(typingByThread[payload.thread_id] ?? {}) };
                            delete nextThread[payload.sender_id];
                            typingByThread = { ...typingByThread, [payload.thread_id]: nextThread };
                        }, 15000);
                        typingExpiryTimers.set(timerKey, timer);
                    } else {
                        delete current[payload.sender_id];
                        typingByThread = { ...typingByThread, [payload.thread_id]: current };
                    }
                }),
            );
            unlisteners.push(
                await onSignalMessageReceived((payload) => {
                    const { thread_id, message } = payload;
                    const isOpen = selectedThreadId === thread_id;
                    const isVisibleOpen = active && isOpen;

                    // Clear sender typing indicator upon receiving their message
                    if (!message.is_outgoing && typingByThread[thread_id]?.[message.sender_id]) {
                        const nextThread = { ...typingByThread[thread_id] };
                        delete nextThread[message.sender_id];
                        typingByThread = { ...typingByThread, [thread_id]: nextThread };
                    }

                    if (isOpen && !messages.some((m) => m.id === message.id)) {
                        messages = [...messages, message];
                        ensureMediaAttachments([message]);
                        if (active) void scrollToBottom();
                        if (!message.is_outgoing && isVisibleOpen) {
                            void signalMarkRead(thread_id);
                        }
                    }

                    const exists = threads.some((t) => t.thread_id === thread_id);
                    if (!exists) {
                        void refreshThreads();
                        return;
                    }
                    const preview = previewLabelForMessage(message);
                    threads = sortThreads(
                        threads.map((t) => {
                            if (t.thread_id !== thread_id) return t;
                            const nextUnread =
                                !message.is_outgoing && !isVisibleOpen
                                    ? t.unread_count + 1
                                    : isVisibleOpen || message.is_outgoing
                                      ? 0
                                      : t.unread_count;
                            return {
                                ...t,
                                is_archived: false,
                                marked_unread: isVisibleOpen || message.is_outgoing ? false : t.marked_unread,
                                last_message: preview,
                                last_timestamp: message.timestamp,
                                unread_count: nextUnread,
                            };
                        }),
                    );
                }),
            );

            const current = await signalGetStatus();
            status = current.status;
            if (current.device_name) deviceName = current.device_name;
            statusError = current.error;
            if (current.status === "connected") {
                await Promise.all([refreshThreads(), refreshFolders()]);
            }
        } catch (err) {
            actionError = `${err}`;
        }
    });

    onDestroy(() => {
        stopVoiceRecording(true);
        stopOutgoingTyping();
        if (headerSavedTimer) clearTimeout(headerSavedTimer);
        if (highlightTimer) clearTimeout(highlightTimer);
        if (copiedTimer) clearTimeout(copiedTimer);
        if (globalSearchTimer) clearTimeout(globalSearchTimer);
        if (inChatSearchTimer) clearTimeout(inChatSearchTimer);
        if (linkPreviewTimer) clearTimeout(linkPreviewTimer);
        for (const t of typingExpiryTimers.values()) clearTimeout(t);
        typingExpiryTimers.clear();
        avatarQueue.length = 0;
        mediaQueue.length = 0;
        revokeAllObjectUrls();
        for (const unlisten of unlisteners) {
            unlisten();
        }
    });
</script>

<svelte:window onkeydown={handleGlobalKeydown} />

{#snippet avatarBadge(thread: SignalThreadSummary, small = false)}
    {@const avatarSrc = avatars[thread.thread_id]}
    <div
        class="avatar"
        class:small
        style:background={avatarSrc ? "transparent" : avatarBgFor(thread.thread_id)}
    >
        {#if avatarSrc}
            <img src={avatarSrc} alt="" />
        {:else if thread.is_note_to_self}
            ★
        {:else}
            {initialsFor(thread.title)}
        {/if}
    </div>
{/snippet}

{#snippet threadRow(thread: SignalThreadSummary)}
    {@const isUnread = thread.unread_count > 0 || thread.marked_unread}
    {@const typers = Object.values(typingByThread[thread.thread_id] ?? {})}
    <button
        class="thread-row"
        class:selected={thread.thread_id === selectedThreadId}
        class:unread={isUnread}
        type="button"
        role="option"
        aria-selected={thread.thread_id === selectedThreadId}
        onclick={() => selectThread(thread.thread_id)}
    >
        {@render avatarBadge(thread)}
        <div class="thread-body">
            <div class="thread-head">
                <span class="thread-title">
                    {#if thread.is_pinned}
                        <span class="pin-mark" title="Pinned">📌</span>
                    {/if}
                    <span class="title-text">{thread.title}</span>
                    {#if thread.is_muted}
                        <span class="meta-icon" title="Muted">🔕</span>
                    {/if}
                    {#if thread.expire_timer > 0}
                        <span class="meta-icon" title={`Disappearing: ${formatExpireTimer(thread.expire_timer)}`}>
                            ⏱
                        </span>
                    {/if}
                    {#if thread.is_verified}
                        <span class="meta-icon verified-mark" title="Safety number verified">✓</span>
                    {/if}
                    {#if thread.is_message_request}
                        <span class="group-pill req-pill">Request</span>
                    {:else if thread.is_group}
                        <span class="group-pill">Group</span>
                    {/if}
                </span>
                <span class="thread-time">{formatTime(thread.last_timestamp)}</span>
            </div>
            <div class="thread-foot">
                {#if typers.length > 0}
                    <span class="thread-preview typing-preview">
                        {typers.length === 1 ? `${typers[0]} is typing…` : "Typing…"}
                    </span>
                {:else}
                    <span class="thread-preview">{thread.last_message ?? "Start conversation"}</span>
                {/if}
                {#if thread.unread_count > 0}
                    <span class="thread-unread" class:muted={thread.is_muted}>
                        {thread.unread_count > 99 ? "99+" : thread.unread_count}
                    </span>
                {:else if thread.marked_unread}
                    <span class="unread-dot" class:muted={thread.is_muted} title="Marked unread"></span>
                {/if}
            </div>
        </div>
    </button>
{/snippet}

{#snippet messageToolbar(msg: SignalMessage)}
    <div
        class="msg-actions"
        class:open={reactionPickerMsgId === msg.id || deleteMenuMsgId === msg.id}
    >
        {#if !msg.is_deleted}
            <button
                class="action-trigger"
                class:open={reactionPickerMsgId === msg.id}
                type="button"
                title="Add reaction"
                aria-label="Add reaction"
                disabled={!!reactionBusy[msg.id]}
                onclick={() => {
                    deleteMenuMsgId = null;
                    reactionEmojiPickerMsgId = null;
                    reactionPickerMsgId = reactionPickerMsgId === msg.id ? null : msg.id;
                    customReactionInput = "";
                }}
            >
                ☺
            </button>
            <button
                class="action-trigger"
                type="button"
                title="Reply"
                aria-label="Reply"
                onclick={() => startReplyTo(msg)}
            >
                ↩
            </button>
            {#if msg.is_outgoing && !msg.is_view_once && !msg.sticker}
                <button
                    class="action-trigger"
                    type="button"
                    title="Edit message"
                    aria-label="Edit message"
                    onclick={() => startEditMessage(msg)}
                >
                    ✎
                </button>
            {/if}
            <button
                class="action-trigger"
                class:open={msg.is_pinned}
                type="button"
                title={msg.is_pinned ? "Unpin message" : "Pin message"}
                aria-label={msg.is_pinned ? "Unpin message" : "Pin message"}
                onclick={() => void handlePinToggle(msg)}
            >
                📌
            </button>
            {#if msg.body}
                <button
                    class="action-trigger"
                    type="button"
                    title={copiedMsgId === msg.id ? "Copied!" : "Copy text"}
                    aria-label="Copy text"
                    onclick={() => void handleCopyMessage(msg)}
                >
                    {copiedMsgId === msg.id ? "✓" : "⎘"}
                </button>
            {/if}
            <button
                class="action-trigger"
                type="button"
                title="Forward message"
                aria-label="Forward message"
                onclick={() => {
                    reactionPickerMsgId = null;
                    reactionEmojiPickerMsgId = null;
                    deleteMenuMsgId = null;
                    forwardTargets = null;
                    forwardTarget = msg;
                }}
            >
                ↪
            </button>
            <button
                class="action-trigger"
                type="button"
                title="Message info"
                aria-label="Message info"
                onclick={() => {
                    reactionPickerMsgId = null;
                    reactionEmojiPickerMsgId = null;
                    deleteMenuMsgId = null;
                    messageInfoTimestamp = msg.timestamp;
                }}
            >
                ⓘ
            </button>
            <button
                class="action-trigger"
                type="button"
                title="Select message"
                aria-label="Select message"
                onclick={() => {
                    reactionPickerMsgId = null;
                    reactionEmojiPickerMsgId = null;
                    deleteMenuMsgId = null;
                    toggleSelectMessage(msg.timestamp);
                }}
            >
                ☑
            </button>
        {/if}
        <button
            class="action-trigger danger"
            class:open={deleteMenuMsgId === msg.id}
            type="button"
            title="Delete message"
            aria-label="Delete message"
            disabled={!!deleteBusy[msg.id]}
            onclick={() => {
                reactionPickerMsgId = null;
                reactionEmojiPickerMsgId = null;
                deleteMenuMsgId = deleteMenuMsgId === msg.id ? null : msg.id;
            }}
        >
            🗑
        </button>
    </div>
{/snippet}

<div class="signal-root">
    {#if !showChat}
        <div class="link-stage">
            <div class="link-card">
                <div class="link-badge" aria-hidden="true">S</div>
                <h2>Signal</h2>
                <p class="link-subtitle">
                    Link Tauridium as a secondary Signal device. Supports encrypted chat history transfer when linking from your phone.
                </p>

                {#if status === "linking" && linkingUri}
                    <div class="qr-box">
                        {#if qrDataUri}
                            <img class="qr-image" src={qrDataUri} alt="Signal device linking QR code" />
                        {/if}
                        <p class="qr-hint">
                            Open Signal on your phone → <strong>Settings</strong> → <strong>Linked Devices</strong> → <strong>Link New Device</strong> and choose <strong>Transfer message history</strong> when prompted.
                        </p>
                        <details class="uri-details">
                            <summary>Show provisioning URI</summary>
                            <code class="uri-code">{linkingUri}</code>
                        </details>
                    </div>
                    <button class="secondary-btn" type="button" onclick={handleStartLinking} disabled={linkingBusy}>
                        Regenerate QR Code
                    </button>
                {:else}
                    <label class="field">
                        <span>Device name</span>
                        <input
                            type="text"
                            bind:value={deviceName}
                            placeholder="Tauridium"
                            disabled={linkingBusy || status === "linking"}
                        />
                    </label>
                    <button
                        class="primary-btn"
                        type="button"
                        onclick={handleStartLinking}
                        disabled={linkingBusy || status === "linking"}
                    >
                        {linkingBusy || status === "linking" ? "Connecting to Signal…" : "Link Signal Device"}
                    </button>
                {/if}

                {#if statusError}
                    <p class="error-text">{statusError}</p>
                {/if}
                {#if actionError}
                    <p class="error-text">{actionError}</p>
                {/if}
            </div>
        </div>
    {:else}
        <div class="chat-layout">
            <aside class="thread-sidebar">
                <div class="sidebar-top">
                    <input
                        bind:this={searchInputEl}
                        class="search-input"
                        type="search"
                        bind:value={filterQuery}
                        oninput={scheduleGlobalMessageSearch}
                        placeholder={sidebarSearchMode === "messages"
                            ? "Search all messages…"
                            : "Search chats & contacts… (Ctrl+K)"}
                        aria-label="Search Signal conversations and messages"
                    />
                    <button
                        class="ghost-btn"
                        type="button"
                        title="New chat (@username or phone)"
                        aria-label="New chat (@username or phone)"
                        onclick={() => (showNewChatModal = true)}
                    >
                        ✎
                    </button>
                    <button
                        class="ghost-btn"
                        type="button"
                        title="Create new Signal group"
                        aria-label="Create new Signal group"
                        onclick={() => (groupModalMode = "create")}
                    >
                        👥
                    </button>
                    <button
                        class="ghost-btn"
                        class:active={showContactsDrawer}
                        type="button"
                        title={showContactsDrawer ? "Hide contacts without messages" : "Browse all contacts"}
                        onclick={() => (showContactsDrawer = !showContactsDrawer)}
                    >
                        +
                    </button>
                    <button
                        class="ghost-btn"
                        type="button"
                        title="Sync contacts, profiles, and pinned chats"
                        onclick={handleSyncContacts}
                        disabled={threadsLoading || syncingContacts}
                    >
                        {syncingContacts ? "…" : "↻"}
                    </button>
                    <button
                        class="ghost-btn"
                        type="button"
                        title="Signal account & privacy settings"
                        aria-label="Signal account & privacy settings"
                        onclick={() => (showSettingsModal = true)}
                    >
                        ⚙
                    </button>
                </div>

                {#if sidebarSearchMode !== "messages"}
                    <div class="folder-tabs" role="tablist" aria-label="Signal chat folders">
                        <button
                            class="folder-tab"
                            class:active={activeFolder === null}
                            type="button"
                            role="tab"
                            aria-selected={activeFolder === null}
                            onclick={() => (activeFolderId = null)}
                        >
                            <span>All chats</span>
                            {#if customFolders.length > 0 && allChatsUnreadCount > 0}
                                <span class="folder-tab-badge">
                                    {allChatsUnreadCount > 99 ? "99+" : allChatsUnreadCount}
                                </span>
                            {/if}
                        </button>
                        {#each customFolders as folder (folder.id)}
                            {@const unreadInFolder = countFolderUnread(threads, folder)}
                            <button
                                class="folder-tab"
                                class:active={activeFolder?.id === folder.id}
                                type="button"
                                role="tab"
                                aria-selected={activeFolder?.id === folder.id}
                                title={`${folder.name} (right-click to edit)`}
                                onclick={() => (activeFolderId = folder.id)}
                                ondblclick={() => openFolderModal(folder.id)}
                                oncontextmenu={(e) => {
                                    e.preventDefault();
                                    openFolderModal(folder.id);
                                }}
                            >
                                <span class="folder-tab-name">{folder.name}</span>
                                {#if unreadInFolder > 0}
                                    <span class="folder-tab-badge">
                                        {unreadInFolder > 99 ? "99+" : unreadInFolder}
                                    </span>
                                {/if}
                            </button>
                        {/each}
                        <button
                            class="folder-tab manage-tab"
                            type="button"
                            title={customFolders.length === 0 ? "Create chat folder" : "Manage chat folders"}
                            aria-label={customFolders.length === 0 ? "Create chat folder" : "Manage chat folders"}
                            onclick={() => openFolderModal(customFolders.length === 0 ? "__new__" : null)}
                        >
                            {customFolders.length === 0 ? "+ Folder" : "⚙"}
                        </button>
                    </div>
                {/if}

                {#if isSearching || sidebarSearchMode === "messages"}
                    <div class="search-mode-tabs">
                        <button
                            class="mode-tab"
                            class:active={sidebarSearchMode === "chats"}
                            type="button"
                            onclick={() => {
                                sidebarSearchMode = "chats";
                                globalSearchResults = [];
                            }}
                        >
                            Chats
                        </button>
                        <button
                            class="mode-tab"
                            class:active={sidebarSearchMode === "messages"}
                            type="button"
                            onclick={() => {
                                sidebarSearchMode = "messages";
                                scheduleGlobalMessageSearch();
                            }}
                        >
                            Messages
                        </button>
                    </div>
                {/if}

                <div class="thread-list" role="listbox" aria-label="Signal conversations">
                    {#if sidebarSearchMode === "messages"}
                        {#if filterQuery.trim().length < 2}
                            <p class="empty-note">Type at least 2 characters to search messages.</p>
                        {:else if globalSearching}
                            <p class="empty-note">Searching message history…</p>
                        {:else if globalSearchResults.length === 0}
                            <p class="empty-note">No matching messages found.</p>
                        {:else}
                            {#each globalSearchResults as hit (`${hit.thread_id}:${hit.timestamp}`)}
                                <button
                                    class="search-hit-row"
                                    type="button"
                                    onclick={() => void selectThread(hit.thread_id, hit.timestamp)}
                                >
                                    <div class="hit-head">
                                        <span class="hit-title">{hit.thread_title}</span>
                                        <span class="thread-time">{formatTime(hit.timestamp)}</span>
                                    </div>
                                    <div class="hit-snippet">
                                        <span class="hit-sender">{hit.sender_name}:</span>
                                        {hit.body}
                                    </div>
                                </button>
                            {/each}
                        {/if}
                    {:else if threadsLoading && threads.length === 0}
                        <p class="empty-note">Loading conversations…</p>
                    {:else if filteredThreads.length === 0}
                        {#if activeFolder && !isSearching}
                            <div class="folder-empty-box">
                                <p class="empty-note">No chats in “{activeFolder.name}”.</p>
                                <button
                                    class="secondary-btn compact"
                                    type="button"
                                    onclick={() => openFolderModal(activeFolder.id)}
                                >
                                    Edit folder
                                </button>
                            </div>
                        {:else}
                            <p class="empty-note">No matching conversations or contacts.</p>
                        {/if}
                    {:else}
                        {#if pinnedThreads.length > 0}
                            <div class="section-label">Pinned</div>
                            {#each pinnedThreads as thread (thread.thread_id)}
                                {@render threadRow(thread)}
                            {/each}
                        {/if}

                        {#if activeChats.length > 0}
                            {#if pinnedThreads.length > 0}
                                <div class="section-label">Chats</div>
                            {/if}
                            {#each activeChats as thread (thread.thread_id)}
                                {@render threadRow(thread)}
                            {/each}
                        {/if}

                        {#if contactOnlyThreads.length > 0 && (isSearching || showContactsDrawer || (pinnedThreads.length === 0 && activeChats.length === 0))}
                            <div class="section-label">Contacts ({contactOnlyThreads.length})</div>
                            {#each contactOnlyThreads as thread (thread.thread_id)}
                                {@render threadRow(thread)}
                            {/each}
                        {:else if contactOnlyThreads.length > 0 && !showContactsDrawer}
                            <button
                                class="section-toggle"
                                type="button"
                                onclick={() => (showContactsDrawer = true)}
                            >
                                + Start new chat ({contactOnlyThreads.length} contacts)
                            </button>
                        {/if}

                        {#if archivedThreads.length > 0}
                            <button
                                class="section-toggle"
                                type="button"
                                onclick={() => (showArchived = !showArchived)}
                            >
                                {showArchived ? "▾" : "▸"} Archived ({archivedThreads.length})
                            </button>
                            {#if showArchived || isSearching}
                                {#each archivedThreads as thread (thread.thread_id)}
                                    {@render threadRow(thread)}
                                {/each}
                            {/if}
                        {/if}

                        {#if blockedThreads.length > 0}
                            <button
                                class="section-toggle"
                                type="button"
                                onclick={() => (showBlocked = !showBlocked)}
                            >
                                {showBlocked ? "▾" : "▸"} Blocked ({blockedThreads.length})
                            </button>
                            {#if showBlocked || isSearching}
                                {#each blockedThreads as thread (thread.thread_id)}
                                    {@render threadRow(thread)}
                                {/each}
                            {/if}
                        {/if}
                    {/if}
                </div>
            </aside>

            <main
                class="chat-main"
                class:drag-over={dragActive}
                class:custom-theme={activeTheme.id !== "default"}
                style={`--sig-accent: ${activeTheme.accent}; --sig-bubble-out: ${activeTheme.bubble}; --sig-bubble-out-text: ${activeTheme.bubbleText}`}
                ondragenter={handleDragEnter}
                ondragover={handleDragOver}
                ondragleave={handleDragLeave}
                ondrop={handleDrop}
            >
                <header class="chat-header">
                    <div class="header-copy">
                        {#if selectedThread}
                            {@render avatarBadge(selectedThread, true)}
                        {/if}
                        <div class="header-titles">
                            <div class="header-title-row">
                                <h3>{selectedThread ? selectedThread.title : "Signal"}</h3>
                                {#if selectedThread?.is_verified}
                                    <span class="verified-pill" title="Safety number verified">✓ Verified</span>
                                {/if}
                                {#if selectedThread?.is_muted && activeMuteLabel}
                                    <span class="mute-pill" title="Notifications muted">{activeMuteLabel}</span>
                                {/if}
                                {#if headerSavedBadge}
                                    <span class="saved-toast">Saved</span>
                                {/if}
                                {#if status === "error"}
                                    <span class="status-warn" title={statusError ?? "Reconnecting"}>
                                        Reconnecting…
                                    </span>
                                {/if}
                            </div>
                            {#if activeTypersLabel}
                                <span class="header-typing">{activeTypersLabel}</span>
                            {/if}
                        </div>
                    </div>
                    <div class="header-actions">
                        {#if selectedThread}
                            <label class="timer-select-wrap" title="Disappearing messages timer">
                                <span class="timer-icon" aria-hidden="true">⏱</span>
                                <select
                                    class="timer-select"
                                    aria-label="Disappearing messages timer"
                                    value={selectedThread.expire_timer}
                                    onchange={handleExpireTimerChange}
                                >
                                    {#each EXPIRE_OPTIONS as opt (opt.seconds)}
                                        <option value={opt.seconds}>{opt.label}</option>
                                    {/each}
                                </select>
                            </label>

                            <button
                                class="ghost-btn compact-icon"
                                type="button"
                                title="All media, files, and links"
                                aria-label="All media, files, and links"
                                onclick={() => (showMediaGallery = true)}
                            >
                                🖼
                            </button>

                            <button
                                class="ghost-btn compact-icon"
                                type="button"
                                title="Conversation info, theme & safety number"
                                aria-label="Conversation info, theme & safety number"
                                onclick={() => (showInfoModal = true)}
                            >
                                ⓘ
                            </button>

                            <button
                                class="ghost-btn compact-icon"
                                class:active={inChatSearchOpen}
                                type="button"
                                title="Search inside this conversation"
                                aria-label="Search inside this conversation"
                                onclick={() => {
                                    inChatSearchOpen = !inChatSearchOpen;
                                    if (!inChatSearchOpen) {
                                        inChatQuery = "";
                                        inChatResults = [];
                                    }
                                }}
                            >
                                🔍
                            </button>

                            {#if selectedThread.is_group}
                                <button
                                    class="ghost-btn compact-icon"
                                    type="button"
                                    title="Group info and members"
                                    aria-label="Group info and members"
                                    onclick={() => (groupModalMode = "manage")}
                                >
                                    👥
                                </button>
                            {/if}

                            <div class="menu-anchor">
                                <button
                                    class="ghost-btn compact-icon"
                                    class:active={chatMenuOpen}
                                    type="button"
                                    title="Conversation options"
                                    aria-label="Conversation options"
                                    aria-expanded={chatMenuOpen}
                                    onclick={() => (chatMenuOpen = !chatMenuOpen)}
                                >
                                    ⋯
                                </button>
                                {#if chatMenuOpen}
                                    <div class="chat-menu" role="menu">
                                        <button
                                            class="menu-item"
                                            type="button"
                                            role="menuitem"
                                            onclick={() =>
                                                void updateSelectedThreadFlag({
                                                    pinned: !selectedThread.is_pinned,
                                                })}
                                        >
                                            {selectedThread.is_pinned ? "Unpin chat" : "Pin chat"}
                                        </button>
                                        <div class="menu-divider"></div>
                                        <div class="menu-section-label">Mute notifications</div>
                                        {#if selectedThread.is_muted}
                                            <button
                                                class="menu-item"
                                                type="button"
                                                role="menuitem"
                                                onclick={() =>
                                                    void updateSelectedThreadFlag({
                                                        muted: false,
                                                        mutedUntil: 0,
                                                    })}
                                            >
                                                Unmute notifications
                                            </button>
                                        {/if}
                                        <button
                                            class="menu-item"
                                            type="button"
                                            role="menuitem"
                                            onclick={() =>
                                                void updateSelectedThreadFlag({
                                                    muted: true,
                                                    mutedUntil: Date.now() + 3600_000,
                                                })}
                                        >
                                            Mute 1 hour
                                        </button>
                                        <button
                                            class="menu-item"
                                            type="button"
                                            role="menuitem"
                                            onclick={() =>
                                                void updateSelectedThreadFlag({
                                                    muted: true,
                                                    mutedUntil: Date.now() + 28800_000,
                                                })}
                                        >
                                            Mute 8 hours
                                        </button>
                                        <button
                                            class="menu-item"
                                            type="button"
                                            role="menuitem"
                                            onclick={() =>
                                                void updateSelectedThreadFlag({
                                                    muted: true,
                                                    mutedUntil: Date.now() + 86400_000,
                                                })}
                                        >
                                            Mute 1 day
                                        </button>
                                        <button
                                            class="menu-item"
                                            type="button"
                                            role="menuitem"
                                            onclick={() =>
                                                void updateSelectedThreadFlag({
                                                    muted: true,
                                                    mutedUntil: Date.now() + 604800_000,
                                                })}
                                        >
                                            Mute 1 week
                                        </button>
                                        <button
                                            class="menu-item"
                                            type="button"
                                            role="menuitem"
                                            onclick={() =>
                                                void updateSelectedThreadFlag({
                                                    muted: true,
                                                    mutedUntil: -1,
                                                })}
                                        >
                                            Mute always
                                        </button>
                                        <div class="menu-divider"></div>
                                        <button
                                            class="menu-item"
                                            type="button"
                                            role="menuitem"
                                            onclick={toggleSelectedUnread}
                                        >
                                            {selectedThread.marked_unread || selectedThread.unread_count > 0
                                                ? "Mark read"
                                                : "Mark unread"}
                                        </button>
                                        <button
                                            class="menu-item"
                                            type="button"
                                            role="menuitem"
                                            onclick={() =>
                                                void updateSelectedThreadFlag({
                                                    archived: !selectedThread.is_archived,
                                                })}
                                        >
                                            {selectedThread.is_archived ? "Unarchive chat" : "Archive chat"}
                                        </button>
                                        {#if !selectedThread.is_blocked && !selectedThread.is_archived}
                                            <div class="menu-divider"></div>
                                            <div class="menu-section-label">Folders</div>
                                            {#each customFolders as folder (folder.id)}
                                                {@const inFolder = isThreadInFolderMembership(
                                                    selectedThread,
                                                    folder,
                                                )}
                                                <button
                                                    class="menu-item"
                                                    type="button"
                                                    role="menuitemcheckbox"
                                                    aria-checked={inFolder}
                                                    disabled={folderMenuBusy}
                                                    onclick={() => void toggleSelectedThreadFolder(folder)}
                                                >
                                                    {inFolder ? `✓ ${folder.name}` : `  ${folder.name}`}
                                                </button>
                                            {/each}
                                            <button
                                                class="menu-item"
                                                type="button"
                                                role="menuitem"
                                                onclick={() =>
                                                    openFolderModal(
                                                        customFolders.length === 0 ? "__new__" : null,
                                                    )}
                                            >
                                                {customFolders.length === 0
                                                    ? "+ New folder…"
                                                    : "Manage folders…"}
                                            </button>
                                        {/if}
                                        <div class="menu-divider"></div>
                                        <button
                                            class="menu-item danger"
                                            type="button"
                                            role="menuitem"
                                            onclick={() => void handleClearCurrentChat()}
                                        >
                                            Clear conversation…
                                        </button>
                                        {#if !selectedThread.is_note_to_self}
                                            <button
                                                class="menu-item danger"
                                                type="button"
                                                role="menuitem"
                                                onclick={() =>
                                                    void updateSelectedThreadFlag({
                                                        blocked: !selectedThread.is_blocked,
                                                    })}
                                            >
                                                {selectedThread.is_blocked ? "Unblock" : "Block conversation"}
                                            </button>
                                        {/if}
                                    </div>
                                {/if}
                            </div>
                        {/if}
                        <button
                            class="danger-btn"
                            type="button"
                            onclick={handleUnlink}
                            disabled={unlinkingBusy}
                        >
                            {unlinkingBusy ? "Unlinking…" : "Unlink"}
                        </button>
                    </div>
                </header>

                {#if inChatSearchOpen && selectedThread}
                    <div class="inchat-search-bar">
                        <input
                            class="inchat-search-input"
                            type="search"
                            bind:value={inChatQuery}
                            oninput={scheduleInChatSearch}
                            placeholder="Find in this conversation…"
                            aria-label="Find in this conversation"
                        />
                        <span class="inchat-search-count">
                            {#if inChatSearching}
                                Searching…
                            {:else if inChatQuery.trim()}
                                {inChatResults.length} hit{inChatResults.length === 1 ? "" : "s"}
                            {/if}
                        </span>
                        <button
                            class="ghost-btn small"
                            type="button"
                            onclick={() => {
                                inChatSearchOpen = false;
                                inChatQuery = "";
                                inChatResults = [];
                            }}
                        >
                            ✕
                        </button>
                    </div>
                    {#if inChatResults.length > 0}
                        <div class="inchat-results">
                            {#each inChatResults as hit (hit.timestamp)}
                                <button
                                    class="inchat-hit"
                                    type="button"
                                    onclick={() => void jumpToMessage(hit.timestamp)}
                                >
                                    <span class="hit-sender">{hit.sender_name}:</span>
                                    <span class="hit-text">{hit.body}</span>
                                    <span class="thread-time">{formatTime(hit.timestamp)}</span>
                                </button>
                            {/each}
                        </div>
                    {/if}
                {/if}

                {#if syncBanner}
                    <div class="banner-info">{syncBanner}</div>
                {/if}
                {#if actionError}
                    <div class="banner-error">{actionError}</div>
                {/if}
                {#if activePinnedBanner}
                    <div class="banner-pinned">
                        <button
                            class="pinned-jump"
                            type="button"
                            onclick={() => {
                                const targetTs = activePinnedBanner.target_timestamp;
                                void jumpToMessage(targetTs);
                                if (activePinnedList.length > 1) {
                                    pinnedBannerIdx = (pinnedBannerIdx + 1) % activePinnedList.length;
                                }
                            }}
                        >
                            <span class="pinned-icon" aria-hidden="true">📌</span>
                            <span class="pinned-copy">
                                <strong>{activePinnedBanner.sender_name}:</strong>
                                {activePinnedBanner.preview_text || "Pinned message"}
                            </span>
                            {#if activePinnedList.length > 1}
                                <span class="pinned-count">
                                    {(pinnedBannerIdx % activePinnedList.length) + 1}/{activePinnedList.length}
                                </span>
                            {/if}
                        </button>
                        <button
                            class="ghost-btn small"
                            type="button"
                            title="Unpin message"
                            aria-label="Unpin message"
                            onclick={() =>
                                void handleUnpinBannerItem(
                                    activePinnedBanner.target_author_id,
                                    activePinnedBanner.target_timestamp,
                                )}
                        >
                            ✕
                        </button>
                    </div>
                {/if}
                {#if selectedThread?.safety_number_changed}
                    <div class="banner-safety">
                        <span>⚠ Your safety number with {selectedThread.title} has changed.</span>
                        <div class="banner-actions">
                            <button
                                class="secondary-btn compact"
                                type="button"
                                onclick={() => (showInfoModal = true)}
                            >
                                Verify
                            </button>
                            <button
                                class="ghost-btn small"
                                type="button"
                                onclick={() => void handleDismissSafetyBanner()}
                            >
                                Dismiss
                            </button>
                        </div>
                    </div>
                {/if}
                {#if selectedThread?.is_message_request}
                    <div class="banner-request">
                        <span>Message request from {selectedThread.title}</span>
                        <div class="banner-actions">
                            <button
                                class="primary-btn compact-btn"
                                type="button"
                                onclick={() => void handleRespondRequest("accept")}
                            >
                                Accept
                            </button>
                            <button
                                class="secondary-btn compact"
                                type="button"
                                onclick={() => void handleRespondRequest("delete")}
                            >
                                Delete
                            </button>
                            <button
                                class="secondary-btn compact"
                                type="button"
                                onclick={() => void handleRespondRequest("block")}
                            >
                                Block
                            </button>
                            <button
                                class="danger-btn compact-btn"
                                type="button"
                                onclick={() => void handleRespondRequest("block_and_delete")}
                            >
                                Block & Delete
                            </button>
                        </div>
                    </div>
                {/if}
                {#if selectedThread?.is_blocked}
                    <div class="banner-blocked">
                        <span>This conversation is blocked.</span>
                        <button
                            class="secondary-btn compact"
                            type="button"
                            onclick={() => void updateSelectedThreadFlag({ blocked: false })}
                        >
                            Unblock
                        </button>
                    </div>
                {/if}

                {#if !selectedThread}
                    <div class="chat-empty">
                        <p>Select a conversation to start messaging.</p>
                    </div>
                {:else}
                    <div class="message-list" bind:this={messageListEl}>
                        {#if hasMoreMessages}
                            <button
                                class="older-btn"
                                type="button"
                                onclick={loadOlderMessages}
                                disabled={loadingOlder}
                            >
                                {loadingOlder ? "Loading…" : "Load older messages"}
                            </button>
                        {/if}
                        {#if messagesLoading && messages.length === 0}
                            <p class="empty-note">Loading messages…</p>
                        {:else if messages.length === 0}
                            <p class="empty-note">No messages in this conversation yet.</p>
                        {:else}
                            {#each messages as msg, msgIdx (msg.id)}
                                {#if msgIdx === 0 || !isSameCalendarDay(messages[msgIdx - 1].timestamp, msg.timestamp)}
                                    <div class="date-divider">
                                        <span>{formatDateSeparator(msg.timestamp)}</span>
                                    </div>
                                {/if}

                                <div
                                    class="msg-row"
                                    class:outgoing={msg.is_outgoing}
                                    class:jump-highlight={highlightedTs === msg.timestamp}
                                    class:selected-row={selectMode && selectedTimestamps.includes(msg.timestamp)}
                                    data-msg-ts={msg.timestamp}
                                >
                                    {#if selectMode && !msg.is_deleted}
                                        <input
                                            class="msg-select-cb"
                                            type="checkbox"
                                            checked={selectedTimestamps.includes(msg.timestamp)}
                                            aria-label="Select message"
                                            onchange={() => toggleSelectMessage(msg.timestamp)}
                                        />
                                    {/if}
                                    <div class="msg-col">
                                        <div class="msg-line">
                                            {#if msg.is_outgoing}
                                                {@render messageToolbar(msg)}
                                            {/if}

                                            {#if msg.is_deleted}
                                                <div class="msg-bubble deleted-bubble">
                                                    <div class="deleted-text">
                                                        ⊘ {msg.deleted_by_me
                                                            ? "You deleted this message"
                                                            : "This message was deleted"}
                                                    </div>
                                                    <div class="msg-meta">
                                                        <span class="msg-time">{formatClockOnly(msg.timestamp)}</span>
                                                    </div>
                                                </div>
                                            {:else}
                                                <div
                                                    class="msg-bubble"
                                                    class:sticker-bubble={!!msg.sticker && !msg.body && msg.attachments.length === 0}
                                                >
                                                    {#if !msg.is_outgoing && (selectedThread.is_group || msg.sender_name !== selectedThread.title)}
                                                        <div class="msg-sender">{msg.sender_name}</div>
                                                    {/if}

                                                    {#if msg.quote}
                                                        <button
                                                            class="msg-quote"
                                                            type="button"
                                                            onclick={() => void jumpToMessage(msg.quote!.id)}
                                                        >
                                                            <span class="quote-author">{msg.quote.author_name}</span>
                                                            <span class="quote-text">
                                                                {msg.quote.text || msg.quote.attachment_label || "Quoted message"}
                                                            </span>
                                                        </button>
                                                    {/if}

                                                    {#if msg.sticker}
                                                        {@const stickerKey = specialMediaKey(msg.thread_id, msg.timestamp, "sticker")}
                                                        {@const stickerUri = attachmentPreviews[stickerKey]}
                                                        {#if stickerUri}
                                                            <img
                                                                class="msg-sticker"
                                                                src={stickerUri}
                                                                alt={msg.sticker.emoji || "Signal sticker"}
                                                            />
                                                        {:else}
                                                            <div class="sticker-fallback">
                                                                {msg.sticker.emoji || "Sticker"}
                                                            </div>
                                                        {/if}
                                                    {/if}

                                                    {#if msg.is_view_once}
                                                        {#if msg.is_view_once_viewed}
                                                            <div class="view-once-pill viewed">⊘ Viewed</div>
                                                        {:else}
                                                            {@const voAtt = msg.attachments[0]}
                                                            {@const voKey = voAtt
                                                                ? attachmentKey(msg.thread_id, msg.timestamp, voAtt.index)
                                                                : ""}
                                                            <button
                                                                class="view-once-pill"
                                                                type="button"
                                                                disabled={!voAtt || !!attachmentBusy[voKey]}
                                                                onclick={() => void openViewOnceMedia(msg)}
                                                            >
                                                                ① {attachmentBusy[voKey]
                                                                    ? "Opening…"
                                                                    : voAtt?.is_video
                                                                      ? "View once video"
                                                                      : "View once photo"}
                                                            </button>
                                                        {/if}
                                                    {:else if msg.attachments.length > 0}
                                                        <div class="msg-attachments">
                                                            {#each msg.attachments as att (att.index)}
                                                                {@const previewKey = attachmentKey(msg.thread_id, msg.timestamp, att.index)}
                                                                {@const previewUri = attachmentPreviews[previewKey]}
                                                                {@const isBusy = !!attachmentBusy[previewKey]}
                                                                {#if (att.is_audio || att.is_voice_note) && previewUri}
                                                                    <div class="audio-card">
                                                                        <div class="audio-head">
                                                                            <span class="audio-label">
                                                                                {att.is_voice_note
                                                                                    ? "🎤 Voice message"
                                                                                    : `🎵 ${att.file_name || "Audio"}`}
                                                                            </span>
                                                                            <div class="att-actions">
                                                                                <button
                                                                                    class="ghost-btn small"
                                                                                    type="button"
                                                                                    title="Save As…"
                                                                                    onclick={() =>
                                                                                        void handleSaveAttachmentAs(
                                                                                            msg.thread_id,
                                                                                            msg.timestamp,
                                                                                            att.index,
                                                                                            att.file_name,
                                                                                        )}
                                                                                >
                                                                                    Save
                                                                                </button>
                                                                                <button
                                                                                    class="ghost-btn small"
                                                                                    type="button"
                                                                                    title="Download audio"
                                                                                    onclick={() => downloadAttachmentFile(msg, att)}
                                                                                >
                                                                                    ↓
                                                                                </button>
                                                                            </div>
                                                                        </div>
                                                                        <SignalVoicePlayer
                                                                            src={previewUri}
                                                                            seed={msg.timestamp}
                                                                            outgoing={msg.is_outgoing}
                                                                        />
                                                                    </div>
                                                                {:else if att.is_video && previewUri}
                                                                    {#if att.is_gif}
                                                                        <div class="media-wrap">
                                                                            <button
                                                                                class="image-preview-btn media-frame"
                                                                                type="button"
                                                                                onclick={() =>
                                                                                    (lightbox = {
                                                                                        url: previewUri,
                                                                                        isVideo: true,
                                                                                        isGif: true,
                                                                                        meta: {
                                                                                            threadId: msg.thread_id,
                                                                                            timestamp: msg.timestamp,
                                                                                            attachmentIndex: att.index,
                                                                                            fileName: att.file_name,
                                                                                        },
                                                                                    })}
                                                                            >
                                                                                <video
                                                                                    class="msg-video"
                                                                                    src={previewUri}
                                                                                    autoplay
                                                                                    loop
                                                                                    muted
                                                                                    playsinline
                                                                                ></video>
                                                                                <span class="media-badge">GIF</span>
                                                                            </button>
                                                                            <button
                                                                                class="ghost-btn small media-overlay-btn"
                                                                                type="button"
                                                                                title="Save As…"
                                                                                onclick={() =>
                                                                                    void handleSaveAttachmentAs(
                                                                                        msg.thread_id,
                                                                                        msg.timestamp,
                                                                                        att.index,
                                                                                        att.file_name,
                                                                                    )}
                                                                            >
                                                                                Save
                                                                            </button>
                                                                        </div>
                                                                    {:else}
                                                                        <div class="video-wrap">
                                                                            <!-- svelte-ignore a11y_media_has_caption -->
                                                                            <video
                                                                                class="msg-video"
                                                                                src={previewUri}
                                                                                controls
                                                                                playsinline
                                                                                preload="metadata"
                                                                            ></video>
                                                                            <div class="video-actions">
                                                                                <button
                                                                                    class="ghost-btn small video-dl-btn"
                                                                                    type="button"
                                                                                    title="Save As…"
                                                                                    onclick={() =>
                                                                                        void handleSaveAttachmentAs(
                                                                                            msg.thread_id,
                                                                                            msg.timestamp,
                                                                                            att.index,
                                                                                            att.file_name,
                                                                                        )}
                                                                                >
                                                                                    Save
                                                                                </button>
                                                                                <button
                                                                                    class="ghost-btn small video-dl-btn"
                                                                                    type="button"
                                                                                    title="Download video"
                                                                                    onclick={() => downloadAttachmentFile(msg, att)}
                                                                                >
                                                                                    ↓
                                                                                </button>
                                                                            </div>
                                                                        </div>
                                                                    {/if}
                                                                {:else if att.is_image && previewUri}
                                                                    <div class="media-wrap">
                                                                        <button
                                                                            class="image-preview-btn media-frame"
                                                                            type="button"
                                                                            onclick={() =>
                                                                                (lightbox = {
                                                                                    url: previewUri,
                                                                                    isVideo: false,
                                                                                    isGif: att.is_gif,
                                                                                    meta: {
                                                                                        threadId: msg.thread_id,
                                                                                        timestamp: msg.timestamp,
                                                                                        attachmentIndex: att.index,
                                                                                        fileName: att.file_name,
                                                                                    },
                                                                                })}
                                                                        >
                                                                            <img
                                                                                class="msg-image"
                                                                                src={previewUri}
                                                                                alt={att.file_name || "Signal image attachment"}
                                                                            />
                                                                            {#if att.is_gif}
                                                                                <span class="media-badge">GIF</span>
                                                                            {/if}
                                                                        </button>
                                                                        <div class="media-overlay-actions">
                                                                            <button
                                                                                class="ghost-btn small media-overlay-btn"
                                                                                type="button"
                                                                                title="Copy image"
                                                                                onclick={() => void handleCopyImageUrl(previewUri)}
                                                                            >
                                                                                Copy
                                                                            </button>
                                                                            <button
                                                                                class="ghost-btn small media-overlay-btn"
                                                                                type="button"
                                                                                title="Save As…"
                                                                                onclick={() =>
                                                                                    void handleSaveAttachmentAs(
                                                                                        msg.thread_id,
                                                                                        msg.timestamp,
                                                                                        att.index,
                                                                                        att.file_name,
                                                                                    )}
                                                                            >
                                                                                Save
                                                                            </button>
                                                                        </div>
                                                                    </div>
                                                                {:else}
                                                                    <div class="file-card-wrap">
                                                                        <button
                                                                            class="file-card"
                                                                            type="button"
                                                                            disabled={isBusy}
                                                                            onclick={() => openOrDownloadAttachment(msg, att)}
                                                                        >
                                                                            <span class="file-icon">
                                                                                {att.is_voice_note
                                                                                    ? "🎤"
                                                                                    : att.is_audio
                                                                                      ? "🎵"
                                                                                      : att.is_gif || att.is_video
                                                                                        ? "🎞"
                                                                                        : att.is_image
                                                                                          ? "🖼"
                                                                                          : "📎"}
                                                                            </span>
                                                                            <span class="file-meta">
                                                                                <span class="file-name">
                                                                                    {att.file_name ||
                                                                                        (att.is_voice_note
                                                                                            ? "Voice message"
                                                                                            : att.is_gif
                                                                                              ? "GIF"
                                                                                              : att.content_type)}
                                                                                </span>
                                                                                <span class="file-size">
                                                                                    {#if isBusy}
                                                                                        Loading…
                                                                                    {:else if att.size}
                                                                                        {formatSize(att.size)}
                                                                                    {/if}
                                                                                </span>
                                                                            </span>
                                                                            <span class="file-dl">{isBusy ? "…" : "↓"}</span>
                                                                        </button>
                                                                        <button
                                                                            class="ghost-btn small"
                                                                            type="button"
                                                                            title="Save As…"
                                                                            onclick={() =>
                                                                                void handleSaveAttachmentAs(
                                                                                    msg.thread_id,
                                                                                    msg.timestamp,
                                                                                    att.index,
                                                                                    att.file_name,
                                                                                )}
                                                                        >
                                                                            Save
                                                                        </button>
                                                                    </div>
                                                                {/if}
                                                            {/each}
                                                        </div>
                                                    {/if}

                                                    {#if msg.poll}
                                                        {@const maxVotes = Math.max(
                                                            1,
                                                            ...msg.poll.options.map((o) => o.count),
                                                        )}
                                                        <div class="poll-card">
                                                            <div class="poll-question">📊 {msg.poll.question}</div>
                                                            <div class="poll-options">
                                                                {#each msg.poll.options as opt (opt.index)}
                                                                    {@const voted = msg.poll.my_votes.includes(opt.index)}
                                                                    {@const pct = Math.round((opt.count / maxVotes) * 100)}
                                                                    <button
                                                                        class="poll-opt"
                                                                        class:voted
                                                                        type="button"
                                                                        disabled={msg.poll.closed}
                                                                        onclick={() => void handleVotePollOption(msg, opt.index)}
                                                                    >
                                                                        <span
                                                                            class="poll-bar"
                                                                            style:width={`${opt.count > 0 ? pct : 0}%`}
                                                                        ></span>
                                                                        <span class="poll-opt-label">
                                                                            {voted ? "✓ " : ""}{opt.text}
                                                                        </span>
                                                                        <span class="poll-opt-count">{opt.count}</span>
                                                                    </button>
                                                                {/each}
                                                            </div>
                                                            <div class="poll-foot">
                                                                <span>
                                                                    {msg.poll.total_voters} voter{msg.poll.total_voters === 1 ? "" : "s"}
                                                                    {msg.poll.allow_multiple ? " · Multiple" : ""}
                                                                    {msg.poll.closed ? " · Closed" : ""}
                                                                </span>
                                                                {#if msg.is_outgoing && !msg.poll.closed}
                                                                    <button
                                                                        class="poll-close-btn"
                                                                        type="button"
                                                                        onclick={() => void handleClosePoll(msg)}
                                                                    >
                                                                        End poll
                                                                    </button>
                                                                {/if}
                                                            </div>
                                                        </div>
                                                    {/if}

                                                    {#if msg.body && !msg.poll}
                                                        <SignalMessageBody
                                                            body={msg.body}
                                                            bodyRanges={msg.body_ranges}
                                                            outgoing={msg.is_outgoing}
                                                        />
                                                    {/if}

                                                    {#if msg.previews && msg.previews.length > 0}
                                                        <div class="link-previews">
                                                            {#each msg.previews as preview, pIdx (pIdx)}
                                                                {@const pKey = specialMediaKey(msg.thread_id, msg.timestamp, `preview:${pIdx}`)}
                                                                {@const pThumb = attachmentPreviews[pKey]}
                                                                <button
                                                                    class="link-preview-card"
                                                                    type="button"
                                                                    onclick={() => void openExternalUrl(preview.url)}
                                                                >
                                                                    {#if pThumb}
                                                                        <img class="preview-thumb" src={pThumb} alt="" />
                                                                    {/if}
                                                                    <div class="preview-copy">
                                                                        {#if preview.title}
                                                                            <div class="preview-title">{preview.title}</div>
                                                                        {/if}
                                                                        {#if preview.description}
                                                                            <div class="preview-desc">{preview.description}</div>
                                                                        {/if}
                                                                        <div class="preview-url">{preview.url}</div>
                                                                    </div>
                                                                </button>
                                                            {/each}
                                                        </div>
                                                    {/if}

                                                    <div class="msg-meta">
                                                        {#if msg.is_pinned}
                                                            <span class="msg-pin" title="Pinned message">📌</span>
                                                        {/if}
                                                        {#if msg.expires_in_seconds > 0}
                                                            <span
                                                                class="msg-timer"
                                                                title={`Disappears after ${formatExpireTimer(msg.expires_in_seconds)}`}
                                                            >
                                                                ⏱
                                                            </span>
                                                        {/if}
                                                        {#if msg.is_edited}
                                                            <span class="msg-edited">(edited)</span>
                                                        {/if}
                                                        <span class="msg-time">{formatClockOnly(msg.timestamp)}</span>
                                                        {#if msg.is_outgoing}
                                                            <span
                                                                class="msg-receipt"
                                                                class:read={msg.delivery_status === "read"}
                                                                title={msg.delivery_status}
                                                            >
                                                                {#if msg.delivery_status === "read" || msg.delivery_status === "delivered"}
                                                                    ✓✓
                                                                {:else}
                                                                    ✓
                                                                {/if}
                                                            </span>
                                                        {/if}
                                                    </div>
                                                </div>
                                            {/if}

                                            {#if !msg.is_outgoing}
                                                {@render messageToolbar(msg)}
                                            {/if}
                                        </div>

                                        {#if deleteMenuMsgId === msg.id}
                                            <div class="delete-popover" role="toolbar" aria-label="Delete message options">
                                                <button
                                                    class="delete-opt"
                                                    type="button"
                                                    disabled={!!deleteBusy[msg.id]}
                                                    onclick={() => void handleDeleteMessage(msg, false)}
                                                >
                                                    Delete for me
                                                </button>
                                                {#if msg.is_outgoing && !msg.is_deleted}
                                                    <button
                                                        class="delete-opt danger"
                                                        type="button"
                                                        disabled={!!deleteBusy[msg.id]}
                                                        onclick={() => void handleDeleteMessage(msg, true)}
                                                    >
                                                        Delete for everyone
                                                    </button>
                                                {/if}
                                                <button
                                                    class="delete-opt cancel"
                                                    type="button"
                                                    onclick={() => (deleteMenuMsgId = null)}
                                                >
                                                    Cancel
                                                </button>
                                            </div>
                                        {/if}

                                        {#if reactionPickerMsgId === msg.id}
                                            <div class="reaction-picker-wrap">
                                                <div class="reaction-picker" role="toolbar" aria-label="Choose reaction">
                                                    {#each QUICK_REACTIONS as emoji (emoji)}
                                                        {@const activeMine = msg.reactions.some(
                                                            (r) => r.emoji === emoji && r.reacted_by_me,
                                                        )}
                                                        <button
                                                            class="reaction-opt"
                                                            class:mine={activeMine}
                                                            type="button"
                                                            onclick={() => handleToggleReaction(msg, emoji)}
                                                        >
                                                            {emoji}
                                                        </button>
                                                    {/each}
                                                    <button
                                                        class="reaction-opt"
                                                        class:mine={reactionEmojiPickerMsgId === msg.id}
                                                        type="button"
                                                        title="All emojis"
                                                        aria-label="All emojis"
                                                        onclick={() =>
                                                            (reactionEmojiPickerMsgId =
                                                                reactionEmojiPickerMsgId === msg.id ? null : msg.id)}
                                                    >
                                                        ⋯
                                                    </button>
                                                    <input
                                                        class="reaction-custom-input"
                                                        type="text"
                                                        bind:value={customReactionInput}
                                                        placeholder="+"
                                                        title="Type or paste any emoji and press Enter"
                                                        onkeydown={(e) => {
                                                            if (e.key === "Enter") {
                                                                e.preventDefault();
                                                                submitCustomReaction(msg);
                                                            } else if (e.key === "Escape") {
                                                                reactionPickerMsgId = null;
                                                                reactionEmojiPickerMsgId = null;
                                                            }
                                                        }}
                                                    />
                                                </div>
                                                {#if reactionEmojiPickerMsgId === msg.id}
                                                    <div class="reaction-emoji-popover">
                                                        <SignalEmojiPicker
                                                            onSelect={(emoji) => {
                                                                reactionEmojiPickerMsgId = null;
                                                                void handleToggleReaction(msg, emoji);
                                                            }}
                                                            onClose={() => (reactionEmojiPickerMsgId = null)}
                                                        />
                                                    </div>
                                                {/if}
                                            </div>
                                        {/if}

                                        {#if msg.reactions && msg.reactions.length > 0 && !msg.is_deleted}
                                            <div class="msg-reactions">
                                                {#each msg.reactions as reaction (reaction.emoji)}
                                                    <button
                                                        class="reaction-pill"
                                                        class:mine={reaction.reacted_by_me}
                                                        type="button"
                                                        title={reaction.senders.join(", ")}
                                                        disabled={!!reactionBusy[msg.id]}
                                                        onclick={() => handleToggleReaction(msg, reaction.emoji)}
                                                    >
                                                        <span class="reaction-emoji">{reaction.emoji}</span>
                                                        {#if reaction.count > 1}
                                                            <span class="reaction-count">{reaction.count}</span>
                                                        {/if}
                                                    </button>
                                                {/each}
                                            </div>
                                        {/if}
                                    </div>
                                </div>
                            {/each}
                        {/if}
                    </div>

                    {#if dragActive}
                        <div class="drop-overlay">
                            <div class="drop-card">Drop files to attach to this Signal chat</div>
                        </div>
                    {/if}

                    {#if selectMode}
                        <div class="multiselect-bar">
                            <span class="multiselect-count">{selectedMessages.length} selected</span>
                            <div class="multiselect-actions">
                                <button
                                    class="secondary-btn compact"
                                    type="button"
                                    disabled={selectedMessages.length === 0}
                                    onclick={openForwardSelected}
                                >
                                    Forward
                                </button>
                                <button
                                    class="secondary-btn compact"
                                    type="button"
                                    disabled={selectedMessages.length === 0}
                                    onclick={() => void handleBulkDelete(false)}
                                >
                                    Delete for me
                                </button>
                                {#if selectedAllOutgoing}
                                    <button
                                        class="danger-btn compact-btn"
                                        type="button"
                                        onclick={() => void handleBulkDelete(true)}
                                    >
                                        Delete for everyone
                                    </button>
                                {/if}
                                <button class="ghost-btn small" type="button" onclick={exitSelectMode}>
                                    Cancel
                                </button>
                            </div>
                        </div>
                    {/if}

                    <div class="composer-wrap">
                        {#if activeTypersLabel}
                            <div class="typing-bar">{activeTypersLabel}</div>
                        {/if}

                        {#if mentionOpen && mentionCandidates.length > 0}
                            <div class="mention-popover" role="listbox" aria-label="Mention group member">
                                {#each mentionCandidates as member, mIdx (member.id)}
                                    <button
                                        class="mention-opt"
                                        class:active={mIdx === mentionActiveIdx}
                                        type="button"
                                        onmousedown={(e) => {
                                            e.preventDefault();
                                            insertMention(member);
                                        }}
                                    >
                                        @{member.name}
                                    </button>
                                {/each}
                            </div>
                        {/if}

                        {#if shortcodeMatches.length > 0 && shortcodeStart >= 0}
                            <div class="shortcode-popover" role="listbox" aria-label="Emoji suggestions">
                                {#each shortcodeMatches as entry, sIdx (entry.shortcode)}
                                    <button
                                        class="mention-opt"
                                        class:active={sIdx === shortcodeActiveIdx}
                                        type="button"
                                        onmousedown={(e) => {
                                            e.preventDefault();
                                            insertShortcode(entry);
                                        }}
                                    >
                                        <span class="sc-char">{entry.char}</span>
                                        <span class="sc-name">:{entry.shortcode}:</span>
                                    </button>
                                {/each}
                            </div>
                        {/if}

                        {#if gifPickerOpen}
                            <SignalGifPicker
                                disabled={sending}
                                onSelect={handleSendGif}
                                onPickLocalFile={() => void handlePickAttachment(true)}
                                onClose={() => (gifPickerOpen = false)}
                            />
                        {/if}

                        {#if showEmojiPicker}
                            <div class="composer-popover">
                                <SignalEmojiPicker
                                    onSelect={insertEmoji}
                                    onClose={() => (showEmojiPicker = false)}
                                />
                            </div>
                        {/if}

                        {#if showStickerPicker}
                            <div class="composer-popover">
                                <SignalStickerPicker
                                    onSend={handleSendStickerItem}
                                    onClose={() => (showStickerPicker = false)}
                                />
                            </div>
                        {/if}

                        {#if draftLinkPreview && !draftLinkPreviewDismissed && !editTarget && pendingAttachments.length === 0}
                            <div class="draft-preview-card">
                                <div class="preview-copy">
                                    {#if draftLinkPreview.title}
                                        <div class="preview-title">{draftLinkPreview.title}</div>
                                    {/if}
                                    {#if draftLinkPreview.description}
                                        <div class="preview-desc">{draftLinkPreview.description}</div>
                                    {/if}
                                    <div class="preview-url">{draftLinkPreview.url}</div>
                                </div>
                                <button
                                    class="ghost-btn small"
                                    type="button"
                                    title="Remove link preview"
                                    aria-label="Remove link preview"
                                    onclick={() => (draftLinkPreviewDismissed = true)}
                                >
                                    ✕
                                </button>
                            </div>
                        {/if}

                        {#if editTarget}
                            <div class="context-bar editing">
                                <div class="context-copy">
                                    <span class="context-label">Editing message</span>
                                    <span class="context-snippet">{editTarget.originalBody}</span>
                                </div>
                                <button
                                    class="ghost-btn small"
                                    type="button"
                                    title="Cancel editing (Esc)"
                                    onclick={cancelEditOrReply}
                                >
                                    ✕
                                </button>
                            </div>
                        {:else if replyTarget}
                            <div class="context-bar">
                                <div class="context-copy">
                                    <span class="context-label">Replying to {replyTarget.authorName}</span>
                                    <span class="context-snippet">{replyTarget.text}</span>
                                </div>
                                <button
                                    class="ghost-btn small"
                                    type="button"
                                    title="Cancel reply (Esc)"
                                    onclick={cancelEditOrReply}
                                >
                                    ✕
                                </button>
                            </div>
                        {/if}

                        {#if pendingAttachments.length > 0 && !editTarget}
                            <div class="pending-strip">
                                <div class="pending-list">
                                    {#each pendingAttachments as att (att.id)}
                                        <div class="pending-chip">
                                            {#if att.previewUrl && att.isVideo}
                                                <video
                                                    class="pending-thumb"
                                                    src={att.previewUrl}
                                                    autoplay
                                                    loop
                                                    muted
                                                    playsinline
                                                ></video>
                                            {:else if att.previewUrl}
                                                <img class="pending-thumb" src={att.previewUrl} alt="" />
                                            {:else}
                                                <span class="pending-icon">
                                                    {att.isVoiceNote
                                                        ? "🎤"
                                                        : att.isAudio
                                                          ? "🎵"
                                                          : att.isGif || att.isVideo
                                                            ? "🎞"
                                                            : "📎"}
                                                </span>
                                            {/if}
                                            <span class="pending-name" title={att.fileName}>{att.fileName}</span>
                                            {#if att.isVideo}
                                                <button
                                                    class="gif-toggle"
                                                    class:active={att.isGif}
                                                    type="button"
                                                    title={att.isGif
                                                        ? "Sending as looping GIF (click to send as normal video)"
                                                        : "Click to send this video as a looping GIF"}
                                                    onclick={() => togglePendingGif(att.id)}
                                                >
                                                    GIF
                                                </button>
                                            {:else if att.isGif}
                                                <span class="gif-tag">GIF</span>
                                            {:else if att.isVoiceNote}
                                                <span class="gif-tag">VOICE</span>
                                            {/if}
                                            <button
                                                class="ghost-btn small pending-remove"
                                                type="button"
                                                title="Remove attachment"
                                                onclick={() => removePendingAttachment(att.id)}
                                            >
                                                ✕
                                            </button>
                                        </div>
                                    {/each}
                                </div>
                                {#if canToggleViewOnce}
                                    <button
                                        class="gif-toggle"
                                        class:active={sendAsViewOnce}
                                        type="button"
                                        title="Send as View-Once photo or video"
                                        onclick={() => (sendAsViewOnce = !sendAsViewOnce)}
                                    >
                                        ① Once
                                    </button>
                                {/if}
                                {#if pendingAttachments.length > 1}
                                    <button
                                        class="ghost-btn small pending-clear"
                                        type="button"
                                        title="Clear all staged attachments"
                                        onclick={clearPendingAttachments}
                                    >
                                        Clear ({pendingAttachments.length})
                                    </button>
                                {/if}
                            </div>
                        {/if}

                        {#if !recordingVoice}
                            <div class="format-bar" role="toolbar" aria-label="Text formatting">
                                <button
                                    class="fmt-btn"
                                    type="button"
                                    title="Bold (Ctrl+B)"
                                    onmousedown={(e) => e.preventDefault()}
                                    onclick={() => applyComposerStyle("bold")}
                                >
                                    <strong>B</strong>
                                </button>
                                <button
                                    class="fmt-btn"
                                    type="button"
                                    title="Italic (Ctrl+I)"
                                    onmousedown={(e) => e.preventDefault()}
                                    onclick={() => applyComposerStyle("italic")}
                                >
                                    <em>I</em>
                                </button>
                                <button
                                    class="fmt-btn"
                                    type="button"
                                    title="Strikethrough (Ctrl+Shift+X)"
                                    onmousedown={(e) => e.preventDefault()}
                                    onclick={() => applyComposerStyle("strikethrough")}
                                >
                                    <s>S</s>
                                </button>
                                <button
                                    class="fmt-btn mono"
                                    type="button"
                                    title="Monospace (Ctrl+M)"
                                    onmousedown={(e) => e.preventDefault()}
                                    onclick={() => applyComposerStyle("monospace")}
                                >
                                    &lt;&gt;
                                </button>
                                <button
                                    class="fmt-btn"
                                    type="button"
                                    title="Spoiler (Ctrl+P)"
                                    onmousedown={(e) => e.preventDefault()}
                                    onclick={() => applyComposerStyle("spoiler")}
                                >
                                    ||
                                </button>
                                {#if draftStyleRanges.length > 0}
                                    <span class="fmt-count">{draftStyleRanges.length} styled</span>
                                    <button
                                        class="fmt-clear"
                                        type="button"
                                        onmousedown={(e) => e.preventDefault()}
                                        onclick={() => (draftStyleRanges = [])}
                                    >
                                        Clear styles
                                    </button>
                                {/if}
                            </div>
                        {/if}

                        <div class="composer">
                            {#if recordingVoice}
                                <div class="voice-recording-bar">
                                    <span class="rec-dot" aria-hidden="true">●</span>
                                    <span class="rec-label">Recording voice message {formatDuration(recordingSeconds)}</span>
                                    <button
                                        class="secondary-btn compact"
                                        type="button"
                                        onclick={() => stopVoiceRecording(true)}
                                    >
                                        Cancel
                                    </button>
                                    <button
                                        class="primary-btn"
                                        type="button"
                                        onclick={() => stopVoiceRecording(false)}
                                    >
                                        Attach
                                    </button>
                                </div>
                            {:else}
                                {#if !editTarget}
                                    <button
                                        class="ghost-btn attach-btn"
                                        type="button"
                                        title="Attach files, photos, or videos (multi-select or drag & drop)"
                                        onclick={() => handlePickAttachment(false)}
                                        disabled={sending}
                                    >
                                        📎
                                    </button>
                                    <button
                                        class="ghost-btn attach-btn"
                                        class:active={showEmojiPicker}
                                        type="button"
                                        title="Insert emoji (or type :shortcode:)"
                                        aria-expanded={showEmojiPicker}
                                        onclick={() => {
                                            gifPickerOpen = false;
                                            showStickerPicker = false;
                                            showEmojiPicker = !showEmojiPicker;
                                        }}
                                        disabled={sending}
                                    >
                                        ☺
                                    </button>
                                    <button
                                        class="ghost-btn gif-btn"
                                        class:active={gifPickerOpen}
                                        type="button"
                                        title="Browse and send GIFs (KLIPY / GIPHY)"
                                        aria-expanded={gifPickerOpen}
                                        onclick={() => {
                                            showEmojiPicker = false;
                                            showStickerPicker = false;
                                            gifPickerOpen = !gifPickerOpen;
                                        }}
                                        disabled={sending}
                                    >
                                        GIF
                                    </button>
                                    <button
                                        class="ghost-btn attach-btn"
                                        class:active={showStickerPicker}
                                        type="button"
                                        title="Stickers"
                                        aria-expanded={showStickerPicker}
                                        onclick={() => {
                                            gifPickerOpen = false;
                                            showEmojiPicker = false;
                                            showStickerPicker = !showStickerPicker;
                                        }}
                                        disabled={sending}
                                    >
                                        ◱
                                    </button>
                                    <button
                                        class="ghost-btn attach-btn"
                                        type="button"
                                        title="Create a poll"
                                        aria-label="Create a poll"
                                        onclick={() => {
                                            gifPickerOpen = false;
                                            showEmojiPicker = false;
                                            showStickerPicker = false;
                                            showPollModal = true;
                                        }}
                                        disabled={sending}
                                    >
                                        📊
                                    </button>
                                    <button
                                        class="ghost-btn attach-btn"
                                        type="button"
                                        title="Record a voice message"
                                        aria-label="Record a voice message"
                                        onclick={() => void startVoiceRecording()}
                                        disabled={sending}
                                    >
                                        🎤
                                    </button>
                                {/if}
                                <textarea
                                    bind:this={composerEl}
                                    rows="1"
                                    bind:value={draft}
                                    placeholder={editTarget
                                        ? "Edit message (Enter to save, Esc to cancel)…"
                                        : selectedThread.is_group
                                          ? "Write a message, type @ to mention, or paste/drop files…"
                                          : "Write a message or paste/drop files…"}
                                    oninput={handleComposerInput}
                                    onkeydown={onComposerKeydown}
                                    onpaste={handleComposerPaste}
                                    readonly={sending}
                                ></textarea>
                                <button
                                    class="primary-btn send-btn"
                                    type="button"
                                    onmousedown={(e) => e.preventDefault()}
                                    onclick={handleSend}
                                    disabled={sending || (!draft.trim() && (!!editTarget || pendingAttachments.length === 0))}
                                >
                                    {sending ? "Saving…" : editTarget ? "Save" : "Send"}
                                </button>
                            {/if}
                        </div>
                    </div>
                {/if}
            </main>
        </div>
    {/if}

    {#if groupModalMode}
        <SignalGroupModal
            mode={groupModalMode}
            threadId={groupModalMode === "manage" ? selectedThreadId : null}
            contacts={threads}
            onCreated={handleGroupCreated}
            onUpdated={handleGroupUpdated}
            onLeft={handleGroupLeft}
            onClose={() => (groupModalMode = null)}
        />
    {/if}

    {#if forwardTarget}
        <SignalForwardModal
            {threads}
            previewText={forwardTargets && forwardTargets.length > 1
                ? `${forwardTargets.length} selected messages`
                : previewLabelForMessage(forwardTarget)}
            busy={forwardingBusy}
            onSelect={handleForwardToThread}
            onClose={() => {
                forwardTarget = null;
                forwardTargets = null;
            }}
        />
    {/if}

    {#if folderModalOpen}
        <SignalFolderModal
            {folders}
            {threads}
            initialFolderId={folderModalInitialId}
            onUpdated={applyFoldersList}
            onClose={() => {
                folderModalOpen = false;
                folderModalInitialId = null;
            }}
        />
    {/if}

    {#if showNewChatModal}
        <SignalNewChatModal
            onOpenThread={(threadId) => void handleOpenLookupThread(threadId)}
            onClose={() => (showNewChatModal = false)}
        />
    {/if}

    {#if showSettingsModal}
        <SignalSettingsModal
            onSaved={() => {
                flashHeaderSaved();
                void refreshThreads();
            }}
            onClose={() => (showSettingsModal = false)}
        />
    {/if}

    {#if showInfoModal && selectedThread}
        <SignalInfoModal
            thread={selectedThread}
            onChanged={async () => {
                await refreshThreads();
                flashHeaderSaved();
            }}
            onCleared={() => {
                messages = [];
                void refreshThreads();
                flashHeaderSaved();
            }}
            onClose={() => (showInfoModal = false)}
        />
    {/if}

    {#if showMediaGallery && selectedThread}
        <SignalMediaGalleryModal
            threadId={selectedThread.thread_id}
            title={selectedThread.title}
            onSaveAttachment={(ts, idx, name) =>
                void handleSaveAttachmentAs(selectedThread.thread_id, ts, idx, name)}
            onClose={() => (showMediaGallery = false)}
        />
    {/if}

    {#if showPollModal && selectedThread}
        <SignalPollModal
            busy={pollBusy}
            onCreate={handleCreatePollSubmit}
            onClose={() => (showPollModal = false)}
        />
    {/if}

    {#if messageInfoTimestamp !== null && selectedThread}
        <SignalMessageInfoModal
            threadId={selectedThread.thread_id}
            timestamp={messageInfoTimestamp}
            onClose={() => (messageInfoTimestamp = null)}
        />
    {/if}

    {#if lightbox}
        <div
            class="lightbox"
            role="dialog"
            aria-modal="true"
            tabindex="-1"
            onclick={closeLightbox}
            onkeydown={(e) => e.key === "Escape" && closeLightbox()}
        >
            {#if lightbox.viewOnce}
                <div class="lightbox-hint">View-once media · closes permanently when dismissed</div>
            {/if}
            {#if lightbox.isVideo}
                <!-- svelte-ignore a11y_media_has_caption -->
                <video
                    src={lightbox.url}
                    autoplay
                    loop={lightbox.isGif}
                    controls
                    playsinline
                    onclick={(e) => e.stopPropagation()}
                ></video>
            {:else}
                <img src={lightbox.url} alt="Attachment preview" />
            {/if}
            {#if !lightbox.viewOnce && lightbox.meta}
                {@const meta = lightbox.meta}
                {@const lbUrl = lightbox.url}
                {@const lbIsVideo = lightbox.isVideo}
                <div class="lightbox-actions" role="toolbar" aria-label="Media actions" tabindex="-1" onclick={(e) => e.stopPropagation()} onkeydown={(e) => e.stopPropagation()}>
                    {#if !lbIsVideo}
                        <button
                            class="secondary-btn compact"
                            type="button"
                            onclick={() => void handleCopyImageUrl(lbUrl)}
                        >
                            Copy image
                        </button>
                    {/if}
                    <button
                        class="secondary-btn compact"
                        type="button"
                        onclick={() =>
                            void handleSaveAttachmentAs(
                                meta.threadId,
                                meta.timestamp,
                                meta.attachmentIndex,
                                meta.fileName,
                            )}
                    >
                        Save As…
                    </button>
                </div>
            {/if}
        </div>
    {/if}
</div>

<style>
    .signal-root {
        width: 100%;
        height: 100%;
        min-height: 0;
        min-width: 0;
        display: flex;
        flex-direction: column;
        background: var(--bg);
        color: var(--text);
        position: relative;
    }

    .link-stage {
        flex: 1;
        display: grid;
        place-items: center;
        padding: 24px;
        overflow: auto;
    }

    .link-card {
        width: min(440px, 100%);
        background: var(--panel);
        border: 1px solid var(--border);
        border-radius: 14px;
        padding: 28px 24px;
        display: flex;
        flex-direction: column;
        align-items: center;
        gap: 14px;
        text-align: center;
    }

    .link-badge {
        width: 48px;
        height: 48px;
        border-radius: 12px;
        background: #3a76f0;
        color: #fff;
        font-weight: 800;
        font-size: 24px;
        display: grid;
        place-items: center;
    }

    .link-card h2 {
        margin: 0;
        font-size: 20px;
    }

    .link-subtitle {
        margin: 0;
        font-size: 13px;
        line-height: 1.45;
        color: var(--muted);
    }

    .field {
        width: 100%;
        display: flex;
        flex-direction: column;
        gap: 6px;
        text-align: left;
        font-size: 12px;
        color: var(--muted);
    }

    .field input,
    .search-input,
    .inchat-search-input,
    .composer textarea {
        box-sizing: border-box;
        width: 100%;
        padding: 9px 11px;
        border: 1px solid var(--border2);
        border-radius: 8px;
        background: var(--input);
        color: var(--text);
        font: inherit;
        font-size: 13px;
    }

    .qr-box {
        display: flex;
        flex-direction: column;
        align-items: center;
        gap: 10px;
        width: 100%;
    }

    .qr-image {
        width: 220px;
        height: 220px;
        border-radius: 10px;
        background: #fff;
        padding: 8px;
        border: 1px solid var(--border);
    }

    .qr-hint {
        margin: 0;
        font-size: 12px;
        line-height: 1.45;
        color: var(--muted);
    }

    .uri-details {
        width: 100%;
        text-align: left;
        font-size: 12px;
        color: var(--muted);
    }

    .uri-code {
        display: block;
        margin-top: 6px;
        padding: 8px;
        border-radius: 6px;
        background: var(--input);
        border: 1px solid var(--border);
        word-break: break-all;
        font-size: 11px;
        color: var(--text2);
    }

    .primary-btn,
    .secondary-btn,
    .danger-btn,
    .ghost-btn,
    .older-btn {
        font-family: inherit;
        font-size: 13px;
        border-radius: 8px;
        cursor: pointer;
    }

    .primary-btn {
        padding: 9px 16px;
        border: none;
        background: var(--accent);
        color: var(--accent-fg);
        font-weight: 700;
    }

    .primary-btn:disabled,
    .secondary-btn:disabled,
    .danger-btn:disabled,
    .ghost-btn:disabled,
    .older-btn:disabled {
        opacity: 0.55;
        cursor: default;
    }

    .secondary-btn,
    .older-btn {
        padding: 7px 12px;
        border: 1px solid var(--border2);
        background: var(--card);
        color: var(--text);
    }

    .secondary-btn.compact {
        padding: 5px 10px;
        font-size: 12px;
    }

    .danger-btn {
        padding: 6px 12px;
        border: 1px solid rgba(226, 59, 59, 0.45);
        background: transparent;
        color: #ff8a8a;
        font-weight: 600;
    }

    .danger-btn:hover:not(:disabled) {
        background: rgba(226, 59, 59, 0.14);
    }

    .ghost-btn {
        width: 34px;
        height: 34px;
        flex: none;
        border: 1px solid var(--border);
        background: transparent;
        color: var(--muted);
        display: inline-grid;
        place-items: center;
    }

    .ghost-btn.compact-icon {
        width: 30px;
        height: 30px;
        font-size: 13px;
    }

    .ghost-btn.small {
        width: 26px;
        height: 26px;
        font-size: 12px;
    }

    .ghost-btn:hover:not(:disabled),
    .ghost-btn.active {
        background: var(--hover);
        color: var(--text);
        border-color: var(--border2);
    }

    .error-text {
        margin: 0;
        color: #ff8a8a;
        font-size: 12px;
        word-break: break-word;
    }

    .chat-layout {
        flex: 1;
        min-height: 0;
        display: grid;
        grid-template-columns: 300px 1fr;
    }

    .thread-sidebar {
        border-right: 1px solid var(--border);
        background: var(--panel);
        display: flex;
        flex-direction: column;
        min-height: 0;
    }

    .sidebar-top {
        padding: 10px;
        display: flex;
        gap: 6px;
        border-bottom: 1px solid var(--border);
    }

    .folder-tabs {
        display: flex;
        align-items: center;
        gap: 5px;
        padding: 6px 8px;
        border-bottom: 1px solid var(--border);
        overflow-x: auto;
        scrollbar-width: thin;
        flex: none;
    }

    .folder-tab {
        display: inline-flex;
        align-items: center;
        gap: 5px;
        flex: none;
        max-width: 140px;
        padding: 4px 9px;
        border-radius: 999px;
        border: 1px solid var(--border);
        background: transparent;
        color: var(--muted);
        font: inherit;
        font-size: 12px;
        font-weight: 600;
        cursor: pointer;
        white-space: nowrap;
    }

    .folder-tab:hover {
        background: var(--hover);
        color: var(--text);
    }

    .folder-tab.active {
        background: color-mix(in srgb, #3a76f0 20%, var(--card));
        border-color: color-mix(in srgb, #3a76f0 55%, var(--border));
        color: var(--text);
    }

    .folder-tab.manage-tab {
        margin-left: auto;
        padding: 4px 8px;
    }

    .folder-tab-name {
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
    }

    .folder-tab-badge {
        min-width: 16px;
        height: 16px;
        padding: 0 4px;
        border-radius: 999px;
        background: #3a76f0;
        color: #fff;
        font-size: 10px;
        font-weight: 700;
        display: inline-flex;
        align-items: center;
        justify-content: center;
    }

    .folder-empty-box {
        display: flex;
        flex-direction: column;
        align-items: center;
        gap: 8px;
        padding: 16px 10px;
    }

    .search-mode-tabs {
        display: grid;
        grid-template-columns: 1fr 1fr;
        gap: 4px;
        padding: 6px 10px;
        border-bottom: 1px solid var(--border);
    }

    .mode-tab {
        padding: 4px 8px;
        border-radius: 6px;
        border: 1px solid transparent;
        background: transparent;
        color: var(--muted);
        font: inherit;
        font-size: 12px;
        font-weight: 600;
        cursor: pointer;
    }

    .mode-tab.active {
        background: var(--card);
        color: var(--text);
        border-color: var(--border2);
    }

    .thread-list {
        flex: 1;
        min-height: 0;
        overflow-y: auto;
        padding: 6px;
        display: flex;
        flex-direction: column;
        gap: 2px;
    }

    .search-hit-row {
        width: 100%;
        padding: 8px 10px;
        border: 1px solid transparent;
        border-radius: 8px;
        background: transparent;
        color: var(--text);
        text-align: left;
        cursor: pointer;
        display: flex;
        flex-direction: column;
        gap: 3px;
        font: inherit;
    }

    .search-hit-row:hover {
        background: var(--hover);
        border-color: var(--border);
    }

    .hit-head {
        display: flex;
        justify-content: space-between;
        gap: 6px;
        font-size: 12.5px;
        font-weight: 600;
    }

    .hit-title {
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
    }

    .hit-snippet {
        font-size: 12px;
        color: var(--muted);
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
    }

    .hit-sender {
        font-weight: 600;
        color: var(--text2);
        margin-right: 4px;
    }

    .section-label {
        padding: 8px 10px 4px;
        font-size: 11px;
        font-weight: 700;
        text-transform: uppercase;
        letter-spacing: 0.04em;
        color: var(--muted2);
    }

    .section-toggle {
        margin: 6px 4px 2px;
        padding: 7px 10px;
        border: 1px dashed var(--border);
        border-radius: 8px;
        background: transparent;
        color: var(--muted);
        font: inherit;
        font-size: 12px;
        text-align: left;
        cursor: pointer;
    }

    .section-toggle:hover {
        background: var(--hover);
        color: var(--text);
    }

    .thread-row {
        width: 100%;
        padding: 8px 9px;
        border: none;
        border-radius: 8px;
        background: transparent;
        color: var(--text);
        text-align: left;
        cursor: pointer;
        display: flex;
        align-items: center;
        gap: 10px;
    }

    .thread-row:hover {
        background: var(--hover);
    }

    .thread-row.selected {
        background: color-mix(in srgb, var(--accent) 18%, var(--hover));
        outline: 1px solid color-mix(in srgb, var(--accent) 55%, var(--border2));
    }

    .avatar {
        width: 36px;
        height: 36px;
        border-radius: 50%;
        flex: none;
        display: grid;
        place-items: center;
        color: #fff;
        font-size: 13px;
        font-weight: 700;
        overflow: hidden;
    }

    .avatar.small {
        width: 28px;
        height: 28px;
        font-size: 11px;
    }

    .avatar img {
        width: 100%;
        height: 100%;
        object-fit: cover;
        display: block;
    }

    .thread-body {
        flex: 1;
        min-width: 0;
        display: flex;
        flex-direction: column;
        gap: 3px;
    }

    .thread-head,
    .thread-foot {
        display: flex;
        align-items: center;
        justify-content: space-between;
        gap: 6px;
        min-width: 0;
    }

    .thread-title {
        font-size: 13px;
        font-weight: 500;
        min-width: 0;
        display: flex;
        align-items: center;
        gap: 4px;
    }

    .thread-row.unread .thread-title {
        font-weight: 700;
    }

    .title-text {
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
    }

    .pin-mark,
    .meta-icon {
        font-size: 11px;
        flex: none;
    }

    .group-pill {
        font-size: 10px;
        font-weight: 600;
        padding: 1px 5px;
        border-radius: 4px;
        background: var(--border);
        color: var(--muted);
        flex: none;
    }

    .thread-time {
        font-size: 11px;
        color: var(--muted2);
        flex: none;
    }

    .thread-preview {
        font-size: 12px;
        color: var(--muted);
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
        flex: 1;
    }

    .typing-preview {
        color: #4f9cff;
        font-style: italic;
    }

    .thread-row.unread .thread-preview {
        color: var(--text2);
        font-weight: 500;
    }

    .thread-unread {
        flex: none;
        min-width: 18px;
        height: 18px;
        padding: 0 5px;
        border-radius: 9px;
        background: #3a76f0;
        color: #fff;
        font-size: 11px;
        font-weight: 700;
        display: inline-flex;
        align-items: center;
        justify-content: center;
    }

    .thread-unread.muted {
        background: var(--muted2);
    }

    .unread-dot {
        flex: none;
        width: 10px;
        height: 10px;
        border-radius: 50%;
        background: #3a76f0;
    }

    .unread-dot.muted {
        background: var(--muted2);
    }

    .chat-main {
        position: relative;
        display: flex;
        flex-direction: column;
        min-height: 0;
        min-width: 0;
        background: var(--bg);
    }

    .chat-header {
        padding: 8px 14px;
        border-bottom: 1px solid var(--border);
        background: var(--panel);
        display: flex;
        align-items: center;
        justify-content: space-between;
        gap: 10px;
    }

    .header-copy {
        display: flex;
        align-items: center;
        gap: 10px;
        min-width: 0;
    }

    .header-titles {
        display: flex;
        flex-direction: column;
        min-width: 0;
    }

    .header-title-row {
        display: flex;
        align-items: center;
        gap: 8px;
        min-width: 0;
    }

    .header-typing {
        font-size: 11.5px;
        color: #4f9cff;
        font-style: italic;
    }

    .saved-toast {
        font-size: 11px;
        font-weight: 600;
        padding: 1px 7px;
        border-radius: 999px;
        background: rgba(31, 143, 99, 0.22);
        color: #2ecc71;
        flex: none;
    }

    .header-actions {
        display: flex;
        align-items: center;
        gap: 6px;
        flex: none;
    }

    .timer-select-wrap {
        display: inline-flex;
        align-items: center;
        gap: 3px;
        padding: 0 6px;
        height: 30px;
        border-radius: 8px;
        border: 1px solid var(--border);
        background: var(--bg);
        font-size: 12px;
        color: var(--muted);
    }

    .timer-select {
        border: none;
        background: transparent;
        color: var(--text);
        font: inherit;
        font-size: 12px;
        cursor: pointer;
        outline: none;
    }

    .menu-anchor {
        position: relative;
    }

    .chat-menu {
        position: absolute;
        top: calc(100% + 4px);
        right: 0;
        min-width: 170px;
        padding: 4px;
        border-radius: 10px;
        background: var(--panel);
        border: 1px solid var(--border2);
        box-shadow: 0 10px 26px rgba(0, 0, 0, 0.32);
        display: flex;
        flex-direction: column;
        gap: 2px;
        z-index: 30;
    }

    .menu-item {
        text-align: left;
        padding: 7px 10px;
        border: none;
        border-radius: 6px;
        background: transparent;
        color: var(--text);
        font: inherit;
        font-size: 12.5px;
        cursor: pointer;
    }

    .menu-item:hover {
        background: var(--hover);
    }

    .menu-item.danger {
        color: #ff7a7a;
    }

    .menu-divider {
        height: 1px;
        background: var(--border);
        margin: 3px 6px;
    }

    .menu-section-label {
        padding: 3px 10px 2px;
        font-size: 10.5px;
        font-weight: 700;
        text-transform: uppercase;
        letter-spacing: 0.04em;
        color: var(--muted);
    }

    .chat-header h3 {
        margin: 0;
        font-size: 15px;
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
    }

    .status-warn {
        font-size: 11px;
        padding: 2px 7px;
        border-radius: 999px;
        background: rgba(255, 193, 49, 0.16);
        color: var(--accent);
    }

    .inchat-search-bar {
        display: flex;
        align-items: center;
        gap: 8px;
        padding: 6px 14px;
        background: var(--card);
        border-bottom: 1px solid var(--border);
    }

    .inchat-search-input {
        flex: 1;
        padding: 6px 10px;
    }

    .inchat-search-count {
        font-size: 11.5px;
        color: var(--muted);
        white-space: nowrap;
    }

    .inchat-results {
        max-height: 150px;
        overflow-y: auto;
        border-bottom: 1px solid var(--border);
        background: var(--panel);
        display: flex;
        flex-direction: column;
    }

    .inchat-hit {
        display: flex;
        align-items: center;
        gap: 6px;
        padding: 6px 14px;
        border: none;
        border-bottom: 1px solid var(--border);
        background: transparent;
        color: var(--text);
        font: inherit;
        font-size: 12px;
        text-align: left;
        cursor: pointer;
    }

    .inchat-hit:hover {
        background: var(--hover);
    }

    .hit-text {
        flex: 1;
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
        color: var(--muted);
    }

    .banner-info {
        padding: 7px 16px;
        background: rgba(58, 118, 240, 0.16);
        border-bottom: 1px solid rgba(58, 118, 240, 0.35);
        color: var(--text);
        font-size: 12px;
    }

    .banner-error {
        padding: 8px 16px;
        background: rgba(226, 59, 59, 0.14);
        border-bottom: 1px solid rgba(226, 59, 59, 0.35);
        color: #ff8a8a;
        font-size: 12px;
    }

    .banner-blocked {
        padding: 7px 16px;
        background: rgba(226, 139, 59, 0.14);
        border-bottom: 1px solid rgba(226, 139, 59, 0.35);
        color: var(--text);
        font-size: 12.5px;
        display: flex;
        align-items: center;
        justify-content: space-between;
        gap: 10px;
    }

    .chat-empty {
        flex: 1;
        display: grid;
        place-items: center;
        color: var(--muted);
        font-size: 14px;
    }

    .empty-note {
        text-align: center;
        color: var(--muted);
        font-size: 13px;
        margin: 18px 10px;
    }

    .message-list {
        flex: 1;
        min-height: 0;
        overflow-y: auto;
        padding: 16px;
        display: flex;
        flex-direction: column;
        gap: 8px;
    }

    .date-divider {
        display: flex;
        justify-content: center;
        margin: 8px 0 4px;
    }

    .date-divider span {
        font-size: 11px;
        font-weight: 600;
        color: var(--muted);
        background: var(--panel);
        border: 1px solid var(--border);
        border-radius: 999px;
        padding: 2px 10px;
    }

    .older-btn {
        align-self: center;
        margin-bottom: 6px;
        font-size: 12px;
    }

    .msg-row {
        display: flex;
        justify-content: flex-start;
        border-radius: 10px;
        transition: background 0.3s ease;
    }

    .msg-row.outgoing {
        justify-content: flex-end;
    }

    .msg-row.jump-highlight {
        background: color-mix(in srgb, #3a76f0 22%, transparent);
    }

    .msg-col {
        display: flex;
        flex-direction: column;
        align-items: flex-start;
        max-width: min(600px, 86%);
        gap: 4px;
    }

    .msg-row.outgoing .msg-col {
        align-items: flex-end;
    }

    .msg-line {
        display: flex;
        align-items: center;
        gap: 6px;
        max-width: 100%;
    }

    .msg-bubble {
        max-width: 100%;
        padding: 8px 12px;
        border-radius: 12px;
        background: var(--card);
        border: 1px solid var(--border);
        display: flex;
        flex-direction: column;
        gap: 5px;
    }

    .msg-row.outgoing .msg-bubble {
        background: color-mix(in srgb, var(--accent) 22%, var(--card));
        border-color: color-mix(in srgb, var(--accent) 45%, var(--border));
    }

    .msg-bubble.deleted-bubble {
        background: transparent;
        border-style: dashed;
        border-color: var(--border2);
    }

    .msg-bubble.sticker-bubble {
        background: transparent;
        border-color: transparent;
        padding: 2px;
    }

    .deleted-text {
        font-size: 13px;
        font-style: italic;
        color: var(--muted);
    }

    .msg-actions {
        display: inline-flex;
        align-items: center;
        gap: 3px;
        flex: none;
        opacity: 0;
        transition: opacity 0.12s ease;
    }

    .msg-row:hover .msg-actions,
    .msg-row:focus-within .msg-actions,
    .msg-actions.open {
        opacity: 1;
    }

    .action-trigger {
        width: 24px;
        height: 24px;
        padding: 0;
        border: 1px solid var(--border);
        border-radius: 999px;
        background: var(--panel);
        color: var(--muted);
        font-size: 12px;
        line-height: 1;
        cursor: pointer;
        display: grid;
        place-items: center;
    }

    .action-trigger:hover,
    .action-trigger.open {
        background: var(--hover);
        color: var(--text);
        border-color: var(--border2);
    }

    .action-trigger.danger:hover,
    .action-trigger.danger.open {
        color: #ff7a7a;
        border-color: rgba(226, 59, 59, 0.5);
    }

    .delete-popover {
        display: flex;
        align-items: center;
        flex-wrap: wrap;
        gap: 6px;
        padding: 5px 8px;
        border-radius: 10px;
        background: var(--panel);
        border: 1px solid var(--border2);
        box-shadow: 0 6px 18px rgba(0, 0, 0, 0.28);
    }

    .delete-opt {
        padding: 4px 9px;
        border-radius: 6px;
        border: 1px solid var(--border);
        background: var(--card);
        color: var(--text);
        font: inherit;
        font-size: 12px;
        cursor: pointer;
    }

    .delete-opt:hover {
        background: var(--hover);
    }

    .delete-opt.danger {
        background: rgba(226, 59, 59, 0.16);
        border-color: rgba(226, 59, 59, 0.5);
        color: #ff8a8a;
        font-weight: 600;
    }

    .delete-opt.cancel {
        background: transparent;
        color: var(--muted);
    }

    .msg-quote {
        display: flex;
        flex-direction: column;
        gap: 2px;
        padding: 5px 8px;
        border: none;
        border-left: 3px solid #3a76f0;
        border-radius: 6px;
        background: rgba(127, 127, 127, 0.14);
        color: inherit;
        text-align: left;
        cursor: pointer;
        font: inherit;
        max-width: 100%;
    }

    .msg-quote:hover {
        background: rgba(127, 127, 127, 0.22);
    }

    .quote-author {
        font-size: 11px;
        font-weight: 700;
        color: #4f9cff;
    }

    .quote-text {
        font-size: 12px;
        color: var(--muted);
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
    }

    .msg-sticker {
        width: 148px;
        height: 148px;
        object-fit: contain;
        display: block;
    }

    .sticker-fallback {
        font-size: 36px;
        padding: 8px;
    }

    .view-once-pill {
        display: inline-flex;
        align-items: center;
        gap: 6px;
        padding: 7px 12px;
        border-radius: 999px;
        border: 1px solid color-mix(in srgb, #3a76f0 55%, var(--border));
        background: color-mix(in srgb, #3a76f0 16%, transparent);
        color: var(--text);
        font: inherit;
        font-size: 12.5px;
        font-weight: 600;
        cursor: pointer;
    }

    .view-once-pill.viewed {
        border-color: var(--border);
        background: transparent;
        color: var(--muted);
        font-style: italic;
        font-weight: 400;
        cursor: default;
    }

    .audio-card {
        display: flex;
        flex-direction: column;
        gap: 5px;
        min-width: 220px;
    }

    .audio-head {
        display: flex;
        align-items: center;
        justify-content: space-between;
        gap: 8px;
        font-size: 12px;
        font-weight: 600;
    }

    .link-previews {
        display: flex;
        flex-direction: column;
        gap: 6px;
    }

    .link-preview-card {
        display: flex;
        align-items: flex-start;
        gap: 8px;
        padding: 7px 8px;
        border: 1px solid var(--border2);
        border-radius: 8px;
        background: var(--panel);
        color: var(--text);
        text-align: left;
        cursor: pointer;
        font: inherit;
        max-width: 100%;
    }

    .link-preview-card:hover {
        background: var(--hover);
    }

    .preview-thumb {
        width: 54px;
        height: 54px;
        border-radius: 6px;
        object-fit: cover;
        flex: none;
    }

    .preview-copy {
        min-width: 0;
        display: flex;
        flex-direction: column;
        gap: 2px;
    }

    .preview-title {
        font-size: 12.5px;
        font-weight: 600;
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
    }

    .preview-desc {
        font-size: 11.5px;
        color: var(--muted);
        display: -webkit-box;
        -webkit-line-clamp: 2;
        line-clamp: 2;
        -webkit-box-orient: vertical;
        overflow: hidden;
    }

    .preview-url {
        font-size: 11px;
        color: #4f9cff;
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
    }

    .reaction-picker {
        display: flex;
        align-items: center;
        flex-wrap: wrap;
        gap: 3px;
        padding: 4px 6px;
        border-radius: 999px;
        background: var(--panel);
        border: 1px solid var(--border2);
        box-shadow: 0 6px 18px rgba(0, 0, 0, 0.28);
    }

    .reaction-opt {
        width: 28px;
        height: 28px;
        padding: 0;
        border: 1px solid transparent;
        border-radius: 999px;
        background: transparent;
        font-size: 16px;
        line-height: 1;
        cursor: pointer;
        display: grid;
        place-items: center;
    }

    .reaction-opt:hover {
        background: var(--hover);
    }

    .reaction-opt.mine {
        background: color-mix(in srgb, var(--accent) 24%, transparent);
        border-color: color-mix(in srgb, var(--accent) 60%, var(--border));
    }

    .reaction-custom-input {
        width: 34px;
        height: 26px;
        padding: 0 4px;
        border-radius: 999px;
        border: 1px solid var(--border);
        background: var(--input);
        color: var(--text);
        text-align: center;
        font-size: 13px;
    }

    .msg-reactions {
        display: flex;
        flex-wrap: wrap;
        gap: 4px;
        padding: 0 2px;
    }

    .reaction-pill {
        display: inline-flex;
        align-items: center;
        gap: 4px;
        padding: 2px 7px;
        border-radius: 999px;
        border: 1px solid var(--border2);
        background: var(--panel);
        color: var(--text);
        font: inherit;
        font-size: 12px;
        line-height: 1.2;
        cursor: pointer;
    }

    .reaction-pill:hover {
        background: var(--hover);
    }

    .reaction-pill.mine {
        background: color-mix(in srgb, var(--accent) 22%, var(--panel));
        border-color: color-mix(in srgb, var(--accent) 65%, var(--border));
    }

    .reaction-emoji {
        font-size: 13px;
    }

    .reaction-count {
        font-size: 11px;
        color: var(--muted);
        font-weight: 600;
    }

    .msg-sender {
        font-size: 11px;
        font-weight: 700;
        color: var(--accent-soft);
    }

    .msg-attachments {
        display: flex;
        flex-direction: column;
        gap: 6px;
    }

    .image-preview-btn {
        padding: 0;
        border: none;
        background: transparent;
        cursor: pointer;
        border-radius: 8px;
        overflow: hidden;
        align-self: flex-start;
    }

    .media-frame {
        position: relative;
        display: inline-block;
    }

    .media-badge {
        position: absolute;
        left: 6px;
        bottom: 6px;
        padding: 1px 5px;
        border-radius: 4px;
        background: rgba(0, 0, 0, 0.72);
        color: #ffffff;
        font-size: 10px;
        font-weight: 700;
        letter-spacing: 0.04em;
        pointer-events: none;
    }

    .msg-image,
    .msg-video {
        display: block;
        max-width: 280px;
        max-height: 260px;
        border-radius: 8px;
        object-fit: cover;
        background: #000000;
    }

    .video-wrap {
        position: relative;
        display: inline-flex;
        align-items: flex-start;
        gap: 6px;
    }

    .video-dl-btn {
        align-self: flex-start;
        flex: none;
    }

    .file-card {
        display: flex;
        align-items: center;
        gap: 8px;
        padding: 7px 10px;
        border: 1px solid var(--border2);
        border-radius: 8px;
        background: var(--input);
        color: var(--text);
        font: inherit;
        font-size: 12px;
        cursor: pointer;
        text-align: left;
    }

    .file-card:hover {
        background: var(--hover);
    }

    .file-meta {
        display: flex;
        flex-direction: column;
        min-width: 0;
        flex: 1;
    }

    .file-name {
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
        font-weight: 600;
    }

    .file-size {
        font-size: 11px;
        color: var(--muted);
    }

    .file-dl {
        font-weight: 700;
        color: var(--accent);
    }

    .msg-meta {
        align-self: flex-end;
        display: flex;
        align-items: center;
        gap: 4px;
    }

    .msg-timer,
    .msg-edited,
    .msg-time {
        font-size: 10px;
        color: var(--muted2);
    }

    .msg-edited {
        font-style: italic;
    }

    .msg-receipt {
        font-size: 11px;
        color: var(--muted2);
        letter-spacing: -2px;
        padding-right: 2px;
    }

    .msg-receipt.read {
        color: #4f9cff;
    }

    .drop-overlay {
        position: absolute;
        inset: 0;
        background: rgba(58, 118, 240, 0.16);
        backdrop-filter: blur(2px);
        display: grid;
        place-items: center;
        pointer-events: none;
        z-index: 25;
    }

    .drop-card {
        padding: 20px 28px;
        border-radius: 14px;
        border: 2px dashed #3a76f0;
        background: var(--panel);
        font-weight: 600;
        font-size: 14px;
    }

    .typing-bar {
        padding: 4px 14px;
        font-size: 11.5px;
        color: #4f9cff;
        font-style: italic;
        background: var(--bg);
    }

    .mention-popover {
        position: absolute;
        left: 14px;
        bottom: calc(100% + 4px);
        min-width: 190px;
        max-height: 180px;
        overflow-y: auto;
        padding: 4px;
        border-radius: 10px;
        background: var(--panel);
        border: 1px solid var(--border2);
        box-shadow: 0 8px 24px rgba(0, 0, 0, 0.32);
        display: flex;
        flex-direction: column;
        gap: 2px;
        z-index: 20;
    }

    .mention-opt {
        text-align: left;
        padding: 6px 10px;
        border: none;
        border-radius: 6px;
        background: transparent;
        color: var(--text);
        font: inherit;
        font-size: 13px;
        cursor: pointer;
    }

    .mention-opt:hover,
    .mention-opt.active {
        background: color-mix(in srgb, #3a76f0 22%, var(--hover));
    }

    .context-bar {
        display: flex;
        align-items: center;
        justify-content: space-between;
        gap: 10px;
        padding: 6px 14px;
        border-top: 1px solid var(--border);
        background: var(--card);
        border-left: 3px solid #3a76f0;
    }

    .context-bar.editing {
        border-left-color: #f0a83a;
    }

    .context-copy {
        min-width: 0;
        display: flex;
        flex-direction: column;
        gap: 1px;
    }

    .context-label {
        font-size: 11px;
        font-weight: 700;
        color: #4f9cff;
    }

    .context-bar.editing .context-label {
        color: #f0a83a;
    }

    .context-snippet {
        font-size: 12px;
        color: var(--muted);
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
    }

    .pending-strip {
        padding: 7px 14px;
        border-top: 1px solid var(--border);
        background: var(--card);
        display: flex;
        align-items: center;
        gap: 8px;
        font-size: 12px;
        max-height: 128px;
        overflow-y: auto;
    }

    .pending-list {
        flex: 1;
        min-width: 0;
        display: flex;
        flex-wrap: wrap;
        gap: 6px;
    }

    .pending-chip {
        display: inline-flex;
        align-items: center;
        gap: 6px;
        max-width: 240px;
        padding: 4px 6px;
        border: 1px solid var(--border2);
        border-radius: 8px;
        background: var(--panel);
    }

    .pending-thumb {
        width: 34px;
        height: 34px;
        border-radius: 6px;
        object-fit: cover;
        flex: none;
        background: #000000;
    }

    .pending-icon {
        width: 26px;
        text-align: center;
        flex: none;
    }

    .pending-name {
        min-width: 0;
        flex: 1;
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
    }

    .gif-toggle,
    .gif-tag {
        flex: none;
        padding: 2px 6px;
        border-radius: 4px;
        font-size: 10px;
        font-weight: 700;
        letter-spacing: 0.03em;
    }

    .gif-toggle {
        border: 1px solid var(--border2);
        background: transparent;
        color: var(--muted);
        cursor: pointer;
    }

    .gif-toggle.active,
    .gif-tag {
        border: 1px solid color-mix(in srgb, var(--accent) 60%, var(--border));
        background: color-mix(in srgb, var(--accent) 22%, transparent);
        color: var(--text);
    }

    .pending-remove,
    .pending-clear {
        flex: none;
    }

    .composer-wrap {
        position: relative;
        flex: none;
    }

    .composer {
        padding: 10px 14px;
        border-top: 1px solid var(--border);
        background: var(--panel);
        display: flex;
        align-items: flex-end;
        gap: 8px;
    }

    .voice-recording-bar {
        flex: 1;
        display: flex;
        align-items: center;
        gap: 10px;
        padding: 6px 10px;
        border-radius: 8px;
        background: rgba(226, 59, 59, 0.12);
        border: 1px solid rgba(226, 59, 59, 0.35);
    }

    .rec-dot {
        color: #ff5c5c;
        font-size: 14px;
    }

    .rec-label {
        flex: 1;
        font-size: 13px;
        font-weight: 600;
    }

    .attach-btn {
        height: 38px;
        width: 38px;
        flex: none;
    }

    .gif-btn {
        height: 38px;
        padding: 0 9px;
        font-size: 11px;
        font-weight: 700;
        letter-spacing: 0.04em;
        flex: none;
    }

    .composer textarea {
        flex: 1;
        min-height: 38px;
        max-height: 130px;
        resize: vertical;
        line-height: 1.35;
    }

    .send-btn {
        height: 38px;
        flex: none;
    }

    .lightbox {
        position: fixed;
        inset: 0;
        z-index: 2000;
        background: rgba(0, 0, 0, 0.85);
        display: flex;
        flex-direction: column;
        align-items: center;
        justify-content: center;
        gap: 12px;
        padding: 24px;
        cursor: zoom-out;
    }

    .lightbox-hint {
        color: #f0f4ff;
        font-size: 12.5px;
        padding: 4px 12px;
        border-radius: 999px;
        background: rgba(255, 255, 255, 0.12);
    }

    .lightbox img,
    .lightbox video {
        max-width: 92vw;
        max-height: 80vh;
        border-radius: 10px;
        box-shadow: 0 12px 40px rgba(0, 0, 0, 0.6);
    }

    .lightbox-actions {
        display: flex;
        align-items: center;
        gap: 8px;
    }

    /* 1.5.0 parity styles */
    .chat-main.custom-theme .msg-row.outgoing .msg-bubble {
        background: var(--sig-bubble-out);
        color: var(--sig-bubble-out-text);
        border-color: var(--sig-accent);
    }

    .verified-mark {
        color: #2ecc71;
        font-weight: 700;
    }

    .verified-pill {
        font-size: 10.5px;
        font-weight: 600;
        padding: 1px 6px;
        border-radius: 999px;
        color: #2ecc71;
        background: color-mix(in srgb, #2ecc71 14%, transparent);
        border: 1px solid color-mix(in srgb, #2ecc71 38%, transparent);
        white-space: nowrap;
    }

    .mute-pill {
        font-size: 10.5px;
        padding: 1px 6px;
        border-radius: 999px;
        color: var(--muted);
        background: var(--hover);
        border: 1px solid var(--border);
        white-space: nowrap;
    }

    .req-pill {
        color: #f5a623;
        border-color: color-mix(in srgb, #f5a623 45%, transparent);
        background: color-mix(in srgb, #f5a623 12%, transparent);
    }

    .banner-pinned {
        display: flex;
        align-items: center;
        gap: 8px;
        padding: 6px 12px;
        border-bottom: 1px solid var(--border);
        background: var(--panel);
        flex: none;
    }

    .pinned-jump {
        flex: 1;
        min-width: 0;
        display: flex;
        align-items: center;
        gap: 8px;
        padding: 2px 4px;
        border: none;
        background: transparent;
        color: var(--text);
        font-size: 12.5px;
        text-align: left;
        cursor: pointer;
    }

    .pinned-jump:hover {
        color: var(--accent);
    }

    .pinned-copy {
        flex: 1;
        min-width: 0;
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
    }

    .pinned-count {
        font-size: 11px;
        color: var(--muted);
        font-weight: 600;
        flex: none;
    }

    .banner-safety,
    .banner-request {
        display: flex;
        align-items: center;
        justify-content: space-between;
        flex-wrap: wrap;
        gap: 8px;
        padding: 8px 14px;
        font-size: 12.5px;
        border-bottom: 1px solid var(--border);
        flex: none;
    }

    .banner-safety {
        background: color-mix(in srgb, #f5a623 12%, var(--panel));
        color: var(--text);
    }

    .banner-request {
        background: color-mix(in srgb, var(--accent) 10%, var(--panel));
        color: var(--text);
    }

    .banner-actions {
        display: flex;
        align-items: center;
        gap: 6px;
        flex-wrap: wrap;
    }

    .compact-btn {
        padding: 4px 10px;
        font-size: 12px;
    }

    .msg-select-cb {
        align-self: center;
        width: 16px;
        height: 16px;
        margin-right: 6px;
        accent-color: var(--accent);
        cursor: pointer;
        flex: none;
    }

    .msg-row.selected-row {
        background: color-mix(in srgb, var(--accent) 10%, transparent);
        border-radius: 10px;
    }

    .att-actions,
    .video-actions {
        display: flex;
        align-items: center;
        gap: 4px;
    }

    .video-actions {
        position: absolute;
        top: 6px;
        right: 6px;
    }

    .media-wrap {
        position: relative;
        display: inline-flex;
        max-width: 100%;
    }

    .media-overlay-actions {
        position: absolute;
        top: 6px;
        right: 6px;
        display: flex;
        gap: 4px;
        opacity: 0;
        transition: opacity 0.14s ease;
    }

    .media-wrap > .media-overlay-btn {
        position: absolute;
        top: 6px;
        right: 6px;
        opacity: 0;
        transition: opacity 0.14s ease;
    }

    .media-wrap:hover .media-overlay-actions,
    .media-wrap:focus-within .media-overlay-actions,
    .media-wrap:hover > .media-overlay-btn,
    .media-wrap:focus-within > .media-overlay-btn {
        opacity: 1;
    }

    .media-overlay-btn {
        background: rgba(15, 18, 28, 0.78);
        color: #fff;
        border: 1px solid rgba(255, 255, 255, 0.22);
        font-size: 11px;
        padding: 2px 7px;
        border-radius: 6px;
    }

    .file-card-wrap {
        display: flex;
        align-items: center;
        gap: 6px;
    }

    .poll-card {
        min-width: 220px;
        max-width: 340px;
        display: flex;
        flex-direction: column;
        gap: 8px;
    }

    .poll-question {
        font-weight: 600;
        font-size: 13.5px;
    }

    .poll-options {
        display: flex;
        flex-direction: column;
        gap: 5px;
    }

    .poll-opt {
        position: relative;
        overflow: hidden;
        display: flex;
        align-items: center;
        justify-content: space-between;
        gap: 8px;
        padding: 6px 10px;
        border-radius: 8px;
        border: 1px solid var(--border);
        background: color-mix(in srgb, var(--bg) 50%, transparent);
        color: inherit;
        font-size: 12.5px;
        text-align: left;
        cursor: pointer;
    }

    .poll-opt:disabled {
        cursor: default;
        opacity: 0.85;
    }

    .poll-opt.voted {
        border-color: var(--sig-accent, var(--accent));
        font-weight: 600;
    }

    .poll-bar {
        position: absolute;
        inset: 0 auto 0 0;
        background: color-mix(in srgb, var(--sig-accent, var(--accent)) 22%, transparent);
        pointer-events: none;
        transition: width 0.2s ease;
    }

    .poll-opt-label,
    .poll-opt-count {
        position: relative;
        z-index: 1;
    }

    .poll-opt-count {
        font-size: 11.5px;
        opacity: 0.85;
        font-variant-numeric: tabular-nums;
    }

    .poll-foot {
        display: flex;
        align-items: center;
        justify-content: space-between;
        gap: 8px;
        font-size: 11px;
        opacity: 0.82;
    }

    .poll-close-btn {
        border: 1px solid currentColor;
        border-radius: 6px;
        background: transparent;
        color: inherit;
        font-size: 11px;
        padding: 2px 7px;
        cursor: pointer;
    }

    .msg-pin {
        font-size: 10.5px;
        opacity: 0.85;
    }

    .reaction-picker-wrap {
        position: relative;
        display: flex;
        flex-direction: column;
        gap: 4px;
    }

    .reaction-emoji-popover {
        z-index: 60;
    }

    .multiselect-bar {
        display: flex;
        align-items: center;
        justify-content: space-between;
        gap: 10px;
        padding: 8px 14px;
        border-top: 1px solid var(--border);
        background: color-mix(in srgb, var(--accent) 10%, var(--panel));
        flex: none;
    }

    .multiselect-count {
        font-size: 12.5px;
        font-weight: 600;
    }

    .multiselect-actions {
        display: flex;
        align-items: center;
        gap: 6px;
        flex-wrap: wrap;
    }

    .shortcode-popover {
        position: absolute;
        left: 14px;
        bottom: calc(100% + 6px);
        z-index: 55;
        min-width: 210px;
        max-height: 220px;
        overflow-y: auto;
        padding: 4px;
        border-radius: 10px;
        border: 1px solid var(--border);
        background: var(--panel);
        box-shadow: 0 8px 24px rgba(0, 0, 0, 0.28);
        display: flex;
        flex-direction: column;
        gap: 2px;
    }

    .sc-char {
        margin-right: 6px;
        font-size: 15px;
    }

    .sc-name {
        font-size: 12px;
        color: var(--muted);
    }

    .composer-popover {
        position: absolute;
        left: 14px;
        bottom: calc(100% + 6px);
        z-index: 60;
    }

    .draft-preview-card {
        display: flex;
        align-items: flex-start;
        justify-content: space-between;
        gap: 8px;
        padding: 8px 12px;
        border-top: 1px solid var(--border);
        background: var(--bg);
        font-size: 12px;
    }

    .format-bar {
        display: flex;
        align-items: center;
        gap: 4px;
        padding: 4px 14px 0;
        border-top: 1px solid var(--border);
        background: var(--panel);
    }

    .fmt-btn {
        min-width: 24px;
        height: 22px;
        padding: 0 5px;
        border-radius: 5px;
        border: 1px solid transparent;
        background: transparent;
        color: var(--muted);
        font-size: 12px;
        cursor: pointer;
    }

    .fmt-btn.mono {
        font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
        font-size: 11px;
    }

    .fmt-btn:hover {
        background: var(--hover);
        color: var(--text);
        border-color: var(--border);
    }

    .fmt-count {
        margin-left: 6px;
        font-size: 11px;
        color: var(--accent);
        font-weight: 600;
    }

    .fmt-clear {
        border: none;
        background: transparent;
        color: var(--muted);
        font-size: 11px;
        text-decoration: underline;
        cursor: pointer;
    }
</style>
