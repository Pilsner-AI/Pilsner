import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { once } from "node:events";
import { mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import {
  decodeNetworkTunnelFrame as decode, encodeNetworkTunnelFrame as encode,
  NetworkTunnelCloseReason,
} from "@getpaseo/protocol/network-tunnel";

const [binary, ...pins] = process.argv.slice(2);
assert.ok(pins.length === 0 || pins.length === 4, "Expected optional DEPS RELEASE MAIN TAILSCALE_CAPTURE");
const handshakes = [];
assert.ok(binary);
const { WebSocket } = createRequire(import.meta.url)("ws");
const root = mkdtempSync(join(tmpdir(), "pilsner-network-tunnel-"));
const home = join(root, "host");
let url;
const peers = new Set();
const fixtures = [];
let env;
function cli(...args) {
  return execFileSync(binary, ["--home", home, "--json", ...args], {
    env, timeout: 30000, encoding: "utf8",
  });
}
async function fixture(name) {
  const fixture = createServer((_request, response) =>
    response.end("local fixture " + name + "\n" + (name === "two" ? "z".repeat(90000) : "")));
  fixture.listen(0, "127.0.0.1");
  await once(fixture, "listening");
  fixtures.push(fixture);
  return fixture.address().port;
}
async function peer() {
  const socket = new WebSocket(url);
  const frames = [];
  peers.add(socket);
  socket.on("message", (bytes, binary) => frames.push(binary ? decode(bytes) : JSON.parse(bytes)));
  await once(socket, "open");
  return {
    socket,
    send: value => socket.send(JSON.stringify(value)),
    frame: value => socket.send(encode(value)),
    next: async filter => {
      for (let i = 0; i < 500; i++) {
        const index = frames.findIndex(filter);
        if (index >= 0) return frames.splice(index, 1)[0];
        if (socket.readyState === WebSocket.CLOSED) break;
        await delay(10);
      }
      assert.fail("Expected tunnel frame missing");
    },
  };
}
const call = (peer, message) => peer.send({ type: "session", message });
const requestTicket = (peer, requestId) => call(peer, {
  type: "network.tunnel.create_ticket.request", requestId,
});
const status = frame => frame.message?.payload?.status === "server_info";
const response = id => frame => frame.message?.payload?.requestId === id;
async function hello(type, token) {
  const socket = await peer();
  socket.send({ type: "hello", clientType: type, clientId: "local-tunnel-fixture",
    protocolVersion: 1, auth: { kind: "localCredential", token } });
  return [socket, (await socket.next(status)).message.payload];
}
async function redeem(ticket, expected) {
  const tunnel = await peer();
  const hello = { type: "tunnel_hello", ticket };
  tunnel.send(hello);
  handshakes.push([hello, await tunnel.next(frame => frame.type === expected)]);
  return tunnel;
}
try {
  const firstPort = await fixture("one");
  const secondPort = await fixture("two");
  const deniedPort = await fixture("unlisted");
  env = { ...process.env, PILSNER_HOME: home,
    PILSNER_BROWSER_TUNNEL_TARGETS: `127.0.0.1:${firstPort},127.0.0.1:${secondPort}` };
  mkdirSync(home, { mode: 0o700 });
  writeFileSync(join(home, "config.json"), JSON.stringify({
    listen: "127.0.0.1:0",
    providers: Object.fromEntries(["claude", "codex", "copilot", "omp", "opencode", "pi"]
      .map(name => [name, { disabled: true, probe: false }])),
  }), { mode: 0o600 });
  cli("daemon", "start");
  url = "ws://" + JSON.parse(readFileSync(join(home, "runtime", "endpoint.json"), "utf8")).listen + "/ws";
  const token = readFileSync(join(home, "runtime", "local-credential"), "utf8").trim();
  const [cliOwner, cliInfo] = await hello("cli", token);
  assert.equal(cliInfo.features.networkTunnel, undefined);
  requestTicket(cliOwner, "denied");
  const rejected = await cliOwner.next(response("denied"));
  assert.equal(rejected.message.payload.ticket, undefined);
  call(cliOwner, { type: "pilsner.request", action: "desktop.ticket", requestId: "desktop", args: {} });
  const desktopTicket = (await cliOwner.next(response("desktop"))).message.payload.result.ticket;
  const [owner, info] = await hello("browser", desktopTicket);
  assert.equal(info.features.networkTunnel, true);
  async function issue(id) {
    requestTicket(owner, id);
    const reply = (await owner.next(response(id))).message.payload;
    assert.match(reply.ticket, /^pnt1_[a-f0-9]{64}$/);
    assert.ok(reply.expiresAtMs > Date.now());
    return reply.ticket;
  }
  const ticket = await issue("first");
  const tunnel = await redeem(ticket, "tunnel_ready");
  await redeem(ticket, "tunnel_error");
  for (const [streamId, port] of [[1, firstPort], [2, secondPort], [3, deniedPort]]) {
    tunnel.frame({ type: "open", streamId, host: "127.0.0.1", port });
  }
  const denied = await tunnel.next(frame => frame.type === "close" && frame.streamId === 3);
  assert.equal(denied.reason, NetworkTunnelCloseReason.PolicyDenied);
  for (const id of [1, 2]) {
    await tunnel.next(frame => frame.type === "opened" && frame.streamId === id);
    tunnel.frame({ type: "data", streamId: id,
      data: Buffer.from("GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n") });
    tunnel.frame({ type: "half_close", streamId: id });
  }
  for (const [id, name] of [[1, "one"], [2, "two"]]) {
    const chunks = [];
    for (;;) {
      const frame = await tunnel.next(frame => frame.streamId === id &&
        (frame.type === "data" || frame.type === "half_close"));
      if (frame.type === "half_close") break;
      chunks.push(Buffer.from(frame.data));
      tunnel.frame({ type: "window_update", streamId: id, creditBytes: frame.data.length });
      tunnel.frame({ type: "window_update", streamId: 0, creditBytes: frame.data.length });
    }
    const reply = Buffer.concat(chunks).toString();
    assert.match(reply, new RegExp("local fixture " + name));
    if (name === "two") assert.ok(reply.endsWith("z".repeat(90000)));
  }
  console.log("PASS: the private desktop ticket is scoped, one-use, and carries two independent local HTTP streams.");

  const stale = await issue("expired");
  await delay(10300);
  await redeem(stale, "tunnel_error");
  const revoked = await issue("revoked");
  const closed = once(tunnel.socket, "close");
  owner.socket.close();
  await Promise.race([closed, delay(5000).then(() => assert.fail("owner closure did not stop tunnel"))]);
  await redeem(revoked, "tunnel_error");
  console.log("PASS: expired and revoked tickets fail closed, and owner closure closes its tunnel.");
} finally {
  for (const socket of peers) socket.terminate();
  try { cli("daemon", "stop"); } catch {}
  for (const fixture of fixtures) fixture.close();
  rmSync(root, { recursive: true, force: true });
}

if (pins.length) {
  const { withPinnedClients } = await import("../../../tests/pinned_clients.mjs");
  const [deps, release, main, capture] = pins;
  const tailnet = JSON.parse(readFileSync(capture, "utf8"));
  await withPinnedClients(deps, release, main, async (label, sdk) => {
    assert.equal(tailnet.length, 4);
    for (let index = 0; index < 4; index += 2) {
      const [inbound, request] = tailnet[index];
      const [outbound, response] = tailnet[index + 1];
      assert.equal(inbound, "inbound");
      assert.equal(outbound, "outbound");
      const command = sdk.WSInboundMessageSchema.parse(request).message;
      const reply = sdk.WSOutboundMessageSchema.parse(response).message;
      assert.equal(command.type, "daemon.tailscale.set.request");
      assert.equal(reply.type, "daemon.tailscale.set.response");
      assert.equal(command.requestId, reply.payload.requestId);
      assert.equal(command.enabled, index === 0);
      assert.equal(reply.payload.tailscale.state, command.enabled ? "waiting" : "off");
      assert.equal(reply.payload.extraListeners.length, command.enabled ? 1 : 0);
    }
    assert.equal(handshakes.length, 4);
    for (const [index, [request, response]] of handshakes.entries()) {
      assert.equal(sdk.WSTunnelHelloMessageSchema.safeParse(request).success, true);
      const handshake = sdk.WSTunnelHandshakeResponseSchema.parse(response);
      assert.equal(handshake.type, index === 0 ? "tunnel_ready" : "tunnel_error");
      if (index !== 0) assert.equal(handshake.code, "invalid_ticket");
    }
    console.log("PASS: frozen " + label + " accepted tailnet settings and one-use tunnel handshakes");
  });
}
