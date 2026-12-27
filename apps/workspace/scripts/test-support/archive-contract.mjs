import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { mkdirSync, readFileSync, renameSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { ArchivedWorkspaceHead } from "../../packages/protocol/dist/messages.js";
import { connection } from "./queue-contract.mjs";

const workspaceSync = "workspace.archive.sync.request";
const agentSync = "agent.archive.sync.request";
const workspaceUpdate = "workspace.archive.update";
const agentUpdate = "agent.archive.update";
const cursor = ({ epoch, headSeq }) => ({ epoch, afterSeq: headSeq });
const updateCursor = ({ epoch, seq }) => ({ epoch, afterSeq: seq });
const workspaceIds = items => items.map(item => item.workspaceId);

async function openHead(socket, request, args, extra = {}) {
  const result = await socket.rpc(request, { args, ...extra });
  assert.equal(result.error, null, JSON.stringify(result));
  if (extra.subscribe) assert.ok(result.subscriptionId);
  return result;
}

async function update(socket, type, id, previous, released) {
  const { payload } = await socket.take(frame => {
    if (released) {
      assert.notEqual(frame.message?.payload?.subscriptionId, released, "released subscription received an update");
    }
    return frame.message?.type === type && frame.message.payload.subscriptionId === id;
  });
  assert.equal(payload.epoch, previous.epoch);
  assert.equal(payload.prevSeq, previous.afterSeq);
  assert.ok(payload.seq > payload.prevSeq, JSON.stringify(payload));
  return payload;
}

function assertExact(reply, expected) {
  assert.equal(reply.sync.mode, "changes");
  assert.deepEqual(cursor(reply.sync), expected);
  assert.equal(reply.snapshot, undefined);
  assert.deepEqual(reply.delta?.upserts ?? [], []);
  assert.deepEqual(reply.delta?.removals ?? [], []);
}

export async function archiveContract({ listen, hello, cli, cwd, workspaceId }) {
  let first = await connection(listen, hello);
  const second = await connection(listen, hello);
  const archivedWorkspaces = new Set();
  const archivedAgents = new Set();
  const release = (socket, subscriptionId) =>
    socket.rpc("subscription.release.request", { subscriptionId });
  const unique = `Archive-${randomUUID().slice(0, 8)}`;

  try {
    const create = async title => {
      const { workspace, error } = await second.rpc("workspace.create.request", {
        source: { kind: "directory", path: cwd }, title,
      });
      assert.equal(error, null);
      return workspace;
    };
    const createAgent = async (id, title) => {
      const { agent, error } = await second.rpc("agent.create.request", {
        workspaceId: id, config: { cwd, provider: "codex", title },
      });
      assert.equal(error, null);
      return agent;
    };
    const alpha = await create(`${unique} Alpha`);
    const beta = await create(`${unique} Beta`);
    const known = await createAgent(alpha.id, `${unique} Quartz Needle`);
    const keeper = await createAgent(alpha.id, `${unique} Active Keeper`);
    const args = { workspaceId: alpha.id };
    const listed = (extra = {}) => second.rpc("workspace.archive.list.request", { limit: 10, ...extra });
    const activeWorkspaces = async () =>
      (await second.rpc("fetch_workspaces_request", {})).entries.map(item => item.id);
    const activeAgents = async () =>
      (await second.rpc("fetch_agents_request", { scope: "active" })).entries.map(item => item.agent.id);

    const firstWs = await openHead(first, workspaceSync, {}, { subscribe: {} });
    const secondWs = await openHead(second, workspaceSync, {}, { subscribe: {} });
    const firstAg = await openHead(first, agentSync, args, { subscribe: {} });
    const secondAg = await openHead(second, agentSync, args, { subscribe: {} });
    assert.notEqual(firstWs.subscriptionId, secondWs.subscriptionId);
    assert.notEqual(firstWs.subscriptionId, firstAg.subscriptionId);
    assert.deepEqual(firstAg.snapshot.items, []);
    assert.deepEqual(firstAg.snapshot.meta, { hasOlder: false, complete: true });
    assert.equal(firstWs.sync.reason, "no_cursor");
    assert.ok(!(await listed({ query: unique })).workspaces.length);
    assert.ok((await activeAgents()).includes(known.id));

    // A foreign release must neither remove the first socket's subscription nor affect the second.
    await release(second, firstWs.subscriptionId);
    assert.equal(cli("agent", "archive", known.id).archived, true);
    archivedAgents.add(known.id);
    const [agentOnFirst, agentOnSecond] = await Promise.all([
      update(first, agentUpdate, firstAg.subscriptionId, cursor(firstAg.sync)),
      update(second, agentUpdate, secondAg.subscriptionId, cursor(secondAg.sync)),
    ]);
    assert.deepEqual(agentOnFirst.event, agentOnSecond.event);
    const agentItem = agentOnFirst.event.upserts.find(({ value }) => value.id === known.id)?.value;
    assert.equal(agentItem?.title, known.title);
    assert.equal(agentItem?.provider, "codex");
    assert.ok(Number.isFinite(Date.parse(agentItem?.archivedAt)));
    assert.ok(!(await activeAgents()).includes(known.id));

    let firstCursor = cursor(firstWs.sync);
    let secondCursor = cursor(secondWs.sync);
    let firstAgentCursor = updateCursor(agentOnFirst);
    let secondAgentCursor = updateCursor(agentOnSecond);
    for (const workspace of [alpha, beta]) {
      assert.equal(cli("workspace", "archive", workspace.id).archived, true);
      archivedWorkspaces.add(workspace.id);
      const [left, right] = await Promise.all([
        update(first, workspaceUpdate, firstWs.subscriptionId, firstCursor),
        update(second, workspaceUpdate, secondWs.subscriptionId, secondCursor),
      ]);
      assert.deepEqual(left.event, right.event);
      const archive = left.event.upserts.find(({ value }) => value.workspaceId === workspace.id)?.value;
      assert.equal(archive?.name, workspace.name);
      assert.equal(archive?.background, false);
      assert.ok(Number.isFinite(Date.parse(archive?.archivedAt)));
      if (workspace === alpha) {
        assert.ok(archive.agents.some(item => item.id === known.id && item.title === known.title));
        assert.ok(archive.agents.some(item => item.id === keeper.id && item.title === keeper.title));
        const [firstArchived, secondArchived] = await Promise.all([
          update(first, agentUpdate, firstAg.subscriptionId, firstAgentCursor),
          update(second, agentUpdate, secondAg.subscriptionId, secondAgentCursor),
        ]);
        assert.deepEqual(firstArchived.event, secondArchived.event);
        assert.deepEqual(firstArchived.event.upserts.map(item => item.value.id), [keeper.id]);
        assert.deepEqual(firstArchived.event.removals, []);
        firstAgentCursor = updateCursor(firstArchived);
        secondAgentCursor = updateCursor(secondArchived);
      }
      firstCursor = updateCursor(left);
      secondCursor = updateCursor(right);
    }
    assert.ok(!(await activeWorkspaces()).includes(alpha.id));
    assert.ok(!(await activeAgents()).includes(keeper.id));

    const match = await listed({ query: "qUaRtZ nEeDlE" });
    assert.deepEqual(workspaceIds(match.workspaces), [alpha.id]);
    assert.ok(match.workspaces[0].agents.some(item => item.id === known.id && item.title === known.title));
    assert.deepEqual(workspaceIds((await listed({ workspaceId: beta.id })).workspaces), [beta.id]);
    const full = await listed({ query: unique });
    assert.equal(full.hasMore, false);
    assert.deepEqual(new Set(workspaceIds(full.workspaces)), new Set([alpha.id, beta.id]));
    assert.deepEqual(full.workspaces, [...full.workspaces].sort(ArchivedWorkspaceHead.compare));
    const firstPage = await listed({ query: unique, limit: 1 });
    assert.equal(firstPage.hasMore, true);
    assert.deepEqual(firstPage.workspaces, full.workspaces.slice(0, 1));
    const boundary = ({ workspaceId, archivedAt }) => ({ workspaceId, archivedAt });
    const secondPage = await listed({ query: unique, limit: 1, before: boundary(firstPage.workspaces[0]) });
    assert.equal(secondPage.hasMore, false);
    assert.deepEqual(secondPage.workspaces, full.workspaces.slice(1));
    const emptyPage = await listed({ query: unique, limit: 1, before: boundary(secondPage.workspaces[0]) });
    assert.deepEqual(emptyPage.workspaces, []);
    assert.equal(emptyPage.hasMore, false);

    first.close();
    first = await connection(listen, hello);
    const resumedWs = await openHead(first, workspaceSync, {}, { subscribe: {}, sync: firstCursor });
    const resumedAg = await openHead(first, agentSync, args, { subscribe: {}, sync: firstAgentCursor });
    assert.notEqual(resumedWs.subscriptionId, firstWs.subscriptionId);
    assert.notEqual(resumedAg.subscriptionId, firstAg.subscriptionId);
    assertExact(resumedWs, firstCursor);
    assertExact(resumedAg, firstAgentCursor);
    const staleAgents = await openHead(first, agentSync, args, { sync: updateCursor(agentOnFirst) });
    assert.equal(staleAgents.sync.reason, "cursor_expired");
    assert.deepEqual(staleAgents.snapshot.items.find(item => item.value.id === known.id)?.value, agentItem);
    const behind = await openHead(first, workspaceSync, {}, { sync: cursor(firstWs.sync) });
    const currentItems = behind.sync.mode === "snapshot" ? behind.snapshot.items : behind.delta.upserts;
    assert.deepEqual(cursor(behind.sync), firstCursor);
    assert.ok([alpha.id, beta.id].every(id => currentItems.some(item => item.value.workspaceId === id)));

    await release(first, resumedWs.subscriptionId);
    assert.equal(cli("workspace", "restore", alpha.id).archived, false);
    archivedWorkspaces.delete(alpha.id);
    const restored = await update(second, workspaceUpdate, secondWs.subscriptionId, secondCursor);
    assert.ok(restored.event.removals.some(item => item.id === alpha.id));
    const [firstRestored, secondRestored] = await Promise.all([
      update(first, agentUpdate, resumedAg.subscriptionId, firstAgentCursor, resumedWs.subscriptionId),
      update(second, agentUpdate, secondAg.subscriptionId, secondAgentCursor),
    ]);
    assert.deepEqual(firstRestored.event, secondRestored.event);
    assert.deepEqual(firstRestored.event.removals.map(item => item.id), [keeper.id]);
    assert.deepEqual(firstRestored.event.upserts, []);
    assert.ok((await activeWorkspaces()).includes(alpha.id));
    assert.ok((await activeAgents()).includes(keeper.id));
    assert.ok(!(await activeAgents()).includes(known.id));
    assert.equal(cli("agent", "restore", known.id).archived, false);
    archivedAgents.delete(known.id);
    const [removedOnFirst, removedOnSecond] = await Promise.all([
      update(first, agentUpdate, resumedAg.subscriptionId, updateCursor(firstRestored), resumedWs.subscriptionId),
      update(second, agentUpdate, secondAg.subscriptionId, updateCursor(secondRestored)),
    ]);
    assert.deepEqual(removedOnFirst.event, removedOnSecond.event);
    assert.ok(removedOnFirst.event.removals.some(item => item.id === known.id));
    assert.ok((await activeAgents()).includes(known.id));

    await release(first, resumedAg.subscriptionId);
    assert.equal(cli("workspace", "restore", beta.id).archived, false);
    archivedWorkspaces.delete(beta.id);
    const final = await update(second, workspaceUpdate, secondWs.subscriptionId, updateCursor(restored));
    assert.ok(final.event.removals.some(item => item.id === beta.id));
    assert.deepEqual((await listed({ query: unique })).workspaces, []);
    assert.deepEqual((await openHead(second, agentSync, args)).snapshot.items, []);
    const visible = await activeWorkspaces();
    assert.ok([workspaceId, alpha.id, beta.id].every(id => visible.includes(id)));
    await release(second, secondWs.subscriptionId);
    await release(second, secondAg.subscriptionId);
    const original = join(cwd, unique);
    const parked = original + "-parked";
    mkdirSync(original);
    writeFileSync(join(original, "unsaved.txt"), "preserve this file");
    const { workspace: extra } = await second.rpc("workspace.create.request", {
      source: { kind: "directory", path: original }, title: unique,
    });
    const target = { workspaceId: extra.id };
    const archive = await second.rpc("archive_workspace_request", target);
    assert.equal(archive.error, null);
    assert.equal(archive.removedDirectory, false);
    assert.equal((await listed(target)).workspaces[0].archivedAt, archive.archivedAt);
    const inspect = async () => (await second.rpc("workspace.recovery.inspect.request", target)).state;
    assert.equal((await inspect()).action, "unarchive");
    renameSync(original, parked);
    assert.equal((await inspect()).kind, "unavailable");
    const denied = await second.rpc("workspace.recovery.restore.request", target);
    assert.equal(denied.accepted, false);
    assert.match(denied.error, /directory/);
    assert.equal((await listed(target)).workspaces.length, 1);
    renameSync(parked, original);
    assert.equal((await second.rpc("workspace.recovery.restore.request", target)).accepted, true);
    assert.equal((await inspect()).reason, "not_archived");
    assert.equal((await second.rpc("archive_workspace_request", target)).error, null);
    assert.equal((await second.rpc("workspace.archive.undo.request", target)).accepted, true);
    assert.equal(readFileSync(join(original, "unsaved.txt"), "utf8"), "preserve this file");
    assert.ok((await activeWorkspaces()).includes(extra.id));
    const ignored = await second.rpc(agentSync, { args: { workspaceId: "missing" }, subscribe: {} });
    assert.match(ignored.error, /workspace not found/);
    assert.equal(ignored.subscriptionId, undefined);
    const stale = await openHead(second, workspaceSync, {}, { sync: { epoch: "other", afterSeq: 0 } });
    assert.equal(stale.sync.reason, "epoch_changed");
    console.log("PASS: archive heads, known agents, paged title search, cursor reconnect, and independent release.");
  } finally {
    first.close();
    second.close();
    // The caller owns the disposable home; undo any mutations before it continues.
    for (const id of archivedWorkspaces) cli("workspace", "restore", id);
    for (const id of archivedAgents) cli("agent", "restore", id);
  }
}
