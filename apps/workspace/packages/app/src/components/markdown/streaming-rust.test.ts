import { readFileSync } from "node:fs";
import { gfmTableFromMarkdown } from "mdast-util-gfm-table";
import { fromMarkdown } from "mdast-util-from-markdown";
import { gfmTable } from "micromark-extension-gfm-table";
import { describe, expect, it } from "vitest";
import { bindWorkspaceEngine, type WorkspaceEngine } from "@/runtime/workspace-engine";
import { createStreamingMarkdownSplitter, type StreamingMarkdownParser } from "./streaming";

const wasm = process.env.PILSNER_TEST_WORKSPACE_WASM;
const profile = process.env.PILSNER_PROFILE_MARKDOWN_FENCE === "1";
const tick = String.fromCharCode(96);
const code = tick.repeat(4);
const tilde = "~".repeat(5);

async function rust(): Promise<WorkspaceEngine> {
  const { instance } = await WebAssembly.instantiate(readFileSync(wasm!), {});
  return bindWorkspaceEngine(instance.exports as unknown as Parameters<typeof bindWorkspaceEngine>[0]);
}

function codeLine(index: number, eol = "\n"): string {
  return "const row_" + index + ' = "' + "abcd".repeat(28) + ' \u{1f9ea}";' + eol;
}

function heldFence(opener = code + "ts", eol = "\n", prefix = "Before the example.\n\n"): string {
  return prefix.replaceAll("\n", eol) + opener + eol +
    Array.from({ length: 160 }, (_, index) => codeLine(index, eol)).join("");
}

type FenceCall = {
  kind: "markdown_fence";
  marker?: { char: string; length: number } | null;
  lines: string;
};

function traced(engine: WorkspaceEngine, calls: FenceCall[]): WorkspaceEngine {
  return <Result>(request: object): Result | undefined => {
    if ("kind" in request && request.kind === "markdown_fence") calls.push(request as FenceCall);
    return engine<Result>(request);
  };
}

function measured(engine?: WorkspaceEngine) {
  const work = { calls: 0, units: 0 };
  const parse: StreamingMarkdownParser = (lines) => {
    work.calls++;
    work.units += lines.length;
    return fromMarkdown(lines, {
      extensions: [gfmTable()],
      mdastExtensions: [gfmTableFromMarkdown()],
    });
  };
  return { split: createStreamingMarkdownSplitter(parse, engine), work };
}

function compare(frames: string[], engine?: WorkspaceEngine) {
  const fallback = createStreamingMarkdownSplitter();
  const accelerated = createStreamingMarkdownSplitter(undefined, engine);
  frames.forEach((source, index) => {
    const actual = accelerated(source);
    expect(actual, "split at frame " + index).toEqual(fallback(source));
    expect(actual.head.join("") + actual.tail, "lossless frame " + index).toBe(source);
  });
}

function reveal(start: string, ...additions: string[]): string[] {
  return [start, ...additions.map((addition) => (start += addition))];
}

const long = heldFence();
const syntaxCases = {
  "backtick length, indentation, trailing text, CRLF and non-BMP text":
    reveal(heldFence("   " + code + "tsx", "\r\n", "Intro \u{1f9ea}.\n\n"),
      "const emoji = '\ud83e", "\uddea';", "\r", "\n",
      tick.repeat(3) + "\r\n", tilde + "\r\n", code + " not a closer\r\n",
      "    " + code + "\r\n", "  " + tick.repeat(6) + "\t", "\r", "\n",
      "\r\nAfter.\r\n\r\nLast.\r\n"),
  "tilde info, mixed markers, short match and a matching closer":
    reveal(heldFence(tilde + " example " + tick), code + "\n", "~~~~\n",
      " ~~~~~nope\n", "   ~~~~~~~  ", "\n", "\nAfter.\n\nEnd.\n"),
  "HTML block before a long fence": reveal(
    "<div>body</div>\n\n" + long, "still code\n", code + "\n", "\nAfter.\n\nEnd.\n"),
  "definition introduced after a closed fence": reveal(
    "See [label].\n\n" + long, "[literal]: in code\n", code + "\n",
    "\nAfter.\n\n", "[label]: /target\n", "\nEnd.\n"),
  "block math before and after a long fence": reveal(
    "Intro.\n\n$$\nx^2\n\n+ y^2\n$$\n\n" + long, "$$ inside the code\n",
    code + "\n", "\n$$\nz^2\n", "\n$$\n\nLast.\n"),
  "quote and list fences remain in their containers":
    reveal("> " + code + "ts\n" + Array.from({ length: 160 }, (_, i) => "> " + codeLine(i)).join(""),
      "> " + code + "\n", "\n- item\n\n  ~~~\n  nested\n", "  ~~~\n\nLast.\n"),
  "edit, deletion and reset clear incremental state": [
    long, long + codeLine(160), long.replace("Before the example.", "Edited prefix."),
    long.replace(code + "ts", "    " + code + "ts"), long.slice(0, -200),
    "", "Reset.\n\nNew block.\n", heldFence(tilde), heldFence(tilde) + tilde + "\n\nFinal.\n",
  ],
};

it("keeps the fallback output when the engine is absent or returns an invalid marker", () => {
  const frames = reveal(long, codeLine(160), codeLine(161), code + "\n", "\nAfter.\n\nEnd.\n");
  compare(frames);
  compare(frames, null as unknown as WorkspaceEngine);
  for (const invalid of [
    undefined, null, false, {}, { char: "x", length: 4 }, { char: tick, length: -1 },
    { char: "~", length: 4 }, { char: tick, length: 3 }, { char: tick, length: Number.MAX_SAFE_INTEGER },
  ]) {
    const calls: FenceCall[] = [];
    compare(frames, traced(<Result>() => invalid as Result, calls));
    expect(calls.length).toBeGreaterThan(0);
  }
});

describe.runIf(Boolean(wasm))("Rust streaming Markdown fences", () => {
  it.each(Object.entries(syntaxCases))("matches the TypeScript split for %s", async (_name, frames) => {
    compare(frames, await rust());
  });

  it("analyzes each completed fence delta once and falls back when a closer arrives", async () => {
    const calls: FenceCall[] = [];
    const { split, work } = measured(traced(await rust(), calls));
    const fallback = createStreamingMarkdownSplitter();
    let source = long;
    const match = (next: string) => expect(split(next)).toEqual(fallback(next));
    match(source);
    match(source += codeLine(160));
    expect(calls.length).toBeGreaterThan(0);

    const workBefore = { ...work };
    const callsBefore = calls.length;
    for (const unfinished of ["c", "const sample", "const sample = '\ud83e", "const sample = '\ud83e\uddea'\r"]) {
      match(source + unfinished);
    }
    expect(work).toEqual(workBefore);
    expect(calls).toHaveLength(callsBefore);

    const delta = "const sample = '\u{1f9ea}'\r\n" + codeLine(161);
    match(source += delta);
    expect(work).toEqual(workBefore);
    expect(calls.slice(callsBefore)).toEqual([
      { kind: "markdown_fence", marker: { char: tick, length: 4 }, lines: delta },
    ]);

    match(source += code + "\n\nAfter.\n");
    expect(work.calls).toBeGreaterThan(workBefore.calls);
    const closed = split(source);
    expect(closed.head.join("")).toContain(code + "\n\n");
    expect(closed.tail).toBe("After.\n");
  });

  it("falls back if the Rust engine stops returning valid results during an open fence", async () => {
    const wasmEngine = await rust();
    let unavailable = false;
    let requests = 0;
    const split = createStreamingMarkdownSplitter(undefined, <Result>(request: object) => {
      requests++;
      return unavailable ? null as Result : wasmEngine<Result>(request);
    });
    const fallback = createStreamingMarkdownSplitter();
    const match = (source: string) => expect(split(source)).toEqual(fallback(source));
    const held = long + codeLine(160);
    match(long);
    match(held);
    expect(requests).toBeGreaterThan(0);
    unavailable = true;
    match(held + code + "\n\nNext.\n");
    match("Replacement.\n\nOther.\n");
    unavailable = false;
    match(heldFence(tilde) + codeLine(160));
  });

  it("reduces full-parser input on a fixed long fenced stream", async () => {
    const suffix = Array.from({ length: 24 }, (_, index) =>
      codeLine(160 + index)).concat(code + "\n\nAfter.\n");
    const frames = reveal(long, ...suffix);
    const engine = await rust();
    function trial(call?: WorkspaceEngine) {
      const parser = measured(call);
      const started = performance.now();
      const output = frames.map(parser.split);
      return { ms: performance.now() - started, output, ...parser.work };
    }
    const times = { ts: [] as number[], rust: [] as number[] };
    const trials = profile ? 7 : 1;
    let units = { ts: 0, rust: 0 };
    for (let index = 0; index < trials; index++) {
      const first = index % 2 === 0 ? trial() : trial(engine);
      const second = index % 2 === 0 ? trial(engine) : trial();
      const [ts, native] = index % 2 === 0 ? [first, second] : [second, first];
      expect(native.output).toEqual(ts.output);
      expect(native.calls).toBeLessThan(ts.calls);
      expect(native.units).toBeLessThan(ts.units / 2);
      units = { ts: ts.units, rust: native.units };
      if (index > 1) {
        times.ts.push(ts.ms);
        times.rust.push(native.ms);
      }
    }
    if (profile) {
      const median = (samples: number[]) => samples.sort((a, b) => a - b)[2]!.toFixed(2);
      process.stdout.write("Markdown fence: " + frames.length + " reveals, " + frames.at(-1)!.length +
        " UTF-16 units; TS " + median(times.ts) + " ms / " + units.ts + " parsed; Rust " +
        median(times.rust) + " ms / " + units.rust + " parsed\n");
    }
  }, 30_000);
});
