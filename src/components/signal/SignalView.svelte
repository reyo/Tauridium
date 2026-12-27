<script lang="ts">
    import { onDestroy, onMount, tick } from "svelte";
    import type { UnlistenFn } from "@tauri-apps/api/event";
    import { open as openFileDialog } from "@tauri-apps/plugin-dialog";
    import SignalGifPicker from "./SignalGifPicker.svelte";
    import {
        onSignalLinkingUri,
        onSignalMessageReceived,
        onSignalReactionUpdated,
        onSignalReceiptUpdated,
        onSignalStatusChanged,
        onSignalSyncProgress,
        onSignalThreadsUpdated,
        signalGetAttachment,
        signalGetAvatar,
        signalGetMessages,
        signalGetStatus,
        signalListThreads,
        signalMarkRead,
        signalSendAttachment,
        signalSendGif,
        signalSendMessage,
        signalSendReaction,
        signalSetUnread,
        signalStartLinking,
        signalSyncContacts,
        signalUnlink,
        type SignalAttachment,
        type SignalConnectionStatus,
        type SignalGifItem,
        type SignalMessage,
        type SignalThreadSummary,
    } from "./signalApi";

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
        isVideo?: boolean;
        isGif?: boolean;
    }

    interface LightboxMedia {
        url: string;
        isVideo: boolean;
        isGif: boolean;
    }

    let { active = true, confirmUnlink }: Props = $props();

    const PAGE_SIZE = 50;
    const MAX_PENDING_ATTACHMENTS = 32;
    const MAX_AUTO_VIDEO_BYTES = 10 * 1024 * 1024;
    const MAX_AVATAR_CONCURRENCY = 3;
    const MAX_MEDIA_CONCURRENCY = 2;
    const QUICK_REACTIONS = ["👍", "❤️", "😂", "😮", "😢", "🙏", "🔥", "🎉"];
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

    let linkingUri = $state<string | null>(null);
    let linkingQrSvg = $state<string | null>(null);
    let linkingBusy = $state(false);
    let unlinkingBusy = $state(false);

    let threads = $state<SignalThreadSummary[]>([]);
    let threadsLoading = $state(false);
    let syncingContacts = $state(false);
    let filterQuery = $state("");
    let showContactsDrawer = $state(false);
    let showArchived = $state(false);
    let selectedThreadId = $state<string | null>(null);

    let messages = $state<SignalMessage[]>([]);
    let messagesLoading = $state(false);
    let loadingOlder = $state(false);
    let hasMoreMessages = $state(false);

    let draft = $state("");
    let pendingAttachments = $state<PendingAttachment[]>([]);
    let pendingSeq = 0;
    let sending = $state(false);
    let gifPickerOpen = $state(false);

    let reactionPickerMsgId = $state<string | null>(null);
    let customReactionInput = $state("");
    let reactionBusy = $state<Record<string, boolean>>({});

    let avatars = $state<Record<string, string | null>>({});
    const avatarInFlight = new Set<string>();
    const avatarQueue: string[] = [];
    let avatarWorkers = 0;

    let attachmentPreviews = $state<Record<string, string>>({});
    let attachmentBusy = $state<Record<string, boolean>>({});
    const attachmentQueued = new Set<string>();
    const mediaQueue: { threadId: string; timestamp: number; index: number; key: string }[] = [];
    const objectUrls = new Set<string>();
    let mediaWorkers = 0;
    let lightbox = $state<LightboxMedia | null>(null);

    let messageListEl = $state<HTMLDivElement | null>(null);
    const unlisteners: UnlistenFn[] = [];

    function sortThreads(list: SignalThreadSummary[]): SignalThreadSummary[] {
        return [...list].sort((a, b) => {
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

    const filteredThreads = $derived.by(() => {
        const q = filterQuery.trim().toLowerCase();
        if (!q) return threads;
        return threads.filter(
            (thread) =>
                thread.title.toLowerCase().includes(q) ||
                (thread.last_message?.toLowerCase().includes(q) ?? false),
        );
    });

    const isSearching = $derived(filterQuery.trim().length > 0);

    const pinnedThreads = $derived(
        filteredThreads.filter((t) => t.is_pinned && !t.is_archived),
    );

    const activeChats = $derived(
        filteredThreads.filter(
            (t) =>
                !t.is_pinned &&
                !t.is_archived &&
                (t.last_timestamp !== null || t.unread_count > 0 || t.marked_unread),
        ),
    );

    const contactOnlyThreads = $derived(
        filteredThreads.filter(
            (t) =>
                !t.is_pinned &&
                !t.is_archived &&
                t.last_timestamp === null &&
                t.unread_count === 0 &&
                !t.marked_unread,
        ),
    );

    const archivedThreads = $derived(filteredThreads.filter((t) => t.is_archived));

    const selectedThread = $derived(
        threads.find((thread) => thread.thread_id === selectedThreadId) ?? null,
    );

    const qrDataUri = $derived(
        linkingQrSvg ? `data:image/svg+xml;charset=utf-8,${encodeURIComponent(linkingQrSvg)}` : null,
    );

    const showChat = $derived(status === "connected" || (status === "error" && threads.length > 0));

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
        const sameDay =
            date.getFullYear() === now.getFullYear() &&
            date.getMonth() === now.getMonth() &&
            date.getDate() === now.getDate();
        return sameDay
            ? date.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })
            : date.toLocaleDateString([], { month: "short", day: "numeric" });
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
            default:
                return "";
        }
    }

    function previewLabelForMessage(msg: SignalMessage): string {
        if (msg.body) return msg.body;
        const first = msg.attachments[0];
        if (!first) return "Message";
        const extra = msg.attachments.length - 1;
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
            void signalGetAttachment(job.threadId, job.timestamp, job.index)
                .then((data) => {
                    const uri = data.content_type.toLowerCase().startsWith("video/")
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
            for (const att of msg.attachments) {
                const shouldAutoLoad =
                    att.is_image ||
                    att.is_gif ||
                    (att.is_video && (att.size === null || att.size <= MAX_AUTO_VIDEO_BYTES));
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

    async function refreshThreads() {
        threadsLoading = true;
        try {
            const loaded = await signalListThreads();
            threads = sortThreads(loaded);
            ensureAvatars(
                threads.filter(
                    (t) =>
                        !t.is_archived &&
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

    async function handleSyncContacts() {
        if (syncingContacts) return;
        syncingContacts = true;
        actionError = null;
        try {
            await signalSyncContacts();
            await refreshThreads();
        } catch (err) {
            actionError = `${err}`;
        } finally {
            syncingContacts = false;
        }
    }

    async function selectThread(threadId: string) {
        selectedThreadId = threadId;
        reactionPickerMsgId = null;
        customReactionInput = "";
        gifPickerOpen = false;
        mediaQueue.length = 0;
        attachmentQueued.clear();
        actionError = null;
        messagesLoading = true;
        hasMoreMessages = false;
        const target = threads.find((t) => t.thread_id === threadId);
        if (target) ensureAvatars([target]);
        try {
            const loaded = await signalGetMessages(threadId, PAGE_SIZE, null);
            if (selectedThreadId !== threadId) return;
            messages = loaded;
            hasMoreMessages = loaded.length >= PAGE_SIZE;
            ensureMediaAttachments(loaded);
            await scrollToBottom();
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
        try {
            await signalSetUnread(threadId, nextUnread);
            threads = threads.map((t) =>
                t.thread_id === threadId
                    ? { ...t, marked_unread: nextUnread, unread_count: nextUnread ? t.unread_count : 0 }
                    : t,
            );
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
    }

    function removePendingAttachment(id: string) {
        const target = pendingAttachments.find((att) => att.id === id);
        if (target) revokeObjectUrl(target.previewUrl);
        pendingAttachments = pendingAttachments.filter((att) => att.id !== id);
    }

    function clearPendingAttachments() {
        for (const att of pendingAttachments) {
            revokeObjectUrl(att.previewUrl);
        }
        pendingAttachments = [];
    }

    function togglePendingGif(id: string) {
        pendingAttachments = pendingAttachments.map((att) =>
            att.id === id ? { ...att, isGif: !att.isGif } : att,
        );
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
                const isGif =
                    asGif || contentType === "image/gif" || (isVideo && /gif/i.test(fileName));
                return {
                    id: `att-${++pendingSeq}`,
                    filePath,
                    fileName,
                    contentType: contentType || undefined,
                    isVideo,
                    isGif,
                };
            });
            appendPendingAttachments(nextItems);
        } catch (err) {
            actionError = `${err}`;
        }
    }

    function handleComposerPaste(event: ClipboardEvent) {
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
        actionError = null;

        for (const file of files) {
            const seq = ++pendingSeq;
            const mime = file.type || guessMimeFromFileName(file.name) || "image/png";
            const ext = mime.split("/")[1]?.split(";")[0] || "png";
            const isVideo = mime.startsWith("video/");
            const isImage = mime.startsWith("image/");
            const defaultName =
                !file.name || file.name === "image.png"
                    ? `${isVideo ? "clip" : mime === "image/gif" ? "gif" : "screenshot"}-${seq}.${ext}`
                    : file.name;
            const isGif = mime === "image/gif" || (isVideo && /gif/i.test(defaultName));
            const videoPreviewUrl = isVideo ? trackObjectUrl(URL.createObjectURL(file)) : undefined;

            const reader = new FileReader();
            reader.onload = () => {
                const result = typeof reader.result === "string" ? reader.result : "";
                const comma = result.indexOf(",");
                if (comma < 0) {
                    revokeObjectUrl(videoPreviewUrl);
                    return;
                }
                const b64 = result.slice(comma + 1);
                appendPendingAttachments([
                    {
                        id: `att-${seq}`,
                        fileName: defaultName,
                        contentType: mime,
                        dataBase64: b64,
                        previewUrl: isImage ? result : videoPreviewUrl,
                        isVideo,
                        isGif,
                    },
                ]);
            };
            reader.onerror = () => {
                revokeObjectUrl(videoPreviewUrl);
                actionError = `Unable to read pasted file "${defaultName}".`;
            };
            reader.readAsDataURL(file);
        }
    }

    async function openOrDownloadAttachment(msg: SignalMessage, att: SignalAttachment) {
        const key = attachmentKey(msg.thread_id, msg.timestamp, att.index);
        if (attachmentBusy[key]) return;
        actionError = null;
        attachmentBusy = { ...attachmentBusy, [key]: true };
        try {
            const data = await signalGetAttachment(msg.thread_id, msg.timestamp, att.index);
            if (att.is_video) {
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

    async function handleSend() {
        const threadId = selectedThreadId;
        const body = draft.trim();
        const staged = [...pendingAttachments];
        if (!threadId || (!body && staged.length === 0) || sending) return;
        actionError = null;
        sending = true;
        draft = "";
        pendingAttachments = [];
        try {
            const sent =
                staged.length > 0
                    ? await signalSendAttachment({
                          threadId,
                          body: body || null,
                          attachments: staged.map((att) => ({
                              filePath: att.filePath ?? null,
                              fileName: att.fileName,
                              contentType: att.contentType ?? null,
                              dataBase64: att.dataBase64 ?? null,
                              isGif: !!att.isGif,
                          })),
                      })
                    : await signalSendMessage(threadId, body);
            if (staged.length > 0) {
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
            draft = body;
            pendingAttachments = staged;
            actionError = `${err}`;
        } finally {
            sending = false;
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
        }
    }

    function onComposerKeydown(event: KeyboardEvent) {
        if (event.key === "Enter" && !event.shiftKey) {
            event.preventDefault();
            void handleSend();
        }
    }

    async function handleUnlink() {
        if (unlinkingBusy) return;
        const confirmed = await confirmUnlink();
        if (!confirmed) return;
        unlinkingBusy = true;
        actionError = null;
        try {
            await signalUnlink();
            avatarQueue.length = 0;
            avatarInFlight.clear();
            mediaQueue.length = 0;
            attachmentQueued.clear();
            attachmentBusy = {};
            clearPendingAttachments();
            revokeAllObjectUrls();
            draft = "";
            gifPickerOpen = false;
            reactionPickerMsgId = null;
            customReactionInput = "";
            threads = [];
            messages = [];
            avatars = {};
            attachmentPreviews = {};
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
                    } else if (payload.status === "unlinked") {
                        avatarQueue.length = 0;
                        avatarInFlight.clear();
                        mediaQueue.length = 0;
                        attachmentQueued.clear();
                        attachmentBusy = {};
                        clearPendingAttachments();
                        revokeAllObjectUrls();
                        gifPickerOpen = false;
                        threads = [];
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
                await onSignalSyncProgress((payload) => {
                    if (payload.stage === "idle") {
                        syncBanner = null;
                    } else if (payload.stage === "complete") {
                        syncBanner = payload.detail;
                        void refreshThreads();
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
                await onSignalMessageReceived((payload) => {
                    const { thread_id, message } = payload;
                    const isOpen = selectedThreadId === thread_id;
                    const isVisibleOpen = active && isOpen;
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
                await refreshThreads();
            }
        } catch (err) {
            actionError = `${err}`;
        }
    });

    onDestroy(() => {
        avatarQueue.length = 0;
        mediaQueue.length = 0;
        revokeAllObjectUrls();
        for (const unlisten of unlisteners) {
            unlisten();
        }
    });
</script>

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
                    {#if thread.is_group}
                        <span class="group-pill">Group</span>
                    {/if}
                </span>
                <span class="thread-time">{formatTime(thread.last_timestamp)}</span>
            </div>
            <div class="thread-foot">
                <span class="thread-preview">{thread.last_message ?? "Start conversation"}</span>
                {#if thread.unread_count > 0}
                    <span class="thread-unread">
                        {thread.unread_count > 99 ? "99+" : thread.unread_count}
                    </span>
                {:else if thread.marked_unread}
                    <span class="unread-dot" title="Marked unread"></span>
                {/if}
            </div>
        </div>
    </button>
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
                        class="search-input"
                        type="search"
                        bind:value={filterQuery}
                        placeholder="Search chats & contacts…"
                        aria-label="Search Signal conversations and contacts"
                    />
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
                </div>

                <div class="thread-list" role="listbox" aria-label="Signal conversations">
                    {#if threadsLoading && threads.length === 0}
                        <p class="empty-note">Loading conversations…</p>
                    {:else if filteredThreads.length === 0}
                        <p class="empty-note">No matching conversations or contacts.</p>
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
                    {/if}
                </div>
            </aside>

            <main class="chat-main">
                <header class="chat-header">
                    <div class="header-copy">
                        {#if selectedThread}
                            {@render avatarBadge(selectedThread, true)}
                        {/if}
                        <h3>{selectedThread ? selectedThread.title : "Signal"}</h3>
                        {#if status === "error"}
                            <span class="status-warn" title={statusError ?? "Reconnecting"}>Reconnecting…</span>
                        {/if}
                    </div>
                    <div class="header-actions">
                        {#if selectedThread}
                            <button
                                class="secondary-btn compact"
                                type="button"
                                onclick={toggleSelectedUnread}
                                title="Toggle unread status"
                            >
                                {selectedThread.marked_unread || selectedThread.unread_count > 0
                                    ? "Mark read"
                                    : "Mark unread"}
                            </button>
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

                {#if syncBanner}
                    <div class="banner-info">{syncBanner}</div>
                {/if}
                {#if actionError}
                    <div class="banner-error">{actionError}</div>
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
                            {#each messages as msg (msg.id)}
                                <div class="msg-row" class:outgoing={msg.is_outgoing}>
                                    <div class="msg-col">
                                        <div class="msg-line">
                                            {#if msg.is_outgoing}
                                                <button
                                                    class="react-trigger"
                                                    class:open={reactionPickerMsgId === msg.id}
                                                    type="button"
                                                    title="Add reaction"
                                                    aria-label="Add reaction"
                                                    disabled={!!reactionBusy[msg.id]}
                                                    onclick={() => {
                                                        reactionPickerMsgId =
                                                            reactionPickerMsgId === msg.id ? null : msg.id;
                                                        customReactionInput = "";
                                                    }}
                                                >
                                                    ☺
                                                </button>
                                            {/if}
                                            <div class="msg-bubble">
                                                {#if !msg.is_outgoing && (selectedThread.is_group || msg.sender_name !== selectedThread.title)}
                                                    <div class="msg-sender">{msg.sender_name}</div>
                                                {/if}

                                                {#if msg.attachments.length > 0}
                                                    <div class="msg-attachments">
                                                        {#each msg.attachments as att (att.index)}
                                                            {@const previewKey = attachmentKey(msg.thread_id, msg.timestamp, att.index)}
                                                            {@const previewUri = attachmentPreviews[previewKey]}
                                                            {@const isBusy = !!attachmentBusy[previewKey]}
                                                            {#if att.is_video && previewUri}
                                                                {#if att.is_gif}
                                                                    <button
                                                                        class="image-preview-btn media-frame"
                                                                        type="button"
                                                                        onclick={() =>
                                                                            (lightbox = {
                                                                                url: previewUri,
                                                                                isVideo: true,
                                                                                isGif: true,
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
                                                                        <button
                                                                            class="ghost-btn small video-dl-btn"
                                                                            type="button"
                                                                            title="Download video"
                                                                            onclick={() => downloadAttachmentFile(msg, att)}
                                                                        >
                                                                            ↓
                                                                        </button>
                                                                    </div>
                                                                {/if}
                                                            {:else if att.is_image && previewUri}
                                                                <button
                                                                    class="image-preview-btn media-frame"
                                                                    type="button"
                                                                    onclick={() =>
                                                                        (lightbox = {
                                                                            url: previewUri,
                                                                            isVideo: false,
                                                                            isGif: att.is_gif,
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
                                                            {:else}
                                                                <button
                                                                    class="file-card"
                                                                    type="button"
                                                                    disabled={isBusy}
                                                                    onclick={() => openOrDownloadAttachment(msg, att)}
                                                                >
                                                                    <span class="file-icon">
                                                                        {att.is_gif || att.is_video
                                                                            ? "🎞"
                                                                            : att.is_image
                                                                              ? "🖼"
                                                                              : "📎"}
                                                                    </span>
                                                                    <span class="file-meta">
                                                                        <span class="file-name">
                                                                            {att.file_name ||
                                                                                (att.is_gif ? "GIF" : att.content_type)}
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
                                                            {/if}
                                                        {/each}
                                                    </div>
                                                {/if}

                                                {#if msg.body}
                                                    <div class="msg-body">{msg.body}</div>
                                                {/if}

                                                <div class="msg-meta">
                                                    <span class="msg-time">{formatTime(msg.timestamp)}</span>
                                                    {#if msg.is_outgoing}
                                                        <span
                                                            class="msg-receipt"
                                                            class:read={msg.delivery_status === "read"}
                                                            title={msg.delivery_status}
                                                        >
                                                            {#if msg.delivery_status === "read"}
                                                                ✓✓
                                                            {:else if msg.delivery_status === "delivered"}
                                                                ✓✓
                                                            {:else}
                                                                ✓
                                                            {/if}
                                                        </span>
                                                    {/if}
                                                </div>
                                            </div>
                                            {#if !msg.is_outgoing}
                                                <button
                                                    class="react-trigger"
                                                    class:open={reactionPickerMsgId === msg.id}
                                                    type="button"
                                                    title="Add reaction"
                                                    aria-label="Add reaction"
                                                    disabled={!!reactionBusy[msg.id]}
                                                    onclick={() => {
                                                        reactionPickerMsgId =
                                                            reactionPickerMsgId === msg.id ? null : msg.id;
                                                        customReactionInput = "";
                                                    }}
                                                >
                                                    ☺
                                                </button>
                                            {/if}
                                        </div>

                                        {#if reactionPickerMsgId === msg.id}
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
                                                        }
                                                    }}
                                                />
                                            </div>
                                        {/if}

                                        {#if msg.reactions && msg.reactions.length > 0}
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

                    <div class="composer-wrap">
                        {#if gifPickerOpen}
                            <SignalGifPicker
                                disabled={sending}
                                onSelect={handleSendGif}
                                onPickLocalFile={() => void handlePickAttachment(true)}
                                onClose={() => (gifPickerOpen = false)}
                            />
                        {/if}

                        {#if pendingAttachments.length > 0}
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
                                                <span class="pending-icon">{att.isGif || att.isVideo ? "🎞" : "📎"}</span>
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

                        <div class="composer">
                            <button
                                class="ghost-btn attach-btn"
                                type="button"
                                title="Attach files, photos, or videos (multi-select supported)"
                                onclick={() => handlePickAttachment(false)}
                                disabled={sending}
                            >
                                📎
                            </button>
                            <button
                                class="ghost-btn gif-btn"
                                class:active={gifPickerOpen}
                                type="button"
                                title="Browse and send GIFs (KLIPY / GIPHY)"
                                aria-expanded={gifPickerOpen}
                                onclick={() => (gifPickerOpen = !gifPickerOpen)}
                                disabled={sending}
                            >
                                GIF
                            </button>
                            <textarea
                                rows="1"
                                bind:value={draft}
                                placeholder="Write a message or paste screenshots / GIFs…"
                                onkeydown={onComposerKeydown}
                                onpaste={handleComposerPaste}
                                disabled={sending}
                            ></textarea>
                            <button
                                class="primary-btn send-btn"
                                type="button"
                                onclick={handleSend}
                                disabled={sending || (!draft.trim() && pendingAttachments.length === 0)}
                            >
                                {sending ? "Sending…" : "Send"}
                            </button>
                        </div>
                    </div>
                {/if}
            </main>
        </div>
    {/if}

    {#if lightbox}
        <div
            class="lightbox"
            role="dialog"
            aria-modal="true"
            tabindex="-1"
            onclick={() => (lightbox = null)}
            onkeydown={(e) => e.key === "Escape" && (lightbox = null)}
        >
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
        padding: 6px 10px;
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
        grid-template-columns: 290px 1fr;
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

    .thread-list {
        flex: 1;
        min-height: 0;
        overflow-y: auto;
        padding: 6px;
        display: flex;
        flex-direction: column;
        gap: 2px;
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
        gap: 5px;
    }

    .thread-row.unread .thread-title {
        font-weight: 700;
    }

    .title-text {
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
    }

    .pin-mark {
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

    .unread-dot {
        flex: none;
        width: 10px;
        height: 10px;
        border-radius: 50%;
        background: #3a76f0;
    }

    .chat-main {
        display: flex;
        flex-direction: column;
        min-height: 0;
        min-width: 0;
        background: var(--bg);
    }

    .chat-header {
        padding: 10px 16px;
        border-bottom: 1px solid var(--border);
        background: var(--panel);
        display: flex;
        align-items: center;
        justify-content: space-between;
        gap: 12px;
    }

    .header-copy {
        display: flex;
        align-items: center;
        gap: 10px;
        min-width: 0;
    }

    .header-actions {
        display: flex;
        align-items: center;
        gap: 8px;
        flex: none;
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

    .older-btn {
        align-self: center;
        margin-bottom: 6px;
        font-size: 12px;
    }

    .msg-row {
        display: flex;
        justify-content: flex-start;
    }

    .msg-row.outgoing {
        justify-content: flex-end;
    }

    .msg-col {
        display: flex;
        flex-direction: column;
        align-items: flex-start;
        max-width: min(580px, 84%);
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
        gap: 4px;
    }

    .msg-row.outgoing .msg-bubble {
        background: color-mix(in srgb, var(--accent) 22%, var(--card));
        border-color: color-mix(in srgb, var(--accent) 45%, var(--border));
    }

    .react-trigger {
        flex: none;
        width: 26px;
        height: 26px;
        padding: 0;
        border: 1px solid var(--border);
        border-radius: 999px;
        background: var(--panel);
        color: var(--muted);
        font-size: 14px;
        line-height: 1;
        cursor: pointer;
        opacity: 0;
        transition: opacity 0.12s ease, background 0.12s ease, color 0.12s ease;
    }

    .msg-row:hover .react-trigger,
    .msg-row:focus-within .react-trigger,
    .react-trigger.open {
        opacity: 1;
    }

    .react-trigger:hover,
    .react-trigger.open {
        background: var(--hover);
        color: var(--text);
        border-color: var(--border2);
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

    .msg-body {
        font-size: 13.5px;
        line-height: 1.4;
        white-space: pre-wrap;
        overflow-wrap: anywhere;
    }

    .msg-meta {
        align-self: flex-end;
        display: flex;
        align-items: center;
        gap: 4px;
    }

    .msg-time {
        font-size: 10px;
        color: var(--muted2);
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

    .pending-strip {
        padding: 7px 14px;
        border-top: 1px solid var(--border);
        background: var(--card);
        display: flex;
        align-items: flex-start;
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
        padding: 1px 5px;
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
        background: rgba(0, 0, 0, 0.82);
        display: grid;
        place-items: center;
        padding: 24px;
        cursor: zoom-out;
    }

    .lightbox img,
    .lightbox video {
        max-width: 92vw;
        max-height: 92vh;
        border-radius: 10px;
        box-shadow: 0 12px 40px rgba(0, 0, 0, 0.6);
    }
</style>
