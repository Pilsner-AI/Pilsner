// Modified for Pilsner: synthesize a quiet, non-musical waiting pulse locally.
import type { AudioPlaybackSource } from "@/audio/audio-engine-types";

export interface ThinkingCue {
  source: AudioPlaybackSource;
  durationMs: number;
}

const RATE = 16_000;
const SAMPLES = Math.round(RATE * 0.12);

export async function loadThinkingCue(): Promise<ThinkingCue> {
  const pcm = new DataView(new ArrayBuffer(SAMPLES * 2));
  // A brief, softly filtered noise transient, with silence at both ends.
  let seed = 0x54c29a;
  let filtered = 0;
  for (let i = 0; i < SAMPLES; i++) {
    seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
    filtered += 0.32 * (seed / 0x80000000 - 1 - filtered);
    const t = i / (SAMPLES - 1);
    const envelope = Math.min(1, t * 24) * (1 - t) ** 3;
    pcm.setInt16(i * 2, Math.round(3600 * envelope * filtered), true);
  }
  return {
    durationMs: (1000 * SAMPLES) / RATE,
    source: {
      size: pcm.byteLength,
      type: "audio/pcm;rate=16000;bits=16",
      async arrayBuffer() {
        return pcm.buffer.slice(0);
      },
    },
  };
}
