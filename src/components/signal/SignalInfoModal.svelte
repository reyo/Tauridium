<script lang="ts">
    import {
        signalClearConversation,
        signalGetSafetyNumber,
        signalSetChatTheme,
        signalSetIdentityVerified,
        signalUpdateContactNickname,
        signalUpdateThreadState,
        type SignalSafetyNumber,
        type SignalThreadSummary,
    } from "./signalApi";
    import { CHAT_THEMES, formatMuteRemaining } from "./signalFormat";

    interface Props {
        thread: SignalThreadSummary;
        onChanged: () => Promise<void>;
        onCleared: () => void;
        onClose: () => void;
    }

    let { thread, onChanged, onCleared, onClose }: Props = $props();

    let given = $state("");
    let family = $state("");
    let note = $state("");
    let selectedTheme = $state("default");
    let safety = $state<SignalSafetyNumber | null>(null);
    let safetyError = $state("");
    let busy = $state(false);
    let statusMsg = $state("");
    let error = $state("");
    let clearSyncDevices = $state(false);
    let confirmClear = $state(false);

    $effect(() => {
        const parts = (thread.nickname ?? "").trim().split(/\s+/).filter(Boolean);
        given = parts[0] ?? "";
        family = parts.slice(1).join(" ");
        note = thread.note ?? "";
        selectedTheme = thread.chat_theme || "default";
        if (!thread.is_group && !thread.is_note_to_self) {
            safetyError = "";
            void signalGetSafetyNumber(thread.thread_id)
                .then((res) => (safety = res))
                .catch((err) => {
                    safety = null;
                    safetyError = err instanceof Error ? err.message : String(err);
                });
        } else {
            safety = null;
        }
    });

    async function saveNickname() {
        busy = true;
        error = "";
        statusMsg = "";
        try {
            await signalUpdateContactNickname(thread.thread_id, given, family, note);
            statusMsg = "Saved nickname & note";
            await onChanged();
        } catch (err) {
            error = err instanceof Error ? err.message : String(err);
        } finally {
            busy = false;
        }
    }

    async function toggleVerified() {
        if (!safety) return;
        busy = true;
        error = "";
        try {
            safety = await signalSetIdentityVerified(thread.thread_id, !safety.is_verified);
            statusMsg = safety.is_verified ? "Marked as verified" : "Verification cleared";
            await onChanged();
        } catch (err) {
            error = err instanceof Error ? err.message : String(err);
        } finally {
            busy = false;
        }
    }

    async function applyTheme(themeId: string) {
        selectedTheme = themeId;
        error = "";
        try {
            await signalSetChatTheme(thread.thread_id, themeId);
            await onChanged();
        } catch (err) {
            error = err instanceof Error ? err.message : String(err);
        }
    }

    async function setMute(durationMs: number | null) {
        busy = true;
        error = "";
        try {
            const mutedUntil =
                durationMs === null
                    ? 0
                    : durationMs < 0
                      ? Number.MAX_SAFE_INTEGER
                      : Date.now() + durationMs;
            await signalUpdateThreadState({
                threadId: thread.thread_id,
                mutedUntil,
            });
            statusMsg = durationMs === null ? "Notifications unmuted" : "Conversation muted";
            await onChanged();
        } catch (err) {
            error = err instanceof Error ? err.message : String(err);
        } finally {
            busy = false;
        }
    }

    async function doClear() {
        busy = true;
        error = "";
        try {
            await signalClearConversation(thread.thread_id, clearSyncDevices);
            confirmClear = false;
            onCleared();
            onClose();
        } catch (err) {
            error = err instanceof Error ? err.message : String(err);
        } finally {
            busy = false;
        }
    }

    const muteLabel = $derived(formatMuteRemaining(thread.muted_until));
</script>

<div class="modal-backdrop" role="presentation" onclick={onClose}>
    <div
        class="modal-card"
        role="dialog"
        tabindex="-1"
        aria-label="Conversation info"
        onclick={(e) => e.stopPropagation()}
        onkeydown={(e) => {
            if (e.key === "Escape") onClose();
        }}
    >
        <div class="modal-head">
            <h3>{thread.title}</h3>
            <button type="button" class="icon-btn" onclick={onClose}>✕</button>
        </div>

        <div class="info-scroll">
            {#if !thread.is_group && !thread.is_note_to_self}
                <section class="section-box">
                    <h4>Nickname & Note</h4>
                    <div class="two-col">
                        <input type="text" placeholder="First name / alias" bind:value={given} />
                        <input type="text" placeholder="Last name" bind:value={family} />
                    </div>
                    <textarea rows="2" placeholder="Private note..." bind:value={note}></textarea>
                    <button type="button" class="btn-primary" disabled={busy} onclick={saveNickname}>
                        Save Nickname
                    </button>
                </section>

                <section class="section-box">
                    <div class="row-between">
                        <h4>Safety Number</h4>
                        {#if safety}
                            <span class="badge" class:verified={safety.is_verified}>
                                {safety.is_verified ? "Verified" : "Unverified"}
                            </span>
                        {/if}
                    </div>
                    {#if safety}
                        <div class="qr-box">
                            <img
                                src={`data:image/svg+xml;charset=utf-8,${encodeURIComponent(safety.qr_svg)}`}
                                alt="Safety number QR code"
                            />
                        </div>
                        <code class="safety-digits">{safety.display_number}</code>
                        <button
                            type="button"
                            class="btn-secondary"
                            disabled={busy}
                            onclick={toggleVerified}
                        >
                            {safety.is_verified ? "Clear Verification" : "Mark as Verified"}
                        </button>
                    {:else}
                        <p class="muted">{safetyError || "Safety number unavailable."}</p>
                    {/if}
                </section>
            {/if}

            <section class="section-box">
                <h4>Chat Theme</h4>
                <div class="swatch-grid">
                    {#each CHAT_THEMES as theme (theme.id)}
                        <button
                            type="button"
                            class="swatch-btn"
                            class:active={selectedTheme === theme.id}
                            title={theme.label}
                            style={`--sw: ${theme.accent}`}
                            onclick={() => applyTheme(theme.id)}
                        >
                            <span class="swatch-dot"></span>
                            <span>{theme.label}</span>
                        </button>
                    {/each}
                </div>
            </section>

            <section class="section-box">
                <div class="row-between">
                    <h4>Notifications</h4>
                    {#if muteLabel}<span class="badge">{muteLabel}</span>{/if}
                </div>
                <div class="chip-row">
                    <button type="button" class="chip-btn" disabled={busy} onclick={() => setMute(null)}>
                        Unmute
                    </button>
                    <button type="button" class="chip-btn" disabled={busy} onclick={() => setMute(3_600_000)}>
                        1h
                    </button>
                    <button type="button" class="chip-btn" disabled={busy} onclick={() => setMute(8 * 3_600_000)}>
                        8h
                    </button>
                    <button type="button" class="chip-btn" disabled={busy} onclick={() => setMute(86_400_000)}>
                        1d
                    </button>
                    <button type="button" class="chip-btn" disabled={busy} onclick={() => setMute(7 * 86_400_000)}>
                        1w
                    </button>
                    <button type="button" class="chip-btn" disabled={busy} onclick={() => setMute(-1)}>
                        Always
                    </button>
                </div>
            </section>

            <section class="section-box danger-box">
                <h4>Clear Conversation</h4>
                {#if !confirmClear}
                    <button
                        type="button"
                        class="btn-danger"
                        disabled={busy}
                        onclick={() => (confirmClear = true)}
                    >
                        Clear Messages
                    </button>
                {:else}
                    <label class="checkbox-row">
                        <input type="checkbox" bind:checked={clearSyncDevices} />
                        <span>Also delete on my other linked devices</span>
                    </label>
                    <div class="chip-row">
                        <button type="button" class="btn-secondary" onclick={() => (confirmClear = false)}>
                            Cancel
                        </button>
                        <button type="button" class="btn-danger" disabled={busy} onclick={doClear}>
                            Confirm Clear
                        </button>
                    </div>
                {/if}
            </section>
        </div>

        {#if statusMsg}<p class="status-ok">{statusMsg}</p>{/if}
        {#if error}<p class="form-error">{error}</p>{/if}
    </div>
</div>

<style>
    .modal-backdrop {
        position: fixed;
        inset: 0;
        background: rgba(8, 10, 16, 0.58);
        display: grid;
        place-items: center;
        z-index: 60;
    }

    .modal-card {
        width: min(460px, 92vw);
        max-height: 86vh;
        background: var(--panel);
        border: 1px solid var(--border);
        border-radius: 12px;
        padding: 16px;
        display: flex;
        flex-direction: column;
        gap: 10px;
        color: var(--text);
    }

    .modal-head {
        display: flex;
        align-items: center;
        justify-content: space-between;
    }

    .modal-head h3 {
        margin: 0;
        font-size: 15px;
    }

    .info-scroll {
        overflow-y: auto;
        display: flex;
        flex-direction: column;
        gap: 10px;
        padding-right: 4px;
    }

    .section-box {
        padding: 10px;
        border-radius: 9px;
        border: 1px solid var(--border);
        background: var(--bg);
        display: flex;
        flex-direction: column;
        gap: 8px;
    }

    .section-box h4 {
        margin: 0;
        font-size: 12px;
        text-transform: uppercase;
        letter-spacing: 0.04em;
        color: var(--muted);
    }

    .row-between {
        display: flex;
        align-items: center;
        justify-content: space-between;
    }

    .two-col {
        display: grid;
        grid-template-columns: 1fr 1fr;
        gap: 6px;
    }

    input[type="text"],
    textarea {
        padding: 6px 8px;
        border-radius: 6px;
        border: 1px solid var(--border);
        background: var(--panel);
        color: var(--text);
        font-size: 12px;
        resize: vertical;
    }

    .qr-box {
        width: 160px;
        height: 160px;
        margin: 0 auto;
        padding: 6px;
        background: #fff;
        border-radius: 8px;
        display: grid;
        place-items: center;
    }

    .qr-box img {
        width: 100%;
        height: 100%;
        object-fit: contain;
    }

    .safety-digits {
        font-size: 12px;
        text-align: center;
        letter-spacing: 0.08em;
        line-height: 1.6;
        word-spacing: 6px;
    }

    .badge {
        font-size: 10px;
        padding: 2px 7px;
        border-radius: 999px;
        background: rgba(128, 128, 128, 0.22);
    }

    .badge.verified {
        background: rgba(16, 185, 129, 0.22);
        color: #34d399;
    }

    .swatch-grid {
        display: grid;
        grid-template-columns: repeat(4, 1fr);
        gap: 6px;
    }

    .swatch-btn {
        display: flex;
        align-items: center;
        gap: 5px;
        padding: 5px 6px;
        border-radius: 7px;
        border: 1px solid var(--border);
        background: transparent;
        color: inherit;
        font-size: 10px;
        cursor: pointer;
    }

    .swatch-btn.active {
        border-color: var(--sw);
        background: rgba(128, 128, 128, 0.16);
    }

    .swatch-dot {
        width: 10px;
        height: 10px;
        border-radius: 50%;
        background: var(--sw);
        flex: 0 0 auto;
    }

    .chip-row {
        display: flex;
        flex-wrap: wrap;
        gap: 6px;
    }

    .chip-btn,
    .btn-secondary,
    .btn-primary,
    .btn-danger {
        padding: 5px 10px;
        border-radius: 6px;
        font-size: 12px;
        cursor: pointer;
        border: 1px solid var(--border);
        background: transparent;
        color: inherit;
    }

    .btn-primary {
        background: var(--sig-accent, #3a76f0);
        border-color: transparent;
        color: #fff;
        font-weight: 600;
        align-self: flex-start;
    }

    .btn-danger {
        border-color: #ef4444;
        color: #f87171;
        align-self: flex-start;
    }

    .checkbox-row {
        display: flex;
        align-items: center;
        gap: 6px;
        font-size: 12px;
    }

    .icon-btn {
        font-family: inherit;
        border: none;
        background: transparent;
        color: var(--muted);
        cursor: pointer;
    }

    .muted {
        font-size: 12px;
        color: var(--muted);
        margin: 0;
    }

    .status-ok {
        margin: 0;
        font-size: 12px;
        color: #34d399;
    }

    .form-error {
        margin: 0;
        font-size: 12px;
        color: #f87171;
    }
</style>
