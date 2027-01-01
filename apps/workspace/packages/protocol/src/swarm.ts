import { z } from "zod";

export const SwarmNodeKindSchema = z.enum(["analysis", "coding", "testing", "review", "git", "terminal", "browser", "provider", "evaluation", "approval", "artifact", "experiment"]);
export const SwarmRiskClassSchema = z.enum(["r0", "r1", "r2", "r3"]);
export const PairedSwarmAgentKindSchema = z.enum(["analysis", "coding", "testing", "review", "provider", "evaluation"]);
const measurementBinding = z.string().regex(/^[a-f0-9]{64}$/);
const baselineCommit = z.string().regex(/^[a-f0-9]{40}(?:[a-f0-9]{24})?$/);
export const PairedSwarmMeasurementPinSchema = z.object({
  workspaceId: z.string().min(1), registrationId: z.string().min(1), binding: measurementBinding,
  managed: z.literal(true).optional(),
});
export const PairedSwarmAgentPinSchema = z.object({
  workspaceId: z.string().min(1), registrationId: z.string().min(1), swarmId: z.string().min(1), binding: measurementBinding,
});
const hubIdentifier = z.string().regex(/^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$/);
const hubHostId = z.string().regex(/^srv_[0-9a-f]{32}$/);
const hubScheduleId = z.string().regex(/^sch_[0-9a-f]{32}$/);
const hubExperimentId = z.string().regex(/^[A-Za-z0-9._-]{1,128}$/);
const hubUuid = z.string().regex(/^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/)
  .refine(value => value !== "00000000-0000-0000-0000-000000000000");
const hubOrigin = z.string().max(256).refine(value => {
  try {
    const url = new URL(value);
    return value === url.origin && (url.protocol === "https:" ||
      (url.protocol === "http:" && ["localhost", "127.0.0.1", "[::1]"].includes(url.hostname)));
  } catch {
    return false;
  }
});
export const HubSwarmMeasurementPinSchema = z.object({
  hubOrigin, runId: hubUuid, workspaceId: hubIdentifier, workerId: hubUuid, scheduleId: hubScheduleId,
  trigger: z.string().regex(/^[a-z][a-z0-9_-]{0,63}$/),
  revision: z.number().int().positive(), expiresMs: z.number().int().positive(),
});
// A pasted transfer is a fixed user-reviewed contract, not an extensible wire message.
export const HubSwarmMeasurementTransferSchema = z.strictObject({
  ...HubSwarmMeasurementPinSchema.shape,
  experimentId: hubExperimentId, hostId: hubHostId,
});
export type HubSwarmMeasurementTransfer = z.infer<typeof HubSwarmMeasurementTransferSchema>;
export const SwarmBudgetSchema = z.object({
  wallClockSeconds: z.number().int().positive().max(86_400),
  providerBudgetCents: z.number().int().nonnegative().max(10_000_000),
  maxParallel: z.number().int().positive().max(256),
  maxChildren: z.number().int().positive().max(1_024),
  maxDepth: z.number().int().positive().max(128),
});
export const SwarmNodeSchema = z.object({
  id: z.string().min(1),
  title: z.string().min(1).max(256),
  kind: SwarmNodeKindSchema,
  dependsOn: z.array(z.string()),
  riskClass: SwarmRiskClassSchema,
  maxAttempts: z.number().int().min(1).max(3),
  agentId: z.string().optional(),
  prompt: z.string().max(8192).optional(),
  reservedCents: z.number().int().nonnegative().max(10_000_000).optional(),
  hostId: z.string().optional(),
  requiredArtifacts: z.array(z.string()),
  topology: z.enum(["local", "hostPool", "selectedHosts", "hub", "pairedHosts", "remote"]).default("local"),
  provider: z.string().optional(),
  experimentId: z.string().optional(),
  pairedMeasurement: PairedSwarmMeasurementPinSchema.optional(),
  pairedAgent: PairedSwarmAgentPinSchema.optional(),
  hubMeasurement: HubSwarmMeasurementPinSchema.optional(),
}).refine(node => node.hubMeasurement ? (
  node.topology === "hub" && node.kind === "experiment" &&
  (node.riskClass === "r2" || node.riskClass === "r3") && node.maxAttempts === 1 &&
  hubHostId.safeParse(node.hostId).success && hubExperimentId.safeParse(node.experimentId).success &&
  node.agentId === undefined && node.provider === undefined && node.prompt === undefined &&
  (node.reservedCents === undefined || node.reservedCents === 0) && !node.pairedAgent &&
  (!node.pairedMeasurement || node.pairedMeasurement.workspaceId === node.hubMeasurement.workspaceId)
) : node.topology !== "hub", { path: ["hubMeasurement"], message: "Invalid pinned Hub measurement node" });
export type SwarmNodeKind = z.infer<typeof SwarmNodeKindSchema>;
const SwarmReviewerSchema = z.object({
  agentId: z.string().min(1), provider: z.string().min(1), model: z.string().min(1),
});
export const SwarmDefinitionSchema = z.object({
  id: z.string().min(1),
  workspaceId: z.string().min(1),
  ownerId: z.string().min(1),
  title: z.string().min(1).max(256),
  nodes: z.array(SwarmNodeSchema),
  readOnlyReview: z.tuple([SwarmReviewerSchema, SwarmReviewerSchema]).optional(),
  budget: SwarmBudgetSchema,
  autoApproveThrough: z.number().int().min(0).max(3),
  evaluatorRequired: z.boolean(),
  createdAt: z.string(),
  updatedAt: z.string(),
}).refine(definition => {
  const offers = new Set<string>();
  return definition.nodes.every(node => {
    const pin = node.hubMeasurement;
    if (!pin) return true;
    const target = JSON.stringify([pin.workerId, pin.runId]);
    if (pin.workspaceId !== (node.pairedMeasurement?.workspaceId ?? definition.workspaceId) || offers.has(target)) return false;
    offers.add(target);
    return true;
  });
}, { path: ["nodes"], message: "Hub pins must target this workspace and cannot reuse an offer" });
export const SwarmRunSchema = z.object({
  id: z.string().min(1),
  swarmId: z.string().min(1),
  status: z.enum(["draft", "queued", "running", "paused", "failed", "completed", "canceled"]),
  revision: z.number().int().positive(),
  startedAt: z.string().nullable().optional(),
  finishedAt: z.string().nullable().optional(),
  spentSeconds: z.number().int().nonnegative(),
  spentCents: z.number().int().nonnegative(),
  activeChildren: z.number().int().nonnegative(),
  createdAt: z.string(),
});
export type SwarmDefinition = z.infer<typeof SwarmDefinitionSchema>;
export type SwarmNode = z.infer<typeof SwarmNodeSchema>;
export type SwarmRun = z.infer<typeof SwarmRunSchema>;
export const SwarmAttemptSchema = z.object({
  id: z.string(), runId: z.string(), nodeId: z.string(), attempt: z.number().int().min(1),
  reviewer: SwarmReviewerSchema.optional(),
  reviewerEvidence: z.string().min(1).max(4096).optional(),
  status: z.string(), agentId: z.string().nullable().optional(), failureReason: z.string().nullable().optional(), startedAt: z.string().nullable().optional(), finishedAt: z.string().nullable().optional(),
});
export const SwarmPolicySchema = z.object({
  providerAllowlist: z.array(z.string()), hostAllowlist: z.array(z.string()), networkAllowed: z.boolean(),
  externalDestinations: z.array(z.string()), requireTwoPersonR3: z.boolean(),
  allowParentReview: z.boolean().optional(),
  allowPairedRunCreation: z.boolean().optional(),
  allowPairedDraftCreation: z.boolean().optional(),
  allowPairedAgentRequests: z.boolean().optional(),
});
export const SwarmApprovalSchema = z.object({
  id: z.string(), runId: z.string(), nodeId: z.string(), riskClass: SwarmRiskClassSchema, action: z.string(),
  requestedScope: z.string(), status: z.enum(["pending", "approved", "rejected", "expired", "canceled"]), actorId: z.string().nullable().optional(),
  reason: z.string().nullable().optional(), expiresAt: z.string(), createdAt: z.string(),
});
export const SwarmEvaluationSchema = z.object({
  canOverride: z.boolean().optional(), approvalRequired: z.boolean().optional(),
  id: z.string(), runId: z.string(), nodeId: z.string(), rubric: z.string(), attemptId: z.string().nullable().optional(), overridden: z.boolean().optional(), score: z.number().int().nullable().optional(),
  passed: z.boolean(), blocking: z.boolean(), reason: z.string().nullable().optional(), createdAt: z.string(),
});
export const SwarmArtifactSchema = z.object({
  id: z.string(), runId: z.string(), nodeId: z.string(), kind: z.string(), title: z.string(), digest: z.string(), attemptId: z.string().nullable().optional(), content: z.string().nullable().optional(), provenance: z.string(), createdAt: z.string(),
});
export type SwarmAttempt = z.infer<typeof SwarmAttemptSchema>;
export type SwarmPolicy = z.infer<typeof SwarmPolicySchema>;
export type SwarmApproval = z.infer<typeof SwarmApprovalSchema>;
export type SwarmEvaluation = z.infer<typeof SwarmEvaluationSchema>;
export type SwarmArtifact = z.infer<typeof SwarmArtifactSchema>;

export const WorkspaceSwarmListRequestSchema = z.object({ type: z.literal("workspace.swarm.list.request"), requestId: z.string(), workspaceId: z.string().min(1) });
export const WorkspaceSwarmListResponseSchema = z.object({ type: z.literal("workspace.swarm.list.response"), payload: z.object({ requestId: z.string(), workspaceId: z.string(), swarms: z.array(SwarmDefinitionSchema) }) });
export const WorkspaceSwarmCreateRequestSchema = z.object({ type: z.literal("workspace.swarm.create.request"), requestId: z.string(), definition: SwarmDefinitionSchema });
export const WorkspaceSwarmCreateResponseSchema = z.object({ type: z.literal("workspace.swarm.create.response"), payload: z.object({ requestId: z.string(), swarm: SwarmDefinitionSchema }) });
const swarmId = z.string().min(1);
const revision = z.number().int().positive();
const reason = z.string().trim().min(1).max(2000);
const operationKey = z.string().min(1).max(128);
const definitionDigest = z.string().regex(/^[a-f0-9]{64}$/);
const pairedDraftScope = {
  version: z.literal(1), workspaceId: swarmId, sourceSwarmId: swarmId, targetHostId: swarmId,
};
const pairedDraftTitle = z.string().min(1).max(120);
const managedApproval = z.string().regex(/^[A-Za-z0-9_-]{43}$/).optional();
export const PairedSwarmDraftOfferSchema = z.object({
  ...pairedDraftScope, policyRevision: revision, definitionDigest,
  experimentId: swarmId, experimentTitle: z.string().min(1).max(256),
  nodeId: swarmId, nodeTitle: z.string().min(1).max(256), riskClass: z.enum(["r0", "r1"]),
  autoApproveThrough: z.number().int().min(0).max(1),
  baselineCommit: z.string().regex(/^[a-f0-9]{40}(?:[a-f0-9]{24})?$/),
  metric: z.literal("bytes"), wallClockSeconds: z.number().int().min(1).max(86400),
});
export const WorkspaceSwarmDraftRequestSchema = z.object({
  type: z.literal("workspace.swarm.draft.request"), requestId: swarmId, ...pairedDraftScope,
  expectedPolicyRevision: revision, expectedDefinitionDigest: definitionDigest,
  title: pairedDraftTitle, idempotencyKey: operationKey,
});
export const WorkspaceSwarmDraftResponseSchema = z.object({
  type: z.literal("workspace.swarm.draft.response"),
  payload: z.object({
    requestId: swarmId, swarm: SwarmDefinitionSchema,
    receipt: z.object({
      ...pairedDraftScope, policyRevision: revision, definitionDigest,
      title: pairedDraftTitle, idempotencyKey: operationKey,
    }),
  }),
});

export const WorkspaceSwarmMeasurementsRequestSchema = z.object({
  type: z.literal("workspace.swarm.measurements.request"), requestId: swarmId,
  workspaceId: swarmId, serverId: swarmId,
});
export const PairedSwarmMeasurementSchema = z.object({
  workspaceId: swarmId, experimentId: swarmId, title: z.string().min(1).max(256),
  baselineCommit, binding: measurementBinding,
});
export const WorkspaceSwarmMeasurementsResponseSchema = z.object({
  type: z.literal("workspace.swarm.measurements.response"),
  payload: z.object({
    requestId: swarmId, workspaceId: swarmId, serverId: swarmId, registrationId: swarmId,
    items: z.array(PairedSwarmMeasurementSchema).max(64),
  }),
});
export type PairedSwarmMeasurement = z.infer<typeof PairedSwarmMeasurementSchema>;
export type PairedSwarmMeasurements = z.infer<typeof WorkspaceSwarmMeasurementsResponseSchema>["payload"];

const hubTargetScope = {
  requestId: swarmId, workspaceId: swarmId, hostId: hubHostId, experimentId: hubExperimentId,
  hubMeasurement: HubSwarmMeasurementPinSchema,
};
export const WorkspaceSwarmHubTargetRequestSchema = z.object({
  type: z.literal("workspace.swarm.hub-target.request"), ...hubTargetScope,
});
export const WorkspaceSwarmHubTargetResponseSchema = z.object({
  type: z.literal("workspace.swarm.hub-target.response"),
  payload: z.object({
    ...hubTargetScope,
    registrationId: swarmId, binding: measurementBinding, baselineCommit, title: z.string().min(1).max(256),
    managed: z.literal(true).optional(),
  }),
});
export type SwarmHubTargetRequest = Omit<z.infer<typeof WorkspaceSwarmHubTargetRequestSchema>, "type">;
export type SwarmHubTarget = z.infer<typeof WorkspaceSwarmHubTargetResponseSchema>["payload"];
export const ManagedHubTargetRequestSchema = WorkspaceSwarmHubTargetRequestSchema.extend({
  type: z.literal("workspace.swarm.managed-hub-target.request"),
});
export const ManagedHubTargetResponseSchema = WorkspaceSwarmHubTargetResponseSchema.extend({
  type: z.literal("workspace.swarm.managed-hub-target.response"),
});

export function sameHubMeasurementPin(left: SwarmHubTargetRequest["hubMeasurement"], right: SwarmHubTargetRequest["hubMeasurement"]) {
  return left.hubOrigin === right.hubOrigin && left.runId === right.runId && left.workspaceId === right.workspaceId &&
    left.workerId === right.workerId && left.scheduleId === right.scheduleId && left.trigger === right.trigger &&
    left.revision === right.revision && left.expiresMs === right.expiresMs;
}

export const WorkspaceSwarmDestinationsRequestSchema = z.object({
  type: z.literal("workspace.swarm.destinations.request"), requestId: swarmId, workspaceId: swarmId,
});
export const WorkspaceSwarmDestinationsResponseSchema = z.object({
  type: z.literal("workspace.swarm.destinations.response"),
  payload: z.object({
    requestId: swarmId, workspaceId: swarmId,
    items: z.array(z.object({ serverId: swarmId, registrationId: swarmId, label: z.string() })),
  }),
});
export type SwarmDestinations = z.infer<typeof WorkspaceSwarmDestinationsResponseSchema>["payload"];

export const ManagedResearchDestinationsRequestSchema = WorkspaceSwarmDestinationsRequestSchema.extend({
  type: z.literal("workspace.swarm.research-destinations.request"),
});
export const ManagedResearchDestinationsResponseSchema = WorkspaceSwarmDestinationsResponseSchema.extend({
  type: z.literal("workspace.swarm.research-destinations.response"),
});
export const ManagedResearchCatalogRequestSchema = WorkspaceSwarmMeasurementsRequestSchema.extend({
  type: z.literal("workspace.swarm.research-offers.request"),
});
export const ManagedResearchCatalogResponseSchema = WorkspaceSwarmMeasurementsResponseSchema.extend({
  type: z.literal("workspace.swarm.research-offers.response"),
});
const researchOfferFields = {
  type: z.literal("workspace.experiment.placement-offer.request"), requestId: swarmId,
  workspaceId: swarmId, experimentId: swarmId,
};
// Preserve future consent restrictions for the authorizing host to validate.
export const ManageResearchOfferRequestSchema = z.object({
  ...researchOfferFields, action: z.enum(["list", "offer", "revoke"]),
  sourceHostId: swarmId.optional(), deviceId: swarmId.optional(),
  expiresMs: z.number().int().positive().optional(), binding: measurementBinding.optional(),
}).passthrough();
export type ManageResearchOfferInput = { workspaceId: string; experimentId: string } & (
  { action: "offer"; sourceHostId: string; deviceId: string; expiresMs: number } |
  { action: "revoke"; binding: string }
);
export const OwnerResearchOfferSchema = z.object({
  binding: measurementBinding, sourceHostId: swarmId, deviceId: swarmId,
  expiresMs: z.number().int().positive(), admitted: z.boolean(), uncertain: z.boolean().optional(),
  hubRunId: hubUuid.optional(),
});
export const ManageHubResearchOfferRequestSchema = z.object({
  ...ManageResearchOfferRequestSchema.shape,
  type: z.literal("workspace.experiment.hub-placement-offer.request"),
  hubMeasurement: HubSwarmMeasurementPinSchema.optional(),
});
export type OwnerResearchOffer = z.infer<typeof OwnerResearchOfferSchema>;
export const ManageResearchOfferResponseSchema = z.object({
  type: z.literal("workspace.experiment.placement-offer.response"),
  payload: z.object({ requestId: swarmId, binding: measurementBinding.optional(),
    status: z.enum(["listed", "offered", "revoked"]), expiresMs: z.number().int().positive().optional(),
    workspaceId: swarmId.optional(), experimentId: swarmId.optional(), offers: z.array(OwnerResearchOfferSchema).max(64).optional() }),
});
export const ManageHubResearchOfferResponseSchema = ManageResearchOfferResponseSchema.extend({
  type: z.literal("workspace.experiment.hub-placement-offer.response"),
});

export const WorkspaceSwarmAgentsRequestSchema = z.object({
  type: z.literal("workspace.swarm.agents.request"), requestId: swarmId,
  workspaceId: swarmId, serverId: swarmId,
});
export const PairedSwarmAgentSchema = z.object({
  workspaceId: swarmId, swarmId, agentId: swarmId, title: z.string().min(1).max(256),
  kind: PairedSwarmAgentKindSchema, provider: swarmId, riskClass: z.enum(["r2", "r3"]),
  reservedCents: z.number().int().nonnegative().max(10_000_000), binding: measurementBinding,
});
export const WorkspaceSwarmAgentsResponseSchema = z.object({
  type: z.literal("workspace.swarm.agents.response"),
  payload: z.object({
    requestId: swarmId, workspaceId: swarmId, serverId: swarmId, registrationId: swarmId,
    items: z.array(PairedSwarmAgentSchema).max(64),
  }),
});
export type PairedSwarmAgent = z.infer<typeof PairedSwarmAgentSchema>;
export type PairedSwarmAgents = z.infer<typeof WorkspaceSwarmAgentsResponseSchema>["payload"];

export const WorkspaceSwarmControlRequestSchema = z.object({
  type: z.literal("workspace.swarm.control.request"), requestId: z.string(), swarmId,
  action: z.enum(["run", "pause", "resume", "cancel", "retry", "emergencyStop"]),
  targetHostId: swarmId.optional(), expectedDefinitionDigest: definitionDigest.optional(),
  runId: swarmId.optional(), nodeId: swarmId.optional(), expectedRunRevision: revision.optional(),
  expectedPolicyRevision: revision.optional(), idempotencyKey: operationKey.optional(),
});
export const WorkspaceSwarmControlResponseSchema = z.object({
  type: z.literal("workspace.swarm.control.response"), payload: z.object({
    requestId: z.string(), swarmId, accepted: z.boolean(), status: SwarmRunSchema.shape.status,
    runId: swarmId.optional(), revision: revision.optional(), policyRevision: revision.optional(),
  }),
});
const SwarmAdminReviewSchema = z.discriminatedUnion("action", [
  z.object({ action: z.literal("policy"), expectedPolicyRevision: revision, policy: SwarmPolicySchema }),
  z.object({ action: z.literal("override"), expectedPolicyRevision: revision, runId: swarmId,
    expectedRunRevision: revision, evaluationId: swarmId, reason }),
]);
export type SwarmAdminReview = z.infer<typeof SwarmAdminReviewSchema>;
export const WorkspaceSwarmInspectRequestSchema = z.object({
  type: z.literal("workspace.swarm.inspect.request"), requestId: z.string(), swarmId, runId: swarmId.optional(),
  adminReview: SwarmAdminReviewSchema.optional(),
});
const handoffScope = { requestId: swarmId, workspaceId: swarmId, swarmId, runId: swarmId };
export const WorkspaceSwarmHandoffsRequestSchema = z.object({
  type: z.literal("workspace.swarm.handoffs.request"), ...handoffScope, expectedRunRevision: revision,
});
export const WorkspaceSwarmHandoffsResponseSchema = z.object({
  type: z.literal("workspace.swarm.handoffs.response"),
  payload: z.object({
    ...handoffScope, revision, hasMore: z.boolean(),
    handoffs: z.array(z.object({
      nodeId: swarmId, attemptId: swarmId, handedOffAt: z.string().min(1).max(40),
      stage: z.enum(["waitingEvidence", "completed", "failed", "canceled"]),
    })).max(64),
  }),
});
export type SwarmHandoffSnapshot = z.infer<typeof WorkspaceSwarmHandoffsResponseSchema>["payload"];
export type SwarmHandoffQuery = OptionalRequestId<z.infer<typeof WorkspaceSwarmHandoffsRequestSchema>>;
export const WorkspaceSwarmInspectResponseSchema = z.object({
  type: z.literal("workspace.swarm.inspect.response"), payload: z.object({
    requestId: z.string(), swarm: SwarmDefinitionSchema, runs: z.array(SwarmRunSchema),
    runId: swarmId.nullable().optional(), policyRevision: revision.optional(), policy: SwarmPolicySchema,
    scheduleDefinitionDigest: definitionDigest.optional(),
    canReassign: z.boolean().optional(), canManagePolicy: z.boolean().optional(),
    policyApprovalRequired: z.boolean().optional(),
    approvalResource: z.string().min(1).max(512).optional(),
    canOfferPairedDraft: z.boolean().optional(), pairedDraft: PairedSwarmDraftOfferSchema.optional(),
    canOfferPairedAgent: z.boolean().optional(),
    incomingPairedAgent: z.object({ sourceHostId: swarmId, deviceId: swarmId, canDispatch: z.boolean() }).optional(),
    retryableNodeIds: z.array(swarmId).optional(),
    dispatchableAttemptIds: z.array(swarmId).optional(),
    pairedMeasurementStates: z.array(z.discriminatedUnion("stage", [
      z.object({ attemptId: swarmId, stage: z.literal("starting") }),
      z.object({ attemptId: swarmId, stage: z.literal("running") }),
      z.object({ attemptId: swarmId, stage: z.literal("review") }),
      z.object({ attemptId: swarmId, stage: z.literal("unconfirmed") }),
      z.object({ attemptId: swarmId, stage: z.literal("kept"), bytes: z.number().int().nonnegative() }),
      z.object({ attemptId: swarmId, stage: z.literal("failed") }),
      z.object({ attemptId: swarmId, stage: z.literal("canceling") }),
      z.object({ attemptId: swarmId, stage: z.literal("canceled") }),
      z.object({ attemptId: swarmId, stage: z.literal("stopUnconfirmed") }),
    ])).max(768).optional(),
    pairedAgentStates: z.array(z.object({
      attemptId: swarmId,
      stage: z.enum(["starting", "running", "review", "unconfirmed", "canceling", "canceled", "stopUnconfirmed", "completed", "failed"]),
    })).max(768).optional(),
    pairedSwarmHandoffs: z.number().int().optional(),
    pairedRunDefinitionDigest: definitionDigest.optional(),
    pairedRunDefinition: SwarmDefinitionSchema.optional(),
    parentReviewVersion: z.literal(1).optional(),
    attempts: z.array(SwarmAttemptSchema), approvals: z.array(SwarmApprovalSchema),
    evaluations: z.array(SwarmEvaluationSchema), artifacts: z.array(SwarmArtifactSchema),
  }),
});
export const WorkspaceSwarmPolicyUpdateRequestSchema = z.object({
  type: z.literal("workspace.swarm.policy.update.request"), requestId: z.string(), swarmId,
  approval: managedApproval,
  policy: SwarmPolicySchema, expectedPolicyRevision: revision.optional(),
});
export const WorkspaceSwarmPolicyUpdateResponseSchema = z.object({
  type: z.literal("workspace.swarm.policy.update.response"),
  payload: z.object({ requestId: z.string(), swarmId, policy: SwarmPolicySchema, policyRevision: revision.optional() }),
});
export const WorkspaceSwarmApprovalDecideRequestSchema = z.object({
  type: z.literal("workspace.swarm.approval.decide.request"), requestId: z.string(), approvalId: swarmId,
  decision: z.enum(["approved", "rejected"]), reason,
  swarmId: swarmId.optional(), runId: swarmId.optional(), nodeId: swarmId.optional(),
  expectedRunRevision: revision.optional(), expectedPolicyRevision: revision.optional(), idempotencyKey: operationKey.optional(),
});
export const WorkspaceSwarmApprovalDecideResponseSchema = z.object({
  type: z.literal("workspace.swarm.approval.decide.response"),
  payload: z.object({ requestId: z.string(), approvalId: swarmId, decision: z.enum(["approved", "rejected"]) }),
});
export const SwarmArtifactKindSchema = z.enum(["summary", "diff", "test", "log", "trace", "evidence"]);
export type SwarmArtifactKind = z.infer<typeof SwarmArtifactKindSchema>;

const nodeCommand = z.object({
  approval: managedApproval,
  type: z.literal("workspace.swarm.node.request"), requestId: z.string(), swarmId, runId: swarmId, nodeId: swarmId,
  attemptId: swarmId, expectedRunRevision: revision, expectedPolicyRevision: revision, idempotencyKey: operationKey,
});
const nodeOperation = z.discriminatedUnion("action", [
  z.object({ action: z.literal("dispatch") }),
  z.object({ action: z.literal("reassign"), agentId: z.string().trim().min(1).max(256), reason }),
  z.object({ action: z.literal("handoff"), summary: z.string().trim().min(1).max(8192) }),
  z.object({
    action: z.literal("submitArtifact"), kind: SwarmArtifactKindSchema,
    title: z.string().trim().min(1).max(256), content: z.string().min(1).max(16_384),
  }),
  z.object({
    action: z.literal("decideEvaluation"), rubric: z.string().trim().min(1).max(256), passed: z.boolean(), reason,
  }),
  z.object({ action: z.literal("override"), evaluationId: swarmId, reason }),
]);
export const WorkspaceSwarmNodeRequestSchema = nodeCommand.extend({ operation: nodeOperation });
export const WorkspaceSwarmNodeResponseSchema = z.object({
  type: z.literal("workspace.swarm.node.response"), payload: z.object({
    requestId: z.string(), swarmId, runId: swarmId, nodeId: swarmId,
    attemptId: swarmId, revision, policyRevision: revision, accepted: z.boolean(),
  }),
});

type OptionalRequestId<T> = T extends unknown ? Omit<T, "type" | "requestId"> & { requestId?: string } : never;
export type SwarmNodeCommand = OptionalRequestId<z.infer<typeof nodeCommand>> & z.infer<typeof nodeOperation>;
export type SwarmControlInput = OptionalRequestId<z.infer<typeof WorkspaceSwarmControlRequestSchema>>;
export type SwarmApprovalInput = OptionalRequestId<z.infer<typeof WorkspaceSwarmApprovalDecideRequestSchema>>;
export type SwarmPolicyUpdateInput = OptionalRequestId<z.infer<typeof WorkspaceSwarmPolicyUpdateRequestSchema>>;
export type SwarmInspect = z.infer<typeof WorkspaceSwarmInspectResponseSchema>["payload"];
