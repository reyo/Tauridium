<script lang="ts">
    interface Props {
        busy?: boolean;
        onCreate: (question: string, options: string[], allowMultiple: boolean) => Promise<void>;
        onClose: () => void;
    }

    let { busy = false, onCreate, onClose }: Props = $props();

    let question = $state("");
    let options = $state<string[]>(["", ""]);
    let allowMultiple = $state(false);
    let error = $state("");

    function updateOption(idx: number, val: string) {
        options = options.map((o, i) => (i === idx ? val : o));
    }

    function addOption() {
        if (options.length >= 10) return;
        options = [...options, ""];
    }

    function removeOption(idx: number) {
        if (options.length <= 2) return;
        options = options.filter((_, i) => i !== idx);
    }

    async function submit() {
        error = "";
        const q = question.trim();
        const opts = options.map((o) => o.trim()).filter(Boolean);
        if (!q) {
            error = "Enter a poll question.";
            return;
        }
        if (opts.length < 2) {
            error = "Enter at least 2 options.";
            return;
        }
        try {
            await onCreate(q, opts, allowMultiple);
        } catch (err) {
            error = err instanceof Error ? err.message : String(err);
        }
    }
</script>

<div class="modal-backdrop" role="presentation" onclick={onClose}>
    <div
        class="modal-card"
        role="dialog"
        tabindex="-1"
        aria-label="Create poll"
        onclick={(e) => e.stopPropagation()}
        onkeydown={(e) => {
            if (e.key === "Escape") onClose();
        }}
    >
        <div class="modal-head">
            <h3>Create Poll</h3>
            <button type="button" class="icon-btn" onclick={onClose}>✕</button>
        </div>

        <label class="field">
            <span>Question</span>
            <input type="text" placeholder="Ask a question..." bind:value={question} maxlength="200" />
        </label>

        <div class="options-wrap">
            <span>Options</span>
            {#each options as opt, idx (idx)}
                <div class="option-row">
                    <input
                        type="text"
                        placeholder={`Option ${idx + 1}`}
                        value={opt}
                        maxlength="100"
                        oninput={(e) => updateOption(idx, (e.currentTarget as HTMLInputElement).value)}
                    />
                    {#if options.length > 2}
                        <button type="button" class="icon-btn" onclick={() => removeOption(idx)}>
                            ✕
                        </button>
                    {/if}
                </div>
            {/each}
            {#if options.length < 10}
                <button type="button" class="link-btn" onclick={addOption}>+ Add option</button>
            {/if}
        </div>

        <label class="checkbox-row">
            <input type="checkbox" bind:checked={allowMultiple} />
            <span>Allow multiple votes</span>
        </label>

        {#if error}
            <p class="form-error">{error}</p>
        {/if}

        <div class="modal-actions">
            <button type="button" class="btn-secondary" onclick={onClose} disabled={busy}>
                Cancel
            </button>
            <button type="button" class="btn-primary" onclick={submit} disabled={busy}>
                {busy ? "Sending…" : "Send Poll"}
            </button>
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
        width: min(400px, 92vw);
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

    .modal-head h3 {
        margin: 0;
        font-size: 15px;
    }

    .field,
    .options-wrap {
        display: flex;
        flex-direction: column;
        gap: 6px;
        font-size: 12px;
    }

    .field input,
    .option-row input {
        font-family: inherit;
        padding: 7px 9px;
        border-radius: 7px;
        border: 1px solid var(--border);
        background: var(--bg);
        color: var(--text);
        font-size: 13px;
    }

    .option-row {
        display: flex;
        gap: 6px;
        align-items: center;
    }

    .option-row input {
        flex: 1;
    }

    .checkbox-row {
        display: flex;
        align-items: center;
        gap: 8px;
        font-size: 12px;
    }

    .link-btn {
        align-self: flex-start;
        border: none;
        background: transparent;
        color: var(--sig-accent, #3a76f0);
        font-size: 12px;
        cursor: pointer;
        padding: 2px 0;
    }

    .icon-btn {
        border: none;
        background: transparent;
        color: var(--muted);
        cursor: pointer;
        padding: 4px 6px;
        border-radius: 6px;
    }

    .icon-btn:hover {
        background: rgba(128, 128, 128, 0.2);
    }

    .form-error {
        margin: 0;
        color: #f87171;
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
    }

    .btn-secondary {
        background: transparent;
        color: var(--text);
    }

    .btn-primary {
        background: var(--sig-accent, #3a76f0);
        border-color: transparent;
        color: #fff;
        font-weight: 600;
    }
</style>
