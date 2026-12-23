#!/usr/bin/env node
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { withPinnedClients } from "./pinned_clients.mjs";

const [deps, release, main, capture] = process.argv.slice(2);
assert.ok(deps && release && main && capture,
  "usage: terminal_reflow_codec.mjs DEPS PASEO_0201 PASEO_0213 CAPTURE_JSON");
const require = createRequire(resolve(deps, "package.json"));
const { Terminal } = require("@xterm/headless");
const { build } = require("esbuild");
const { rows, cols, originalAnsi, liveAnsi, modern, legacy } = JSON.parse(readFileSync(capture, "utf8"));
const bytes = data => Buffer.from(data, "base64");
const pins = {
  "0.20.1": [release, "ccec0727196aa4790a681349656ac01bdd51100e"],
  main: [main, "78ce8ef31e010c3aaa8045b946b644d2a57e6db1"],
};

async function loadTerminal(label) {
  const [repo, sha] = pins[label];
  const source = name => execFileSync("/usr/bin/git", ["-C", resolve(repo), "show", `${sha}:${name}`],
    { encoding: "utf8", timeout: 10_000 });
  const wire = "packages/protocol/src/binary-frames/terminal-wire.ts";
  const addon = pathToFileURL(require.resolve("@xterm/addon-serialize")).href;
  const serializer = source("packages/server/src/terminal/terminal-serializer.ts");
  const bundle = await build({
    stdin: {
      contents: [source(wire), source("packages/client/src/terminal-stream-router.ts"), serializer]
        .join("\n").replace(/import \{[\s\S]*?\} from "@getpaseo\/protocol\/binary-frames\/terminal-wire";/, "")
        .replace('from "@xterm/addon-serialize"', `from ${JSON.stringify(addon)}`),
      loader: "ts",
    },
    bundle: true, write: false, platform: "node", format: "esm", external: [addon],
  });
  return import(`data:text/javascript;base64,${Buffer.from(bundle.outputFiles[0].contents).toString("base64")}`);
}

const makeTerminal = () => new Terminal({ rows, cols, scrollback: 200, allowProposedApi: true });
const write = (terminal, data) => new Promise(resolve => terminal.write(data, resolve));

function state(terminal) {
  const buffer = terminal.buffer.active;
  const lines = [];
  for (let i = 0; i < buffer.length; i++) {
    const line = buffer.getLine(i);
    const text = line.translateToString(true);
    const ink = Array.from({ length: text.length }, (_, col) => line.getCell(col).getFgColor());
    lines.push({ wrapped: line.isWrapped, text, ink });
  }
  return { lines, base: buffer.baseY, cursor: [buffer.cursorY, buffer.cursorX] };
}

await withPinnedClients(deps, release, main, async (label, { WSOutboundMessageSchema }) => {
  const { TerminalStreamOpcode: opcode, decodeTerminalStreamFrame, TerminalStreamRouter,
    createTerminalSerializer } = await loadTerminal(label);
  const reference = makeTerminal();
  const upstream = makeTerminal();
  const current = makeTerminal();
  const prior = makeTerminal();
  try {
    await write(reference, bytes(originalAnsi));
    const original = state(reference);
    assert.ok(original.base > 0 && original.lines[original.base].wrapped, "fixture must wrap across the viewport seam");
    assert.ok(original.lines.slice(1).some(line => line.text && !line.wrapped), "fixture needs a hard break");
    assert.ok(original.lines.some(line => line.ink.includes(1)), "fixture needs ANSI red text");
    await write(upstream, createTerminalSerializer(reference)());
    assert.deepEqual(state(upstream), original, `${label}: pinned xterm serializer`);

    async function consume(view, terminal, chunked) {
      const message = WSOutboundMessageSchema.parse(view.attach).message;
      assert.equal(message.type, "subscribe_terminal_response");
      const { slot, terminalId, subscriptionId, error } = message.payload;
      assert.equal(error, null);
      const router = new TerminalStreamRouter();
      const events = [];
      router.attach(subscriptionId ?? "fixture", terminalId, slot, event => events.push(event));
      const send = encoded => {
        const frame = decodeTerminalStreamFrame(bytes(encoded));
        assert.ok(frame && frame.slot === slot);
        router.handleFrame(frame);
        return frame.opcode;
      };
      const opcodes = view.replay.map(send);
      if (chunked) {
        assert.deepEqual(opcodes, [opcode.ReplayBegin, ...opcodes.slice(1, -1).map(() => opcode.ReplayData), opcode.ReplayEnd]);
      } else assert.deepEqual(opcodes, [opcode.Restore]);
      const replay = events.splice(0).map(event => event.replay);
      assert.deepEqual(replay.map(event => event.type), ["begin", ...replay.slice(1, -1).map(() => "data"), "end"]);
      assert.ok(replay.length > 2);
      if (chunked) assert.deepEqual(replay[0], { type: "begin", rows, cols, retainedHistoryLines: original.base });
      for (const event of replay.slice(1, -1)) await write(terminal, event.data);
      assert.ok(view.live.length);
      assert.ok(view.live.map(send).every(value => value === opcode.Output));
      assert.ok(events.every(event => event.type === "output"));
      const pushed = Buffer.concat(events.map(event => event.data));
      assert.deepEqual(pushed, bytes(liveAnsi));
      return pushed;
    }

    const currentLive = await consume(modern, current, true);
    const priorLive = await consume(legacy, prior, false);
    const replayText = state(current).lines.map(line => line.text).filter(Boolean).join("");
    const originalText = original.lines.map(line => line.text).filter(Boolean).join("");
    assert.equal(replayText, originalText, `${label}: reflowable modern text`);
    assert.ok(state(current).base > 0, `${label}: modern replay retains scrollback`);
    const priorState = state(prior);
    assert.equal(priorState.lines.filter(line => line.text).map(line => line.text).join(""),
      original.lines.filter(line => line.text).map(line => line.text).join(""), `${label}: legacy text survives`);
    assert.ok(priorState.lines.some(line => line.text.includes("VIEW:")));
    // Apply the validated live frame to every terminal before comparing the
    // post-resize state. The router callback above only records the frame;
    // it does not emulate the UI terminal's write call.
    for (const terminal of [reference, upstream, current, prior]) {
      const live = bytes(liveAnsi);
      await write(terminal, live);
    }
    const currentState = state(current);
    const referenceState = state(reference);
    const logical = value => value.lines.filter(line => line.text).map(line => line.text).join("");
    assert.equal(logical(currentState), logical(referenceState), `${label}: replay and live output`);
    for (const width of [cols * 2, cols]) {
      for (const terminal of [reference, upstream, current]) terminal.resize(width, rows + 2);
      const resized = state(current);
      const expected = state(reference);
      assert.equal(resized.lines.map(line => line.text).join(""), expected.lines.map(line => line.text).join(""), `${label}: captured replay after resize to ${width}`);
      assert.equal(resized.cursor[1], expected.cursor[1], `${label}: cursor after resize to ${width}`);
    }
  } finally {
    for (const terminal of [reference, upstream, current, prior]) terminal.dispose();
  }
  console.log(`PASS: Paseo ${label === "main" ? "0.21.3" : label} ANSI replay, scrollback seam and resize`);
});
