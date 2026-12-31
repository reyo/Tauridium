<script lang="ts">
    import {
        signalGetStickerImage,
        signalInstallStickerPack,
        signalListStickerPacks,
        signalRemoveStickerPack,
        type SignalStickerPackSummary,
    } from "./signalApi";

    interface Props {
        onSend: (packId: string, packKey: string, stickerId: number) => Promise<void>;
        onClose: () => void;
    }

    let { onSend, onClose }: Props = $props();

    let packs = $state<SignalStickerPackSummary[]>([]);
    let activePackId = $state<string | null>(null);
    let loading = $state(true);
    let busy = $state(false);
    let error = $state("");
    let addInput = $state("");
    let showAdd = $state(false);
    let images = $state<Record<string, string>>({});
    const inFlight = new Set<string>();

    const activePack = $derived(packs.find((p) => p.pack_id === activePackId) ?? packs[0] ?? null);

    async function loadPacks() {
        loading = true;
        error = "";
        try {
            const list = await signalListStickerPacks();
            packs = list;
            if (list.length > 0 && !list.some((p) => p.pack_id === activePackId)) {
                activePackId = list[0].pack_id;
            }
        } catch (err) {
            error = err instanceof Error ? err.message : String(err);
        } finally {
            loading = false;
        }
    }

    async function ensureImage(pack: SignalStickerPackSummary, stickerId: number) {
        const key = `${pack.pack_id}:${stickerId}`;
        if (images[key] || inFlight.has(key)) return;
        inFlight.add(key);
        try {
            const data = await signalGetStickerImage(pack.pack_id, pack.pack_key, stickerId);
            images = {
                ...images,
                [key]: `data:${data.content_type};base64,${data.data_base64}`,
            };
        } catch {
            // Skip broken/unavailable sticker thumbnails
        } finally {
            inFlight.delete(key);
        }
    }

    $effect(() => {
        void loadPacks();
    });

    $effect(() => {
        const pack = activePack;
        if (!pack) return;
        for (const sticker of pack.stickers.slice(0, 60)) {
            void ensureImage(pack, sticker.id);
        }
    });

    async function installPack() {
        if (!addInput.trim()) return;
        busy = true;
        error = "";
        try {
            const installed = await signalInstallStickerPack(addInput.trim());
            packs = [...packs.filter((p) => p.pack_id !== installed.pack_id), installed];
            activePackId = installed.pack_id;
            addInput = "";
            showAdd = false;
        } catch (err) {
            error = err instanceof Error ? err.message : String(err);
        } finally {
            busy = false;
        }
    }

    async function removeActivePack() {
        const pack = activePack;
        if (!pack) return;
        busy = true;
        error = "";
        try {
            await signalRemoveStickerPack(pack.pack_id);
            packs = packs.filter((p) => p.pack_id !== pack.pack_id);
            activePackId = packs[0]?.pack_id ?? null;
        } catch (err) {
            error = err instanceof Error ? err.message : String(err);
        } finally {
            busy = false;
        }
    }

    async function send(pack: SignalStickerPackSummary, stickerId: number) {
        busy = true;
        error = "";
        try {
            await onSend(pack.pack_id, pack.pack_key, stickerId);
            onClose();
        } catch (err) {
            error = err instanceof Error ? err.message : String(err);
        } finally {
            busy = false;
        }
    }
</script>

<div class="sticker-popover" role="dialog" aria-label="Sticker picker">
    <div class="sticker-head">
        <strong>Stickers</strong>
        <div class="head-actions">
            <button type="button" class="mini-btn" onclick={() => (showAdd = !showAdd)}>
                {showAdd ? "Cancel" : "+ Add pack"}
            </button>
            <button type="button" class="mini-btn" onclick={onClose} title="Close">✕</button>
        </div>
    </div>

    {#if showAdd}
        <div class="add-pack-row">
            <input
                type="text"
                placeholder="signal.art/addstickers/#pack_id=...&pack_key=..."
                bind:value={addInput}
                onkeydown={(e) => {
                    if (e.key === "Enter") void installPack();
                }}
            />
            <button type="button" class="install-btn" disabled={busy} onclick={installPack}>
                Add
            </button>
        </div>
    {/if}

    {#if error}
        <p class="sticker-error">{error}</p>
    {/if}

    {#if loading}
        <p class="sticker-empty">Loading sticker packs…</p>
    {:else if packs.length === 0}
        <p class="sticker-empty">No sticker packs installed. Paste a signal.art link above.</p>
    {:else}
        <div class="pack-tabs">
            {#each packs as pack (pack.pack_id)}
                <button
                    type="button"
                    class:active={activePack?.pack_id === pack.pack_id}
                    onclick={() => (activePackId = pack.pack_id)}
                >
                    {pack.title || "Pack"}
                </button>
            {/each}
        </div>

        {#if activePack}
            <div class="pack-meta">
                <span>{activePack.title}{activePack.author ? ` · ${activePack.author}` : ""}</span>
                <button
                    type="button"
                    class="remove-btn"
                    disabled={busy}
                    onclick={removeActivePack}
                >
                    Remove
                </button>
            </div>
            <div class="sticker-grid">
                {#each activePack.stickers as sticker (sticker.id)}
                    {@const src = images[`${activePack.pack_id}:${sticker.id}`]}
                    <button
                        type="button"
                        class="sticker-tile"
                        disabled={busy}
                        title={sticker.emoji ?? `Sticker ${sticker.id}`}
                        onclick={() => send(activePack, sticker.id)}
                    >
                        {#if src}
                            <img {src} alt={sticker.emoji ?? "Sticker"} loading="lazy" />
                        {:else}
                            <span class="sticker-fallback">{sticker.emoji ?? "…"}</span>
                        {/if}
                    </button>
                {/each}
            </div>
        {/if}
    {/if}
</div>

<style>
    .sticker-popover {
        position: absolute;
        bottom: calc(100% + 8px);
        left: 0;
        width: 340px;
        max-height: 360px;
        display: flex;
        flex-direction: column;
        background: var(--panel);
        border: 1px solid var(--border);
        border-radius: 12px;
        box-shadow: 0 12px 28px rgba(0, 0, 0, 0.35);
        z-index: 40;
        overflow: hidden;
        color: var(--text);
    }

    .sticker-head {
        display: flex;
        align-items: center;
        justify-content: space-between;
        padding: 8px 10px;
        border-bottom: 1px solid var(--border);
        font-size: 13px;
    }

    .head-actions {
        display: flex;
        gap: 6px;
    }

    .mini-btn {
        font-family: inherit;
        border: 1px solid var(--border);
        background: transparent;
        color: var(--text);
        border-radius: 6px;
        font-size: 11px;
        padding: 3px 7px;
        cursor: pointer;
    }

    .add-pack-row {
        display: flex;
        gap: 6px;
        padding: 8px;
        border-bottom: 1px solid var(--border);
    }

    .add-pack-row input {
        flex: 1;
        min-width: 0;
        padding: 5px 8px;
        border-radius: 6px;
        border: 1px solid var(--border);
        background: var(--bg);
        color: var(--text);
        font-size: 11px;
    }

    .install-btn {
        border: none;
        background: var(--sig-accent, #3a76f0);
        color: #fff;
        border-radius: 6px;
        padding: 5px 10px;
        font-size: 11px;
        font-weight: 600;
        cursor: pointer;
    }

    .pack-tabs {
        display: flex;
        gap: 4px;
        padding: 6px;
        overflow-x: auto;
        border-bottom: 1px solid var(--border);
    }

    .pack-tabs button {
        flex: 0 0 auto;
        border: none;
        background: rgba(128, 128, 128, 0.14);
        color: inherit;
        border-radius: 6px;
        padding: 3px 8px;
        font-size: 11px;
        cursor: pointer;
    }

    .pack-tabs button.active {
        background: var(--sig-accent, #3a76f0);
        color: #fff;
    }

    .pack-meta {
        display: flex;
        align-items: center;
        justify-content: space-between;
        padding: 4px 10px;
        font-size: 11px;
        color: var(--muted);
    }

    .remove-btn {
        border: none;
        background: transparent;
        color: #f87171;
        font-size: 11px;
        cursor: pointer;
    }

    .sticker-grid {
        display: grid;
        grid-template-columns: repeat(4, 1fr);
        gap: 6px;
        padding: 8px;
        overflow-y: auto;
    }

    .sticker-tile {
        aspect-ratio: 1;
        border: none;
        border-radius: 8px;
        background: rgba(128, 128, 128, 0.1);
        cursor: pointer;
        padding: 4px;
        display: grid;
        place-items: center;
    }

    .sticker-tile:hover {
        background: rgba(128, 128, 128, 0.24);
    }

    .sticker-tile img {
        width: 100%;
        height: 100%;
        object-fit: contain;
    }

    .sticker-fallback {
        font-size: 20px;
    }

    .sticker-empty,
    .sticker-error {
        margin: 12px;
        font-size: 12px;
        text-align: center;
        color: var(--muted);
    }

    .sticker-error {
        color: #f87171;
    }
</style>
