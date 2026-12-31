<script lang="ts">
    import {
        signalGetAccountSettings,
        signalUpdateAccountSettings,
        type SignalAccountSettings,
    } from "./signalApi";

    interface Props {
        onSaved?: () => void;
        onClose: () => void;
    }

    let { onSaved, onClose }: Props = $props();

    let loading = $state(true);
    let busy = $state(false);
    let error = $state("");
    let statusMsg = $state("");

    let settings = $state<SignalAccountSettings | null>(null);
    let givenName = $state("");
    let familyName = $state("");
    let about = $state("");
    let aboutEmoji = $state("");
    let readReceipts = $state(true);
    let typingIndicators = $state(true);
    let linkPreviews = $state(true);
    let sealedSenderIndicators = $state(false);

    function hydrate(s: SignalAccountSettings) {
        settings = s;
        givenName = s.given_name;
        familyName = s.family_name;
        about = s.about;
        aboutEmoji = s.about_emoji;
        readReceipts = s.read_receipts;
        typingIndicators = s.typing_indicators;
        linkPreviews = s.link_previews;
        sealedSenderIndicators = s.unidentified_delivery_indicators;
    }

    $effect(() => {
        loading = true;
        error = "";
        void signalGetAccountSettings()
            .then(hydrate)
            .catch((err) => {
                error = err instanceof Error ? err.message : String(err);
            })
            .finally(() => {
                loading = false;
            });
    });

    async function save(removeAvatar = false) {
        busy = true;
        error = "";
        statusMsg = "";
        try {
            const updated = await signalUpdateAccountSettings({
                givenName,
                familyName,
                about,
                aboutEmoji,
                removeAvatar,
                readReceipts,
                typingIndicators,
                linkPreviews,
                unidentifiedDeliveryIndicators: sealedSenderIndicators,
            });
            hydrate(updated);
            statusMsg = removeAvatar ? "Avatar removed & saved" : "Saved";
            onSaved?.();
        } catch (err) {
            error = err instanceof Error ? err.message : String(err);
        } finally {
            busy = false;
        }
    }
</script>

<div class="modal-backdrop" role="presentation" onclick={onClose}>
    <div
        class="modal-card"
        role="dialog"
        tabindex="-1"
        aria-label="Signal account and privacy settings"
        onclick={(e) => e.stopPropagation()}
        onkeydown={(e) => {
            if (e.key === "Escape") onClose();
        }}
    >
        <div class="modal-head">
            <h3>Signal Account & Privacy</h3>
            <button type="button" class="icon-btn" onclick={onClose}>✕</button>
        </div>

        {#if loading}
            <p class="muted">Loading account settings…</p>
        {:else if settings}
            <div class="account-meta">
                <span>Device: <strong>{settings.device_name}</strong></span>
                {#if settings.username}<span>Username: <strong>@{settings.username}</strong></span>{/if}
                {#if settings.phone_number}<span>Phone: <strong>{settings.phone_number}</strong></span>{/if}
            </div>

            <section class="section-box">
                <h4>Profile</h4>
                <div class="two-col">
                    <input type="text" placeholder="First name" bind:value={givenName} />
                    <input type="text" placeholder="Last name" bind:value={familyName} />
                </div>
                <div class="about-row">
                    <input
                        class="emoji-in"
                        type="text"
                        placeholder="😊"
                        maxlength="8"
                        bind:value={aboutEmoji}
                    />
                    <input type="text" placeholder="About / bio" bind:value={about} />
                </div>
                <button
                    type="button"
                    class="btn-secondary"
                    disabled={busy}
                    onclick={() => save(true)}
                >
                    Remove Avatar
                </button>
            </section>

            <section class="section-box">
                <h4>Privacy</h4>
                <label class="toggle-row">
                    <input type="checkbox" bind:checked={readReceipts} />
                    <span>Read receipts</span>
                </label>
                <label class="toggle-row">
                    <input type="checkbox" bind:checked={typingIndicators} />
                    <span>Typing indicators</span>
                </label>
                <label class="toggle-row">
                    <input type="checkbox" bind:checked={linkPreviews} />
                    <span>Generate link previews</span>
                </label>
                <label class="toggle-row">
                    <input type="checkbox" bind:checked={sealedSenderIndicators} />
                    <span>Show sealed sender indicators</span>
                </label>
            </section>

            {#if statusMsg}<p class="status-ok">{statusMsg}</p>{/if}
            {#if error}<p class="form-error">{error}</p>{/if}

            <div class="modal-actions">
                <button type="button" class="btn-secondary" onclick={onClose} disabled={busy}>
                    Close
                </button>
                <button type="button" class="btn-primary" onclick={() => save(false)} disabled={busy}>
                    {busy ? "Saving…" : "Save"}
                </button>
            </div>
        {:else if error}
            <p class="form-error">{error}</p>
        {/if}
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
        width: min(430px, 92vw);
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

    .account-meta {
        display: flex;
        flex-wrap: wrap;
        gap: 10px;
        font-size: 11px;
        color: var(--muted);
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
        font-size: 11px;
        text-transform: uppercase;
        letter-spacing: 0.04em;
        color: var(--muted);
    }

    .two-col {
        display: grid;
        grid-template-columns: 1fr 1fr;
        gap: 6px;
    }

    .about-row {
        display: flex;
        gap: 6px;
    }

    .emoji-in {
        width: 48px;
        text-align: center;
    }

    .about-row input:last-child {
        flex: 1;
    }

    input[type="text"] {
        padding: 6px 8px;
        border-radius: 6px;
        border: 1px solid var(--border);
        background: var(--panel);
        color: var(--text);
        font-size: 12px;
    }

    .toggle-row {
        display: flex;
        align-items: center;
        gap: 8px;
        font-size: 12px;
    }

    .modal-actions {
        display: flex;
        justify-content: flex-end;
        gap: 8px;
    }

    .btn-secondary,
    .btn-primary {
        padding: 6px 12px;
        border-radius: 7px;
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
