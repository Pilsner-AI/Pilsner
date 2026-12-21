import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { connection } from "./queue-contract.mjs";

const workspaceRequest = "fetch_workspaces_request";
const agentRequest = "fetch_agents_request";
const workspaceIds = ({ entries }) => entries.map(({ id }) => id);
const agentIds = ({ entries }) => entries.map(({ agent }) => agent.id);
const sorted = (values) => [...values].sort();

function observe(socket, subscriptionId, kind, id, forbidden = []) {
  return socket.take((frame) => {
    const { type, payload } = frame.message ?? {};
    if (type !== "workspace_update" && type !== "agent_update") return false;
    const row = payload.workspace ?? payload.agent;
    const rowId = row?.id ?? payload.id ?? payload.agentId;
    assert.ok(
      !forbidden.some(
        ([sub, row]) => sub === payload.subscriptionId && row === rowId,
      ),
      `Unexpected update for ${rowId} on ${payload.subscriptionId}`,
    );
    return (
      payload.subscriptionId === subscriptionId &&
      payload.kind === kind &&
      id === rowId
    );
  });
}

export async function directoryContract({
  listen,
  hello,
  cli,
  cwd,
  workspaceId,
}) {
  const left = await connection(listen, hello);
  const right = await connection(listen, hello, { background_agents: true });
  const outside = mkdtempSync(join(tmpdir(), "pilsner-directory-contract-"));
  const prefix = `directory-${randomUUID().slice(0, 8)}`;
  const archivedWorkspaces = new Set();
  const archivedAgents = new Set();
  const fetchWorkspaces = (socket, filter, extra = {}) =>
    socket.rpc(workspaceRequest, { filter, ...extra });
  const fetchAgents = (socket, filter, extra = {}) =>
    socket.rpc(agentRequest, { scope: "active", filter, ...extra });
  const release = (socket, subscriptionId) =>
    socket.rpc("subscription.release.request", { subscriptionId });

  try {
    const createWorkspace = async (title, path = cwd, background = false) => {
      const { workspace, error } = await right.rpc("workspace.create.request", {
        source: { kind: "directory", path },
        title,
        background,
      });
      assert.equal(error, null);
      return workspace;
    };
    const createAgent = async (workspace, title, background = false) => {
      const { agent, error } = await right.rpc("agent.create.request", {
        config: { cwd: workspace.workspaceDirectory, provider: "codex", title },
        workspaceId: workspace.id,
        background,
      });
      assert.equal(error, null);
      return agent;
    };
    const setArchived = (kind, item, archived) => {
      assert.equal(
        cli(kind, archived ? "archive" : "restore", item.id).archived,
        archived,
      );
      const pending =
        kind === "workspace" ? archivedWorkspaces : archivedAgents;
      if (archived) pending.add(item.id);
      else pending.delete(item.id);
    };

    const alpha = await createWorkspace(`${prefix} A area`);
    const beta = await createWorkspace(`${prefix} B area`);
    const gamma = await createWorkspace(`${prefix} C area`);
    const outsider = await createWorkspace(`${prefix} A elsewhere`, outside);
    const hidden = await createWorkspace(`${prefix} B background`, cwd, true);
    assert.equal(alpha.workspaceDirectory, beta.workspaceDirectory);
    assert.equal(alpha.projectId, beta.projectId);
    assert.notEqual(alpha.projectId, outsider.projectId);

    const workspaceSort = [{ key: "name", direction: "asc" }];
    const workspaceFilter = {
      query: prefix.toUpperCase(),
      projectId: alpha.projectId,
      cwd,
    };
    const firstWorkspacePage = await fetchWorkspaces(left, workspaceFilter, {
      sort: workspaceSort,
      page: { limit: 1 },
    });
    assert.deepEqual(workspaceIds(firstWorkspacePage), [alpha.id]);
    assert.equal(firstWorkspacePage.pageInfo.hasMore, true);
    assert.ok(firstWorkspacePage.pageInfo.nextCursor);
    setArchived("workspace", alpha, true);
    const remainingWorkspaces = await fetchWorkspaces(left, workspaceFilter, {
      sort: workspaceSort,
      page: { limit: 2, cursor: firstWorkspacePage.pageInfo.nextCursor },
    });
    assert.deepEqual(workspaceIds(remainingWorkspaces), [beta.id, gamma.id]);
    assert.equal(remainingWorkspaces.pageInfo.hasMore, false);
    assert.equal(remainingWorkspaces.pageInfo.nextCursor, null);
    setArchived("workspace", alpha, false);
    assert.deepEqual(
      workspaceIds(
        await fetchWorkspaces(left, { query: prefix, cwd: outside }),
      ),
      [outsider.id],
    );
    assert.deepEqual(
      sorted(
        workspaceIds(
          await fetchWorkspaces(left, {
            query: prefix,
            projectId: alpha.projectId,
          }),
        ),
      ),
      sorted([alpha.id, beta.id, gamma.id]),
    );
    assert.deepEqual(
      sorted(
        workspaceIds(
          await fetchWorkspaces(left, workspaceFilter, {
            includeBackground: true,
          }),
        ),
      ),
      sorted([alpha.id, beta.id, gamma.id, hidden.id]),
    );
    assert.ok(
      workspaceIds(await fetchWorkspaces(left, { cwd })).includes(workspaceId),
    );

    const a = await createAgent(alpha, `${prefix} Needle A`);
    const b = await createAgent(alpha, `${prefix} Needle B`);
    const c = await createAgent(alpha, `${prefix} Needle C`);
    const betaAgent = await createAgent(
      beta,
      `${prefix} Needle other partition`,
    );
    const outsiderAgent = await createAgent(
      outsider,
      `${prefix} Needle outside`,
    );
    const bgAgent = await createAgent(
      alpha,
      `${prefix} Needle background`,
      true,
    );
    const agentFilter = {
      workspaceId: alpha.id,
      query: "nEeDlE",
      cwd,
      projectKeys: [alpha.projectId],
    };
    const agentSort = [{ key: "title", direction: "asc" }];
    const firstAgentPage = await fetchAgents(left, agentFilter, {
      sort: agentSort,
      page: { limit: 1 },
    });
    assert.deepEqual(agentIds(firstAgentPage), [a.id]);
    assert.equal(firstAgentPage.entries[0].agent.workspaceId, alpha.id);
    assert.equal(firstAgentPage.pageInfo.hasMore, true);
    assert.ok(firstAgentPage.pageInfo.nextCursor);
    setArchived("agent", a, true);
    const remainingAgents = await fetchAgents(left, agentFilter, {
      sort: agentSort,
      page: { limit: 2, cursor: firstAgentPage.pageInfo.nextCursor },
    });
    assert.deepEqual(agentIds(remainingAgents), [b.id, c.id]);
    assert.equal(remainingAgents.pageInfo.hasMore, false);
    assert.equal(remainingAgents.pageInfo.nextCursor, null);
    setArchived("agent", a, false);
    assert.deepEqual(
      agentIds(await fetchAgents(right, { workspaceId: beta.id, cwd })),
      [betaAgent.id],
    );
    assert.deepEqual(
      agentIds(
        await fetchAgents(right, {
          cwd: outside,
          projectKeys: [outsider.projectId],
        }),
      ),
      [outsiderAgent.id],
    );
    assert.deepEqual(
      await fetchAgents(right, {
        workspaceId: alpha.id,
        query: "no matching title",
      }).then(agentIds),
      [],
    );
    const inclusive = { ...agentFilter, includeBackground: true };
    assert.deepEqual(
      sorted(agentIds(await fetchAgents(left, inclusive))),
      sorted([a.id, b.id, c.id]),
    );
    assert.deepEqual(
      sorted(agentIds(await fetchAgents(right, inclusive))),
      sorted([a.id, b.id, c.id, bgAgent.id]),
    );

    const watch = { subscribe: {} };
    const leftWs = (
      await fetchWorkspaces(left, { query: `${prefix} quartz`, cwd }, watch)
    ).subscriptionId;
    const rightWs = (
      await fetchWorkspaces(
        right,
        {
          query: `${prefix} zephyr`,
          projectId: beta.projectId,
          includeBackground: true,
        },
        watch,
      )
    ).subscriptionId;
    const leftAg = (
      await fetchAgents(left, { workspaceId: alpha.id, cwd }, watch)
    ).subscriptionId;
    const rightAg = (
      await fetchAgents(
        right,
        { workspaceId: beta.id, cwd, includeBackground: true },
        watch,
      )
    ).subscriptionId;
    assert.ok([leftWs, rightWs, leftAg, rightAg].every(Boolean));
    assert.equal(new Set([leftWs, rightWs, leftAg, rightAg]).size, 4);
    await release(right, leftAg);

    // Single letters can legitimately match random project IDs and paths.
    const leftNewWorkspace = await createWorkspace(`${prefix} Quartz live`);
    const hiddenLeft = await createWorkspace(
      `${prefix} Quartz hidden live`,
      cwd,
      true,
    );
    const rightNewWorkspace = await createWorkspace(
      `${prefix} Zephyr live`,
      cwd,
      true,
    );
    await observe(right, rightWs, "upsert", rightNewWorkspace.id, [
      [rightWs, leftNewWorkspace.id],
    ]);
    // Queue an in-scope update after the events that each socket must not receive.
    setArchived("workspace", leftNewWorkspace, true);
    await observe(left, leftWs, "upsert", leftNewWorkspace.id);
    await observe(left, leftWs, "remove", leftNewWorkspace.id, [
      [leftWs, rightNewWorkspace.id],
      [leftWs, hiddenLeft.id],
    ]);
    setArchived("workspace", leftNewWorkspace, false);
    await observe(left, leftWs, "upsert", leftNewWorkspace.id);
    setArchived("workspace", rightNewWorkspace, true);
    await observe(right, rightWs, "remove", rightNewWorkspace.id, [
      [rightWs, leftNewWorkspace.id],
    ]);
    setArchived("workspace", rightNewWorkspace, false);
    await observe(right, rightWs, "upsert", rightNewWorkspace.id);

    const leftNew = await createAgent(alpha, `${prefix} Left live`);
    const hiddenAgent = await createAgent(alpha, `${prefix} Hidden live`, true);
    const rightNew = await createAgent(beta, `${prefix} Right live`, true);
    await observe(right, rightAg, "upsert", rightNew.id, [
      [rightAg, leftNew.id],
      [rightAg, hiddenAgent.id],
    ]);
    setArchived("agent", leftNew, true);
    await observe(left, leftAg, "upsert", leftNew.id);
    await observe(left, leftAg, "remove", leftNew.id, [
      [leftAg, rightNew.id],
      [leftAg, hiddenAgent.id],
    ]);
    setArchived("agent", leftNew, false);
    await observe(left, leftAg, "upsert", leftNew.id);

    await release(left, leftAg);
    setArchived("agent", leftNew, true);
    setArchived("workspace", leftNewWorkspace, true);
    await observe(left, leftWs, "remove", leftNewWorkspace.id, [
      [leftAg, leftNew.id],
    ]);
    setArchived("agent", rightNew, true);
    await observe(right, rightAg, "remove", rightNew.id, [
      [rightAg, leftNew.id],
    ]);
    setArchived("agent", rightNew, false);
    await observe(right, rightAg, "upsert", rightNew.id);
    await release(left, leftWs);
    await release(right, rightWs);
    await release(right, rightAg);
    console.log(
      "PASS: directory keyset pages, cwd/project/query and background filters, socket partitions and release.",
    );
  } finally {
    left.close();
    right.close();
    try {
      for (const id of archivedWorkspaces) cli("workspace", "restore", id);
      for (const id of archivedAgents) cli("agent", "restore", id);
    } finally {
      rmSync(outside, { recursive: true, force: true });
    }
  }
}
