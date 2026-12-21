#!/usr/bin/env node
// Called by legacy_worktrees_journey.py while its disposable host is running.
import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { withPinnedClients } from "./pinned_clients.mjs";

const [depsArg, releaseArg, mainArg, listen, cwd, projectId] = process.argv.slice(2);
const credential = process.env.WORKTREE_FIXTURE_CREDENTIAL;
assert.ok(depsArg && releaseArg && mainArg && listen && cwd && projectId && credential);
assert.match(listen, /^127\.0\.0\.1:\d+$/);
const kinds = new Set([
  "create_paseo_worktree_request", "paseo_worktree_list_request", "paseo_worktree_archive_request",
]);

async function runSdk(label, { DaemonClient, WSInboundMessageSchema, WSOutboundMessageSchema }, WebSocket) {
  const sent = new Map();
  const received = new Map();
  class Wire extends WebSocket {
    send(data, ...args) {
      if (typeof data === "string") {
        const frame = JSON.parse(data);
        if (kinds.has(frame.message?.type)) sent.set(frame.message.requestId, frame);
      }
      return super.send(data, ...args);
    }
  }
  const client = new DaemonClient({
    url: "ws://" + listen + "/ws", clientId: randomUUID(), clientType: "browser",
    localCredential: () => credential, reconnect: { enabled: false }, livenessHeartbeat: false,
    logger: { debug() {}, info() {}, warn() {}, error() {} },
    webSocketFactory: (url) => {
      const socket = new Wire(url, { handshakeTimeout: 5000 });
      socket.on("message", (data, binary) => {
        if (binary) return;
        const frame = JSON.parse(data.toString());
        const id = frame.message?.payload?.requestId;
        if (sent.has(id)) received.set(id, frame);
      });
      return socket;
    },
  });
  try {
    await client.connect();
    async function invoke(kind, send) {
      const id = randomUUID();
      const result = await send(id);
      const incoming = WSInboundMessageSchema.parse(sent.get(id)).message;
      const outgoing = WSOutboundMessageSchema.parse(received.get(id)).message;
      assert.equal(incoming.type, kind);
      assert.equal(outgoing.type, kind.replace(/request$/, "response"));
      // The fast SDK decoder retains Pilsner's extra workspace fields.
      // Check their values and compare the full pinned Zod projection.
      if (kind === "create_paseo_worktree_request") {
        const { agents, projectKey, branch, baseBranch, ...descriptor } = result.workspace;
        assert.deepEqual(agents, []);
        assert.equal(projectKey, projectId);
        assert.equal(branch, incoming.worktreeSlug);
        assert.equal(baseBranch, incoming.refName);
        const workspace = label === "main" ? { ...descriptor, branch, baseBranch } : descriptor;
        assert.deepEqual(outgoing.payload, { ...result, workspace });
      } else {
        assert.deepEqual(outgoing.payload, result);
      }
      assert.equal(result.requestId, id);
      return result;
    }
    const created = await invoke("create_paseo_worktree_request", (id) => client.createPaseoWorktree({
      cwd, projectId, worktreeSlug: label === "main" ? "sdk-main" : "sdk-release",
      refName: "refs/heads/main", action: "branch-off",
    }, id));
    assert.equal(created.error, null);
    assert.equal(created.setupTerminalId, null);
    const path = created.workspace.workspaceDirectory;
    assert.ok(path && created.workspace.id);
    const list = () => invoke("paseo_worktree_list_request", (id) =>
      client.getPaseoWorktreeList({ repoRoot: cwd }, id));
    assert.ok((await list()).worktrees.some((row) => row.worktreePath === path));
    const marker = join(path, "sdk-keep.txt");
    writeFileSync(marker, "SDK archive should preserve this file");
    const archived = await invoke("paseo_worktree_archive_request", (id) =>
      client.archivePaseoWorktree({ workspaceId: created.workspace.id, worktreePath: path, scope: "workspace" }, id));
    assert.equal(archived.success, true);
    assert.equal(archived.error, null);
    assert.notEqual(archived.removedDirectory, true);
    assert.equal(readFileSync(marker, "utf8"), "SDK archive should preserve this file");
    assert.ok(!(await list()).worktrees.some((row) => row.worktreePath === path));
    console.log("PASS: " + label + " SDK created, listed and archived a real Git worktree");
  } finally {
    await client.close();
  }
}

await withPinnedClients(depsArg, releaseArg, mainArg, runSdk);
