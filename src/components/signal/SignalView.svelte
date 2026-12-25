<script lang="ts">
    import { onDestroy, onMount, tick } from "svelte";
    import type { UnlistenFn } from "@tauri-apps/api/event";
    import {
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
        type SignalConnectionStatus,
        type SignalMessage,
        type SignalThreadSummary,
    } from "./signalApi";

    interface Props {
        confirmUnlink: () => Promise<boolean>;
    }

    let { confirmUnlink }: Props = $props();

    const PAGE_SIZE = 50;

    let status = $state<SignalConnectionStatus>("unlinked");
    let deviceName = $state("Tauridium");
    let statusError = $state<string | null>(null);
    let actionError = $state<string | null>(null);

    let linkingUri = $state<string | null>(null);
    let linkingQrSvg = $state<string | null>(null);
    let linkingBusy = $state(false);
    let unlinkingBusy = $state(false);

    let threads = $state<SignalThreadSummary[]>([]);
    let threadsLoading = $state(false);
    let filterQuery = $state("");
    let selectedThreadId = $state<string | null>(null);

    let messages = $state<SignalMessage[]>([]);
    let messagesLoading = $state(false);
    let loadingOlder = $state(false);
    let hasMoreMessages = $state(false);

    let draft = $state("");
    let sending = $state(false);

    let messageListEl = $state<HTMLDivElement | null>(null);
    const unlisteners: UnlistenFn[] = [];

    const filteredThreads = $derived.by(() => {
        const q = filterQuery.trim().toLowerCase();
        if (!q) return threads;
        return threads.filter(
            (thread) =>
                thread.title.toLowerCase().includes(q) ||
                (thread.last_message?.toLowerCase().includes(q) ?? false),
        );
    });

    const selectedThread = $derived(
        threads.find((thread) => thread.thread_id === selectedThreadId) ?? null,
    );

    const qrDataUri = $derived(
        linkingQrSvg ? `data:image/svg+xml;charset=utf-8,${encodeURIComponent(linkingQrSvg)}` : null,
    );

    const showChat = $derived(status === "connected" || (status === "error" && threads.length > 0));

    function sortThreads(list: SignalThreadSummary[]): SignalThreadSummary[] {
        return [...list].sort((a, b) => {
            const tsDiff = (b.last_timestamp ?? 0) - (a.last_timestamp ?? 0);
            if (tsDiff !== 0) return tsDiff;
            return a.title.localeCompare(b.title);
        });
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

    async function selectThread(threadId: string) {
        selectedThreadId = threadId;
        actionError = null;
        messagesLoading = true;
        hasMoreMessages = false;
        try {
            const loaded = await signalGetMessages(threadId, PAGE_SIZE, null);
            if (selectedThreadId !== threadId) return;
            messages = loaded;
            hasMoreMessages = loaded.length >= PAGE_SIZE;
            await scrollToBottom();
            await signalMarkRead(threadId);
            threads = threads.map((t) =>
                t.thread_id === threadId ? { ...t, unread_count: 0 } : t,
            );
        } catch (err) {
            actionError = `${err}`;
        } finally {
            if (selectedThreadId === threadId) messagesLoading = false;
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
            hasMoreMessages = older.length >= PAGE_SIZE;
        } catch (err) {
            actionError = `${err}`;
        } finally {
            loadingOlder = false;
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
        if (!threadId || !body || sending) return;
        actionError = null;
        sending = true;
        draft = "";
        try {
            const sent = await signalSendMessage(threadId, body);
            if (selectedThreadId === threadId && !messages.some((m) => m.id === sent.id)) {
                messages = [...messages, sent];
                await scrollToBottom();
            }
            threads = sortThreads(
                threads.map((t) =>
                    t.thread_id === threadId
                        ? { ...t, last_message: sent.body, last_timestamp: sent.timestamp }
                        : t,
                ),
            );
        } catch (err) {
            draft = body;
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
            threads = [];
            messages = [];
            selectedThreadId = null;
            linkingUri = null;
            linkingQrSvg = null;
            status = "unlinked";
            statusError = null;
        } catch (err) {
            actionError = `${err}`;
        } finally {
            unlinkingBusy = false;
        }
    }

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
                        threads = [];
                        messages = [];
                        selectedThreadId = null;
                    }
                }),
            );
            unlisteners.push(
                await onSignalMessageReceived((payload) => {
                    const { thread_id, message } = payload;
                    const isOpen = selectedThreadId === thread_id;
                    if (isOpen && !messages.some((m) => m.id === message.id)) {
                        messages = [...messages, message];
                        void scrollToBottom();
                        if (!message.is_outgoing) {
                            void signalMarkRead(thread_id);
                        }
                    }

                    const exists = threads.some((t) => t.thread_id === thread_id);
                    if (!exists) {
                        void refreshThreads();
                        return;
                    }
                    threads = sortThreads(
                        threads.map((t) => {
                            if (t.thread_id !== thread_id) return t;
                            const nextUnread =
                                !message.is_outgoing && !isOpen
                                    ? t.unread_count + 1
                                    : isOpen
                                      ? 0
                                      : t.unread_count;
                            return {
                                ...t,
                                last_message: message.body,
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
        for (const unlisten of unlisteners) {
            unlisten();
        }
    });
</script>

<div class="signal-root">
    {#if !showChat}
        <div class="link-stage">
            <div class="link-card">
                <div class="link-badge" aria-hidden="true">S</div>
                <h2>Signal</h2>
                <p class="link-subtitle">
                    Link Tauridium as a secondary Signal device. Messages stay end-to-end encrypted and stored locally.
                </p>

                {#if status === "linking" && linkingUri}
                    <div class="qr-box">
                        {#if qrDataUri}
                            <img class="qr-image" src={qrDataUri} alt="Signal device linking QR code" />
                        {/if}
                        <p class="qr-hint">
                            Open Signal on your phone → <strong>Settings</strong> → <strong>Linked Devices</strong> → <strong>Link New Device</strong> and scan this code.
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
                        placeholder="Filter chats…"
                        aria-label="Filter Signal conversations"
                    />
                    <button
                        class="ghost-btn"
                        type="button"
                        title="Refresh conversations"
                        onclick={refreshThreads}
                        disabled={threadsLoading}
                    >
                        ↻
                    </button>
                </div>

                <div class="thread-list" role="listbox" aria-label="Signal conversations">
                    {#if threadsLoading && threads.length === 0}
                        <p class="empty-note">Loading conversations…</p>
                    {:else if filteredThreads.length === 0}
                        <p class="empty-note">No conversations yet.</p>
                    {:else}
                        {#each filteredThreads as thread (thread.thread_id)}
                            <button
                                class="thread-row"
                                class:selected={thread.thread_id === selectedThreadId}
                                type="button"
                                role="option"
                                aria-selected={thread.thread_id === selectedThreadId}
                                onclick={() => selectThread(thread.thread_id)}
                            >
                                <div class="thread-head">
                                    <span class="thread-title">
                                        {thread.title}
                                        {#if thread.is_group}
                                            <span class="group-pill">Group</span>
                                        {/if}
                                    </span>
                                    <span class="thread-time">{formatTime(thread.last_timestamp)}</span>
                                </div>
                                <div class="thread-foot">
                                    <span class="thread-preview">{thread.last_message ?? "No messages"}</span>
                                    {#if thread.unread_count > 0}
                                        <span class="thread-unread">
                                            {thread.unread_count > 99 ? "99+" : thread.unread_count}
                                        </span>
                                    {/if}
                                </div>
                            </button>
                        {/each}
                    {/if}
                </div>
            </aside>

            <main class="chat-main">
                <header class="chat-header">
                    <div class="header-copy">
                        <h3>{selectedThread ? selectedThread.title : "Signal"}</h3>
                        {#if status === "error"}
                            <span class="status-warn" title={statusError ?? "Reconnecting"}>Reconnecting…</span>
                        {/if}
                    </div>
                    <button
                        class="danger-btn"
                        type="button"
                        onclick={handleUnlink}
                        disabled={unlinkingBusy}
                    >
                        {unlinkingBusy ? "Unlinking…" : "Unlink"}
                    </button>
                </header>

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
                                        <div class="msg-body">{msg.body}</div>
                                        <div class="msg-time">{formatTime(msg.timestamp)}</div>
                                    </div>
                                </div>
                            {/each}
                        {/if}
                    </div>

                    <div class="composer">
                        <textarea
                            rows="1"
                            bind:value={draft}
                            placeholder="Write a message…"
                            onkeydown={onComposerKeydown}
                            disabled={sending}
                        ></textarea>
                        <button
                            class="primary-btn send-btn"
                            type="button"
                            onclick={handleSend}
                            disabled={sending || !draft.trim()}
                        >
                            {sending ? "Sending…" : "Send"}
                        </button>
                    </div>
                {/if}
            </main>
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
    }

    .ghost-btn:hover:not(:disabled) {
        background: var(--hover);
        color: var(--text);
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
        grid-template-columns: 270px 1fr;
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

    .thread-row {
        width: 100%;
        padding: 9px 10px;
        border: none;
        border-radius: 8px;
        background: transparent;
        color: var(--text);
        text-align: left;
        cursor: pointer;
        display: flex;
        flex-direction: column;
        gap: 4px;
    }

    .thread-row:hover {
        background: var(--hover);
    }

    .thread-row.selected {
        background: color-mix(in srgb, var(--accent) 18%, var(--hover));
        outline: 1px solid color-mix(in srgb, var(--accent) 55%, var(--border2));
    }

    .thread-head,
    .thread-foot {
        display: flex;
        align-items: center;
        justify-content: space-between;
        gap: 8px;
        min-width: 0;
    }

    .thread-title {
        font-size: 13px;
        font-weight: 600;
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
        display: flex;
        align-items: center;
        gap: 5px;
    }

    .group-pill {
        font-size: 10px;
        font-weight: 600;
        padding: 1px 5px;
        border-radius: 4px;
        background: var(--border);
        color: var(--muted);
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

    .thread-unread {
        flex: none;
        min-width: 18px;
        height: 18px;
        padding: 0 5px;
        border-radius: 9px;
        background: #e23b3b;
        color: #fff;
        font-size: 11px;
        font-weight: 700;
        display: inline-flex;
        align-items: center;
        justify-content: center;
    }

    .chat-main {
        display: flex;
        flex-direction: column;
        min-height: 0;
        min-width: 0;
        background: var(--bg);
    }

    .chat-header {
        padding: 12px 16px;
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
        gap: 3px;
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

    .msg-body {
        font-size: 13.5px;
        line-height: 1.4;
        white-space: pre-wrap;
        overflow-wrap: anywhere;
    }

    .msg-time {
        align-self: flex-end;
        font-size: 10px;
        color: var(--muted2);
    }

    .composer {
        padding: 10px 14px;
        border-top: 1px solid var(--border);
        background: var(--panel);
        display: flex;
        align-items: flex-end;
        gap: 8px;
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
</style>
