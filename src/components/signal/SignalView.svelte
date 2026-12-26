<script lang="ts">
    import { onDestroy, onMount, tick } from "svelte";
    import type { UnlistenFn } from "@tauri-apps/api/event";
    import { open as openFileDialog } from "@tauri-apps/plugin-dialog";
    import {
        onSignalLinkingUri,
        onSignalMessageReceived,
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
        signalSendMessage,
        signalSetUnread,
        signalStartLinking,
        signalSyncContacts,
        signalUnlink,
        type SignalAttachment,
        type SignalConnectionStatus,
        type SignalMessage,
        type SignalThreadSummary,
    } from "./signalApi";

    interface Props {
        active?: boolean;
        confirmUnlink: () => Promise<boolean>;
    }

    interface PendingAttachment {
        filePath?: string;
        fileName: string;
        contentType?: string;
        dataBase64?: string;
        previewUrl?: string;
    }

    let { active = true, confirmUnlink }: Props = $props();

    const PAGE_SIZE = 50;
    const MAX_AVATAR_CONCURRENCY = 3;
    const MAX_IMAGE_CONCURRENCY = 2;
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
    let pendingAttachment = $state<PendingAttachment | null>(null);
    let sending = $state(false);

    let avatars = $state<Record<string, string | null>>({});
    const avatarInFlight = new Set<string>();
    const avatarQueue: string[] = [];
    let avatarWorkers = 0;

    let attachmentPreviews = $state<Record<string, string>>({});
    let attachmentBusy = $state<Record<string, boolean>>({});
    const attachmentQueued = new Set<string>();
    const imageQueue: { threadId: string; timestamp: number; index: number; key: string }[] = [];
    let imageWorkers = 0;
    let lightboxUrl = $state<string | null>(null);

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

    function pumpImageQueue() {
        while (imageWorkers < MAX_IMAGE_CONCURRENCY && imageQueue.length > 0) {
            const job = imageQueue.shift();
            if (!job || job.key in attachmentPreviews) continue;
            imageWorkers += 1;
            attachmentBusy = { ...attachmentBusy, [job.key]: true };
            void signalGetAttachment(job.threadId, job.timestamp, job.index)
                .then((data) => {
                    const uri = `data:${data.content_type};base64,${data.data_base64}`;
                    attachmentPreviews = { ...attachmentPreviews, [job.key]: uri };
                })
                .catch(() => {})
                .finally(() => {
                    attachmentQueued.delete(job.key);
                    const nextBusy = { ...attachmentBusy };
                    delete nextBusy[job.key];
                    attachmentBusy = nextBusy;
                    imageWorkers -= 1;
                    pumpImageQueue();
                });
        }
    }

    function ensureImageAttachments(list: SignalMessage[]) {
        for (let i = list.length - 1; i >= 0; i--) {
            const msg = list[i];
            for (const att of msg.attachments) {
                if (!att.is_image) continue;
                const key = attachmentKey(msg.thread_id, msg.timestamp, att.index);
                if (key in attachmentPreviews || attachmentQueued.has(key)) continue;
                attachmentQueued.add(key);
                imageQueue.push({
                    threadId: msg.thread_id,
                    timestamp: msg.timestamp,
                    index: att.index,
                    key,
                });
            }
        }
        pumpImageQueue();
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
        imageQueue.length = 0;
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
            ensureImageAttachments(loaded);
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
            ensureImageAttachments(uniqueOlder);
            hasMoreMessages = older.length >= PAGE_SIZE;
        } catch (err) {
            actionError = `${err}`;
        } finally {
            loadingOlder = false;
        }
    }

    async function handlePickAttachment() {
        if (!selectedThreadId || sending) return;
        actionError = null;
        try {
            const picked = await openFileDialog({ multiple: false, directory: false });
            if (!picked || Array.isArray(picked)) return;
            const fileName = picked.split(/[\\/]/).pop() || "attachment";
            pendingAttachment = { filePath: picked, fileName };
        } catch (err) {
            actionError = `${err}`;
        }
    }

    function handleComposerPaste(event: ClipboardEvent) {
        const items = event.clipboardData?.items;
        if (!items) return;
        for (const item of items) {
            if (item.kind === "file") {
                const file = item.getAsFile();
                if (!file) continue;
                event.preventDefault();
                const reader = new FileReader();
                reader.onload = () => {
                    const result = typeof reader.result === "string" ? reader.result : "";
                    const comma = result.indexOf(",");
                    if (comma < 0) return;
                    const b64 = result.slice(comma + 1);
                    const ext = file.type.split("/")[1] || "png";
                    pendingAttachment = {
                        fileName: file.name || `pasted-image.${ext}`,
                        contentType: file.type || "image/png",
                        dataBase64: b64,
                        previewUrl: file.type.startsWith("image/") ? result : undefined,
                    };
                };
                reader.readAsDataURL(file);
                return;
            }
        }
    }

    async function openOrDownloadAttachment(msg: SignalMessage, att: SignalAttachment) {
        const key = attachmentKey(msg.thread_id, msg.timestamp, att.index);
        if (attachmentBusy[key]) return;
        actionError = null;
        attachmentBusy = { ...attachmentBusy, [key]: true };
        try {
            const data = await signalGetAttachment(msg.thread_id, msg.timestamp, att.index);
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
        const att = pendingAttachment;
        if (!threadId || (!body && !att) || sending) return;
        actionError = null;
        sending = true;
        draft = "";
        pendingAttachment = null;
        try {
            const sent = att
                ? await signalSendAttachment({
                      threadId,
                      body: body || null,
                      filePath: att.filePath ?? null,
                      fileName: att.fileName,
                      contentType: att.contentType ?? null,
                      dataBase64: att.dataBase64 ?? null,
                  })
                : await signalSendMessage(threadId, body);
            if (selectedThreadId === threadId && !messages.some((m) => m.id === sent.id)) {
                messages = [...messages, sent];
                ensureImageAttachments([sent]);
                await scrollToBottom();
            }
            const preview = sent.body || (sent.attachments[0]?.is_image ? "Photo" : "Attachment");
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
            pendingAttachment = att;
            actionError = `${err}`;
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
            imageQueue.length = 0;
            attachmentQueued.clear();
            attachmentBusy = {};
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
                        imageQueue.length = 0;
                        attachmentQueued.clear();
                        attachmentBusy = {};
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
                await onSignalMessageReceived((payload) => {
                    const { thread_id, message } = payload;
                    const isOpen = selectedThreadId === thread_id;
                    const isVisibleOpen = active && isOpen;
                    if (isOpen && !messages.some((m) => m.id === message.id)) {
                        messages = [...messages, message];
                        ensureImageAttachments([message]);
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
                    const preview =
                        message.body ||
                        (message.attachments[0]?.is_image ? "Photo" : "Attachment");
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
        imageQueue.length = 0;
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
                                                    {#if att.is_image && previewUri}
                                                        <button
                                                            class="image-preview-btn"
                                                            type="button"
                                                            onclick={() => (lightboxUrl = previewUri)}
                                                        >
                                                            <img
                                                                class="msg-image"
                                                                src={previewUri}
                                                                alt={att.file_name || "Signal image attachment"}
                                                            />
                                                        </button>
                                                    {:else}
                                                        <button
                                                            class="file-card"
                                                            type="button"
                                                            disabled={isBusy}
                                                            onclick={() => openOrDownloadAttachment(msg, att)}
                                                        >
                                                            <span class="file-icon">{att.is_image ? "🖼" : "📎"}</span>
                                                            <span class="file-meta">
                                                                <span class="file-name">{att.file_name || att.content_type}</span>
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
                                </div>
                            {/each}
                        {/if}
                    </div>

                    {#if pendingAttachment}
                        <div class="pending-attachment">
                            {#if pendingAttachment.previewUrl}
                                <img class="pending-thumb" src={pendingAttachment.previewUrl} alt="" />
                            {:else}
                                <span class="pending-icon">📎</span>
                            {/if}
                            <span class="pending-name">{pendingAttachment.fileName}</span>
                            <button
                                class="ghost-btn small"
                                type="button"
                                title="Remove attachment"
                                onclick={() => (pendingAttachment = null)}
                            >
                                ✕
                            </button>
                        </div>
                    {/if}

                    <div class="composer">
                        <button
                            class="ghost-btn attach-btn"
                            type="button"
                            title="Attach file or photo"
                            onclick={handlePickAttachment}
                            disabled={sending}
                        >
                            📎
                        </button>
                        <textarea
                            rows="1"
                            bind:value={draft}
                            placeholder="Write a message or paste an image…"
                            onkeydown={onComposerKeydown}
                            onpaste={handleComposerPaste}
                            disabled={sending}
                        ></textarea>
                        <button
                            class="primary-btn send-btn"
                            type="button"
                            onclick={handleSend}
                            disabled={sending || (!draft.trim() && !pendingAttachment)}
                        >
                            {sending ? "Sending…" : "Send"}
                        </button>
                    </div>
                {/if}
            </main>
        </div>
    {/if}

    {#if lightboxUrl}
        <div
            class="lightbox"
            role="dialog"
            aria-modal="true"
            tabindex="-1"
            onclick={() => (lightboxUrl = null)}
            onkeydown={(e) => e.key === "Escape" && (lightboxUrl = null)}
        >
            <img src={lightboxUrl} alt="Attachment preview" />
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

    .msg-bubble {
        max-width: min(560px, 78%);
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

    .msg-image {
        display: block;
        max-width: 280px;
        max-height: 260px;
        border-radius: 8px;
        object-fit: cover;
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

    .pending-attachment {
        padding: 6px 14px;
        border-top: 1px solid var(--border);
        background: var(--card);
        display: flex;
        align-items: center;
        gap: 8px;
        font-size: 12px;
    }

    .pending-thumb {
        width: 34px;
        height: 34px;
        border-radius: 6px;
        object-fit: cover;
    }

    .pending-name {
        flex: 1;
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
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

    .lightbox img {
        max-width: 92vw;
        max-height: 92vh;
        border-radius: 10px;
        box-shadow: 0 12px 40px rgba(0, 0, 0, 0.6);
    }
</style>
