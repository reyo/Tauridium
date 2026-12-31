<script lang="ts">
    import { onDestroy, onMount, tick } from "svelte";
    import { openExternalUrl } from "../../lib/api";
    import {
        signalGetGifConfig,
        signalSearchGifs,
        signalSetGifConfig,
        type SignalGifItem,
        type SignalGifProvider,
    } from "./signalApi";

    interface Props {
        disabled?: boolean;
        onSelect: (gif: SignalGifItem) => Promise<void>;
        onPickLocalFile: () => void;
        onClose: () => void;
    }

    const KLIPY_KEYS_URL = "https://partner.klipy.com/api-keys";
    const GIPHY_KEYS_URL = "https://developers.giphy.com/dashboard/";
    const SEARCH_DEBOUNCE_MS = 300;
    const RESULTS_LIMIT = 24;

    let { disabled = false, onSelect, onPickLocalFile, onClose }: Props = $props();

    let provider = $state<SignalGifProvider>("klipy");
    let klipyApiKey = $state("");
    let giphyApiKey = $state("");

    let draftProvider = $state<SignalGifProvider>("klipy");
    let draftKlipyKey = $state("");
    let draftGiphyKey = $state("");
    let showApiKey = $state(false);
    let configLoaded = $state(false);
    let settingsOpen = $state(false);
    let savingConfig = $state(false);
    let savedNotice = $state(false);

    let query = $state("");
    let items = $state<SignalGifItem[]>([]);
    let loading = $state(false);
    let sendingId = $state<string | null>(null);
    let errorMsg = $state<string | null>(null);

    let searchInputEl = $state<HTMLInputElement | null>(null);
    let debounceTimer: ReturnType<typeof setTimeout> | null = null;
    let savedTimer: ReturnType<typeof setTimeout> | null = null;
    let searchSeq = 0;

    const activeApiKey = $derived(provider === "giphy" ? giphyApiKey : klipyApiKey);
    const hasConfiguredKey = $derived(activeApiKey.trim().length > 0);
    const showingSettings = $derived(configLoaded && (settingsOpen || !hasConfiguredKey));
    const providerLabel = $derived(provider === "giphy" ? "GIPHY" : "KLIPY");
    const draftProviderLabel = $derived(draftProvider === "giphy" ? "GIPHY" : "KLIPY");
    const draftKeyValue = $derived(draftProvider === "giphy" ? draftGiphyKey : draftKlipyKey);

    function setDraftKeyValue(next: string) {
        if (draftProvider === "giphy") {
            draftGiphyKey = next;
        } else {
            draftKlipyKey = next;
        }
    }

    async function fetchGifs(searchText: string) {
        if (!hasConfiguredKey) {
            items = [];
            return;
        }
        const seq = ++searchSeq;
        loading = true;
        errorMsg = null;
        try {
            const loaded = await signalSearchGifs(searchText, RESULTS_LIMIT);
            if (seq !== searchSeq) return;
            items = loaded;
        } catch (err) {
            if (seq !== searchSeq) return;
            items = [];
            errorMsg = `${err}`;
        } finally {
            if (seq === searchSeq) loading = false;
        }
    }

    function scheduleSearch() {
        if (debounceTimer) clearTimeout(debounceTimer);
        debounceTimer = setTimeout(() => {
            debounceTimer = null;
            void fetchGifs(query);
        }, SEARCH_DEBOUNCE_MS);
    }

    async function handleSaveConfig(event: SubmitEvent) {
        event.preventDefault();
        if (savingConfig) return;
        savingConfig = true;
        errorMsg = null;
        try {
            const updated = await signalSetGifConfig({
                provider: draftProvider,
                klipyApiKey: draftKlipyKey,
                giphyApiKey: draftGiphyKey,
            });
            provider = updated.provider;
            klipyApiKey = updated.klipy_api_key;
            giphyApiKey = updated.giphy_api_key;
            draftProvider = updated.provider;
            draftKlipyKey = updated.klipy_api_key;
            draftGiphyKey = updated.giphy_api_key;
            savedNotice = true;
            if (savedTimer) clearTimeout(savedTimer);
            savedTimer = setTimeout(() => {
                savedNotice = false;
            }, 2200);

            const nextKey = updated.provider === "giphy" ? updated.giphy_api_key : updated.klipy_api_key;
            if (nextKey.trim().length > 0) {
                settingsOpen = false;
                await tick();
                searchInputEl?.focus();
                await fetchGifs(query);
            }
        } catch (err) {
            errorMsg = `${err}`;
        } finally {
            savingConfig = false;
        }
    }

    async function handlePickGif(gif: SignalGifItem) {
        if (disabled || sendingId) return;
        sendingId = gif.id;
        errorMsg = null;
        try {
            await onSelect(gif);
        } catch (err) {
            errorMsg = `${err}`;
        } finally {
            sendingId = null;
        }
    }

    function openProviderPortal() {
        const url = draftProvider === "giphy" ? GIPHY_KEYS_URL : KLIPY_KEYS_URL;
        void openExternalUrl(url).catch((err) => {
            errorMsg = `${err}`;
        });
    }

    function handleWindowKeydown(event: KeyboardEvent) {
        if (event.key === "Escape") {
            event.preventDefault();
            onClose();
        }
    }

    onMount(async () => {
        try {
            const cfg = await signalGetGifConfig();
            provider = cfg.provider === "giphy" ? "giphy" : "klipy";
            klipyApiKey = cfg.klipy_api_key ?? "";
            giphyApiKey = cfg.giphy_api_key ?? "";
            draftProvider = provider;
            draftKlipyKey = klipyApiKey;
            draftGiphyKey = giphyApiKey;
            configLoaded = true;
            if (hasConfiguredKey) {
                await tick();
                searchInputEl?.focus();
                await fetchGifs("");
            } else {
                settingsOpen = true;
            }
        } catch (err) {
            configLoaded = true;
            settingsOpen = true;
            errorMsg = `${err}`;
        }
    });

    onDestroy(() => {
        if (debounceTimer) clearTimeout(debounceTimer);
        if (savedTimer) clearTimeout(savedTimer);
    });
</script>

<svelte:window onkeydown={handleWindowKeydown} />

<div class="gif-popover" role="dialog" aria-label="GIF picker">
    <div class="gif-header">
        {#if !showingSettings}
            <input
                bind:this={searchInputEl}
                class="gif-search"
                type="search"
                bind:value={query}
                oninput={scheduleSearch}
                onkeydown={(e) => {
                    if (e.key === "Enter") {
                        e.preventDefault();
                        if (debounceTimer) clearTimeout(debounceTimer);
                        void fetchGifs(query);
                    }
                }}
                placeholder={`Search ${providerLabel}…`}
                aria-label={`Search ${providerLabel} GIFs`}
                disabled={disabled || !!sendingId}
            />
        {:else}
            <span class="gif-settings-title">GIF API Settings</span>
        {/if}

        {#if savedNotice}
            <span class="saved-badge">Saved</span>
        {/if}

        <button
            class="icon-btn"
            class:active={showingSettings}
            type="button"
            title="Configure GIF provider and API key"
            aria-label="Configure GIF provider and API key"
            onclick={() => {
                if (showingSettings && hasConfiguredKey) {
                    settingsOpen = false;
                } else {
                    draftProvider = provider;
                    draftKlipyKey = klipyApiKey;
                    draftGiphyKey = giphyApiKey;
                    settingsOpen = true;
                }
                errorMsg = null;
            }}
        >
            ⚙
        </button>
        <button
            class="icon-btn"
            type="button"
            title="Close GIF picker"
            aria-label="Close GIF picker"
            onclick={onClose}
        >
            ✕
        </button>
    </div>

    {#if showingSettings}
        <form class="gif-setup" onsubmit={handleSaveConfig}>
            <div class="provider-tabs" role="radiogroup" aria-label="GIF provider">
                <button
                    class="provider-tab"
                    class:selected={draftProvider === "klipy"}
                    type="button"
                    role="radio"
                    aria-checked={draftProvider === "klipy"}
                    onclick={() => {
                        draftProvider = "klipy";
                        errorMsg = null;
                    }}
                >
                    <span>KLIPY</span>
                    <small>Free API</small>
                </button>
                <button
                    class="provider-tab"
                    class:selected={draftProvider === "giphy"}
                    type="button"
                    role="radio"
                    aria-checked={draftProvider === "giphy"}
                    onclick={() => {
                        draftProvider = "giphy";
                        errorMsg = null;
                    }}
                >
                    <span>GIPHY</span>
                    <small>Free beta key</small>
                </button>
            </div>

            <p class="setup-hint">
                {#if draftProvider === "klipy"}
                    Create a free KLIPY API key once and paste it below. Your key stays local on this device.
                {:else}
                    Create a free GIPHY API key once and paste it below. Your key stays local on this device.
                {/if}
            </p>

            <button class="portal-link" type="button" onclick={openProviderPortal}>
                Get free {draftProviderLabel} API key ↗
            </button>

            <div class="key-row">
                <input
                    class="key-input"
                    type={showApiKey ? "text" : "password"}
                    value={draftKeyValue}
                    oninput={(e) => setDraftKeyValue((e.currentTarget as HTMLInputElement).value)}
                    placeholder={`Paste your ${draftProviderLabel} API key…`}
                    autocomplete="off"
                    spellcheck="false"
                    disabled={savingConfig}
                />
                <button
                    class="icon-btn text-btn"
                    type="button"
                    onclick={() => (showApiKey = !showApiKey)}
                    title={showApiKey ? "Hide API key" : "Show API key"}
                >
                    {showApiKey ? "Hide" : "Show"}
                </button>
            </div>

            {#if errorMsg}
                <p class="gif-error">{errorMsg}</p>
            {/if}

            <div class="setup-actions">
                {#if hasConfiguredKey}
                    <button
                        class="secondary-btn"
                        type="button"
                        onclick={() => {
                            settingsOpen = false;
                            errorMsg = null;
                        }}
                    >
                        Back
                    </button>
                {/if}
                <button
                    class="primary-btn"
                    type="submit"
                    disabled={savingConfig ||
                        (!draftKeyValue.trim() &&
                            !(draftProvider === "giphy" ? giphyApiKey : klipyApiKey))}
                >
                    {savingConfig
                        ? "Saving…"
                        : draftKeyValue.trim()
                          ? "Save & Browse GIFs"
                          : "Clear key"}
                </button>
            </div>
        </form>
    {:else}
        <div class="gif-body">
            {#if errorMsg}
                <div class="gif-state">
                    <p class="gif-error">{errorMsg}</p>
                    <button
                        class="secondary-btn"
                        type="button"
                        onclick={() => {
                            settingsOpen = true;
                            errorMsg = null;
                        }}
                    >
                        Check API key
                    </button>
                </div>
            {:else if loading && items.length === 0}
                <div class="gif-state">Loading {query.trim() ? "results" : "trending GIFs"}…</div>
            {:else if items.length === 0}
                <div class="gif-state">No matching GIFs found.</div>
            {:else}
                <div class="gif-grid" class:busy={!!sendingId}>
                    {#each items as gif (gif.id)}
                        <button
                            class="gif-tile"
                            class:sending={sendingId === gif.id}
                            type="button"
                            title={gif.title}
                            disabled={disabled || !!sendingId}
                            onclick={() => handlePickGif(gif)}
                        >
                            <img
                                src={gif.preview_url}
                                alt={gif.title}
                                loading="lazy"
                                decoding="async"
                            />
                            {#if sendingId === gif.id}
                                <span class="tile-sending">Sending…</span>
                            {/if}
                        </button>
                    {/each}
                </div>
            {/if}
        </div>
    {/if}

    <div class="gif-footer">
        <span class="gif-attribution">Powered by {providerLabel}</span>
        <button
            class="upload-link"
            type="button"
            disabled={disabled || !!sendingId}
            onclick={() => {
                onClose();
                onPickLocalFile();
            }}
        >
            Upload local file…
        </button>
    </div>
</div>

<style>
    .gif-popover {
        position: absolute;
        left: 14px;
        bottom: calc(100% + 8px);
        width: min(440px, calc(100% - 28px));
        max-height: 390px;
        z-index: 30;
        display: flex;
        flex-direction: column;
        border: 1px solid var(--border2);
        border-radius: 12px;
        background: var(--panel);
        box-shadow: 0 12px 32px rgba(0, 0, 0, 0.36);
        overflow: hidden;
    }

    .gif-header {
        display: flex;
        align-items: center;
        gap: 6px;
        padding: 8px 10px;
        border-bottom: 1px solid var(--border);
        background: var(--card);
    }

    .gif-search,
    .key-input {
        font-family: inherit;
        flex: 1;
        min-width: 0;
        height: 32px;
        padding: 0 10px;
        border: 1px solid var(--border2);
        border-radius: 7px;
        background: var(--input);
        color: var(--text);
        font: inherit;
        font-size: 12.5px;
    }

    .gif-search:focus,
    .key-input:focus {
        outline: none;
        border-color: var(--accent);
    }

    .gif-settings-title {
        flex: 1;
        font-size: 13px;
        font-weight: 600;
        color: var(--text);
        padding-left: 2px;
    }

    .saved-badge {
        flex: none;
        padding: 2px 7px;
        border-radius: 999px;
        background: #1f8f63;
        color: #ffffff;
        font-size: 11px;
        font-weight: 600;
    }

    .icon-btn {
        flex: none;
        height: 30px;
        min-width: 30px;
        padding: 0 6px;
        border: 1px solid var(--border2);
        border-radius: 7px;
        background: transparent;
        color: var(--muted);
        font: inherit;
        font-size: 13px;
        cursor: pointer;
        display: inline-flex;
        align-items: center;
        justify-content: center;
    }

    .icon-btn:hover,
    .icon-btn.active {
        background: var(--hover);
        color: var(--text);
        border-color: var(--accent);
    }

    .icon-btn.text-btn {
        font-size: 11.5px;
        padding: 0 8px;
    }

    .gif-setup {
        padding: 12px;
        display: flex;
        flex-direction: column;
        gap: 10px;
    }

    .provider-tabs {
        display: grid;
        grid-template-columns: repeat(2, minmax(0, 1fr));
        gap: 8px;
    }

    .provider-tab {
        display: flex;
        flex-direction: column;
        align-items: flex-start;
        gap: 2px;
        padding: 8px 10px;
        border: 1px solid var(--border2);
        border-radius: 8px;
        background: var(--input);
        color: var(--text);
        font: inherit;
        font-size: 12.5px;
        font-weight: 600;
        cursor: pointer;
        text-align: left;
    }

    .provider-tab small {
        font-size: 11px;
        font-weight: 400;
        color: var(--muted);
    }

    .provider-tab.selected {
        border-color: var(--accent);
        background: color-mix(in srgb, var(--accent) 16%, var(--input));
    }

    .setup-hint {
        margin: 0;
        font-size: 12px;
        line-height: 1.4;
        color: var(--muted);
    }

    .portal-link {
        align-self: flex-start;
        padding: 0;
        border: none;
        background: transparent;
        color: var(--accent);
        font: inherit;
        font-size: 12px;
        font-weight: 600;
        cursor: pointer;
    }

    .portal-link:hover {
        text-decoration: underline;
    }

    .key-row {
        display: flex;
        align-items: center;
        gap: 6px;
    }

    .setup-actions {
        display: flex;
        justify-content: flex-end;
        gap: 8px;
    }

    .primary-btn,
    .secondary-btn {
        height: 32px;
        padding: 0 12px;
        border-radius: 7px;
        font: inherit;
        font-size: 12px;
        font-weight: 600;
        cursor: pointer;
    }

    .primary-btn {
        border: 1px solid transparent;
        background: var(--accent);
        color: #ffffff;
    }

    .primary-btn:disabled {
        opacity: 0.5;
        cursor: not-allowed;
    }

    .secondary-btn {
        border: 1px solid var(--border2);
        background: var(--input);
        color: var(--text);
    }

    .secondary-btn:hover {
        background: var(--hover);
    }

    .gif-body {
        flex: 1;
        min-height: 220px;
        max-height: 290px;
        overflow-y: auto;
        padding: 8px;
    }

    .gif-state {
        min-height: 200px;
        display: flex;
        flex-direction: column;
        align-items: center;
        justify-content: center;
        gap: 8px;
        text-align: center;
        color: var(--muted);
        font-size: 12.5px;
        padding: 12px;
    }

    .gif-error {
        margin: 0;
        color: #ff6b6b;
        font-size: 12px;
        line-height: 1.35;
    }

    .gif-grid {
        display: grid;
        grid-template-columns: repeat(3, minmax(0, 1fr));
        gap: 6px;
    }

    .gif-grid.busy .gif-tile:not(.sending) {
        opacity: 0.55;
    }

    .gif-tile {
        position: relative;
        aspect-ratio: 4 / 3;
        padding: 0;
        border: 1px solid var(--border);
        border-radius: 8px;
        background: var(--card);
        overflow: hidden;
        cursor: pointer;
        display: block;
    }

    .gif-tile:hover:not(:disabled) {
        border-color: var(--accent);
    }

    .gif-tile:disabled {
        cursor: wait;
    }

    .gif-tile img {
        width: 100%;
        height: 100%;
        object-fit: cover;
        display: block;
    }

    .tile-sending {
        position: absolute;
        inset: 0;
        display: grid;
        place-items: center;
        background: rgba(0, 0, 0, 0.55);
        color: #ffffff;
        font-size: 11.5px;
        font-weight: 700;
    }

    .gif-footer {
        display: flex;
        align-items: center;
        justify-content: space-between;
        gap: 8px;
        padding: 6px 10px;
        border-top: 1px solid var(--border);
        background: var(--card);
        font-size: 11px;
        color: var(--muted);
    }

    .gif-attribution {
        font-weight: 600;
        letter-spacing: 0.02em;
    }

    .upload-link {
        border: none;
        padding: 0;
        background: transparent;
        color: var(--muted);
        font: inherit;
        font-size: 11px;
        cursor: pointer;
    }

    .upload-link:hover:not(:disabled) {
        color: var(--text);
        text-decoration: underline;
    }
</style>
