<script lang="ts">
    import { openExternalUrl } from "../../lib/api";
    import {
        signalGetAttachment,
        signalListThreadMedia,
        type SignalThreadMediaItem,
    } from "./signalApi";

    interface Props {
        threadId: string;
        title: string;
        onSaveAttachment: (timestamp: number, attachmentIndex: number, fileName: string | null) => void;
        onClose: () => void;
    }

    let { threadId, title, onSaveAttachment, onClose }: Props = $props();

    let tab = $state<"media" | "files" | "links">("media");
    let items = $state<SignalThreadMediaItem[]>([]);
    let loading = $state(false);
    let error = $state("");
    let thumbs = $state<Record<string, string>>({});
    const inFlight = new Set<string>();

    async function load(activeTab: "media" | "files" | "links") {
        loading = true;
        error = "";
        try {
            items = await signalListThreadMedia(threadId, activeTab, 200);
        } catch (err) {
            error = err instanceof Error ? err.message : String(err);
            items = [];
        } finally {
            loading = false;
        }
    }

    async function ensureThumb(item: SignalThreadMediaItem) {
        if (item.attachment_index === null || item.is_video) return;
        const key = `${item.timestamp}:${item.attachment_index}`;
        if (thumbs[key] || inFlight.has(key)) return;
        inFlight.add(key);
        try {
            const data = await signalGetAttachment(threadId, item.timestamp, item.attachment_index);
            thumbs = {
                ...thumbs,
                [key]: `data:${data.content_type};base64,${data.data_base64}`,
            };
        } catch {
            // Skip unavailable preview
        } finally {
            inFlight.delete(key);
        }
    }

    $effect(() => {
        void load(tab);
    });

    $effect(() => {
        if (tab !== "media") return;
        for (const item of items.slice(0, 60)) {
            void ensureThumb(item);
        }
    });

    function formatSize(bytes: number | null): string {
        if (!bytes || bytes <= 0) return "";
        if (bytes < 1024) return `${bytes} B`;
        if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
        return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
    }

    function openLink(url: string) {
        void openExternalUrl(url).catch(() => {});
    }
</script>

<div class="modal-backdrop" role="presentation" onclick={onClose}>
    <div
        class="modal-card"
        role="dialog"
        tabindex="-1"
        aria-label="All Media"
        onclick={(e) => e.stopPropagation()}
        onkeydown={(e) => {
            if (e.key === "Escape") onClose();
        }}
    >
        <div class="modal-head">
            <h3>All Media — {title}</h3>
            <button type="button" class="icon-btn" onclick={onClose}>✕</button>
        </div>

        <div class="tab-bar">
            <button type="button" class:active={tab === "media"} onclick={() => (tab = "media")}>
                Media
            </button>
            <button type="button" class:active={tab === "files"} onclick={() => (tab = "files")}>
                Files
            </button>
            <button type="button" class:active={tab === "links"} onclick={() => (tab = "links")}>
                Links
            </button>
        </div>

        <div class="gallery-body">
            {#if loading}
                <p class="empty-msg">Loading…</p>
            {:else if error}
                <p class="error-msg">{error}</p>
            {:else if items.length === 0}
                <p class="empty-msg">No {tab} found in this conversation.</p>
            {:else if tab === "media"}
                <div class="media-grid">
                    {#each items as item (`${item.timestamp}-${item.attachment_index}`)}
                        {@const key = `${item.timestamp}:${item.attachment_index}`}
                        <button
                            type="button"
                            class="media-tile"
                            title={`${item.file_name ?? "Media"} · ${item.sender_name}`}
                            onclick={() =>
                                item.attachment_index !== null &&
                                onSaveAttachment(item.timestamp, item.attachment_index, item.file_name)}
                        >
                            {#if thumbs[key]}
                                <img src={thumbs[key]} alt={item.file_name ?? "Media"} loading="lazy" />
                            {:else}
                                <span class="tile-badge">{item.is_gif ? "GIF" : item.is_video ? "VIDEO" : "IMG"}</span>
                            {/if}
                        </button>
                    {/each}
                </div>
            {:else if tab === "files"}
                <div class="list-wrap">
                    {#each items as item (`${item.timestamp}-${item.attachment_index}`)}
                        <div class="list-row">
                            <div class="row-text">
                                <strong>{item.file_name ?? item.content_type ?? "Attachment"}</strong>
                                <span>
                                    {item.sender_name}
                                    {#if item.size} · {formatSize(item.size)}{/if}
                                    · {new Date(item.timestamp).toLocaleDateString()}
                                </span>
                            </div>
                            {#if item.attachment_index !== null}
                                <button
                                    type="button"
                                    class="mini-btn"
                                    onclick={() =>
                                        onSaveAttachment(
                                            item.timestamp,
                                            item.attachment_index!,
                                            item.file_name,
                                        )}
                                >
                                    Save As
                                </button>
                            {/if}
                        </div>
                    {/each}
                </div>
            {:else}
                <div class="list-wrap">
                    {#each items as item (`${item.timestamp}-${item.url}`)}
                        <div class="list-row">
                            <div class="row-text">
                                <strong>{item.title || item.url}</strong>
                                <span class="link-url">{item.url}</span>
                            </div>
                            {#if item.url}
                                <button type="button" class="mini-btn" onclick={() => openLink(item.url!)}>
                                    Open
                                </button>
                            {/if}
                        </div>
                    {/each}
                </div>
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
        width: min(560px, 92vw);
        height: min(540px, 84vh);
        background: var(--panel);
        border: 1px solid var(--border);
        border-radius: 12px;
        display: flex;
        flex-direction: column;
        overflow: hidden;
        color: var(--text);
    }

    .modal-head {
        display: flex;
        align-items: center;
        justify-content: space-between;
        padding: 12px 16px;
        border-bottom: 1px solid var(--border);
    }

    .modal-head h3 {
        margin: 0;
        font-size: 14px;
    }

    .icon-btn {
        font-family: inherit;
        border: none;
        background: transparent;
        color: var(--muted);
        cursor: pointer;
        padding: 4px 6px;
        border-radius: 6px;
    }

    .tab-bar {
        display: flex;
        gap: 4px;
        padding: 8px 16px;
        border-bottom: 1px solid var(--border);
    }

    .tab-bar button {
        border: none;
        background: transparent;
        color: var(--muted);
        padding: 5px 12px;
        border-radius: 6px;
        font-size: 12px;
        font-weight: 600;
        cursor: pointer;
    }

    .tab-bar button.active {
        background: var(--sig-accent, #3a76f0);
        color: #fff;
    }

    .gallery-body {
        flex: 1;
        overflow-y: auto;
        padding: 12px 16px;
    }

    .media-grid {
        display: grid;
        grid-template-columns: repeat(3, 1fr);
        gap: 8px;
    }

    .media-tile {
        aspect-ratio: 1;
        border: 1px solid var(--border);
        border-radius: 8px;
        overflow: hidden;
        padding: 0;
        background: rgba(128, 128, 128, 0.14);
        cursor: pointer;
        display: grid;
        place-items: center;
    }

    .media-tile img {
        width: 100%;
        height: 100%;
        object-fit: cover;
    }

    .tile-badge {
        font-size: 11px;
        font-weight: 700;
        color: var(--muted);
    }

    .list-wrap {
        display: flex;
        flex-direction: column;
        gap: 8px;
    }

    .list-row {
        display: flex;
        align-items: center;
        justify-content: space-between;
        gap: 10px;
        padding: 8px 10px;
        border-radius: 8px;
        border: 1px solid var(--border);
        background: var(--bg);
    }

    .row-text {
        min-width: 0;
        display: flex;
        flex-direction: column;
        gap: 2px;
        font-size: 12px;
    }

    .row-text strong,
    .row-text span {
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
    }

    .row-text span {
        color: var(--muted);
        font-size: 11px;
    }

    .link-url {
        color: var(--sig-accent, #3a76f0);
    }

    .mini-btn {
        flex: 0 0 auto;
        border: 1px solid var(--border);
        background: transparent;
        color: var(--text);
        border-radius: 6px;
        padding: 4px 9px;
        font-size: 11px;
        cursor: pointer;
    }

    .empty-msg,
    .error-msg {
        text-align: center;
        font-size: 12px;
        color: var(--muted);
        margin-top: 24px;
    }

    .error-msg {
        color: #f87171;
    }
</style>
