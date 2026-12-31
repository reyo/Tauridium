<script lang="ts">
    import { openExternalUrl } from "../../lib/api";
    import type { SignalBodyRange } from "./signalApi";
    import { formatMessageSegments } from "./signalFormat";

    interface Props {
        body: string;
        bodyRanges?: SignalBodyRange[];
        outgoing?: boolean;
    }

    let { body, bodyRanges = [], outgoing = false }: Props = $props();
    let revealed = $state<Record<number, boolean>>({});

    const segments = $derived(formatMessageSegments(body, bodyRanges));

    function openLink(event: MouseEvent, href: string) {
        event.preventDefault();
        event.stopPropagation();
        void openExternalUrl(href);
    }

    function revealSpoiler(index: number) {
        revealed = { ...revealed, [index]: true };
    }
</script>

<div class="msg-body" class:outgoing>
    {#each segments as seg, idx (idx)}
        {#if seg.spoiler && !revealed[idx]}
            <button
                class="spoiler-mask"
                type="button"
                title="Click to reveal spoiler"
                onclick={() => revealSpoiler(idx)}
            >
                <span class="spoiler-hidden">{seg.text}</span>
            </button>
        {:else if seg.href}
            <a
                class="msg-link"
                class:bold={seg.bold}
                class:italic={seg.italic}
                class:strike={seg.strikethrough}
                href={seg.href}
                rel="noopener noreferrer"
                onclick={(e) => openLink(e, seg.href!)}
            >
                {seg.text}
            </a>
        {:else if seg.mentionName}
            <span
                class="mention-pill"
                class:bold={seg.bold}
                class:italic={seg.italic}
                class:strike={seg.strikethrough}
            >
                {seg.text}
            </span>
        {:else if seg.monospace}
            <code
                class="msg-code"
                class:bold={seg.bold}
                class:italic={seg.italic}
                class:strike={seg.strikethrough}
            >
                {seg.text}
            </code>
        {:else}
            <span
                class:bold={seg.bold}
                class:italic={seg.italic}
                class:strike={seg.strikethrough}
                class:spoiler-revealed={seg.spoiler && revealed[idx]}
            >
                {seg.text}
            </span>
        {/if}
    {/each}
</div>

<style>
    .msg-body {
        font-size: 13.5px;
        line-height: 1.44;
        white-space: pre-wrap;
        word-break: break-word;
    }

    .bold {
        font-weight: 700;
    }

    .italic {
        font-style: italic;
    }

    .strike {
        text-decoration: line-through;
    }

    .msg-link {
        color: #4f8dff;
        text-decoration: underline;
        cursor: pointer;
    }

    .msg-body.outgoing .msg-link {
        color: #dbe8ff;
    }

    .mention-pill {
        display: inline-block;
        padding: 0 5px;
        border-radius: 6px;
        background: color-mix(in srgb, #3a76f0 18%, transparent);
        color: #4f8dff;
        font-weight: 600;
    }

    .msg-body.outgoing .mention-pill {
        background: rgba(255, 255, 255, 0.2);
        color: #fff;
    }

    .msg-code {
        font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
        font-size: 12.5px;
        padding: 1px 4px;
        border-radius: 4px;
        background: rgba(127, 127, 127, 0.2);
    }

    .msg-body.outgoing .msg-code {
        background: rgba(0, 0, 0, 0.24);
    }

    .spoiler-mask {
        font-family: inherit;
        display: inline;
        border: none;
        padding: 0 4px;
        border-radius: 4px;
        background: currentColor;
        cursor: pointer;
        font: inherit;
        line-height: inherit;
        vertical-align: baseline;
    }

    .spoiler-hidden {
        opacity: 0;
        user-select: none;
    }

    .spoiler-revealed {
        background: rgba(127, 127, 127, 0.16);
        border-radius: 4px;
        padding: 0 3px;
    }
</style>
