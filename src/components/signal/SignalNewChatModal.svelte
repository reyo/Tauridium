<script lang="ts">
    import { signalLookupRecipient, type SignalRecipientLookup } from "./signalApi";

    interface Props {
        onOpenThread: (threadId: string) => void;
        onClose: () => void;
    }

    let { onOpenThread, onClose }: Props = $props();

    let query = $state("");
    let results = $state<SignalRecipientLookup[]>([]);
    let searching = $state(false);
    let searched = $state(false);
    let error = $state("");

    async function search() {
        const q = query.trim();
        if (!q) return;
        searching = true;
        error = "";
        searched = true;
        try {
            results = await signalLookupRecipient(q);
        } catch (err) {
            error = err instanceof Error ? err.message : String(err);
            results = [];
        } finally {
            searching = false;
        }
    }
</script>

<div class="modal-backdrop" role="presentation" onclick={onClose}>
    <div
        class="modal-card"
        role="dialog"
        tabindex="-1"
        aria-label="New chat"
        onclick={(e) => e.stopPropagation()}
        onkeydown={(e) => {
            if (e.key === "Escape") onClose();
        }}
    >
        <div class="modal-head">
            <h3>New Chat</h3>
            <button type="button" class="icon-btn" onclick={onClose}>✕</button>
        </div>

        <p class="hint">
            Enter a Signal <code>@username.01</code> to look up anyone, or search synced contacts by
            name or phone number.
        </p>

        <div class="search-row">
            <input
                type="text"
                placeholder="@username.01, name, or phone..."
                bind:value={query}
                onkeydown={(e) => {
                    if (e.key === "Enter") void search();
                }}
            />
            <button type="button" class="btn-primary" disabled={searching} onclick={search}>
                {searching ? "Finding…" : "Find"}
            </button>
        </div>

        {#if error}
            <p class="form-error">{error}</p>
        {/if}

        <div class="results-list">
            {#if results.length > 0}
                {#each results as r (r.thread_id)}
                    <button
                        type="button"
                        class="result-row"
                        onclick={() => {
                            onOpenThread(r.thread_id);
                            onClose();
                        }}
                    >
                        <div class="result-text">
                            <strong>{r.display_name}</strong>
                            <span>
                                {r.phone_number ?? r.matched_by}
                                {#if r.matched_by === "username"} · Username{/if}
                            </span>
                        </div>
                        <span class="open-label">Open →</span>
                    </button>
                {/each}
            {:else if searched && !searching}
                <p class="empty-msg">
                    No match found. If searching a phone number not in your contacts, try their
                    Signal <code>@username.XX</code>.
                </p>
            {/if}
        </div>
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
        width: min(420px, 92vw);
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

    .hint {
        margin: 0;
        font-size: 12px;
        color: var(--muted);
    }

    .search-row {
        display: flex;
        gap: 8px;
    }

    .search-row input {
        flex: 1;
        padding: 7px 9px;
        border-radius: 7px;
        border: 1px solid var(--border);
        background: var(--bg);
        color: var(--text);
        font-size: 13px;
    }

    .btn-primary {
        border: none;
        background: var(--sig-accent, #3a76f0);
        color: #fff;
        font-weight: 600;
        border-radius: 7px;
        padding: 7px 14px;
        font-size: 12px;
        cursor: pointer;
    }

    .results-list {
        max-height: 260px;
        overflow-y: auto;
        display: flex;
        flex-direction: column;
        gap: 6px;
    }

    .result-row {
        display: flex;
        align-items: center;
        justify-content: space-between;
        padding: 8px 10px;
        border-radius: 8px;
        border: 1px solid var(--border);
        background: var(--bg);
        color: inherit;
        cursor: pointer;
        text-align: left;
    }

    .result-row:hover {
        border-color: var(--sig-accent, #3a76f0);
    }

    .result-text {
        display: flex;
        flex-direction: column;
        gap: 2px;
        font-size: 12px;
    }

    .result-text span {
        font-size: 11px;
        color: var(--muted);
    }

    .open-label {
        font-size: 11px;
        color: var(--sig-accent, #3a76f0);
    }

    .icon-btn {
        font-family: inherit;
        border: none;
        background: transparent;
        color: var(--muted);
        cursor: pointer;
        padding: 4px 6px;
    }

    .form-error {
        margin: 0;
        color: #f87171;
        font-size: 12px;
    }

    .empty-msg {
        margin: 12px 0;
        font-size: 12px;
        color: var(--muted);
        text-align: center;
    }
</style>
