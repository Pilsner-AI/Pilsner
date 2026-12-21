// Invoked by agent_delete_journey.py with two idle fixture agents.
import assert from "node:assert/strict";
import { recordingClient } from "./agent_import_codec_transport.mjs";
import { withPinnedClients } from "./pinned_clients.mjs";

const [deps, release, main, listen, releaseAgent, mainAgent] = process.argv.slice(2);
const credential = process.env.DELETE_FIXTURE_CREDENTIAL;
assert.ok(credential && releaseAgent && mainAgent);
assert.match(listen, /^127\.0\.0\.1:[1-9]\d*$/);
const kind = "delete_agent_request";

await withPinnedClients(deps, release, main, async (label, sdk, WebSocket) => {
  const { client, call, replay, response } = recordingClient(sdk, WebSocket, listen, credential);
  let directory;
  try {
    await client.connect();
    assert.equal(client.getLastServerInfoMessage()?.localCredentialAuth, true);
    const agentId = label === "0.20.1" ? releaseAgent : mainAgent;
    directory = client.observeAgents({ scope: "active", sync: {} });
    const snapshot = await directory.ready;
    assert.ok(snapshot.entries.some((entry) => entry.agent.id === agentId));

    const unknown = "agt_missing_fixture";
    const rejected = await call(kind, "rpc_error",
      () => client.deleteAgent(unknown), { agentId: unknown }, Error);
    assert.equal(rejected.payload.code, "agent_delete_failed");

    const deleted = await call(kind, "agent_deleted", () => client.deleteAgent(agentId), { agentId });
    assert.equal(deleted.value, undefined);
    assert.equal(deleted.payload.agentId, agentId);
    const removal = await response("agent_update",
      (payload) => payload.kind === "remove" && payload.agentId === agentId, deleted.afterReceive);
    assert.ok(removal.seq > snapshot.sync.headSeq);
    assert.equal(removal.generation, snapshot.sync.generation);
    assert.deepEqual(await replay(deleted.sent, "agent_deleted"), deleted.payload);

    const gone = await call(kind, "rpc_error",
      () => client.deleteAgent(agentId), { agentId }, Error);
    assert.equal(gone.payload.code, "agent_delete_failed");
    console.log("PASS: " + label + " SDK delete, agent_deleted acknowledgement, removal notification, replay and refusals");
  } finally {
    await directory?.release();
    await client.close();
  }
});
