<script lang="ts">
    import { onMount, tick } from "svelte";
    import type { SignalThreadSummary } from "./signalApi";

    interface Props {
        threads: SignalThreadSummary[];
        previewText: string;
        busy?: boolean;
        onSelect: (toThreadId: string) => void | Promise<void>;
        onClose: () => void;
    }

    let { threads, previewText, busy = false, onSelect, onClose }: Props = $props();
    let query = $state("");
    let searchEl = $state<HTMLInputElement | null>(null);

    const targets = $derived.by(() => {
        const q = query.trim().toLowerCase();
        return threads.filter((t) => {
            if (t.is_blocked) return false;
            if (!q) return true;
            return t.title.toLowerCase().includes(q);
        });
    });

    function onWindowKeydown(event: KeyboardEvent) {
        if (event.key === "Escape") {
            event.preventDefault();
            onClose();
        }
    }

    onMount(async () => {
        await tick();
        searchEl?.focus();
    });
</script>

<svelte:window onkeydown={onWindowKeydown} />

<div
    class="modal-backdrop"
    role="dialog"
    aria-modal="true"
    aria-label="Forward message"
    tabindex="-1"
    onclick={onClose}
    onkeydown={(e) => e.key === "Escape" && onClose()}
>
    <!-- svelte-ignore a11y_click_events_have_key_events -->
    <!-- svelte-ignore a11y_no_static_element_interactions -->
    <div class="modal-card" onclick={(e) => e.stopPropagation()}>
        <div class="modal-header">
            <h4>Forward message</h4>
            <button class="icon-btn" type="button" aria-label="Close" onclick={onClose}>✕</button>
        </div>

        <div class="forward-preview" title={previewText}>{previewText}</div>

        <input
            bind:this={searchEl}
            class="modal-input"
            type="search"
            bind:value={query}
            placeholder="Filter chats or contacts…"
            disabled={busy}
        />

        <div class="target-list">
            {#if targets.length === 0}
                <p class="empty-note">No matching conversations.</p>
            {:else}
                {#each targets as thread (thread.thread_id)}
                    <button
                        class="target-row"
                        type="button"
                        disabled={busy}
                        onclick={() => void onSelect(thread.thread_id)}
                    >
                        <span class="target-title">{thread.title}</span>
                        {#if thread.is_group}
                            <span class="pill">Group</span>
                        {:else if thread.is_note_to_self}
                            <span class="pill">Self</span>
                        {/if}
                    </button>
                {/each}
            {/if}
        </div>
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
        width: min(400px, 100%);
        max-height: min(520px, 90vh);
        background: var(--panel);
        border: 1px solid var(--border);
        border-radius: 12px;
        padding: 14px;
        display: flex;
        flex-direction: column;
        gap: 10px;
        box-shadow: 0 12px 32px rgba(0, 0, 0, 0.35);
    }

    .modal-header {
        display: flex;
        align-items: center;
        justify-content: space-between;
        gap: 8px;
    }

    .modal-header h4 {
        margin: 0;
        font-size: 14.5px;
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

    .forward-preview {
        font-size: 12px;
        color: var(--muted);
        background: var(--bg);
        border-left: 3px solid #3a76f0;
        padding: 6px 8px;
        border-radius: 6px;
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
    }

    .modal-input {
        width: 100%;
        padding: 8px 10px;
        border-radius: 8px;
        border: 1px solid var(--border);
        background: var(--bg);
        color: var(--text);
        font: inherit;
        font-size: 13px;
        box-sizing: border-box;
    }

    .target-list {
        overflow-y: auto;
        display: flex;
        flex-direction: column;
        gap: 4px;
        min-height: 120px;
    }

    .target-row {
        display: flex;
        align-items: center;
        justify-content: space-between;
        gap: 8px;
        padding: 8px 10px;
        border-radius: 8px;
        border: 1px solid transparent;
        background: transparent;
        color: var(--text);
        text-align: left;
        cursor: pointer;
        font: inherit;
        font-size: 13px;
    }

    .target-row:hover:not(:disabled) {
        background: var(--bg);
        border-color: var(--border);
    }

    .target-title {
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
    }

    .pill {
        font-size: 10.5px;
        padding: 1px 6px;
        border-radius: 999px;
        background: color-mix(in srgb, #3a76f0 18%, transparent);
        color: #4f8dff;
        flex-shrink: 0;
    }

    .empty-note {
        margin: 18px 0;
        text-align: center;
        color: var(--muted);
        font-size: 12.5px;
    }
</style>
