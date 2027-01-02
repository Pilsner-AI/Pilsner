const assert = require("node:assert/strict");
const { once } = require("node:events");
const { mkdtempSync, rmSync } = require("node:fs");
const { createServer } = require("node:http");
const { tmpdir } = require("node:os");
const { join } = require("node:path");
const { test } = require("node:test");
const { chromium } = require("../../workspace/node_modules/playwright");
const { WebSocketServer } = require("../../workspace/node_modules/ws");
const { startLoopbackTls } = require("./smoke-store-tls.cjs");

test("Direct smoke proxy requires TLS and the fixture pin in Chromium", async () => {
  const root = mkdtempSync(join(tmpdir(), "pilsner-mas-tls-"));
  const http = createServer();
  const ws = new WebSocketServer({ server: http, path: "/ws", handleProtocols: protocols =>
    protocols.has("paseo.bearer.fixture") ? "paseo.bearer.fixture" : false });
  ws.on("connection", socket => {
    socket.on("message", data => socket.send(data.toString() === "hello" ? "fixture workspace" : "unexpected"));
  });
  const ready = once(http, "listening");
  http.listen({ host: "127.0.0.1", port: 0 });
  await ready;

  let tls;
  try {
    await assert.rejects(startLoopbackTls(root, "192.0.2.1:443"), /loopback daemon/);
    tls = await startLoopbackTls(root, `127.0.0.1:${http.address().port}`);
    const probe = async (label, args, scheme) => {
      const context = await chromium.launchPersistentContext(join(root, label), { args });
      try {
        const [page] = context.pages();
        return await page.evaluate(url => new Promise(resolve => {
          const socket = new WebSocket(url, "paseo.bearer.fixture");
          const timer = setTimeout(() => { socket.close(); resolve("timeout"); }, 5000);
          function finish(value) {
            clearTimeout(timer);
            resolve(value);
          }
          socket.onopen = () => socket.send("hello");
          socket.onmessage = event => {
            finish([event.data, socket.protocol]);
            socket.close();
          };
          socket.onerror = () => finish("refused");
        }), `${scheme}://127.0.0.1:${tls.port}/ws`);
      } finally {
        await context.close();
      }
    };
    const args = ["--ignore-certificate-errors-spki-list=" + tls.pin];
    assert.equal(await probe("unpinned", [], "wss"), "refused");
    assert.equal(await probe("plaintext", args, "ws"), "refused");
    assert.deepEqual(await probe("pinned", args, "wss"), ["fixture workspace", "paseo.bearer.fixture"]);
  } finally {
    try {
      if (tls) await tls.close();
    } finally {
      for (const socket of ws.clients) socket.terminate();
      ws.close();
      await new Promise(resolve => http.close(resolve));
      rmSync(root, { recursive: true, force: true });
    }
  }
});
