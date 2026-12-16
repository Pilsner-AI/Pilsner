import assert from "node:assert/strict";
import { setTimeout as delay } from "node:timers/promises";

const agents = "fetch_agents_request";
const workspaces = "fetch_workspaces_request";
const subscribe = "agent.timeline.set_subscription.request";
const cancel = "cancel_agent_request";
const clear = "workspace.clear_attention.request";
const session = (message) => ({ type: "session", message });

export function checkLifecycleCodec(inbound, outbound) {
  const requestId = "attention-lifecycle";
  const agentId = "fixture-agent";
  for (const message of [
    { type: subscribe, requestId, agentIds: [agentId] },
    { type: cancel, requestId, agentId },
    { type: agents, requestId, filter: { requiresAttention: true }, subscribe: {} },
    { type: workspaces, requestId, subscribe: {} },
  ]) {
    const parsed = inbound.parse(session(message)).message;
    assert.deepEqual(parsed, message);
  }

  for (const event of [
    { type: "turn_completed" },
    { type: "turn_canceled", reason: "interrupted" },
    { type: "turn_failed", error: "Fixture provider failure" },
  ]) {
    const message = {
      type: "agent_stream",
      payload: {
        agentId,
        event: { provider: "codex", ...event },
        timestamp: "2026-12-01T00:00:00.000Z",
      },
    };
    assert.deepEqual(outbound.parse(session(message)).message, message);
  }
}

export async function attentionLifecycle({ connect, restart, cli, cwd, openGate }) {
  let actor = await connect();
  const observer = await connect();
  const { workspace, error } = await actor.rpc("workspace.create.request", {
    source: { kind: "directory", path: cwd },
    title: "Automatic attention",
  });
  assert.equal(error, null);
  const { agent, error: createError } = await actor.rpc("agent.create.request", {
    workspaceId: workspace.id,
    config: { provider: "codex", cwd, title: "Synthetic Codex" },
  });
  assert.equal(createError, null);
  assert.equal(agent.status, "idle");
  const agentId = agent.id;
  const workspaceId = workspace.id;

  const agentFilter = { workspaceId, requiresAttention: true };
  const { subscriptionId: attentionSub, entries: unread } = await observer.rpc(agents, {
    filter: agentFilter, subscribe: {},
  });
  const { subscriptionId: workspaceSub, entries: initial } = await observer.rpc(workspaces, {
    filter: { cwd }, subscribe: {},
  });
  assert.ok(attentionSub && workspaceSub);
  assert.deepEqual(unread, []);
  assert.deepEqual(initial.map((row) => [row.id, row.status]), [[workspaceId, "done"]]);
  const { subscriptionId: timelineSub } = await actor.rpc(subscribe, { agentIds: [agentId] });
  assert.ok(timelineSub);

  const assertAgent = (snapshot, status, reason) => {
    assert.equal(snapshot.id, agentId);
    assert.equal(snapshot.workspaceId, workspaceId);
    assert.equal(snapshot.status, status);
    assert.equal(snapshot.requiresAttention ?? false, reason !== null);
    assert.equal(snapshot.attentionReason ?? null, reason);
    const at = snapshot.attentionTimestamp ?? null;
    if (reason) assert.ok(Number.isFinite(Date.parse(at)), "Missing attention timestamp");
    else assert.equal(at, null);
    return at;
  };

  const agentChange = async (kind, status, reason) => {
    const { payload } = await observer.take((message) => {
      if (message?.type !== "agent_update") return false;
      const payload = message.payload;
      return payload.subscriptionId === attentionSub && payload.kind === kind &&
        (payload.agent?.id ?? payload.agentId) === agentId;
    }, "attention filter " + kind + " for " + (reason ?? status));
    if (kind === "upsert") assertAgent(payload.agent, status, reason);
  };

  const workspaceChange = (status) => observer.take(
    (message) => message?.type === "workspace_update" &&
      message.payload.subscriptionId === workspaceSub &&
      message.payload.workspace?.id === workspaceId &&
      message.payload.workspace.status === status,
    "workspace status " + status
  );

  const terminal = async (type) => {
    const { payload } = await actor.take(
      (message) => message?.type === "agent_stream" &&
        message.payload.agentId === agentId &&
        message.payload.subscriptionId === timelineSub &&
        message.payload.event.type === type,
      type
    );
    assert.equal(payload.event.provider, "codex");
    return payload.event;
  };

  const projection = async (status, reason, workspaceStatus) => {
    const { agent: snapshot, error } = await actor.rpc("fetch_agent_request", { agentId });
    assert.equal(error, null);
    const at = assertAgent(snapshot, status, reason);
    const { entries: all } = await actor.rpc(agents, { filter: { workspaceId } });
    assert.equal(all.length, 1);
    assert.equal(assertAgent(all[0].agent, status, reason), at);
    const { entries: filtered } = await actor.rpc(agents, { filter: agentFilter });
    assert.deepEqual(filtered.map(({ agent }) => agent.id), reason ? [agentId] : []);
    const { entries } = await actor.rpc(workspaces, { filter: { cwd } });
    assert.deepEqual(entries.map((row) => [row.id, row.status]), [[workspaceId, workspaceStatus]]);
    return at;
  };

  const rawLog = () => cli("logs", agentId, "--after", "0");
  const waitAtGate = async (name) => {
    cli("send", agentId, "gate:" + name);
    await workspaceChange("running");
    // Observe the synthetic provider's text before allowing completion or requesting cancellation.
    const deadline = Date.now() + 8000;
    while (Date.now() < deadline) {
      if (rawLog().some((row) => row.data.text === "Waiting at " + name + ". ")) return;
      await delay(20);
    }
    throw new Error("Synthetic Codex did not reach gate " + name);
  };
  const dismiss = async () => {
    const result = { workspaceId, clearedAgentIds: [agentId], success: true, error: null };
    assert.deepEqual(await actor.rpc(clear, { workspaceId }), { ...result, results: [result] });
  };

  await waitAtGate("success");
  await projection("running", null, "running");
  openGate("success");
  await terminal("turn_completed");
  await agentChange("upsert", "idle", "finished");
  await workspaceChange("attention");
  await projection("idle", "finished", "attention");

  await waitAtGate("aborted");
  await agentChange("remove", "running", null);
  await projection("running", null, "running");
  assert.equal((await actor.rpc(cancel, { agentId })).error, null);
  const aborted = await terminal("turn_canceled");
  assert.ok(aborted.reason);
  await agentChange("upsert", "idle", "finished");
  await workspaceChange("attention");
  await projection("idle", "finished", "attention");
  await dismiss();
  await agentChange("remove", "idle", null);
  await workspaceChange("done");
  await projection("idle", null, "done");

  cli("send", agentId, "Fail turn");
  const failure = await terminal("turn_failed");
  assert.match(failure.error, /Fixture provider failure/i);
  await agentChange("upsert", "error", "error");
  await workspaceChange("failed");
  const failureAt = await projection("error", "error", "failed");
  const terminalKinds = () => rawLog()
    .map(({ kind }) => kind)
    .filter((kind) => ["completed", "cancelled", "failed"].includes(kind));
  assert.deepEqual(terminalKinds(), ["completed", "cancelled", "failed"]);

  actor = await restart();
  assert.equal(await projection("error", "error", "failed"), failureAt);
  assert.deepEqual(terminalKinds(), ["completed", "cancelled", "failed"]);
  await dismiss();
  await projection("error", null, "done");
  actor = await restart();
  await projection("error", null, "done");

  console.log("PASS: automatic attention on completion, cancellation and failure; fresh turns, dismissal and restart");
}
