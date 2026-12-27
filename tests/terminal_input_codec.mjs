// Both frozen SDKs send controls and decode output from one real raw PTY.
import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { setTimeout as pause } from "node:timers/promises";
import { withPinnedClients } from "./pinned_clients.mjs";

const [deps, old, current, listen, cwd, workspaceId, python, peer] = process.argv.slice(2);
const credential = process.env.TERMINAL_FIXTURE_CREDENTIAL;
assert.ok(deps && old && current && cwd && workspaceId && python && peer && credential);
assert.match(listen, /^127\.0\.0\.1:\d+$/);

await withPinnedClients(deps, old, current, async (label, {
  DaemonClient, WSInboundMessageSchema, WSOutboundMessageSchema,
}, WebSocket) => {
  const sent = [];
  const received = [];
  const issues = [];
  let socket;
  function validate(schema, data, frames) {
    const frame = JSON.parse(data);
    const type = frame.message?.type;
    if (!/^(?:.*terminal.*|subscription\.release\..*)$/.test(type ?? "")) return;
    const decoded = schema.safeParse(frame);
    if (decoded.success) frames.push(decoded.data.message);
    else issues.push(type);
  }
  class Wire extends WebSocket {
    send(value, ...args) {
      if (typeof value === "string") validate(WSInboundMessageSchema, value, sent);
      return super.send(value, ...args);
    }
  }
  const client = new DaemonClient({
    url: "ws://" + listen + "/ws", clientId: randomUUID(), clientType: "browser",
    localCredential: () => credential, reconnect: { enabled: false }, livenessHeartbeat: false,
    logger: { debug() {}, info() {}, warn() {}, error() {} },
    webSocketFactory: (url) => {
      socket = new Wire(url, { handshakeTimeout: 5000 });
      socket.on("message", (raw, binary) => {
        if (!binary) validate(WSOutboundMessageSchema, raw.toString(), received);
      });
      return socket;
    },
  });

  let terminalId;
  let stream;
  let output = "";
  const when = async (fn, message) => {
    for (let i = 0; i < 200; i++) {
      if (await fn()) return;
      await pause(40);
    }
    throw new Error(message);
  };
  const untilOutput = (value) => when(() => output.includes(value), "Missing PTY marker: " + value);
  const read = async (rows, cols, bytes) => {
    const marker = "READ:" + rows + ":" + cols + ":" + Buffer.from(bytes).toString("hex") + "\r\n";
    input("\x01");
    await untilOutput(marker);
    output = output.slice(output.indexOf(marker) + marker.length);
  };
  const input = (data) => send({ type: "input", data });
  const send = (message) => client.sendTerminalInput(terminalId, message);
  const mouse = (action, button, row, col) => send({ type: "mouse", action, button, row, col });
  const light = { foreground: "#111111", background: "#ffffff" };
  const dark = { foreground: "#eeeeee", background: "#111111" };

  try {
    await client.connect();
    const created = await client.createTerminal(cwd, "Raw control fixture", undefined, {
      workspaceId,
      command: python,
      args: ["-B", peer, "--pty"],
      size: { rows: 24, cols: 80 },
      defaultColors: light,
    });
    assert.equal(created.error, null);
    terminalId = created.terminal.id;
    await when(async () => (await client.captureTerminal(terminalId)).lines.some((line) => line.includes("READY")),
      "PTY did not enter raw mode");
    stream = client.observeTerminal(terminalId, (event) => {
      if (event.type === "output") output += Buffer.from(event.data).toString("utf8");
    }, { restore: { mode: "live" } });
    const attached = await stream.ready;
    assert.equal(attached.error, null);

    // No mouse escape before the foreground program enables reporting.
    mouse("down", 0, 2, 4);
    input("raw-json");
    send({ type: "resize", rows: 22, cols: 100 });
    await read(22, 100, "raw-json");

    // More than one read-ahead window, with control, resize and binary barriers.
    const burst = "abcdefghij0123456789".repeat(30);
    for (const key of burst) input(key);
    input("\x1b");
    send({ type: "resize", rows: 24, cols: 104 });
    socket.send(Buffer.concat([Buffer.from([2, attached.slot]), Buffer.from("split")]));
    for (const key of "after") input(key);
    await read(24, 104, burst + "\x1bsplitafter");
    send({ type: "resize", rows: 22, cols: 100 });

    input("\x02");
    await untilOutput("SGR\r\n");
    mouse("down", 0, 2, 4);
    mouse("move", 0, 3, 5);
    mouse("move", 3, 3, 7);
    mouse("up", 0, 3, 6);
    mouse("down", 0, 22, 0);
    await read(22, 100, "\x1b[<0;5;3M\x1b[<32;6;4M\x1b[<35;8;4M\x1b[<0;7;4m");

    input("\x04");
    await untilOutput("X10\r\n");
    mouse("down", 2, 2, 4);
    mouse("up", 2, 2, 4);
    mouse("move", 2, 2, 4);
    await read(22, 100, Buffer.from([27, 91, 77, 34, 37, 35]));

    socket.send(Buffer.concat([
      Buffer.from([3, attached.slot]), Buffer.from('{"rows":28,"cols":300,"intent":"update"}'),
    ]));
    socket.send(Buffer.concat([Buffer.from([2, attached.slot]), Buffer.from("raw-binary")]));
    await read(28, 300, "raw-binary");

    input("\x05");
    await untilOutput("UTF8\r\n");
    mouse("down", 1, 3, 250);
    mouse("move", 1, 4, 250);
    mouse("move", 3, 4, 250);
    mouse("up", 1, 5, 250);
    await read(28, 300, "\x1b[M!" + String.fromCharCode(283, 36)
      + "\x1b[MA" + String.fromCharCode(283, 37)
      + "\x1b[M#" + String.fromCharCode(283, 38));

    input("\x06");
    await untilOutput("QUERY\r\n");
    await read(28, 300, "\x1b]11;rgb:ffff/ffff/ffff\x1b\\\x1b[?997;2n");
    send({ type: "palette", defaultColors: dark, intent: "update" });
    input("\x06");
    await untilOutput("QUERY\r\n");
    await read(28, 300, "\x1b]11;rgb:1111/1111/1111\x1b\\\x1b[?997;1n");

    await stream.release();
    stream = null;
    assert.equal((await client.killTerminal(terminalId)).success, true);
    terminalId = null;
    assert.deepEqual(issues, []);
    assert.deepEqual(new Set(sent.filter((frame) => frame.type === "terminal_input").map((frame) => frame.message.type)),
      new Set(["input", "resize", "mouse", "palette"]));
    for (const type of ["create_terminal_response", "subscribe_terminal_response",
      "capture_terminal_response", "subscription.release.response", "kill_terminal_response"]) {
      assert.ok(received.some((frame) => frame.type === type), "Missing decoded " + type);
    }
    console.log("PASS: frozen " + label + " JSON input, mouse, palette, resize, terminal streams and controls");
  } finally {
    await stream?.release().catch(() => {});
    if (terminalId) await client.killTerminal(terminalId).catch(() => {});
    await client.close();
  }
});
