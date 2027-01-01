import { describe, expect, it } from "vitest";
import { SessionInboundMessageSchema, SessionOutboundMessageSchema } from "./messages.js";

describe("swarm wire contracts", () => {
  it("limits managed destination discovery to one workspace and labels only scoped registrations", () => {
    const request = { type: "workspace.swarm.destinations.request", requestId: "req", workspaceId: "workspace" };
    const item = { serverId: "destination", registrationId: "registration", label: "Destination" };
    const response = { type: "workspace.swarm.destinations.response",
      payload: { requestId: "req", workspaceId: "workspace", items: [item] } };
    expect(SessionInboundMessageSchema.parse(request)).toEqual(request);
    expect(SessionOutboundMessageSchema.parse(response)).toEqual(response);
    expect(SessionInboundMessageSchema.safeParse({ ...request, workspaceId: "" }).success).toBe(false);
    expect(SessionInboundMessageSchema.parse({ ...request, serverId: "another" })).toEqual(request);
    expect(SessionOutboundMessageSchema.parse({
      ...response, payload: { ...response.payload, items: [{ ...item, endpoint: "private" }] },
    })).toEqual(response);
  });
  it("requires the exact positive Hub trigger revision and keeps pickup distinct from Research", () => {
    const set = { type: "schedule/swarm-hub-set", requestId: "change", scheduleId: "schedule",
      reviewedRequestId: "review", enabled: true, trigger: "release-check", revision: 2 };
    expect(SessionInboundMessageSchema.parse(set)).toEqual(set);
    for (const invalid of [{ trigger: "Release Check" }, { revision: 0 }, { reviewedRequestId: "" }, { revision: undefined }]) {
      expect(SessionInboundMessageSchema.safeParse({ ...set, ...invalid }).success).toBe(false);
    }
    const status = { type: "schedule/swarm-hub-get/response", payload: {
      requestId: "review", scheduleId: "schedule", workerId: "worker", hubOrigin: "https://hub.example.test",
      workspaceId: "workspace", targetHostId: "host", swarmId: "swarm", definitionDigest: "a".repeat(64),
      policyRevision: 5, enabled: false, runnable: true, runCount: 1, maxRuns: 3,
      expiresAt: "2027-01-01T12:00:00Z", reviewExpiresAt: 1_799_000_000, health: "disabled",
    } };
    expect(SessionOutboundMessageSchema.parse(status)).toEqual(status);
    const refused = { type: "schedule/swarm-hub-set/response", payload: { requestId: "change", error: "unavailable" } };
    expect(SessionOutboundMessageSchema.parse(refused)).toEqual(refused);
  });

  it("scopes a handoff status request to one revision and projects only scheduler facts", () => {
    const scope = { workspaceId: "ws", swarmId: "swarm", runId: "run", requestId: "check" };
    const request = { ...scope, type: "workspace.swarm.handoffs.request", expectedRunRevision: 9 };
    expect(SessionInboundMessageSchema.parse(request)).toEqual(request);
    for (const invalid of [{ runId: "" }, { workspaceId: "" }, { expectedRunRevision: 0 }]) {
      expect(SessionInboundMessageSchema.safeParse({ ...request, ...invalid }).success).toBe(false);
    }
    const row = { nodeId: "step", attemptId: "attempt", handedOffAt: "2026-12-30T00:00:00Z", stage: "waitingEvidence" };
    const response = (handoffs: unknown[]) => ({ type: "workspace.swarm.handoffs.response",
      payload: { ...scope, revision: 9, hasMore: false, handoffs } });
    expect(SessionOutboundMessageSchema.parse(response([{ ...row, summary: "omitted", actorId: "private" }])))
      .toEqual(response([row]));
    for (const bad of [[{ ...row, stage: "queued" }], [{ ...row, attemptId: "" }], Array(65).fill(row)]) {
      expect(SessionOutboundMessageSchema.safeParse(response(bad)).success).toBe(false);
    }
  });

  it("validates a visual DAG definition", () => {
    const definition = {
      id: "swarm-1", workspaceId: "workspace-1", ownerId: "owner", title: "Ship feature",
      nodes: [{ id: "analyze", title: "Analyze", kind: "analysis", dependsOn: [], riskClass: "r0", maxAttempts: 3, requiredArtifacts: [], topology: "local" }],
      budget: { wallClockSeconds: 7200, providerBudgetCents: 5000, maxParallel: 16, maxChildren: 64, maxDepth: 16 },
      autoApproveThrough: 2, evaluatorRequired: true, createdAt: "now", updatedAt: "now",
    } as const;
    const request = { type: "workspace.swarm.create.request" as const, requestId: "req-1", definition };
    expect(SessionInboundMessageSchema.parse(request)).toEqual(request);
    const response = { type: "workspace.swarm.create.response" as const, payload: { requestId: "req-1", swarm: definition } };
    expect(SessionOutboundMessageSchema.parse(response)).toEqual(response);
    const pins = ["one", "two"].map((model) => ({agentId: "reviewer-" + model, model, provider: "codex"}));
    const pinned = { ...definition, readOnlyReview: pins };
    const create = { ...request, definition: pinned };
    expect(SessionInboundMessageSchema.parse(create)).toEqual(create);
    const saved = { ...response, payload: { ...response.payload, swarm: pinned } };
    expect(SessionOutboundMessageSchema.parse(saved)).toEqual(saved);
    expect(SessionInboundMessageSchema.safeParse({ ...create,
      definition: { ...pinned, readOnlyReview: pins.slice(1) } }).success).toBe(false);
  });

  it("validates the control-center snapshot and approval decision", () => {
    const snapshot = {
      type: "workspace.swarm.inspect.response" as const,
      payload: {
        requestId: "req-2", swarm: {
          id: "swarm-1", workspaceId: "workspace-1", ownerId: "owner", title: "Ship feature",
          nodes: [], budget: { wallClockSeconds: 7200, providerBudgetCents: 5000, maxParallel: 16, maxChildren: 64, maxDepth: 16 },
          autoApproveThrough: 2, evaluatorRequired: true, createdAt: "now", updatedAt: "now",
        }, runs: [], policy: { providerAllowlist: [], hostAllowlist: [], networkAllowed: false, externalDestinations: [], requireTwoPersonR3: true },
        attempts: [], approvals: [], evaluations: [], artifacts: [],
      },
    };
    expect(SessionOutboundMessageSchema.parse(snapshot)).toEqual(snapshot);
    const recorded = {id: "attempt", runId: "run", nodeId: "review", attempt: 1, status: "completed",
      reviewer: {agentId: "reader", model: "fixture-alpha", provider: "mock"}, reviewerEvidence: "Line one.\nLine two."};
    const report = (attempt: unknown) => ({ ...snapshot, payload: { ...snapshot.payload, attempts: [attempt] } });
    expect(SessionOutboundMessageSchema.parse(report(recorded))).toEqual(report(recorded));
    expect(SessionOutboundMessageSchema.safeParse(report({ ...recorded, reviewerEvidence: "a".repeat(4097) })).success).toBe(false);
    expect(SessionOutboundMessageSchema.safeParse(report({ ...recorded, reviewer: { ...recorded.reviewer, model: "" } })).success).toBe(false);
    const optedIn = { ...snapshot, payload: {
      ...snapshot.payload, parentReviewVersion: 1, canManagePolicy: true, dispatchableAttemptIds: ["attempt-a"],
      pairedRunDefinition: snapshot.payload.swarm, pairedRunDefinitionDigest: "a".repeat(64),
      policy: { ...snapshot.payload.policy, allowParentReview: true, allowPairedRunCreation: true },
    } };
    expect(SessionOutboundMessageSchema.parse(optedIn)).toEqual(optedIn);
    const queue = {
      type: "workspace.swarm.control.request", action: "run", requestId: "req-queue",
      swarmId: snapshot.payload.swarm.id, targetHostId: "host-a", expectedDefinitionDigest: "a".repeat(64),
      expectedPolicyRevision: 8, idempotencyKey: "queue-once",
    };
    expect(SessionInboundMessageSchema.parse(queue)).toEqual(queue);
    for (const digest of ["", "a".repeat(63), "A".repeat(64), "g".repeat(64)]) {
      expect(SessionInboundMessageSchema.safeParse({ ...queue, expectedDefinitionDigest: digest }).success).toBe(false);
      expect(SessionOutboundMessageSchema.safeParse({
        ...optedIn, payload: { ...optedIn.payload, pairedRunDefinitionDigest: digest },
      }).success).toBe(false);
    }
    expect(SessionOutboundMessageSchema.safeParse({
      ...optedIn, payload: { ...optedIn.payload, dispatchableAttemptIds: [""] },
    }).success).toBe(false);
    expect(SessionOutboundMessageSchema.safeParse({
      ...optedIn, payload: { ...optedIn.payload, policy: { ...optedIn.payload.policy, allowParentReview: "yes" } },
    }).success).toBe(false);
    const decision = { type: "workspace.swarm.approval.decide.request" as const, requestId: "req-3", approvalId: "approval-1", decision: "approved" as const, reason: "Reviewed" };
    expect(SessionInboundMessageSchema.parse(decision)).toEqual(decision);
  });
  it("keeps authority out of exact node commands and validates bounded evidence", () => {
    const fields = {
      type: "workspace.swarm.node.request", requestId: "req", swarmId: "swarm", runId: "run",
      nodeId: "node", attemptId: "attempt", expectedRunRevision: 7, expectedPolicyRevision: 3, idempotencyKey: "operation",
    };
    const operation = { action: "submitArtifact", kind: "trace", title: "Trace", content: "Step 1 completed" };
    const artifact = { ...fields, operation };
    expect(SessionInboundMessageSchema.parse({ ...artifact, actorId: "untrusted", operation: { ...operation, digest: "made-up" } })).toEqual(artifact);
    expect(SessionInboundMessageSchema.safeParse({ ...artifact, operation: { ...operation, content: "a".repeat(16385) } }).success).toBe(false);
    expect(SessionInboundMessageSchema.safeParse({ ...artifact, attemptId: undefined }).success).toBe(false);
    expect(SessionInboundMessageSchema.safeParse({ ...fields, operation: { action: "override", evaluationId: "eval", reason: " " } }).success).toBe(false);
    expect(SessionInboundMessageSchema.safeParse({ ...fields, operation: { action: "finishAgentTurn" } }).success).toBe(false);
    expect(SessionInboundMessageSchema.safeParse({ ...fields, operation: { action: "dispatch" } }).success).toBe(true);
    const reassign = { action: "reassign", agentId: "alternate", reason: "Balance the queue" };
    expect(SessionInboundMessageSchema.parse({ ...fields, operation: { ...reassign, provider: "other", prompt: "hidden" } }))
      .toEqual({ ...fields, operation: reassign });
    expect(SessionInboundMessageSchema.safeParse({ ...fields, operation: { ...reassign, reason: " " } }).success).toBe(false);
    expect(SessionInboundMessageSchema.safeParse({ ...fields, operation: { ...reassign, agentId: "" } }).success).toBe(false);
    expect(SessionOutboundMessageSchema.safeParse({
      type: "workspace.swarm.node.response",
      payload: { requestId: "req", swarmId: "swarm", runId: "run", nodeId: "node", attemptId: "attempt", revision: 8, policyRevision: 3, accepted: true },
    }).success).toBe(true);
  });

});
