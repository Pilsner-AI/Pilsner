import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { readFileSync } from "node:fs";
import { join } from "node:path";

const home = process.argv[2];
const { request, previousToken } = JSON.parse(readFileSync(0, "utf8"));
const { listen } = JSON.parse(readFileSync(join(home, "runtime/endpoint.json"), "utf8"));
assert.match(listen, /^127\.0\.0\.1:\d+$/);
const ws = new WebSocket(`ws://${listen}/ws`);
function deadline(phase, ms) {
  return setTimeout(() => {
    console.error(`Timed out during recovery fixture: ${phase}`);
    process.exit(1);
  }, ms);
}
let timeout = deadline("hello", 10000);
const result = await new Promise((resolve, reject) => {
  ws.addEventListener("error", reject, { once: true });
  ws.addEventListener("close", () => reject(new Error("Fixture socket closed")), { once: true });
  ws.addEventListener("open", () => ws.send(JSON.stringify({
    type: "hello", protocolVersion: 1, clientId: randomUUID(), clientType: "cli",
    auth: { kind: "localCredential", token: previousToken ?? readFileSync(join(home, "runtime/local-credential"), "utf8") },
  })), { once: true });
  ws.addEventListener("message", ({ data }) => {
    const frame = JSON.parse(data);
    if (frame.type === "hello.rejected") {
      resolve({ rejected: frame.reason });
      return;
    }
    const payload = frame.message?.payload;
    if (payload?.status === "server_info") {
      clearTimeout(timeout);
      // Worktree creation can wait for a Git subprocess with a 60 s deadline.
      timeout = deadline(request.type, request.type === "workspace.create.request" ? 70000 : 10000);
      ws.send(JSON.stringify({ type: "session", message: request }));
    } else if (payload?.requestId === request.requestId) {
      resolve(payload);
    }
  });
});
clearTimeout(timeout);
ws.close();
console.log(JSON.stringify(result));
