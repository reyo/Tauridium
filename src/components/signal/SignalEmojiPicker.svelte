<script lang="ts">
    import { EMOJI_CATEGORIES, searchEmojis } from "./emojiData";

    interface Props {
        onSelect: (emoji: string) => void;
        onClose: () => void;
    }

    const RECENT_KEY = "tauridium_signal_recent_emojis";
    let { onSelect, onClose }: Props = $props();

    let query = $state("");
    let activeCategory = $state<string>("smileys");
    let recent = $state<string[]>(loadRecent());

    function loadRecent(): string[] {
        try {
            const raw = localStorage.getItem(RECENT_KEY);
            const parsed = raw ? JSON.parse(raw) : [];
            return Array.isArray(parsed) ? parsed.filter((x) => typeof x === "string").slice(0, 16) : [];
        } catch {
            return [];
        }
    }

    function pick(char: string) {
        const next = [char, ...recent.filter((item) => item !== char)].slice(0, 16);
        recent = next;
        try {
            localStorage.setItem(RECENT_KEY, JSON.stringify(next));
        } catch {
            // Ignore storage quota errors
        }
        onSelect(char);
    }

    let items = $derived(searchEmojis(query, activeCategory, 120));
</script>

<div class="emoji-popover" role="dialog" aria-label="Emoji picker">
    <div class="emoji-head">
        <input
            class="emoji-search"
            type="text"
            placeholder="Search emoji..."
            bind:value={query}
            onkeydown={(e) => {
                if (e.key === "Escape") onClose();
            }}
        />
        <button type="button" class="emoji-close" onclick={onClose} title="Close">✕</button>
    </div>

    {#if !query.trim()}
        <div class="emoji-tabs">
            {#if recent.length > 0}
                <button
                    type="button"
                    class:active={activeCategory === "recent"}
                    onclick={() => (activeCategory = "recent")}
                >
                    Recent
                </button>
            {/if}
            {#each EMOJI_CATEGORIES as cat (cat.id)}
                <button
                    type="button"
                    class:active={activeCategory === cat.id}
                    onclick={() => (activeCategory = cat.id)}
                >
                    {cat.label}
                </button>
            {/each}
        </div>
    {/if}

    <div class="emoji-grid">
        {#if !query.trim() && activeCategory === "recent"}
            {#each recent as char (char)}
                <button type="button" class="emoji-btn" onclick={() => pick(char)}>{char}</button>
            {/each}
        {:else if items.length === 0}
            <p class="emoji-empty">No emojis found.</p>
        {:else}
            {#each items as entry (`${entry.category}-${entry.shortcode}-${entry.char}`)}
                <button
                    type="button"
                    class="emoji-btn"
                    title={`:${entry.shortcode}:`}
                    onclick={() => pick(entry.char)}
                >
                    {entry.char}
                </button>
            {/each}
        {/if}
    </div>
</div>

<style>
    .emoji-popover {
        position: absolute;
        bottom: calc(100% + 8px);
        left: 0;
        width: 312px;
        max-height: 310px;
        display: flex;
        flex-direction: column;
        background: var(--panel);
        border: 1px solid var(--border);
        border-radius: 12px;
        box-shadow: 0 12px 28px rgba(0, 0, 0, 0.35);
        z-index: 40;
        overflow: hidden;
    }

    .emoji-head {
        display: flex;
        align-items: center;
        gap: 6px;
        padding: 8px;
        border-bottom: 1px solid var(--border);
    }

    .emoji-search {
        font-family: inherit;
        flex: 1;
        min-width: 0;
        padding: 5px 8px;
        border-radius: 6px;
        border: 1px solid var(--border);
        background: var(--bg);
        color: var(--text);
        font-size: 12px;
    }

    .emoji-close {
        background: transparent;
        border: none;
        color: var(--muted);
        cursor: pointer;
        font-size: 13px;
        padding: 4px 6px;
        border-radius: 6px;
    }

    .emoji-close:hover {
        background: rgba(128, 128, 128, 0.2);
        color: var(--text);
    }

    .emoji-tabs {
        display: flex;
        gap: 2px;
        padding: 4px 6px;
        overflow-x: auto;
        border-bottom: 1px solid var(--border);
    }

    .emoji-tabs button {
        flex: 0 0 auto;
        padding: 3px 7px;
        border: none;
        border-radius: 6px;
        background: transparent;
        color: var(--muted);
        font-size: 11px;
        cursor: pointer;
    }

    .emoji-tabs button.active {
        background: var(--sig-accent, #3a76f0);
        color: #fff;
    }

    .emoji-grid {
        display: grid;
        grid-template-columns: repeat(8, 1fr);
        gap: 2px;
        padding: 6px;
        overflow-y: auto;
    }

    .emoji-btn {
        border: none;
        background: transparent;
        border-radius: 6px;
        font-size: 19px;
        line-height: 1;
        padding: 6px 2px;
        cursor: pointer;
    }

    .emoji-btn:hover {
        background: rgba(128, 128, 128, 0.22);
    }

    .emoji-empty {
        grid-column: 1 / -1;
        margin: 18px 0;
        text-align: center;
        font-size: 12px;
        color: var(--muted);
    }
</style>
