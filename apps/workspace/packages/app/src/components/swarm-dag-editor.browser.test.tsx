import React from "react";
import { act, cleanup, render } from "@testing-library/react";
import type { HostDirectory, HostSummary } from "@getpaseo/protocol/hosts";
import type { PairedSwarmMeasurements } from "@getpaseo/protocol/swarm";
import type { SwarmDefinition } from "@getpaseo/protocol/swarm";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { page, userEvent } from "vitest/browser";

import { SwarmDagEditor } from "./swarm-dag-editor";

beforeEach(() => vi.stubGlobal("React", React));
afterEach(cleanup);

async function press(name: string, key = "{Enter}") {
  const button = page.getByRole("button", { name, exact: true });
  (button.element() as HTMLElement).focus();
  await userEvent.keyboard(key);
}

it("adds branch and join dependencies by pointer, reorders and refuses cyclic drops", async () => {
  await page.viewport(1280, 1800);
  const onSave = vi.fn<(definition: SwarmDefinition) => Promise<void>>().mockResolvedValue(undefined);
  render(<SwarmDagEditor workspaceId="workspace" source={null} connected saving={false} onSave={onSave} onCancelCopy={() => {}} />);

  await page.getByRole("button", { name: "Add review node" }).click();
  const review = page.getByRole("heading", { name: "4. Review", exact: true }).element()
    .closest("[data-testid]")?.getAttribute("data-testid")?.replace("swarm-editor-node-", "");
  expect(review).toBeTruthy();
  await page.getByTestId("swarm-drag-analyze").dropTo(page.getByTestId(`swarm-prerequisite-${review}`));
  await expect.element(page.getByRole("status")).toHaveTextContent("Added Analyze task as a prerequisite for Review.");
  await page.getByTestId(`swarm-drag-${review}`).dropTo(page.getByTestId("swarm-prerequisite-verify"));
  await page.getByTestId("swarm-drag-verify").dropTo(page.getByTestId("swarm-prerequisite-analyze"));
  await expect.element(page.getByRole("status")).toHaveTextContent("That dependency would create a cycle.");
  await page.getByTestId(`swarm-drag-${review}`).dropTo(page.getByTestId("swarm-before-implement"));

  await page.getByRole("button", { name: "Create visual DAG" }).click();
  expect(onSave).toHaveBeenCalledTimes(1);
  const submitted = onSave.mock.calls[0][0];
  expect(submitted.nodes.map(({ id, dependsOn }) => [id, dependsOn])).toEqual([
    ["analyze", []], [review, ["analyze"]], ["implement", ["analyze"]], ["verify", ["implement", review]],
  ]);
});

it("edits a saved copy by keyboard, removes dependencies and submits a zero budget", async () => {
  await page.viewport(390, 844);
  const onSave = vi.fn<(definition: SwarmDefinition) => Promise<void>>().mockResolvedValue(undefined);
  const source: SwarmDefinition = {
    id: "original", workspaceId: "workspace", ownerId: "editor", title: "Release checks",
    createdAt: "2026-12-28T00:00:00Z", updatedAt: "2026-12-28T00:00:00Z",
    evaluatorRequired: false, autoApproveThrough: 1,
    budget: { wallClockSeconds: 61, providerBudgetCents: 200, maxParallel: 19, maxChildren: 64, maxDepth: 16 },
    nodes: [
      { id: "one", title: "Plan", kind: "analysis", dependsOn: [], maxAttempts: 1, riskClass: "r0", requiredArtifacts: [], topology: "local" },
      { id: "two", title: "Build", kind: "coding", dependsOn: ["one"], maxAttempts: 3, riskClass: "r1", requiredArtifacts: ["diff", "test-report", "test"], topology: "local" },
      { id: "three", title: "Review", kind: "review", dependsOn: ["two"], maxAttempts: 2, riskClass: "r1", requiredArtifacts: [], topology: "local" },
    ],
  };
  render(<SwarmDagEditor workspaceId="workspace" source={source} connected saving={false} onSave={onSave} onCancelCopy={() => {}} />);
  await expect.element(page.getByRole("heading", { name: "Edit a swarm copy" })).toBeVisible();
  await expect.element(page.getByRole("textbox", { name: "Swarm name" })).toHaveValue("Release checks copy");
  const parallel = page.getByRole("textbox", { name: "Parallel child limit" });
  await expect.element(parallel).toHaveValue("16");
  await press("Node settings for 2. Build");
  await expect.element(page.getByRole("checkbox", { name: "Require Test report for 2. Build" })).toBeChecked();
  await press("Node settings for 2. Build");
  await parallel.fill("17");
  await press("Save as new swarm");
  await expect.element(page.getByRole("alert")).toHaveTextContent("Enter a parallel child limit from 1 to 16.");
  expect(onSave).not.toHaveBeenCalled();
  await parallel.fill("16");

  await press("Choose prerequisites for 1. Plan");
  await expect.element(page.getByRole("checkbox", { name: "3. Review prerequisite for 1. Plan (would create a cycle)" })).toBeDisabled();
  await press("Choose prerequisites for 3. Review");
  const plan = page.getByRole("checkbox", { name: "1. Plan prerequisite for 3. Review" });
  const build = page.getByRole("checkbox", { name: "2. Build prerequisite for 3. Review" });
  (plan.element() as HTMLElement).focus();
  await userEvent.keyboard(" ");
  await expect.element(plan).toBeChecked();
  await userEvent.tab();
  await expect.element(build).toHaveFocus();
  await userEvent.keyboard(" ");
  await expect.element(build).not.toBeChecked();

  await press("Move 3. Review up");
  await press("Remove 1. Plan");
  await expect.element(page.getByRole("textbox", { name: "Node 1 name" })).toHaveFocus();
  await expect.element(page.getByRole("status")).toHaveTextContent("Removed Plan and its connections.");
  const provider = page.getByRole("textbox", { name: "Provider budget" });
  await provider.fill("-1");
  await press("Save as new swarm");
  await expect.element(page.getByRole("alert")).toHaveTextContent("Enter a provider budget from $0 to $100,000 with up to two decimal places.");
  expect(onSave).not.toHaveBeenCalled();

  await provider.fill("0");
  await press("Save as new swarm");
  const saved = onSave.mock.calls[0][0];
  expect(saved.id).not.toBe(source.id);
  expect(saved.budget).toEqual({ ...source.budget, providerBudgetCents: 0, maxParallel: 16 });
  expect(saved.nodes).toEqual([
    { ...source.nodes[2], dependsOn: [] },
    { ...source.nodes[1], dependsOn: [], requiredArtifacts: ["diff", "test"] },
  ]);
  expect(source.nodes[2].dependsOn).toEqual(["two"]);
  expect(saved.evaluatorRequired).toBe(false);
  expect(saved.autoApproveThrough).toBe(1);
});

const sourceId = "source-host";
const workspaceId = "workspace";
const host = (serverId: string, label: string, enabled: boolean): HostSummary => ({
  registrationId: `registration-${serverId}`, serverId, label, enabled, status: enabled ? "offline" : "disabled",
  source: { id: "local-owner", key: serverId }, metadata: {}, targetDescription: "Paired host (on demand)",
  lastOnlineAt: null, nextRetryAt: null, error: null,
});
const alpha = host("alpha", "Orchard", true);
const beta = host("beta", "Harbor", true);
const directory: HostDirectory = { self: { serverId: sourceId, label: "Source" }, hosts: [alpha, beta, host("ignored", "Disabled host", false)] };
const binding = "a".repeat(64);
const reply = (serverId: string): PairedSwarmMeasurements => ({
  workspaceId, serverId, registrationId: `registration-${serverId}`, requestId: "query",
  items: [{ title: "Rust check", experimentId: "research-1", workspaceId: "destination-workspace", baselineCommit: "f".repeat(40), binding }],
});

it("adds only eligible measurements, preserves the pin during edits and keeps raised risk", async () => {
  await page.viewport(390, 844);
  const discovery = {
    listHosts: vi.fn().mockResolvedValue(directory),
    listSwarmMeasurements: vi.fn(async (_scope, serverId: string) => reply(serverId)),
  };
  const onSave = vi.fn().mockResolvedValue(undefined);
  render(<SwarmDagEditor workspaceId={workspaceId} source={null} connected saving={false} onSave={onSave} onCancelCopy={() => {}}
    measurementSource={{ client: discovery, serverId: sourceId, hosts: [] }} />);
  const button = (name: string) => page.getByRole("button", { name, exact: true });
  await button("Add paired measurement node").click();
  await expect.element(button("Choose paired host Disabled host")).not.toBeInTheDocument();
  await button("Choose paired host Orchard").click();
  await button("Add Rust check from Orchard").click();
  expect(discovery.listSwarmMeasurements).toHaveBeenCalledTimes(2);
  expect(discovery.listSwarmMeasurements).toHaveBeenLastCalledWith(workspaceId, "alpha");
  await button("Node settings for 4. Rust check").click();
  await expect.element(button("Risk R1 for 4. Rust check")).not.toBeInTheDocument();
  await button("Risk R3 for 4. Rust check").click();
  await expect.element(button("Risk R2 for 4. Rust check")).not.toBeInTheDocument();
  await expect.element(button("Allow 2 attempts for 4. Rust check")).not.toBeInTheDocument();
  await button("Choose prerequisites for 4. Rust check").click();
  await page.getByRole("checkbox", { name: "3. Run verification prerequisite for 4. Rust check" }).click();
  const evaluation = page.getByRole("checkbox", { name: "Require a workflow evaluation" });
  await expect.element(evaluation).toBeChecked();
  await evaluation.click();
  await button("Create visual DAG").click();
  expect(onSave.mock.calls[0][0].evaluatorRequired).toBe(false);
  expect(onSave.mock.calls[0][0].nodes[3]).toEqual({
    id: expect.any(String), title: "Rust check", kind: "experiment", topology: "pairedHosts", riskClass: "r3",
    dependsOn: ["verify"], maxAttempts: 1, requiredArtifacts: [], reservedCents: 0,
    hostId: "alpha", experimentId: "research-1", pairedMeasurement: { workspaceId: "destination-workspace", registrationId: "registration-alpha", binding },
  });
});

it("drops results for superseded, mismatched and disconnected selections", async () => {
  let completeOld!: (reply: PairedSwarmMeasurements) => void;
  const discovery = {
    listHosts: vi.fn().mockResolvedValue(directory),
    listSwarmMeasurements: vi.fn().mockImplementationOnce(() => new Promise(resolve => { completeOld = resolve; }))
      .mockResolvedValueOnce({ ...reply("beta"), registrationId: "replacement" })
      .mockResolvedValueOnce(reply("beta")),
  };
  const view = (connected: boolean) => <SwarmDagEditor workspaceId={workspaceId} source={null} connected={connected} saving={false}
    onSave={vi.fn()} onCancelCopy={() => {}} measurementSource={{ client: discovery, serverId: sourceId, hosts: [] }} />;
  const { rerender } = render(view(true));
  const button = (name: string) => page.getByRole("button", { name, exact: true });
  await button("Add paired measurement node").click();
  await button("Choose paired host Orchard").click();
  await button("Choose paired host Harbor").click();
  await expect.element(page.getByRole("alert")).toHaveTextContent("Could not load eligible measurements. Check the pairing and workspace access, then try again.");
  await act(async () => completeOld(reply("alpha")));
  await expect.element(button("Add Rust check from Orchard")).not.toBeInTheDocument();
  await expect.element(button("Add Rust check from Harbor")).not.toBeInTheDocument();
  await button("Choose paired host Harbor").click();
  await expect.element(button("Add Rust check from Harbor")).toBeVisible();
  rerender(view(false));
  await expect.element(button("Add Rust check from Harbor")).not.toBeInTheDocument();
  await expect.element(button("Add paired measurement node")).toBeDisabled();
  rerender(view(true));
  await expect.element(button("Add Rust check from Harbor")).not.toBeInTheDocument();
});
