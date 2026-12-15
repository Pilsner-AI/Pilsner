import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { bindWorkspaceEngine } from "@/runtime/workspace-engine";
import { resolveActivePromptSeq, type ChatOutlinePrompt } from "./model";
import { ChatOutlineIndex } from "./rust-index";

const wasm = process.env.PILSNER_TEST_WORKSPACE_WASM;

async function bind() {
  const { instance } = await WebAssembly.instantiate(readFileSync(wasm!), {});
  return bindWorkspaceEngine(instance.exports as unknown as Parameters<typeof bindWorkspaceEngine>[0]);
}

function makePrompts(count: number): ChatOutlinePrompt[] {
  return Array.from({ length: count }, (_, rank) => ({
    seq: (rank + 1) * 7,
    timestamp: "2026-12-15T00:00:00.000Z",
    preview: "Synthetic message " + rank,
  }));
}

describe.runIf(Boolean(wasm))("Rust Chat outline index", () => {
  it("preserves the active prompt before, between, and after prompts, including bridge loss", async () => {
    const call = await bind();
    const prompts = makePrompts(1_500);
    let fail = false;
    let lookups = 0;
    let releases = 0;
    const index = new ChatOutlineIndex(prompts, <Result>(request: object) => {
      if ("kind" in request && request.kind === "outline_at") {
        lookups++;
        if (fail) return;
      }
      if ("kind" in request && request.kind === "release") releases++;
      return call<Result>(request);
    });
    const positions = [null, 0, 7, 8, 13, 14, 15, 10_500, 12_000, 6];
    expect(positions.map((anchor) => index.at(anchor))).toEqual(
      positions.map((anchor) => resolveActivePromptSeq(prompts, anchor)),
    );
    expect(lookups).toBe(5);
    fail = true;
    expect(index.at(47)).toBe(42);
    expect(releases).toBe(1);
    expect(index.at(50)).toBe(49);
    expect(lookups).toBe(6);
  });

  it.runIf(process.env.PILSNER_PROFILE_OUTLINE === "1")(
    "profiles scrolling a long outline against the pre-index scan",
    async () => {
      const call = await bind();
      const prompts = makePrompts(20_000);
      // Scroll through a loaded region near the end, then jump back through older turns.
      const anchors = Array.from({ length: 2_000 }, (_, i) =>
        i < 1_800 ? prompts[17_000]!.seq + 2 * i : 41 * (i - 1_800),
      );
      const baseline: number[] = [];
      const indexed: number[] = [];
      const setup: number[] = [];
      for (let trial = 0; trial < 9; trial++) {
        const previous = () => {
          const start = performance.now();
          const result = anchors.map((anchor) => resolveActivePromptSeq(prompts, anchor));
          if (trial >= 2) baseline.push(performance.now() - start);
          return result;
        };
        const rust = () => {
          const start = performance.now();
          const index = new ChatOutlineIndex(prompts, call);
          const ready = performance.now();
          const result = anchors.map((anchor) => index.at(anchor));
          if (trial >= 2) {
            setup.push(ready - start);
            indexed.push(performance.now() - ready);
          }
          index.dispose();
          return result;
        };
        if (trial % 2 === 0) expect(rust()).toEqual(previous());
        else expect(previous()).toEqual(rust());
      }
      const median = (samples: number[]) => samples.toSorted((a, b) => a - b)[3]!.toFixed(2);
      process.stdout.write(
        `Outline: ${prompts.length} prompts / ${anchors.length} scroll positions: previous ${median(baseline)} ms; Rust WASM ${median(indexed)} ms; setup ${median(setup)} ms\n`,
      );
    },
  );
});
