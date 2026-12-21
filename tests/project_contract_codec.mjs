#!/usr/bin/env node
import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { mkdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { withPinnedClients } from "./pinned_clients.mjs";

const [deps, release, main, listen, root, occupied, since, updated] = process.argv.slice(2);
const credential = process.env.PROJECT_FIXTURE_CREDENTIAL;
assert.ok(deps && release && main && listen && root && occupied && since && updated && credential);
assert.match(listen, /^127\.0\.0\.1:[1-9]\d*$/);

const suggestions = "project.suggestions";
const search = "workspace.github.search_repositories";
const clone = "project.github.clone";
const removal = "project.remove";
const requestTypes = new Set([suggestions, search, clone, removal].map(kind => kind + ".request"));

await withPinnedClients(deps, release, main, async (
  label, { DaemonClient, WSInboundMessageSchema, WSOutboundMessageSchema }, WebSocket,
) => {
  const sent = new Map();
  const received = new Map();
  class Socket extends WebSocket {
    send(data, ...args) {
      if (typeof data === "string") {
        const frame = JSON.parse(data);
        if (requestTypes.has(frame.message?.type)) sent.set(frame.message.requestId, frame);
      }
      return super.send(data, ...args);
    }
  }
  const client = new DaemonClient({
    url: "ws://" + listen + "/ws", clientId: randomUUID(), clientType: "browser",
    localCredential: () => credential, reconnect: { enabled: false }, livenessHeartbeat: false,
    logger: { debug() {}, info() {}, warn() {}, error() {} },
    webSocketFactory: url => {
      const socket = new Socket(url, { handshakeTimeout: 5000 });
      socket.on("message", (data, binary) => {
        if (binary) return;
        const frame = JSON.parse(data.toString());
        const id = frame.message?.payload?.requestId;
        if (sent.has(id)) received.set(id, frame);
      });
      return socket;
    },
  });

  async function check(kind, fields, call, { id = randomUUID(), rejection, rpcError } = {}) {
    const result = rejection ? await assert.rejects(call(id), rejection) : await call(id);
    const request = WSInboundMessageSchema.parse(sent.get(id)).message;
    assert.deepEqual(request, { type: kind + ".request", requestId: id, ...fields });
    const raw = received.get(id);
    const reply = WSOutboundMessageSchema.parse(raw).message;
    assert.equal(reply.type, rpcError ? "rpc_error" : kind + ".response");
    assert.equal(reply.payload.requestId, id);
    assert.ok(!JSON.stringify(raw).includes("private fixture"));
    if (rpcError) {
      assert.equal(reply.payload.requestType, request.type);
      assert.equal(reply.payload.code, rpcError);
    } else if (kind === removal) {
      assert.equal(reply.payload.projectId, fields.projectId);
      assert.equal(reply.payload.accepted, !rejection);
      assert.deepEqual(reply.payload.removedWorkspaceIds, []);
      if (rejection) assert.match(reply.payload.error, rejection);
      else {
        assert.equal(reply.payload.error, null);
        assert.deepEqual(result, { removedWorkspaceIds: [] });
      }
    } else {
      assert.deepEqual(reply.payload, result);
    }
    sent.delete(id);
    received.delete(id);
    return result;
  }

  try {
    await client.connect();
    const features = client.getLastServerInfoMessage()?.features;
    for (const name of ["projectSuggestions", "projectGithubClone", "workspaceGithubRepositorySearch"]) {
      assert.equal(features?.[name], true, name);
    }

    const filters = { providers: ["codex"], since, limit: 1 };
    const found = await check(suggestions, filters,
      requestId => client.listProjectSuggestions({ ...filters, requestId }));
    assert.deepEqual(found.providerErrors, []);
    assert.deepEqual(found.suggestions, [{
      rootPath: join(root, "source"), displayName: "source", sessionCount: 1,
      providerIds: ["codex"], lastActivityAt: updated,
    }]);
    const excluded = { providers: ["claude"] };
    const empty = await check(suggestions, excluded,
      requestId => client.listProjectSuggestions({ ...excluded, requestId }));
    assert.deepEqual(empty.suggestions, []);
    const invalid = { since: "invalid timestamp" };
    await check(suggestions, invalid, requestId => client.listProjectSuggestions({ ...invalid, requestId }),
      { rejection: /Invalid since timestamp/, rpcError: "invalid_since" });

    const query = { query: "catalog is:private", limit: 1 };
    const repository = {
      id: "R_catalog", name: "catalog", nameWithOwner: "fixture/catalog", description: null,
      visibility: "private", updatedAt: "2026-08-16T12:00:00Z", cloneUrl: "git@github.com:fixture/catalog.git",
    };
    for (const input of [{ query: "" }, query]) {
      const pick = await check(search, input, id => client.searchGithubRepositories(input, id));
      assert.equal(pick.status, "success");
      assert.equal(pick.available, true);
      assert.equal(pick.error, null);
      assert.deepEqual(pick.repositories, [repository]);
    }
    const signedOut = { query: "signed-out", limit: 1 };
    const unavailable = await check(search, signedOut, id => client.searchGithubRepositories(signedOut, id));
    assert.equal(unavailable.status, "unauthenticated");
    assert.equal(unavailable.available, false);
    assert.deepEqual(unavailable.repositories, []);
    assert.match(unavailable.error, /Sign in/);

    const targetDirectory = join(root, label);
    mkdirSync(targetDirectory);
    const input = { repo: repository.cloneUrl, targetDirectory };
    const cloneId = randomUUID();
    const copied = await check(clone, input, id => client.cloneGithubProject(input, id), { id: cloneId });
    assert.equal(copied.error, null);
    assert.equal(copied.repo, repository.nameWithOwner);
    assert.equal(copied.checkoutPath, join(targetDirectory, "catalog"));
    assert.equal(copied.project.projectRootPath, copied.checkoutPath);
    assert.equal(copied.project.projectDisplayName, "catalog");
    assert.equal(copied.project.projectKind, "git");
    assert.deepEqual(await check(clone, input, id => client.cloneGithubProject(input, id), { id: cloneId }), copied);
    const invalidRepo = { repo: "https://private-fixture@github.com/fixture/rejected.git", targetDirectory };
    const failed = await check(clone, invalidRepo, id => client.cloneGithubProject(invalidRepo, id));
    assert.equal(failed.checkoutPath, null);
    assert.equal(failed.project, null);
    assert.ok(failed.error);
    assert.ok(!JSON.stringify(failed).includes("private-fixture"));

    await check(removal, { projectId: occupied }, id => client.removeProject(occupied, id),
      { rejection: /project still has workspaces/ });
    const projectId = copied.project.projectId;
    const removeId = randomUUID();
    for (let repeat = 0; repeat < 2; repeat++) {
      await check(removal, { projectId }, id => client.removeProject(projectId, id), { id: removeId });
    }
    assert.equal(readFileSync(join(copied.checkoutPath, "tracked.txt"), "utf8"), "fixture checkout\n");
    console.log("PASS: " + label + " SDK project suggestions, repository picker, clone and removal");
  } finally {
    await client.close();
  }
});
