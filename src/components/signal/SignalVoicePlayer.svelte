<script lang="ts">
    import { formatDuration } from "./signalFormat";

    interface Props {
        src: string;
        seed?: number;
        outgoing?: boolean;
    }

    const SPEEDS = [1, 1.5, 2] as const;
    let { src, seed = 1, outgoing = false }: Props = $props();

    let audioEl = $state<HTMLAudioElement | null>(null);
    let playing = $state(false);
    let currentTime = $state(0);
    let duration = $state(0);
    let speedIndex = $state(0);

    const bars = $derived.by(() => {
        const out: number[] = [];
        let state = (seed >>> 0) || 1337;
        for (let i = 0; i < 24; i++) {
            state = (state * 1664525 + 1013904223) >>> 0;
            const pct = 28 + (state % 72);
            out.push(pct);
        }
        return out;
    });

    const progress = $derived(duration > 0 ? Math.min(1, currentTime / duration) : 0);
    const speed = $derived(SPEEDS[speedIndex]);

    function togglePlay() {
        if (!audioEl) return;
        if (playing) {
            audioEl.pause();
        } else {
            audioEl.playbackRate = speed;
            void audioEl.play();
        }
    }

    function cycleSpeed() {
        speedIndex = (speedIndex + 1) % SPEEDS.length;
        if (audioEl) {
            audioEl.playbackRate = SPEEDS[speedIndex];
        }
    }

    function seekBar(index: number) {
        if (!audioEl || duration <= 0) return;
        audioEl.currentTime = ((index + 0.5) / bars.length) * duration;
    }
</script>

<div class="voice-player" class:outgoing>
    <audio
        bind:this={audioEl}
        {src}
        preload="metadata"
        onplay={() => (playing = true)}
        onpause={() => (playing = false)}
        onended={() => {
            playing = false;
            currentTime = 0;
        }}
        ontimeupdate={() => (currentTime = audioEl?.currentTime ?? 0)}
        onloadedmetadata={() => {
            const d = audioEl?.duration ?? 0;
            duration = Number.isFinite(d) ? d : 0;
        }}
    ></audio>

    <button
        type="button"
        class="voice-play-btn"
        onclick={togglePlay}
        title={playing ? "Pause voice message" : "Play voice message"}
    >
        {playing ? "❚❚" : "▶"}
    </button>

    <div class="voice-wave" role="group" aria-label="Voice message waveform">
        {#each bars as height, idx (idx)}
            <button
                type="button"
                class="wave-bar"
                class:filled={idx / bars.length <= progress}
                style={`height: ${height}%`}
                onclick={() => seekBar(idx)}
                aria-label={`Seek to ${Math.round((idx / bars.length) * 100)}%`}
            ></button>
        {/each}
    </div>

    <span class="voice-time">{formatDuration(playing || currentTime > 0 ? currentTime : duration)}</span>

    <button type="button" class="voice-speed-btn" onclick={cycleSpeed} title="Playback speed">
        {speed}x
    </button>
</div>

<style>
    .voice-player {
        display: flex;
        align-items: center;
        gap: 8px;
        min-width: 220px;
        padding: 4px 2px;
    }

    .voice-play-btn {
        font-family: inherit;
        width: 30px;
        height: 30px;
        flex: 0 0 auto;
        border-radius: 50%;
        border: none;
        background: rgba(255, 255, 255, 0.22);
        color: inherit;
        font-size: 11px;
        cursor: pointer;
        display: grid;
        place-items: center;
    }

    .voice-player:not(.outgoing) .voice-play-btn {
        background: var(--sig-accent, #2c6bed);
        color: #fff;
    }

    .voice-wave {
        flex: 1;
        height: 26px;
        display: flex;
        align-items: center;
        gap: 2px;
        min-width: 96px;
    }

    .wave-bar {
        flex: 1;
        min-width: 2px;
        border: none;
        padding: 0;
        border-radius: 2px;
        background: currentColor;
        opacity: 0.28;
        cursor: pointer;
    }

    .wave-bar.filled {
        opacity: 0.95;
    }

    .voice-time {
        font-size: 11px;
        font-variant-numeric: tabular-nums;
        opacity: 0.85;
        min-width: 30px;
        text-align: right;
    }

    .voice-speed-btn {
        border: 1px solid currentColor;
        background: transparent;
        color: inherit;
        opacity: 0.85;
        border-radius: 999px;
        font-size: 10px;
        font-weight: 600;
        padding: 2px 6px;
        cursor: pointer;
    }

    .voice-speed-btn:hover {
        opacity: 1;
    }
</style>
