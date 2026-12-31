<script lang="ts">
    import { onDestroy, onMount } from "svelte";
    import {
        signalDeleteFolder,
        signalReorderFolders,
        signalSaveFolder,
        type SignalChatFolder,
        type SignalThreadSummary,
    } from "./signalApi";

    interface Props {
        folders: SignalChatFolder[];
        threads: SignalThreadSummary[];
        initialFolderId?: string | "__new__" | null;
        onUpdated: (folders: SignalChatFolder[]) => void;
        onClose: () => void;
    }

    let { folders, threads, initialFolderId = null, onUpdated, onClose }: Props = $props();

    let view = $state<"list" | "edit">("list");
    let saving = $state(false);
    let errorMsg = $state<string | null>(null);
    let savedNotice = $state(false);
    let savedTimer: ReturnType<typeof setTimeout> | null = null;
    let confirmDeleteId = $state<string | null>(null);

    let editingId = $state<string | null>(null);
    let nameDraft = $state("");
    let includeAllIndividual = $state(false);
    let includeAllGroup = $state(false);
    let showOnlyUnread = $state(false);
    let showMutedChats = $state(true);
    let includedIds = $state<string[]>([]);
    let excludedIds = $state<string[]>([]);
    let includeQuery = $state("");
    let excludeQuery = $state("");

    const customFolders = $derived(folders.filter((folder) => !folder.is_all_chats));

    const eligibleThreads = $derived(
        threads.filter((thread) => !thread.is_blocked && !thread.is_archived),
    );

    const includedCandidates = $derived.by(() => {
        const q = includeQuery.trim().toLowerCase();
        return eligibleThreads.filter((thread) => {
            const coveredByType = thread.is_group ? includeAllGroup : includeAllIndividual;
            if (coveredByType && !includedIds.includes(thread.thread_id)) return false;
            if (!q) return true;
            return thread.title.toLowerCase().includes(q);
        });
    });

    const showExcludedSection = $derived(
        includeAllIndividual || includeAllGroup || excludedIds.length > 0,
    );

    const excludedCandidates = $derived.by(() => {
        const q = excludeQuery.trim().toLowerCase();
        return eligibleThreads.filter((thread) => {
            const coveredByType = thread.is_group ? includeAllGroup : includeAllIndividual;
            if (!coveredByType && !excludedIds.includes(thread.thread_id)) return false;
            if (!q) return true;
            return thread.title.toLowerCase().includes(q);
        });
    });

    function flashSaved() {
        savedNotice = true;
        if (savedTimer) clearTimeout(savedTimer);
        savedTimer = setTimeout(() => {
            savedNotice = false;
        }, 2400);
    }

    function folderSummary(folder: SignalChatFolder): string {
        const parts: string[] = [];
        if (folder.include_all_individual_chats) parts.push("All 1:1");
        if (folder.include_all_group_chats) parts.push("All groups");
        if (folder.included_thread_ids.length > 0) {
            const count = folder.included_thread_ids.length;
            parts.push(`${count} chat${count === 1 ? "" : "s"}`);
        }
        if (folder.excluded_thread_ids.length > 0) {
            parts.push(`${folder.excluded_thread_ids.length} excluded`);
        }
        if (folder.show_only_unread) parts.push("Unread only");
        if (!folder.show_muted_chats) parts.push("Hide muted");
        return parts.length > 0 ? parts.join(" · ") : "Custom folder";
    }

    function openCreateForm() {
        editingId = null;
        nameDraft = "";
        includeAllIndividual = false;
        includeAllGroup = false;
        showOnlyUnread = false;
        showMutedChats = true;
        includedIds = [];
        excludedIds = [];
        includeQuery = "";
        excludeQuery = "";
        errorMsg = null;
        confirmDeleteId = null;
        view = "edit";
    }

    function openEditForm(folder: SignalChatFolder) {
        editingId = folder.id;
        nameDraft = folder.name;
        includeAllIndividual = folder.include_all_individual_chats;
        includeAllGroup = folder.include_all_group_chats;
        showOnlyUnread = folder.show_only_unread;
        showMutedChats = folder.show_muted_chats;
        includedIds = [...folder.included_thread_ids];
        excludedIds = [...folder.excluded_thread_ids];
        includeQuery = "";
        excludeQuery = "";
        errorMsg = null;
        confirmDeleteId = null;
        view = "edit";
    }

    function toggleIncluded(threadId: string) {
        if (includedIds.includes(threadId)) {
            includedIds = includedIds.filter((id) => id !== threadId);
        } else {
            includedIds = [...includedIds, threadId];
            excludedIds = excludedIds.filter((id) => id !== threadId);
        }
    }

    function toggleExcluded(threadId: string) {
        if (excludedIds.includes(threadId)) {
            excludedIds = excludedIds.filter((id) => id !== threadId);
        } else {
            excludedIds = [...excludedIds, threadId];
            includedIds = includedIds.filter((id) => id !== threadId);
        }
    }

    async function handleSaveFolder(event: Event) {
        event.preventDefault();
        if (saving) return;
        const cleanName = nameDraft.trim();
        if (!cleanName) {
            errorMsg = "Folder name cannot be empty.";
            return;
        }
        if (!includeAllIndividual && !includeAllGroup && includedIds.length === 0) {
            errorMsg = "Select at least one chat or chat type to include in this folder.";
            return;
        }
        saving = true;
        errorMsg = null;
        try {
            const updated = await signalSaveFolder({
                id: editingId,
                name: cleanName,
                showOnlyUnread,
                showMutedChats,
                includeAllIndividualChats: includeAllIndividual,
                includeAllGroupChats: includeAllGroup,
                includedThreadIds: includedIds,
                excludedThreadIds: excludedIds,
            });
            onUpdated(updated);
            view = "list";
            flashSaved();
        } catch (err) {
            errorMsg = `${err}`;
        } finally {
            saving = false;
        }
    }

    async function handleDelete(folderId: string) {
        if (saving) return;
        if (confirmDeleteId !== folderId) {
            confirmDeleteId = folderId;
            return;
        }
        saving = true;
        errorMsg = null;
        try {
            const updated = await signalDeleteFolder(folderId);
            confirmDeleteId = null;
            onUpdated(updated);
            flashSaved();
        } catch (err) {
            errorMsg = `${err}`;
        } finally {
            saving = false;
        }
    }

    async function handleMove(index: number, delta: -1 | 1) {
        const target = index + delta;
        if (saving || target < 0 || target >= customFolders.length) return;
        const ordered = customFolders.map((folder) => folder.id);
        const [moved] = ordered.splice(index, 1);
        ordered.splice(target, 0, moved);
        saving = true;
        errorMsg = null;
        try {
            const updated = await signalReorderFolders(ordered);
            onUpdated(updated);
            flashSaved();
        } catch (err) {
            errorMsg = `${err}`;
        } finally {
            saving = false;
        }
    }

    function onWindowKeydown(event: KeyboardEvent) {
        if (event.key === "Escape") {
            event.preventDefault();
            if (view === "edit" && customFolders.length > 0 && initialFolderId === null) {
                view = "list";
                errorMsg = null;
            } else {
                onClose();
            }
        }
    }

    onMount(() => {
        if (initialFolderId === "__new__") {
            openCreateForm();
        } else if (initialFolderId) {
            const match = customFolders.find((folder) => folder.id === initialFolderId);
            if (match) {
                openEditForm(match);
            }
        }
    });

    onDestroy(() => {
        if (savedTimer) clearTimeout(savedTimer);
    });
</script>

<svelte:window onkeydown={onWindowKeydown} />

<div
    class="modal-backdrop"
    role="dialog"
    aria-modal="true"
    aria-label="Signal chat folders"
    tabindex="-1"
    onclick={(event) => event.target === event.currentTarget && onClose()}
    onkeydown={(event) => event.key === "Escape" && onClose()}
>
    <div class="modal-card">
        <div class="modal-header">
            <div class="header-left">
                <h4>
                    {#if view === "list"}
                        Chat folders
                    {:else if editingId}
                        Edit folder
                    {:else}
                        New folder
                    {/if}
                </h4>
                {#if savedNotice}
                    <span class="saved-badge">Saved</span>
                {/if}
            </div>
            <button class="icon-btn" type="button" onclick={onClose} aria-label="Close">✕</button>
        </div>

        {#if errorMsg}
            <div class="error-box">{errorMsg}</div>
        {/if}

        {#if view === "list"}
            <div class="modal-body">
                <p class="hint-text">
                    Chat folders sync end-to-end encrypted with your phone and other Signal devices.
                </p>

                {#if customFolders.length === 0}
                    <p class="muted-note">No custom chat folders yet.</p>
                {:else}
                    <div class="folder-list">
                        {#each customFolders as folder, index (folder.id)}
                            <div class="folder-row">
                                <div class="folder-info">
                                    <span class="folder-name">{folder.name}</span>
                                    <span class="folder-meta">{folderSummary(folder)}</span>
                                </div>
                                <div class="folder-actions">
                                    <button
                                        class="mini-btn"
                                        type="button"
                                        title="Move up"
                                        aria-label={`Move ${folder.name} up`}
                                        disabled={saving || index === 0}
                                        onclick={() => void handleMove(index, -1)}
                                    >
                                        ↑
                                    </button>
                                    <button
                                        class="mini-btn"
                                        type="button"
                                        title="Move down"
                                        aria-label={`Move ${folder.name} down`}
                                        disabled={saving || index === customFolders.length - 1}
                                        onclick={() => void handleMove(index, 1)}
                                    >
                                        ↓
                                    </button>
                                    <button
                                        class="mini-btn"
                                        type="button"
                                        disabled={saving}
                                        onclick={() => openEditForm(folder)}
                                    >
                                        Edit
                                    </button>
                                    <button
                                        class="ghost-danger"
                                        type="button"
                                        disabled={saving}
                                        onclick={() => void handleDelete(folder.id)}
                                    >
                                        {confirmDeleteId === folder.id ? "Confirm" : "Delete"}
                                    </button>
                                </div>
                            </div>
                        {/each}
                    </div>
                {/if}

                <div class="modal-footer split">
                    <button
                        class="primary-btn"
                        type="button"
                        disabled={saving}
                        onclick={openCreateForm}
                    >
                        + New folder
                    </button>
                    <button class="secondary-btn" type="button" onclick={onClose} disabled={saving}>
                        Close
                    </button>
                </div>
            </div>
        {:else}
            <form class="modal-body" onsubmit={handleSaveFolder}>
                <label class="field">
                    <span>Folder name</span>
                    <input
                        class="modal-input"
                        type="text"
                        bind:value={nameDraft}
                        placeholder="e.g. Work, Family, Unread"
                        maxlength="64"
                        disabled={saving}
                    />
                </label>

                <div class="section">
                    <div class="section-title">Chat types & filters</div>
                    <div class="toggle-grid">
                        <label class="toggle-row">
                            <input
                                type="checkbox"
                                bind:checked={includeAllIndividual}
                                disabled={saving}
                            />
                            <span>All 1:1 chats</span>
                        </label>
                        <label class="toggle-row">
                            <input
                                type="checkbox"
                                bind:checked={includeAllGroup}
                                disabled={saving}
                            />
                            <span>All group chats</span>
                        </label>
                        <label class="toggle-row">
                            <input
                                type="checkbox"
                                bind:checked={showOnlyUnread}
                                disabled={saving}
                            />
                            <span>Unread only</span>
                        </label>
                        <label class="toggle-row">
                            <input
                                type="checkbox"
                                bind:checked={showMutedChats}
                                disabled={saving}
                            />
                            <span>Include muted</span>
                        </label>
                    </div>
                </div>

                {#if !includeAllIndividual || !includeAllGroup || includedIds.length > 0}
                    <div class="section">
                        <div class="section-title">
                            Included chats ({includedIds.length} selected)
                        </div>
                        <input
                            class="modal-input"
                            type="search"
                            bind:value={includeQuery}
                            placeholder="Filter chats to include…"
                            disabled={saving}
                        />
                        <div class="picker-list">
                            {#if includedCandidates.length === 0}
                                <p class="muted-note compact">No additional chats match.</p>
                            {:else}
                                {#each includedCandidates as thread (thread.thread_id)}
                                    <label class="pick-row">
                                        <input
                                            type="checkbox"
                                            checked={includedIds.includes(thread.thread_id)}
                                            onchange={() => toggleIncluded(thread.thread_id)}
                                            disabled={saving}
                                        />
                                        <span class="pick-title">{thread.title}</span>
                                        {#if thread.is_group}
                                            <span class="type-pill">Group</span>
                                        {/if}
                                    </label>
                                {/each}
                            {/if}
                        </div>
                    </div>
                {/if}

                {#if showExcludedSection}
                    <div class="section">
                        <div class="section-title">
                            Excluded chats ({excludedIds.length} excluded)
                        </div>
                        <input
                            class="modal-input"
                            type="search"
                            bind:value={excludeQuery}
                            placeholder="Filter chats to exclude…"
                            disabled={saving}
                        />
                        <div class="picker-list compact">
                            {#if excludedCandidates.length === 0}
                                <p class="muted-note compact">No chats to exclude.</p>
                            {:else}
                                {#each excludedCandidates as thread (thread.thread_id)}
                                    <label class="pick-row">
                                        <input
                                            type="checkbox"
                                            checked={excludedIds.includes(thread.thread_id)}
                                            onchange={() => toggleExcluded(thread.thread_id)}
                                            disabled={saving}
                                        />
                                        <span class="pick-title">{thread.title}</span>
                                        {#if thread.is_group}
                                            <span class="type-pill">Group</span>
                                        {/if}
                                    </label>
                                {/each}
                            {/if}
                        </div>
                    </div>
                {/if}

                <div class="modal-footer split">
                    <button
                        class="secondary-btn"
                        type="button"
                        disabled={saving}
                        onclick={() => {
                            view = "list";
                            errorMsg = null;
                        }}
                    >
                        ← Folders
                    </button>
                    <div class="footer-right">
                        <button
                            class="secondary-btn"
                            type="button"
                            onclick={onClose}
                            disabled={saving}
                        >
                            Cancel
                        </button>
                        <button class="primary-btn" type="submit" disabled={saving}>
                            {saving ? "Saving…" : editingId ? "Save folder" : "Create folder"}
                        </button>
                    </div>
                </div>
            </form>
        {/if}
    </div>
</div>

<style>
    .modal-backdrop {
        position: absolute;
        inset: 0;
        background: rgba(0, 0, 0, 0.56);
        display: grid;
        place-items: center;
        padding: 16px;
        z-index: 40;
    }

    .modal-card {
        width: min(480px, 100%);
        max-height: min(640px, 92vh);
        background: var(--panel);
        border: 1px solid var(--border);
        border-radius: 12px;
        padding: 16px;
        display: flex;
        flex-direction: column;
        gap: 10px;
        overflow-y: auto;
        box-shadow: 0 12px 32px rgba(0, 0, 0, 0.35);
    }

    .modal-header {
        display: flex;
        align-items: center;
        justify-content: space-between;
        gap: 8px;
    }

    .header-left {
        display: flex;
        align-items: center;
        gap: 8px;
    }

    .modal-header h4 {
        margin: 0;
        font-size: 15px;
    }

    .saved-badge {
        font-size: 11px;
        font-weight: 600;
        padding: 2px 8px;
        border-radius: 999px;
        background: rgba(31, 143, 99, 0.2);
        color: #2ecc71;
    }

    .icon-btn {
        font-family: inherit;
        background: transparent;
        border: 1px solid var(--border);
        color: var(--text);
        border-radius: 6px;
        width: 26px;
        height: 26px;
        cursor: pointer;
    }

    .modal-body {
        display: flex;
        flex-direction: column;
        gap: 10px;
    }

    .hint-text {
        margin: 0;
        font-size: 12px;
        color: var(--muted);
    }

    .folder-list {
        border: 1px solid var(--border);
        border-radius: 8px;
        background: var(--bg);
        padding: 4px;
        display: flex;
        flex-direction: column;
        gap: 4px;
        max-height: 300px;
        overflow-y: auto;
    }

    .folder-row {
        display: flex;
        align-items: center;
        justify-content: space-between;
        gap: 8px;
        padding: 7px 9px;
        border-radius: 6px;
        background: var(--panel);
        border: 1px solid var(--border);
    }

    .folder-info {
        min-width: 0;
        display: flex;
        flex-direction: column;
        gap: 2px;
    }

    .folder-name {
        font-size: 13px;
        font-weight: 600;
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
    }

    .folder-meta {
        font-size: 11px;
        color: var(--muted);
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
    }

    .folder-actions {
        display: flex;
        align-items: center;
        gap: 4px;
        flex: none;
    }

    .mini-btn {
        background: var(--bg);
        border: 1px solid var(--border);
        color: var(--text);
        border-radius: 6px;
        padding: 3px 7px;
        font-size: 11px;
        cursor: pointer;
    }

    .mini-btn:hover:not(:disabled) {
        background: var(--hover);
    }

    .field {
        display: flex;
        flex-direction: column;
        gap: 4px;
        font-size: 12px;
        color: var(--muted);
    }

    .modal-input {
        width: 100%;
        padding: 7px 10px;
        border-radius: 8px;
        border: 1px solid var(--border);
        background: var(--bg);
        color: var(--text);
        font: inherit;
        font-size: 13px;
        box-sizing: border-box;
    }

    .section {
        display: flex;
        flex-direction: column;
        gap: 6px;
    }

    .section-title {
        font-size: 12px;
        font-weight: 600;
        color: var(--muted);
    }

    .toggle-grid {
        display: grid;
        grid-template-columns: 1fr 1fr;
        gap: 6px;
    }

    .toggle-row {
        display: flex;
        align-items: center;
        gap: 7px;
        padding: 6px 8px;
        border-radius: 8px;
        border: 1px solid var(--border);
        background: var(--bg);
        font-size: 12.5px;
        cursor: pointer;
    }

    .picker-list {
        border: 1px solid var(--border);
        border-radius: 8px;
        background: var(--bg);
        max-height: 148px;
        overflow-y: auto;
        padding: 4px;
        display: flex;
        flex-direction: column;
        gap: 2px;
    }

    .picker-list.compact {
        max-height: 112px;
    }

    .pick-row {
        display: flex;
        align-items: center;
        gap: 8px;
        padding: 5px 8px;
        border-radius: 6px;
        font-size: 13px;
        cursor: pointer;
    }

    .pick-row:hover {
        background: var(--panel);
    }

    .pick-title {
        flex: 1;
        min-width: 0;
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
    }

    .type-pill {
        font-size: 10px;
        padding: 1px 6px;
        border-radius: 999px;
        background: color-mix(in srgb, #3a76f0 18%, transparent);
        color: #4f8dff;
        flex: none;
    }

    .ghost-danger {
        background: transparent;
        border: 1px solid rgba(229, 72, 77, 0.45);
        color: #e5484d;
        border-radius: 6px;
        padding: 3px 7px;
        font-size: 11px;
        cursor: pointer;
    }

    .error-box {
        font-size: 12px;
        color: #ff6b6b;
        background: rgba(229, 72, 77, 0.12);
        border: 1px solid rgba(229, 72, 77, 0.35);
        border-radius: 8px;
        padding: 8px 10px;
    }

    .muted-note {
        margin: 12px 0;
        text-align: center;
        color: var(--muted);
        font-size: 12.5px;
    }

    .muted-note.compact {
        margin: 8px 0;
        font-size: 12px;
    }

    .modal-footer {
        display: flex;
        align-items: center;
        justify-content: flex-end;
        gap: 8px;
        margin-top: 4px;
    }

    .modal-footer.split {
        justify-content: space-between;
    }

    .footer-right {
        display: flex;
        gap: 8px;
    }

    .primary-btn,
    .secondary-btn {
        border-radius: 8px;
        padding: 7px 12px;
        font-size: 12.5px;
        font-weight: 600;
        cursor: pointer;
        border: 1px solid var(--border);
    }

    .primary-btn {
        background: #3a76f0;
        border-color: #3a76f0;
        color: #fff;
    }

    .secondary-btn {
        background: var(--bg);
        color: var(--text);
    }

    button:disabled {
        opacity: 0.55;
        cursor: not-allowed;
    }
</style>
