import React from "react";
import { cleanup, render } from "@testing-library/react";
import type { PairedSwarmAgents, SwarmDefinition } from "@getpaseo/protocol/swarm";
import type { HostDirectory } from "@getpaseo/protocol/hosts";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { page } from "vitest/browser";
import { SwarmDagEditor } from "./swarm-dag-editor";

beforeEach(async () => {
  vi.stubGlobal("React", React);
  await page.viewport(390, 844);
});
afterEach(cleanup);

const machines = ["alpha", "beta"];
const button = (name: string) => page.getByRole("button", { name, exact: true });
function setup() {
  const hosts = machines.map(serverId => ({
    serverId, registrationId: "registration-" + serverId, enabled: true, label: serverId,
    status: "online", source: { id: "owner", key: serverId }, metadata: {},
    targetDescription: "Paired", lastOnlineAt: null, nextRetryAt: null, error: null,
  } as const));
  const offers = machines.map((serverId, index): PairedSwarmAgents => ({
    requestId: "request", serverId, registrationId: hosts[index].registrationId,
    workspaceId: "origin",
    items: [{
      agentId: "agent-" + serverId, swarmId: "workflow-" + serverId, title: "Check docs",
      workspaceId: "workspace-" + serverId, riskClass: "r2", provider: "mock",
      kind: "review", reservedCents: index ? 50 : 75, binding: (index ? "b" : "a").repeat(64),
    }],
  }));
  const onSave = vi.fn<(graph: SwarmDefinition) => Promise<void>>().mockResolvedValue(undefined);
  const client = {
    listHosts: vi.fn(async (): Promise<HostDirectory> => ({
      self: { serverId: "source", label: "Source" }, hosts,
    })),
    listSwarmAgents: vi.fn(async (_scope: string, serverId: string) =>
      structuredClone(offers.find(item => item.serverId === serverId)!)),
  };
  render(<SwarmDagEditor connected workspaceId="origin" source={null} saving={false}
    onSave={onSave} onCancelCopy={() => {}} agentSource={{ client, serverId: "source", hosts: [] }} />);
  return { offers, onSave, client };
}
async function chooseBoth(mode: "selected hosts" | "host pool") {
  await button("New node topology: " + mode).click();
  await button("Choose agent workflows").click();
  for (const name of machines) {
    await button("Choose paired host " + name).click();
    await button("Select Check docs from " + name).click();
  }
}

it("refuses a partial group if the last offer changes during review", async () => {
  const { offers, onSave } = setup();
  await chooseBoth("selected hosts");
  await button("Review selected hosts").click();
  offers[1].items[0].reservedCents++;
  await button("Add 2 pinned steps").click();
  await expect.element(page.getByRole("alert")).toHaveTextContent("The agent offer or pairing changed. Refresh and choose again.");
  await expect.element(page.getByRole("heading", { name: "Draft graph · 3 nodes" })).toBeVisible();
  expect(onSave).not.toHaveBeenCalled();
});

it("checks aggregate reservations and recommends the cheaper alternative on a tie", async () => {
  const { onSave } = setup();
  await page.getByRole("textbox", { name: "Provider budget" }).fill("1");
  await chooseBoth("selected hosts");
  await expect.element(button("Review selected hosts")).toBeDisabled();
  await expect.element(page.getByRole("alert")).toHaveTextContent("These steps exceed the remaining provider budget.");
  await page.getByRole("textbox", { name: "Provider budget" }).fill("1.25");
  await expect.element(button("Review selected hosts")).toBeEnabled();
  await button("Review selected hosts").click();
  await expect.element(button("Add 2 pinned steps")).toBeEnabled();
  await page.getByRole("textbox", { name: "Provider budget" }).fill("1");
  await expect.element(button("Add 2 pinned steps")).not.toBeInTheDocument();
  await expect.element(button("Review selected hosts")).toBeDisabled();
  await chooseBoth("host pool");
  await button("Review host pool").click();
  await expect.element(page.getByRole("heading", { name: /Recommended: beta/ })).toBeVisible();
  await button("Add recommended step").click();
  await expect.element(page.getByRole("heading", { name: "Draft graph · 4 nodes" })).toBeVisible();
  await button("Create visual DAG").click();
  await expect.poll(() => onSave.mock.calls.length).toBe(1);
  const [saved] = onSave.mock.calls[0];
  expect(saved.nodes).toHaveLength(4);
  expect(saved.nodes[3]).toMatchObject({ hostId: "beta", reservedCents: 50, topology: "pairedHosts",
    agentId: "agent-beta", maxAttempts: 1, pairedAgent: { registrationId: "registration-beta" } });
  expect(saved.nodes[3]).not.toHaveProperty("prompt");
});

it("returns focus on Edit and withdraws a recommendation when an alternative changed", async () => {
  const { offers, onSave } = setup();
  await chooseBoth("host pool");
  await button("Review host pool").click();
  await expect.element(page.getByRole("heading", { name: /Recommended: beta/ })).toHaveFocus();
  await button("Edit choices").click();
  await expect.element(button("Review host pool")).toHaveFocus();
  await button("Review host pool").click();
  offers[0].items[0].reservedCents = 25;
  await button("Add recommended step").click();
  await expect.element(page.getByRole("alert")).toHaveTextContent("The agent offer or pairing changed. Refresh and choose again.");
  await expect.element(page.getByRole("heading", { name: "Draft graph · 3 nodes" })).toBeVisible();
  expect(onSave).not.toHaveBeenCalled();
});

it("keeps exact single-agent identities and allows sequential estimates under the scheduler's existing rules", async () => {
  const { onSave } = setup();
  await page.getByRole("textbox", { name: "Provider budget" }).fill("1");
  for (const name of machines) {
    await button("Add paired agent node").click();
    await button("Choose paired host " + name).click();
    await expect.element(page.getByText(new RegExp("Workspace workspace-" + name + ".*Agent agent-" + name))).toBeVisible();
    await button("Add Check docs from " + name).click();
  }
  await button("Choose prerequisites for 5. Check docs").click();
  await page.getByRole("checkbox", { name: "4. Check docs prerequisite for 5. Check docs" }).click();
  await button("Create visual DAG").click();
  await expect.poll(() => onSave.mock.calls.length).toBe(1);
  const [graph] = onSave.mock.calls[0];
  expect(graph.nodes[4].dependsOn).toEqual([graph.nodes[3].id]);
  expect(graph.budget.providerBudgetCents).toBe(100);
});

it("honors the remaining budget when a less assigned machine would cost too much", async () => {
  const { onSave } = setup();
  await page.getByRole("textbox", { name: "Provider budget" }).fill("1");
  await button("Add paired agent node").click();
  await button("Choose paired host beta").click();
  await button("Add Check docs from beta").click();
  await chooseBoth("host pool");
  await button("Review host pool").click();
  await expect.element(page.getByRole("heading", { name: /Recommended: beta/ })).toBeVisible();
  await button("Identifiers for beta (beta)").click();
  await expect.element(page.getByText(/Registration: registration-beta/)).toBeVisible();
  await button("Add recommended step").click();
  await page.getByRole("textbox", { name: "Provider budget" }).fill("0.90");
  await button("Create visual DAG").click();
  await expect.element(page.getByRole("alert")).toHaveTextContent(
    "The combined step estimates exceed the workflow budget. Adjust the budget or remove a step.",
  );
  expect(onSave).not.toHaveBeenCalled();
});
