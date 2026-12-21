// Invoked by agent_import_journey.py with a disposable host and synthetic provider.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { recordingClient } from "./agent_import_codec_transport.mjs";
import { withPinnedClients } from "./pinned_clients.mjs";

const [deps, release, main, listen, workspaceId, cwd, unrelated, audit] = process.argv.slice(2);
const credential = process.env.IMPORT_FIXTURE_CREDENTIAL;
assert.ok(credential && workspaceId && cwd && unrelated && audit);
assert.match(listen, /^127\.0\.0\.1:[1-9]\d*$/);
const calls = () => readFileSync(audit, "utf8").trim().split("\n");
const listKind = "fetch_recent_provider_sessions_request";
const importKind = "import_agent_request";

await withPinnedClients(deps, release, main, async (label, sdk, WebSocket) => {
  const { client, call, replay } = recordingClient(sdk, WebSocket, listen, credential);
  try {
    await client.connect();
    const providerHandleId = label === "0.20.1" ? "sdk-release" : "sdk-main";
    const filters = { cwd, providers: ["codex"], query: providerHandleId.toUpperCase(),
      since: "1970-01-01T00:00:01Z", limit: 1 };
    const list = () => call(listKind, "fetch_recent_provider_sessions_response",
      () => client.fetchRecentProviderSessions(filters), filters);
    const listed = await list();
    assert.deepEqual(listed.value, listed.payload);
    assert.ok([0, 1].includes(listed.payload.filteredAlreadyImportedCount));
    assert.equal(listed.payload.entries.length, 1);
    assert.deepEqual(listed.payload.entries[0], {
      providerId: "codex", providerLabel: "Codex", providerHandleId,
      title: providerHandleId, cwd, lastActivityAt: "1970-01-01T00:10:00.000Z",
      firstPromptPreview: null, lastPromptPreview: null,
    });
    let before = calls();
    const refusedList = await call(listKind, "rpc_error",
      () => client.fetchRecentProviderSessions({ ...filters, cwd: unrelated }),
      { ...filters, cwd: unrelated }, Error);
    assert.equal(refusedList.payload.code, "session_listing_failed");
    assert.deepEqual(calls(), before);

    const invalid = { providerId: "codex", providerHandleId, cwd, workspaceId: "wks_nonexistent" };
    const refused = await call(importKind, "status", () => client.importAgent(invalid), invalid, Error);
    assert.equal(sdk.AgentCreateFailedStatusPayloadSchema.parse(refused.payload).errorCode, "AGENT_IMPORT_FAILED");
    assert.ok(!refused.payload.error.includes(cwd));
    assert.deepEqual(calls(), before);

    const handle = label === "0.20.1"
      ? { provider: "codex", sessionId: providerHandleId }
      : { providerId: "codex", providerHandleId };
    const input = { ...handle, cwd, workspaceId, labels: { fixture: "pinned" } };
    const attached = await call(importKind, "status", () => client.importAgent(input), input);
    const status = sdk.AgentResumedStatusPayloadSchema.parse(attached.payload);
    assert.equal(status.timelineSize, 3);
    assert.equal(status.agentId, attached.value.id);
    assert.equal(attached.value.workspaceId, workspaceId);
    assert.equal(attached.value.cwd, cwd);
    assert.equal(attached.value.title, "Find the bug");
    // The wire snapshot allows null. The Python fixture independently checks the saved native handles.
    assert.deepEqual(attached.value.persistence, status.agent.persistence);
    if (attached.value.persistence !== null)
      assert.deepEqual(attached.value.persistence, { provider: "codex", sessionId: providerHandleId });
    assert.deepEqual(attached.value.labels, { fixture: "pinned" });
    assert.ok(calls().slice(before.length).some((method) => method === "thread/read"));

    before = calls();
    assert.equal(sdk.AgentResumedStatusPayloadSchema.parse(await replay(attached.sent, "status")).agentId,
      status.agentId);
    assert.deepEqual(calls(), before, "Replayed import contacted the provider");
    const hidden = await list();
    assert.deepEqual(hidden.payload.entries, []);
    assert.equal(hidden.payload.filteredAlreadyImportedCount,
      listed.payload.filteredAlreadyImportedCount + 1);
    console.log("PASS: " + label + " SDK recent sessions, scoped import status, refusals and same-ID replay");
  } finally {
    await client.close();
  }
});
