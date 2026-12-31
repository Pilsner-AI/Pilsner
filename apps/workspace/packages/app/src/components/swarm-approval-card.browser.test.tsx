import React from "react";
import { cleanup, render } from "@testing-library/react";
import type { SwarmApproval, SwarmArtifact, SwarmNode } from "@getpaseo/protocol/swarm";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { page, userEvent } from "vitest/browser";
import { SwarmApprovalCard } from "./swarm-approval-card";

beforeEach(() => vi.stubGlobal("React", React));
afterEach(cleanup);

const node: SwarmNode = {
  id: "build", title: "Build", topology: "local", kind: "coding", dependsOn: [],
  riskClass: "r3", maxAttempts: 3, requiredArtifacts: ["summary", "test-report"],
};
const scope = { nodeId: node.id, policyRevision: 7, attemptId: "attempt-5", kind: "coding", topology: "local", provider: "mock", agentId: "agent-3", hostId: "host-2", reservedCents: 125, prompt: "Review the fixture." };
const approval: SwarmApproval = {
  id: "approval", action: "dispatch", status: "pending", riskClass: "r3",
  runId: "run-4", nodeId: node.id, requestedScope: JSON.stringify(scope),
  expiresAt: "2099-12-31T12:30:00Z", createdAt: "2026-12-29T08:00:00Z",
};
const evidence: SwarmArtifact = {
  id: "evidence", runId: approval.runId, nodeId: node.id, attemptId: scope.attemptId, kind: "test",
  title: "Current test report", digest: "fixture", provenance: "reviewer", createdAt: approval.createdAt,
};

it.each([390, 1280])("previews exact approval scope and separates inaccessible evidence at %d px", async (width) => {
  await page.viewport(width, 844);
  const onDecide = vi.fn().mockResolvedValue(true);
  render(<SwarmApprovalCard approval={approval} node={node} artifacts={[evidence, { ...evidence, id: "old", attemptId: "old", title: "Prior attempt" }]} evaluations={[]} writable policyRevision={7} onDecide={onDecide} />);
  for (const result of ["R3 / pending", "Local / coding", "Agent agent-3", "host-2", "2099-12-31 12:30:00 UTC", "Review the fixture.", "summary, test", "test: Current test report"]) {
    await expect.element(page.getByText(result, { exact: true })).toBeInTheDocument();
  }
  await expect.element(page.getByText("test: Prior attempt", { exact: true })).not.toBeInTheDocument();
  await expect.element(page.getByText(approval.requestedScope, { exact: true })).not.toBeInTheDocument();
  const approve = page.getByRole("button", { name: "Approve Build (build)" });
  await expect.element(approve).toBeDisabled();
  await page.getByRole("textbox", { name: "Approval decision reason for Build (build)" }).fill("Reviewed the requested scope");
  (approve.element() as HTMLElement).focus();
  await userEvent.keyboard("{Enter}");
  expect(onDecide).toHaveBeenCalledWith("approved", "Reviewed the requested scope");
});

it.each(["{malformed", approval.requestedScope])("keeps malformed or stale scope from being approved", async (requestedScope) => {
  render(<SwarmApprovalCard approval={{ ...approval, requestedScope }} node={node} artifacts={[]} evaluations={[]} writable policyRevision={8} onDecide={vi.fn()} />);
  await page.getByRole("textbox", { name: "Approval decision reason for Build (build)" }).fill("The requested scope could not be reviewed");
  await expect.element(page.getByRole("button", { name: "Approve Build (build)" })).toBeDisabled();
  await expect.element(page.getByRole("button", { name: "Reject Build (build)" })).toBeEnabled();
});
