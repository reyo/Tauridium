<script lang="ts">
    import { onDestroy, onMount } from "svelte";
    import { open as openDialog } from "@tauri-apps/plugin-dialog";
    import {
        signalCreateGroup,
        signalGetGroupInfo,
        signalLeaveGroup,
        signalSetExpireTimer,
        signalUpdateGroup,
        type SignalGroupInfo,
        type SignalThreadSummary,
    } from "./signalApi";

    interface Props {
        mode: "create" | "manage";
        threadId?: string | null;
        contacts: SignalThreadSummary[];
        onCreated?: (thread: SignalThreadSummary) => void | Promise<void>;
        onUpdated?: (info: SignalGroupInfo) => void | Promise<void>;
        onLeft?: (threadId: string) => void | Promise<void>;
        onClose: () => void;
    }

    const EXPIRE_OPTIONS = [
        { label: "Off", seconds: 0 },
        { label: "30 seconds", seconds: 30 },
        { label: "5 minutes", seconds: 300 },
        { label: "1 hour", seconds: 3600 },
        { label: "8 hours", seconds: 28800 },
        { label: "1 day", seconds: 86400 },
        { label: "1 week", seconds: 604800 },
        { label: "4 weeks", seconds: 2419200 },
    ];

    let { mode, threadId = null, contacts, onCreated, onUpdated, onLeft, onClose }: Props = $props();

    let loading = $state(false);
    let saving = $state(false);
    let errorMsg = $state<string | null>(null);
    let savedNotice = $state(false);
    let savedTimer: ReturnType<typeof setTimeout> | null = null;

    let groupInfo = $state<SignalGroupInfo | null>(null);
    let titleDraft = $state("");
    let descriptionDraft = $state("");
    let expireSeconds = $state(0);
    let inviteLinkMode = $state<"off" | "on" | "admin_approval">("off");
    let attributesAccess = $state<"member" | "admin">("member");
    let membersAccess = $state<"member" | "admin">("member");
    let announcementsOnly = $state(false);
    let copiedLink = $state(false);
    let contactFilter = $state("");
    let selectedAddIds = $state<string[]>([]);
    let confirmLeave = $state(false);

    const existingMemberIds = $derived(new Set((groupInfo?.members ?? []).map((m) => m.id)));

    const pickableContacts = $derived.by(() => {
        const q = contactFilter.trim().toLowerCase();
        return contacts.filter((c) => {
            if (c.is_group || c.is_note_to_self || c.is_blocked) return false;
            const rawId = c.thread_id.replace(/^contact:/, "");
            if (mode === "manage" && existingMemberIds.has(rawId)) return false;
            if (!q) return true;
            return c.title.toLowerCase().includes(q);
        });
    });

    function flashSaved() {
        savedNotice = true;
        if (savedTimer) clearTimeout(savedTimer);
        savedTimer = setTimeout(() => {
            savedNotice = false;
        }, 2400);
    }

    function hydrateInfo(info: SignalGroupInfo) {
        groupInfo = info;
        titleDraft = info.title;
        descriptionDraft = info.description ?? "";
        expireSeconds = info.expire_timer;
        inviteLinkMode =
            info.invite_link_mode === "on" || info.invite_link_mode === "admin_approval"
                ? info.invite_link_mode
                : "off";
        attributesAccess = info.attributes_access === "admin" ? "admin" : "member";
        membersAccess = info.members_access === "admin" ? "admin" : "member";
        announcementsOnly = info.announcements_only;
    }

    function toggleContact(threadIdVal: string) {
        if (selectedAddIds.includes(threadIdVal)) {
            selectedAddIds = selectedAddIds.filter((id) => id !== threadIdVal);
        } else {
            selectedAddIds = [...selectedAddIds, threadIdVal];
        }
    }

    async function loadGroup() {
        if (mode !== "manage" || !threadId) return;
        loading = true;
        errorMsg = null;
        try {
            hydrateInfo(await signalGetGroupInfo(threadId));
        } catch (err) {
            errorMsg = `${err}`;
        } finally {
            loading = false;
        }
    }

    async function handleCreate(event: Event) {
        event.preventDefault();
        const title = titleDraft.trim();
        if (!title || selectedAddIds.length === 0 || saving) return;
        saving = true;
        errorMsg = null;
        try {
            const created = await signalCreateGroup(title, selectedAddIds);
            await onCreated?.(created);
            onClose();
        } catch (err) {
            errorMsg = `${err}`;
        } finally {
            saving = false;
        }
    }

    async function handleSaveManage(event: Event) {
        event.preventDefault();
        if (!threadId || !groupInfo || saving) return;
        const nextTitle = titleDraft.trim();
        if (!nextTitle) {
            errorMsg = "Group name cannot be empty.";
            return;
        }
        saving = true;
        errorMsg = null;
        try {
            let updated = groupInfo;
            const titleChanged = nextTitle !== groupInfo.title;
            const descChanged = descriptionDraft.trim() !== (groupInfo.description ?? "");
            const inviteChanged = inviteLinkMode !== groupInfo.invite_link_mode;
            const attrChanged = attributesAccess !== groupInfo.attributes_access;
            const memChanged = membersAccess !== groupInfo.members_access;
            const annChanged = announcementsOnly !== groupInfo.announcements_only;
            if (
                titleChanged ||
                descChanged ||
                selectedAddIds.length > 0 ||
                inviteChanged ||
                attrChanged ||
                memChanged ||
                annChanged
            ) {
                updated = await signalUpdateGroup({
                    threadId,
                    title: titleChanged ? nextTitle : null,
                    description: descChanged ? descriptionDraft.trim() : null,
                    addMemberIds: selectedAddIds,
                    inviteLinkMode: inviteChanged ? inviteLinkMode : null,
                    attributesAccess: attrChanged ? attributesAccess : null,
                    membersAccess: memChanged ? membersAccess : null,
                    announcementsOnly: annChanged ? announcementsOnly : null,
                });
                selectedAddIds = [];
            }
            if (expireSeconds !== updated.expire_timer) {
                const applied = await signalSetExpireTimer(threadId, expireSeconds);
                updated = { ...updated, expire_timer: applied };
            }
            hydrateInfo(updated);
            await onUpdated?.(updated);
            flashSaved();
        } catch (err) {
            errorMsg = `${err}`;
        } finally {
            saving = false;
        }
    }

    async function handleUploadAvatar() {
        if (!threadId || saving) return;
        try {
            const picked = await openDialog({
                multiple: false,
                filters: [{ name: "Images", extensions: ["png", "jpg", "jpeg", "webp"] }],
            });
            if (typeof picked !== "string" || !picked) return;
            saving = true;
            errorMsg = null;
            const updated = await signalUpdateGroup({ threadId, avatarFilePath: picked });
            hydrateInfo(updated);
            await onUpdated?.(updated);
            flashSaved();
        } catch (err) {
            errorMsg = `${err}`;
        } finally {
            saving = false;
        }
    }

    async function handleClearAvatar() {
        if (!threadId || saving) return;
        saving = true;
        errorMsg = null;
        try {
            const updated = await signalUpdateGroup({ threadId, clearAvatar: true });
            hydrateInfo(updated);
            await onUpdated?.(updated);
            flashSaved();
        } catch (err) {
            errorMsg = `${err}`;
        } finally {
            saving = false;
        }
    }

    async function handleResetInviteLink() {
        if (!threadId || saving) return;
        saving = true;
        errorMsg = null;
        try {
            const updated = await signalUpdateGroup({ threadId, resetInviteLink: true });
            hydrateInfo(updated);
            await onUpdated?.(updated);
            flashSaved();
        } catch (err) {
            errorMsg = `${err}`;
        } finally {
            saving = false;
        }
    }

    async function handleCopyInviteLink() {
        if (!groupInfo?.invite_link_url) return;
        try {
            await navigator.clipboard.writeText(groupInfo.invite_link_url);
            copiedLink = true;
            setTimeout(() => (copiedLink = false), 1600);
        } catch {
            errorMsg = "Could not copy invite link.";
        }
    }

    async function handleToggleRole(memberId: string, currentRole: string) {
        if (!threadId || saving) return;
        saving = true;
        errorMsg = null;
        try {
            const nextRole = currentRole === "admin" ? "member" : "admin";
            const updated = await signalUpdateGroup({
                threadId,
                roleChanges: [{ memberId, role: nextRole }],
            });
            hydrateInfo(updated);
            await onUpdated?.(updated);
            flashSaved();
        } catch (err) {
            errorMsg = `${err}`;
        } finally {
            saving = false;
        }
    }

    async function handleRequestDecision(memberId: string, approve: boolean) {
        if (!threadId || saving) return;
        saving = true;
        errorMsg = null;
        try {
            const updated = await signalUpdateGroup({
                threadId,
                approveRequestingIds: approve ? [memberId] : [],
                rejectRequestingIds: approve ? [] : [memberId],
            });
            hydrateInfo(updated);
            await onUpdated?.(updated);
            flashSaved();
        } catch (err) {
            errorMsg = `${err}`;
        } finally {
            saving = false;
        }
    }

    async function handleRemoveMember(memberId: string) {
        if (!threadId || saving) return;
        saving = true;
        errorMsg = null;
        try {
            const updated = await signalUpdateGroup({
                threadId,
                removeMemberIds: [memberId],
            });
            hydrateInfo(updated);
            await onUpdated?.(updated);
            flashSaved();
        } catch (err) {
            errorMsg = `${err}`;
        } finally {
            saving = false;
        }
    }

    async function handleLeave() {
        if (!threadId || saving) return;
        if (!confirmLeave) {
            confirmLeave = true;
            return;
        }
        saving = true;
        errorMsg = null;
        try {
            await signalLeaveGroup(threadId);
            await onLeft?.(threadId);
            onClose();
        } catch (err) {
            errorMsg = `${err}`;
        } finally {
            saving = false;
        }
    }

    function onWindowKeydown(event: KeyboardEvent) {
        if (event.key === "Escape") {
            event.preventDefault();
            onClose();
        }
    }

    onMount(() => {
        if (mode === "manage") {
            void loadGroup();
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
    aria-label={mode === "create" ? "Create Signal group" : "Signal group info"}
    tabindex="-1"
    onclick={onClose}
    onkeydown={(e) => e.key === "Escape" && onClose()}
>
    <!-- svelte-ignore a11y_click_events_have_key_events -->
    <!-- svelte-ignore a11y_no_static_element_interactions -->
    <div class="modal-card" onclick={(e) => e.stopPropagation()}>
        <div class="modal-header">
            <div class="header-left">
                <h4>{mode === "create" ? "New Signal group" : "Group settings"}</h4>
                {#if savedNotice}
                    <span class="saved-badge">Saved</span>
                {/if}
            </div>
            <button class="icon-btn" type="button" aria-label="Close" onclick={onClose}>✕</button>
        </div>

        {#if errorMsg}
            <div class="error-box">{errorMsg}</div>
        {/if}

        {#if loading}
            <p class="muted-note">Loading group info…</p>
        {:else if mode === "create"}
            <form class="modal-body" onsubmit={handleCreate}>
                <label class="field">
                    <span>Group name</span>
                    <input
                        class="modal-input"
                        type="text"
                        bind:value={titleDraft}
                        placeholder="e.g. Family, Project Team"
                        disabled={saving}
                        required
                    />
                </label>

                <label class="field">
                    <span>Add members ({selectedAddIds.length} selected)</span>
                    <input
                        class="modal-input"
                        type="search"
                        bind:value={contactFilter}
                        placeholder="Filter contacts…"
                        disabled={saving}
                    />
                </label>

                <div class="picker-list">
                    {#if pickableContacts.length === 0}
                        <p class="muted-note">No contacts available.</p>
                    {:else}
                        {#each pickableContacts as contact (contact.thread_id)}
                            <label class="pick-row">
                                <input
                                    type="checkbox"
                                    checked={selectedAddIds.includes(contact.thread_id)}
                                    onchange={() => toggleContact(contact.thread_id)}
                                    disabled={saving}
                                />
                                <span>{contact.title}</span>
                            </label>
                        {/each}
                    {/if}
                </div>

                <div class="modal-footer">
                    <button class="secondary-btn" type="button" onclick={onClose} disabled={saving}>
                        Cancel
                    </button>
                    <button
                        class="primary-btn"
                        type="submit"
                        disabled={saving || !titleDraft.trim() || selectedAddIds.length === 0}
                    >
                        {saving ? "Creating…" : "Create group"}
                    </button>
                </div>
            </form>
        {:else if groupInfo}
            <form class="modal-body" onsubmit={handleSaveManage}>
                <label class="field">
                    <span>Group name</span>
                    <input
                        class="modal-input"
                        type="text"
                        bind:value={titleDraft}
                        disabled={saving}
                        required
                    />
                </label>

                <label class="field">
                    <span>Description</span>
                    <textarea
                        class="modal-input"
                        rows="2"
                        bind:value={descriptionDraft}
                        placeholder="Optional group description…"
                        disabled={saving}
                    ></textarea>
                </label>

                <div class="section">
                    <div class="section-title">Group Avatar</div>
                    <div class="inline-actions">
                        <button
                            class="secondary-btn"
                            type="button"
                            disabled={saving}
                            onclick={() => void handleUploadAvatar()}
                        >
                            Upload Photo
                        </button>
                        <button
                            class="secondary-btn"
                            type="button"
                            disabled={saving}
                            onclick={() => void handleClearAvatar()}
                        >
                            Remove Photo
                        </button>
                    </div>
                </div>

                <label class="field">
                    <span>Disappearing messages</span>
                    <select class="modal-input" bind:value={expireSeconds} disabled={saving}>
                        {#each EXPIRE_OPTIONS as opt (opt.seconds)}
                            <option value={opt.seconds}>{opt.label}</option>
                        {/each}
                    </select>
                </label>

                <div class="section">
                    <div class="section-title">Group Link</div>
                    <select
                        class="modal-input"
                        bind:value={inviteLinkMode}
                        disabled={saving || !groupInfo.is_admin}
                    >
                        <option value="off">Off</option>
                        <option value="on">On (anyone can join)</option>
                        <option value="admin_approval">Admin approval required</option>
                    </select>
                    {#if groupInfo.invite_link_url}
                        <div class="inline-actions">
                            <input
                                class="modal-input"
                                type="text"
                                readonly
                                value={groupInfo.invite_link_url}
                            />
                            <button
                                class="secondary-btn"
                                type="button"
                                onclick={() => void handleCopyInviteLink()}
                            >
                                {copiedLink ? "Copied" : "Copy"}
                            </button>
                            {#if groupInfo.is_admin}
                                <button
                                    class="secondary-btn"
                                    type="button"
                                    disabled={saving}
                                    onclick={() => void handleResetInviteLink()}
                                >
                                    Reset
                                </button>
                            {/if}
                        </div>
                    {/if}
                </div>

                {#if groupInfo.is_admin}
                    <div class="section">
                        <div class="section-title">Permissions</div>
                        <div class="perm-grid">
                            <label class="field">
                                <span>Edit group info</span>
                                <select class="modal-input" bind:value={attributesAccess} disabled={saving}>
                                    <option value="member">All members</option>
                                    <option value="admin">Only admins</option>
                                </select>
                            </label>
                            <label class="field">
                                <span>Add members</span>
                                <select class="modal-input" bind:value={membersAccess} disabled={saving}>
                                    <option value="member">All members</option>
                                    <option value="admin">Only admins</option>
                                </select>
                            </label>
                        </div>
                        <label class="pick-row">
                            <input type="checkbox" bind:checked={announcementsOnly} disabled={saving} />
                            <span>Only admins can send messages (announcements only)</span>
                        </label>
                    </div>
                {/if}

                {#if groupInfo.requesting_members.length > 0 && groupInfo.is_admin}
                    <div class="section">
                        <div class="section-title">
                            Join Requests ({groupInfo.requesting_members.length})
                        </div>
                        <div class="member-list">
                            {#each groupInfo.requesting_members as req (req.id)}
                                <div class="member-row">
                                    <span class="member-name">{req.name}</span>
                                    <div class="inline-actions">
                                        <button
                                            class="secondary-btn mini"
                                            type="button"
                                            disabled={saving}
                                            onclick={() => void handleRequestDecision(req.id, true)}
                                        >
                                            Approve
                                        </button>
                                        <button
                                            class="ghost-danger"
                                            type="button"
                                            disabled={saving}
                                            onclick={() => void handleRequestDecision(req.id, false)}
                                        >
                                            Deny
                                        </button>
                                    </div>
                                </div>
                            {/each}
                        </div>
                    </div>
                {/if}

                <div class="section">
                    <div class="section-title">
                        Members ({groupInfo.members.length})
                        {#if groupInfo.pending_count > 0}
                            <span class="pending-note">· {groupInfo.pending_count} invited</span>
                        {/if}
                    </div>
                    <div class="member-list">
                        {#each groupInfo.members as member (member.id)}
                            <div class="member-row">
                                <span class="member-name">
                                    {member.name}
                                    {#if member.role === "admin"}
                                        <span class="role-pill">Admin</span>
                                    {/if}
                                </span>
                                {#if groupInfo.is_admin && !member.is_self}
                                    <div class="inline-actions">
                                        <button
                                            class="secondary-btn mini"
                                            type="button"
                                            disabled={saving}
                                            onclick={() => void handleToggleRole(member.id, member.role)}
                                        >
                                            {member.role === "admin" ? "Demote" : "Make Admin"}
                                        </button>
                                        <button
                                            class="ghost-danger"
                                            type="button"
                                            disabled={saving}
                                            onclick={() => void handleRemoveMember(member.id)}
                                        >
                                            Remove
                                        </button>
                                    </div>
                                {/if}
                            </div>
                        {/each}
                    </div>
                </div>

                {#if pickableContacts.length > 0 || contactFilter}
                    <div class="section">
                        <div class="section-title">
                            Add members
                            {#if selectedAddIds.length > 0}
                                ({selectedAddIds.length} selected)
                            {/if}
                        </div>
                        <input
                            class="modal-input"
                            type="search"
                            bind:value={contactFilter}
                            placeholder="Search contacts to add…"
                            disabled={saving}
                        />
                        <div class="picker-list compact">
                            {#each pickableContacts as contact (contact.thread_id)}
                                <label class="pick-row">
                                    <input
                                        type="checkbox"
                                        checked={selectedAddIds.includes(contact.thread_id)}
                                        onchange={() => toggleContact(contact.thread_id)}
                                        disabled={saving}
                                    />
                                    <span>{contact.title}</span>
                                </label>
                            {/each}
                        </div>
                    </div>
                {/if}

                <div class="modal-footer split">
                    <button
                        class="danger-btn"
                        type="button"
                        disabled={saving}
                        onclick={() => void handleLeave()}
                    >
                        {confirmLeave ? "Click again to leave" : "Leave group"}
                    </button>
                    <div class="footer-right">
                        <button class="secondary-btn" type="button" onclick={onClose} disabled={saving}>
                            Close
                        </button>
                        <button class="primary-btn" type="submit" disabled={saving}>
                            {saving ? "Saving…" : "Save"}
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
        width: min(460px, 100%);
        max-height: min(620px, 92vh);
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

    .pending-note {
        font-weight: 400;
    }

    .member-list,
    .picker-list {
        border: 1px solid var(--border);
        border-radius: 8px;
        background: var(--bg);
        max-height: 150px;
        overflow-y: auto;
        padding: 4px;
        display: flex;
        flex-direction: column;
        gap: 2px;
    }

    .picker-list.compact {
        max-height: 110px;
    }

    .member-row,
    .pick-row {
        display: flex;
        align-items: center;
        justify-content: space-between;
        gap: 8px;
        padding: 5px 8px;
        border-radius: 6px;
        font-size: 13px;
    }

    .pick-row {
        justify-content: flex-start;
        cursor: pointer;
    }

    .pick-row:hover {
        background: var(--panel);
    }

    .member-name {
        display: flex;
        align-items: center;
        gap: 6px;
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
    }

    .role-pill {
        font-size: 10px;
        padding: 1px 6px;
        border-radius: 999px;
        background: color-mix(in srgb, #3a76f0 18%, transparent);
        color: #4f8dff;
    }

    .ghost-danger {
        background: transparent;
        border: 1px solid rgba(229, 72, 77, 0.45);
        color: #e5484d;
        border-radius: 6px;
        padding: 2px 7px;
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
    .secondary-btn,
    .danger-btn {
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

    .danger-btn {
        background: rgba(229, 72, 77, 0.14);
        border-color: rgba(229, 72, 77, 0.45);
        color: #e5484d;
    }

    .inline-actions {
        display: flex;
        align-items: center;
        gap: 6px;
    }

    .perm-grid {
        display: grid;
        grid-template-columns: 1fr 1fr;
        gap: 8px;
    }

    .secondary-btn.mini {
        padding: 2px 7px;
        font-size: 11px;
    }

    button:disabled {
        opacity: 0.55;
        cursor: not-allowed;
    }
</style>
