import { PairedSwarmAgentKindSchema, type SwarmDefinition, type SwarmInspect, type SwarmNode, type SwarmRun } from "@getpaseo/protocol/swarm";

export function boundMeasurementGraph(graph: SwarmDefinition, host: string) {
  return graph.ownerId === "local-owner" && graph.nodes.length > 0 && graph.nodes.every(node =>
    node.kind === "experiment" && !node.pairedMeasurement && node.topology === "local" && node.hostId === host &&
    !!node.experimentId && node.agentId == null && node.provider == null && node.prompt == null &&
    !node.reservedCents);
}

// Historical inspect results contain a frozen graph. Only queue the separately authorized template.
export function pairedRunOffer(detail: SwarmInspect | null, host: string | undefined) {
  const graph = detail?.pairedRunDefinition;
  const digest = detail?.pairedRunDefinitionDigest;
  if (!detail || !host || !graph || !digest || !/^[a-f0-9]{64}$/.test(digest) ||
      !detail.policyRevision || detail.policy.allowPairedRunCreation !== true ||
      !detail.policy.hostAllowlist.includes(host) || graph.id !== detail.swarm.id ||
      graph.workspaceId !== detail.swarm.workspaceId || !boundMeasurementGraph(graph, host) ||
      detail.runs.some(run => run.swarmId !== graph.id || ["queued", "running", "paused"].includes(run.status))) return;
  const fields = {
    action: "run" as const, targetHostId: host, swarmId: graph.id,
    expectedPolicyRevision: detail.policyRevision, expectedDefinitionDigest: digest,
  };
  return {
    graph, fields,
    key: JSON.stringify([graph.workspaceId, fields, detail.runs[0]?.id]),
    accepts(receipt: {
      accepted: boolean; requestId: string; swarmId: string; runId?: string; revision?: number;
      policyRevision?: number; status: string;
    }, requestId: string) {
      return receipt.accepted && receipt.requestId === requestId && receipt.swarmId === graph.id &&
        receipt.policyRevision === fields.expectedPolicyRevision && !!receipt.revision && !!receipt.runId &&
        !detail.runs.some(r => r.id === receipt.runId) && ["running", "queued"].includes(receipt.status);
    },
  };
}

export function pairedDestinationLabel(label: string, serverId: string) {
  return label + " (" + serverId.slice(-8) + ")";
}

// An older host, a different destination, or a superseded attempt offers no launch.
export function pairedDispatchAttempt(
  detail: SwarmInspect, run: SwarmRun, node: SwarmNode, serverId?: string,
) {
  if (!serverId || !detail.policy.hostAllowlist.includes(serverId) ||
      node.hostId !== serverId || node.topology !== "local" || node.pairedMeasurement ||
      node.kind !== "experiment" || !node.experimentId || node.agentId || node.provider ||
      node.prompt || node.reservedCents || run.swarmId !== detail.swarm.id ||
      run.id !== detail.runId || !detail.policyRevision || run.status !== "running") return;
  const attempts = detail.attempts.filter(a => a.nodeId === node.id && a.runId === run.id);
  const latest = attempts.sort((a, b) => b.attempt - a.attempt)[0];
  if (latest?.status !== "queued" || latest.attempt > node.maxAttempts ||
      !detail.dispatchableAttemptIds?.includes(latest.id) ||
      attempts.some(a => a !== latest && a.attempt === latest.attempt)) return;
  return latest;
}

export function ownerMeasurementDispatchAttempt(
  detail: SwarmInspect, run: SwarmRun, node: SwarmNode, sourceId: string, destinationId: string,
) {
  if (!node.pairedMeasurement?.workspaceId ||
      !sourceId || sourceId === destinationId || node.hostId !== destinationId ||
      !detail.policy.hostAllowlist.includes(sourceId) || !detail.policy.hostAllowlist.includes(destinationId) ||
      node.kind !== "experiment" || !node.experimentId ||
      (node.hubMeasurement
        ? node.topology !== "hub" || node.hubMeasurement.workspaceId !== node.pairedMeasurement.workspaceId ||
          node.hubMeasurement.expiresMs <= Date.now()
        : node.topology !== "pairedHosts") ||
      node.agentId || node.provider || node.prompt || node.reservedCents || node.maxAttempts !== 1 ||
      (node.riskClass !== "r2" && node.riskClass !== "r3") || run.swarmId !== detail.swarm.id ||
      run.id !== detail.runId || !detail.policyRevision || run.status !== "running" ||
      detail.approvals.some(a => a.runId === run.id && a.nodeId === node.id && a.status === "pending")) return;
  const attempts = detail.attempts.filter(a => a.nodeId === node.id && a.runId === run.id);
  if (attempts.length !== 1 || attempts[0].attempt !== 1 || attempts[0].status !== "queued" ||
      !detail.dispatchableAttemptIds?.includes(attempts[0].id)) return;
  return attempts[0];
}

export function ownerAgentRequestAttempt(detail: SwarmInspect, run: SwarmRun, node: SwarmNode, sourceId: string, destinationId: string) {
  const pin = node.pairedAgent;
  if (!pin?.workspaceId || !pin.registrationId || !pin.swarmId || !/^[a-f0-9]{64}$/.test(pin.binding) ||
      !sourceId || sourceId === destinationId || node.hostId !== destinationId || node.topology !== "pairedHosts" ||
      !node.agentId || !node.provider || !PairedSwarmAgentKindSchema.safeParse(node.kind).success ||
      !Number.isSafeInteger(node.reservedCents) || node.reservedCents! < (node.provider === "mock" ? 0 : 1) ||
      node.prompt != null || node.experimentId != null || node.pairedMeasurement || node.maxAttempts !== 1 ||
      (node.riskClass !== "r2" && node.riskClass !== "r3") ||
      !detail.policy.hostAllowlist.includes(sourceId) || !detail.policy.hostAllowlist.includes(destinationId) ||
      !detail.policy.providerAllowlist.includes(node.provider) ||
      run.swarmId !== detail.swarm.id || run.id !== detail.runId || !detail.policyRevision || run.status !== "running" ||
      detail.approvals.some(a => a.runId === run.id && a.nodeId === node.id && a.status === "pending")) return;
  const attempts = detail.attempts.filter(a => a.nodeId === node.id && a.runId === run.id);
  if (attempts.length !== 1 || attempts[0].attempt !== 1 || attempts[0].status !== "queued" ||
      !detail.dispatchableAttemptIds?.includes(attempts[0].id)) return;
  return attempts[0];
}

export function incomingAgentDispatchAttempt(detail: SwarmInspect, run: SwarmRun, node: SwarmNode) {
  if (detail.incomingPairedAgent?.canDispatch !== true || !detail.incomingPairedAgent.sourceHostId ||
      !detail.incomingPairedAgent.deviceId || !detail.policy.allowPairedAgentRequests ||
      run.swarmId !== detail.swarm.id || run.id !== detail.runId || run.status !== "running" || !detail.policyRevision ||
      detail.swarm.nodes.length !== 1 || detail.swarm.nodes[0].id !== node.id || node.topology !== "local" ||
      node.pairedAgent || node.pairedMeasurement || node.experimentId || !node.agentId || !node.provider || !node.prompt ||
      !PairedSwarmAgentKindSchema.safeParse(node.kind).success || !Number.isSafeInteger(node.reservedCents) ||
      node.hostId != null || node.maxAttempts !== 1 || !detail.policy.providerAllowlist.includes(node.provider) ||
      (node.riskClass !== "r2" && node.riskClass !== "r3") ||
      node.reservedCents! < (node.provider === "mock" ? 0 : 1) ||
      detail.approvals.some(a => a.runId === run.id && a.nodeId === node.id && a.status === "pending")) return;
  const attempts = detail.attempts.filter(a => a.nodeId === node.id && a.runId === run.id);
  if (attempts.length !== 1 || attempts[0].attempt !== 1 || attempts[0].status !== "queued") return;
  return attempts[0];
}
