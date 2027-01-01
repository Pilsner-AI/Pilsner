import type { z } from "zod";
import type {
  SharedMemoryAccessRequestSchema, SharedMemoryExportRequestSchema, SharedMemorySearchRequestSchema,
} from "@getpaseo/protocol/memory";
import type { WorkspacePackageInventoryRequestSchema } from "@getpaseo/protocol/capability-package";
import type {
  WorkspaceExperimentListRequestSchema, WorkspaceExperimentCreateRequestSchema,
  WorkspaceExperimentInspectRequestSchema, WorkspaceExperimentControlRequestSchema,
  WorkspaceExperimentDecisionRequestSchema,
} from "@getpaseo/protocol/experiment";

type ResearchRequest = z.input<typeof WorkspaceExperimentListRequestSchema
  | typeof WorkspaceExperimentCreateRequestSchema | typeof WorkspaceExperimentInspectRequestSchema
  | typeof WorkspaceExperimentControlRequestSchema | typeof WorkspaceExperimentDecisionRequestSchema>;

import type {
  WorkspaceSwarmListRequestSchema, WorkspaceSwarmInspectRequestSchema,
  WorkspaceSwarmHandoffsRequestSchema,
  WorkspaceSwarmControlRequestSchema, WorkspaceSwarmNodeRequestSchema,
  WorkspaceSwarmDraftRequestSchema,
} from "@getpaseo/protocol/swarm";

type SwarmRequest = z.input<typeof WorkspaceSwarmListRequestSchema | typeof WorkspaceSwarmInspectRequestSchema>
  | z.input<typeof WorkspaceSwarmDraftRequestSchema>
  | {
    type: "workspace.swarm.control.request"; requestId: string; action: "run"; swarmId: string;
    targetHostId: string; expectedDefinitionDigest: string; expectedPolicyRevision: number; idempotencyKey: string;
    runId?: never; nodeId?: never; expectedRunRevision?: never;
  }
  | (Omit<z.input<typeof WorkspaceSwarmNodeRequestSchema>, "operation"> & {
    operation: { action: "dispatch" };
  })
  | (Omit<z.input<typeof WorkspaceSwarmControlRequestSchema>, "action" | "nodeId" | "targetHostId" | "expectedDefinitionDigest"> & {
    runId: string;
    expectedRunRevision: number;
    expectedPolicyRevision: number;
    idempotencyKey: string;
  } & ({ action: "pause" | "resume" | "cancel" | "emergencyStop"; nodeId?: never }
    | { action: "retry"; nodeId: string }));

export type RelayWorkspace = { id: string; name: string };

export type RelayRegistration = {
  registrationId: string;
  serverId: string;
  label: string | null;
  enabled: boolean;
};

export type RelayReview = {
  reviewId: string;
  serverId: string;
  relayOrigin: string;
  expiresAt: number;
};

export type RelayAgent = { id: string; title: string | null; status: string };
export type RelayCursor = { epoch: string; seq: number };
export type RelayLine = { role: "user" | "assistant"; text: string };

export type RelayOperations = {
  list: { input: Record<never, never>; output: RelayRegistration[] };
  review: { input: { invitation: string }; output: RelayReview };
  dismiss: { input: { reviewId: string }; output: null };
  join: {
    input: { reviewId: string; deviceName: string; label?: string };
    output: RelayRegistration;
  };
  forget: { input: { registrationId: string }; output: null };
  enable: { input: { registrationId: string; enabled: boolean }; output: null };
  agents: {
    input: { registrationId: string; cursor?: string };
    output: { agents: RelayAgent[]; nextCursor: string | null; canQueue: boolean };
  };
  workspaces: {
    input: { registrationId: string; cursor?: string };
    output: { workspaces: RelayWorkspace[]; nextCursor: string | null };
  };
  research: { input: { registrationId: string; request: ResearchRequest }; output: unknown };
  packageInventory: { input: {
    registrationId: string;
    request: z.input<typeof WorkspacePackageInventoryRequestSchema>;
  }; output: unknown };
  swarmHandoffs: { input: {
    registrationId: string;
    request: z.input<typeof WorkspaceSwarmHandoffsRequestSchema>;
  }; output: unknown };
  memory: { input: {
    registrationId: string;
    request: z.input<typeof SharedMemoryAccessRequestSchema | typeof SharedMemorySearchRequestSchema | typeof SharedMemoryExportRequestSchema>;
  }; output: unknown };
  swarm: { input: { registrationId: string; request: SwarmRequest }; output: unknown };
  timeline: {
    input: {
      registrationId: string;
      agentId: string;
      direction: "tail" | "before" | "after";
      cursor?: RelayCursor;
    };
    output: {
      lines: RelayLine[];
      earlier: RelayCursor | null;
      newer: RelayCursor | null;
      canQueue: boolean;
    };
  };
  queue: {
    input: { registrationId: string; agentId: string; prompt: string; messageId: string };
    output: { accepted: true };
  };
};

export type RelayFailure = "invalid" | "unavailable" | "uncertain" | "hostError";
export type RelayReply<T> = { ok: true; result: T } | { ok: false; error: RelayFailure };
export type RelayLink = <K extends keyof RelayOperations>(
  request: { op: K } & RelayOperations[K]["input"],
) => Promise<RelayReply<RelayOperations[K]["output"]>>;
