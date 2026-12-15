// Use the frozen client codec on a real host PTY, including a reconnect.
import assert from "node:assert/strict";
import { setTimeout as delay } from "node:timers/promises";
import { WSInboundMessageSchema, WSOutboundMessageSchema } from "../../packages/protocol/dist/messages.js";
import {
  TerminalStreamOpcode as Op,
  decodeTerminalStreamFrame as decode,
  encodeTerminalStreamFrame as encode,
  encodeTerminalResizePayload,
  TerminalReplayMetadataSchema,
} from "../../packages/protocol/dist/binary-frames/terminal.js";

function frames(buffer, slot) {
  return buffer.map(bytes => {
    const frame = decode(bytes);
    assert.ok(frame, "invalid terminal opcode or length");
    assert.equal(frame.slot, slot);
    return frame;
  });
}

export async function checkTerminalInput(ws, slot, buffer) {
  assert.equal(decode(Uint8Array.of(Op.Input)), null);
  assert.equal(decode(Uint8Array.of(255, slot)), null);
  const payload = encodeTerminalResizePayload({ rows: 21, cols: 91, intent: "claim" });
  ws.send(encode({ opcode: Op.Resize, slot, payload }));
  ws.send(encode({ opcode: Op.Input, slot, payload: "stty size; echo $((336 * 7))\r" }));
  const deadline = Date.now() + 5000;
  while (Date.now() < deadline) {
    const output = frames(buffer, slot);
    assert.ok(output.every(frame => frame.opcode === Op.Output));
    const text = Buffer.concat(output.map(frame => frame.payload)).toString();
    if (text.includes("21 91") && text.includes("2352")) return;
    await delay(10);
  }
  assert.fail("missing PTY size and calculated output");
}

export async function checkTerminalReplay(slot, buffer, chunked) {
  const deadline = Date.now() + 5000;
  while (Date.now() < deadline) {
    const replay = frames(buffer, slot);
    if (!chunked) {
      assert.ok(!replay.some(frame => frame.opcode === Op.ReplayBegin));
      const restore = replay.find(frame => frame.opcode === Op.Restore);
      if (restore) {
        assert.ok(Buffer.from(restore.payload).includes("2352"));
        return;
      }
      await delay(10);
      continue;
    }
    const end = replay.findIndex(frame => frame.opcode === Op.ReplayEnd);
    if (end < 0) {
      await delay(10);
      continue;
    }
    assert.equal(replay[0].opcode, Op.ReplayBegin);
    const meta = TerminalReplayMetadataSchema.parse(
      JSON.parse(new TextDecoder().decode(replay[0].payload)),
    );
    assert.equal(meta.rows, 21);
    assert.equal(meta.cols, 91);
    assert.equal(replay[end].payload.length, 0);
    const parts = replay.slice(1, end);
    assert.ok(parts.length > 0 && parts.every(frame => frame.opcode === Op.ReplayData));
    assert.ok(Buffer.concat(parts.map(frame => frame.payload)).includes("2352"));
    return;
  }
  assert.fail("terminal replay did not finish");
}

export async function checkTerminalLifecycle({ ws, rpc, terminalId, workspaceId, replay }) {
  const send = message => ws.send(JSON.stringify(WSInboundMessageSchema.parse({ type: "session", message })));
  const watched = await rpc("subscribe_terminals_request", { workspaceId });
  assert.equal(watched.workspaceId, workspaceId);
  assert.ok(watched.terminals.some(t => t.id === terminalId));
  const notifications = [];
  const observe = (bytes, binary) => {
    if (binary) return;
    const { message } = WSOutboundMessageSchema.parse(JSON.parse(bytes));
    if (message.type === "terminal_stream_exit" || message.type === "terminals_changed") {
      notifications.push(message);
    }
  };
  ws.on("message", observe);
  try {
    const title = "Terminal fixture";
    assert.equal((await rpc("terminal.rename.request", { terminalId, title })).success, true);
    const list = await rpc("list_terminals_request", { workspaceId });
    assert.equal(list.terminals.find(t => t.id === terminalId)?.title, title);
    const deadline = Date.now() + 5000;
    while (!notifications.some(m => m.type === "terminals_changed" &&
        m.payload.subscriptionId === watched.subscriptionId &&
        m.payload.terminals.some(t => t.id === terminalId && t.title === title))) {
      assert.ok(Date.now() < deadline, "terminal rename notification missing");
      await delay(10);
    }
    send({ type: "unsubscribe_terminals_request", workspaceId });
    send({ type: "unsubscribe_terminal_request", terminalId });
    const live = await rpc("subscribe_terminal_request", { terminalId, restore: { mode: "live" } });
    assert.equal(live.error, null);
    assert.notEqual(live.subscriptionId, replay.subscriptionId);
    send({ type: "terminal_input", terminalId, message: { type: "input", data: "echo $((97 * 31))\r" } });
    const until = Date.now() + 5000;
    while (!(await rpc("capture_terminal_request", { terminalId })).lines.some(line => line.includes("3007"))) {
      assert.ok(Date.now() < until, "JSON terminal input not delivered");
      await delay(15);
    }
    assert.equal((await rpc("kill_terminal_request", { terminalId })).success, true);
    const exits = notifications.filter(m => m.type === "terminal_stream_exit");
    assert.deepEqual(exits.map(m => m.payload), [{ terminalId, subscriptionId: live.subscriptionId }]);
    const remaining = await rpc("list_terminals_request", { workspaceId });
    assert.ok(!remaining.terminals.some(t => t.id === terminalId));
  } finally {
    ws.off("message", observe);
  }
}
