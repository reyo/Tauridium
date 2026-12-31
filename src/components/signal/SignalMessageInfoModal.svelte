<script lang="ts">
    import { signalGetMessageInfo, type SignalMessageInfo } from "./signalApi";

    interface Props {
        threadId: string;
        timestamp: number;
        onClose: () => void;
    }

    let { threadId, timestamp, onClose }: Props = $props();

    let info = $state<SignalMessageInfo | null>(null);
    let loading = $state(true);
    let error = $state("");

    $effect(() => {
        loading = true;
        error = "";
        void signalGetMessageInfo(threadId, timestamp)
            .then((data) => {
                info = data;
            })
            .catch((err) => {
                error = err instanceof Error ? err.message : String(err);
            })
            .finally(() => {
                loading = false;
            });
    });

    function fmtTs(ts: number | null): string {
        if (ts === null) return "—";
        if (ts === 0) return "Confirmed";
        return new Date(ts).toLocaleString();
    }
</script>

<div class="modal-backdrop" role="presentation" onclick={onClose}>
    <div
        class="modal-card"
        role="dialog"
        tabindex="-1"
        aria-label="Message info"
        onclick={(e) => e.stopPropagation()}
        onkeydown={(e) => {
            if (e.key === "Escape") onClose();
        }}
    >
        <div class="modal-head">
            <h3>Message Info</h3>
            <button type="button" class="icon-btn" onclick={onClose}>✕</button>
        </div>

        {#if loading}
            <p class="muted">Loading delivery details…</p>
        {:else if error}
            <p class="form-error">{error}</p>
        {:else if info}
            <div class="meta-grid">
                <div><span>Sender</span><strong>{info.sender_name}</strong></div>
                <div><span>Sent</span><strong>{fmtTs(info.timestamp)}</strong></div>
                <div><span>Status</span><strong class="cap">{info.delivery_status}</strong></div>
                <div><span>Size</span><strong>{info.body_length} chars · {info.attachment_count} files</strong></div>
            </div>

            {#if info.recipients.length > 0}
                <div class="recipients">
                    <h4>Recipients</h4>
                    {#each info.recipients as r (r.recipient_id)}
                        <div class="recipient-row">
                            <span class="r-name">{r.recipient_name}</span>
                            <div class="r-times">
                                <span>Delivered: {fmtTs(r.delivered_at)}</span>
                                <span>Read: {fmtTs(r.read_at)}</span>
                            </div>
                        </div>
                    {/each}
                </div>
            {/if}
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
        width: min(410px, 92vw);
        background: var(--panel);
        border: 1px solid var(--border);
        border-radius: 12px;
        padding: 16px;
        display: flex;
        flex-direction: column;
        gap: 12px;
        color: var(--text);
    }

    .modal-head {
        display: flex;
        align-items: center;
        justify-content: space-between;
    }

    .modal-head h3,
    h4 {
        margin: 0;
        font-size: 14px;
    }

    .meta-grid {
        display: grid;
        grid-template-columns: 1fr 1fr;
        gap: 8px;
        font-size: 12px;
    }

    .meta-grid > div {
        padding: 8px;
        border-radius: 8px;
        border: 1px solid var(--border);
        background: var(--bg);
        display: flex;
        flex-direction: column;
        gap: 2px;
    }

    .meta-grid span {
        font-size: 10px;
        color: var(--muted);
    }

    .cap {
        text-transform: capitalize;
    }

    .recipients {
        display: flex;
        flex-direction: column;
        gap: 6px;
        max-height: 220px;
        overflow-y: auto;
    }

    .recipient-row {
        display: flex;
        flex-direction: column;
        gap: 2px;
        padding: 7px 9px;
        border-radius: 8px;
        border: 1px solid var(--border);
        background: var(--bg);
        font-size: 12px;
    }

    .r-name {
        font-weight: 600;
    }

    .r-times {
        display: flex;
        flex-direction: column;
        font-size: 11px;
        color: var(--muted);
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

    .form-error {
        font-size: 12px;
        color: #f87171;
        margin: 0;
    }
</style>
