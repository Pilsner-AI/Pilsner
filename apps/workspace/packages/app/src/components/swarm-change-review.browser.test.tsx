import React from "react";
import { cleanup, render } from "@testing-library/react";
import type { DaemonClient } from "@getpaseo/client";
import { SwarmDefinitionSchema, type SwarmDefinition } from "@getpaseo/protocol/swarm";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { page } from "vitest/browser";
import { SwarmPanel } from "./swarm-panel";

vi.mock("./swarm-graph-feed", () => ({ startSwarmGraphFeed: () => ({ stop() {} }) }));
beforeEach(() => vi.stubGlobal("React", React));
afterEach(cleanup);
const button = (name: string) => page.getByRole("button", { name, exact: true });
const sha = "a".repeat(40);
const workspaceId = "workspace";
const cwd = "/fixture";
const path = "docs/restore.md";

function fixture() {
  const options = { sandbox_mode: "read-only", approval_policy: "never", web_search: "disabled" };
  const agent = (id: string, model: string) => ({
    id, title: id, model, provider: "codex", workspaceId, cwd, options, status: "idle",
  });
  const agents = [agent("Ada", "model-a"), agent("Bea", "model-b"), agent("Same", "previous-a"),
    agent("Retired", "unavailable"), agent("Unknown", "model-x"), agent("Ambiguous", "shared"),
    { ...agent("Writer", "model-z"), options: {} }, { ...agent("Other", "model-c"), workspaceId: "elsewhere" }];
  let saved: SwarmDefinition | undefined;
  let running = false;
  const state = { loseReply: false, failBeforeSave: false, paired: false, network: false, wrongOptions: false, lock: true,
    files: [{ path }, { path: "../outside" }], runStatus: "running" };
  const models = [
    {provider:"codex", id:"model-a", aliases:["previous-a", "shared"], isSelectable:true},
    {provider:"codex", id:"model-b", aliases:["shared"], isSelectable:true},
    {provider:"codex", id:"unavailable", isSelectable:false},
  ];
  const client = {
    getLastServerInfoMessage: () => ({ serverId: "host", pairedSwarm: state.paired ? 1 : undefined, swarmSchedules: 1,
      swarmReviewLock: state.lock ? 1 : undefined }),
    listSwarms: vi.fn(async () => ({ swarms: saved ? [saved] : [] })),
    fetchAgents: vi.fn(async () => ({ entries: agents.map(agent => ({ agent })) })),
    fetchAgent: vi.fn(async (id: string) => ({ agent: agents.find(item => item.id === id)! })),
    listProviderModels: vi.fn(async () => ({provider: "codex", models})),
    createAgent: vi.fn(async ({config}) => {
      const created = { ...agent("created-" + config.model, config.model), title:config.title,
        options:state.wrongOptions ? {} : config.providerOptions };
      agents.push(created);
      return created;
    }),
    listCheckoutCommits: vi.fn(async () => ({ commits: [{ sha, subject: "Restore instructions", files: state.files }] })),
    createSwarm: vi.fn(async (definition: SwarmDefinition) => {
      if (state.failBeforeSave) throw new Error("fixture interrupted");
      saved = SwarmDefinitionSchema.parse(definition);
      if (state.loseReply) throw new Error("fixture transport");
      return { swarm: saved };
    }),
    inspectSwarm: vi.fn(async () => ({
      swarm: saved!, policyRevision: 3, canManagePolicy: true, canReassign: true,
      policy: {providerAllowlist:["codex"], hostAllowlist:[], externalDestinations:[], networkAllowed:state.network, requireTwoPersonR3:false},
      runId: running ? "run" : null,
      runs: running ? [{id:"run",swarmId:saved!.id,status:state.runStatus,revision:1,createdAt:"now",spentCents:0,spentSeconds:0,activeChildren:0}] : [],
      attempts: running ? saved!.nodes.map(node => ({nodeId:node.id, id:node.id+"-attempt",runId:"run",
        agentId:node.agentId,attempt:1,status:"queued"})) : [],
      approvals:[], evaluations:[],artifacts:[],
    })),
    controlSwarm: vi.fn(async ({ action }: { action: string }) => {
      running = true;
      if (action === "cancel") state.runStatus = "canceled";
      return { accepted:true,swarmId:saved!.id,runId:"run",revision:1,policyRevision:3 };
    }),
    commandSwarmNode: vi.fn(async command => ({...command,accepted:true,revision:2,policyRevision:3})),
  };
  const panel = (connected = true) => <SwarmPanel client={client as unknown as DaemonClient} workspaceId={workspaceId}
    checkoutDirectory={cwd} connected={connected} visible onClose={() => {}} />;
  return { client, agents, models, state, panel };
}

async function choose() {
  await button("Prepare two reviews").click();
  await page.getByRole("button", {name:/Restore instructions/}).click();
  await button(path).click();
  await button("Are the instructions accurate and complete?").click();
  await button("Ada / model-a").click();
  await expect.element(button("Same / model-a")).toBeDisabled();
  await button("Bea / model-b").click();
}

it("recovers the exact saved plan, then checks each explicit launch against the current reviewer settings", async () => {
  await page.viewport(390, 844);
  const { client, agents, state, panel } = fixture();
  state.loseReply = true;
  render(panel());
  await choose();
  for (const name of ["Writer / model-z", "Other / model-c", "../outside"]) {
    await expect.element(button(name)).not.toBeInTheDocument();
  }
  const minutes = page.getByRole("textbox", {name:"Review minutes"});
  const cents = page.getByRole("textbox", {name:"Cents per reviewer"});
  await minutes.fill("61");
  await expect.element(button("Save review plan")).toBeDisabled();
  await minutes.fill("10");
  await cents.fill("0");
  await expect.element(button("Save review plan")).toBeDisabled();
  await cents.fill("80");
  await expect.element(page.getByText(/Total reservation: \$1.60/)).toBeVisible();
  await button("Save review plan").click();
  await button("Check saved review").click();
  await expect.element(button("Run")).toBeEnabled();
  expect(client.createSwarm).toHaveBeenCalledOnce();
  expect(client.controlSwarm).not.toHaveBeenCalled();
  expect(client.commandSwarmNode).not.toHaveBeenCalled();
  const saved = client.createSwarm.mock.calls[0][0];
  expect(saved.budget).toEqual({wallClockSeconds:600,providerBudgetCents:160,maxParallel:2,maxDepth:1,maxChildren:2});
  expect(saved.nodes.map(node => node.agentId)).toEqual(["Ada","Bea"]);
  expect(saved.readOnlyReview).toEqual([
    {agentId:"Ada", provider:"codex", model:"model-a"},
    {agentId:"Bea", provider:"codex", model:"model-b"},
  ]);
  for (const node of saved.nodes) {
    expect(node).toMatchObject({kind:"review",topology:"local",maxAttempts:1,dependsOn:[],reservedCents:80});
    expect(node.prompt).toContain(sha);
    expect(node.prompt).toContain(path);
    expect(node.prompt).toContain("Are the instructions accurate and complete?");
  }
  expect(saved.nodes[0].prompt).toEqual(saved.nodes[1].prompt);
  agents[1].model = "changed";
  await button("Run").click();
  await expect.element(page.getByText(/Reviewers changed or are unavailable/)).toBeVisible();
  expect(client.controlSwarm).not.toHaveBeenCalled();
  agents[1].model = "model-b";
  await button("Run").click();
  await expect.element(button("Dispatch Review 1: model-a")).toBeEnabled();
  expect(client.controlSwarm).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
    action:"run",swarmId:saved.id,expectedPolicyRevision:3,
  }));
  await expect.element(button("Schedule Swarm")).not.toBeInTheDocument();
  await expect.element(button("Reassign Review 1: model-a")).not.toBeInTheDocument();
  await button("Dispatch Review 1: model-a").click();
  await vi.waitFor(() => expect(client.commandSwarmNode).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
    action:"dispatch",runId:"run",nodeId:"review-1",expectedRunRevision:1,expectedPolicyRevision:3,
  })));
  agents[1].options = {};
  await button("Dispatch Review 2: model-b").click();
  await expect.element(page.getByText(/Reviewers changed or are unavailable/)).toBeVisible();
  expect(client.commandSwarmNode).toHaveBeenCalledOnce();
}, 20_000);

it("lets an owner cancel a queued pinned review without offering unsupported controls", async () => {
  const { client, state, panel } = fixture();
  state.runStatus = "queued";
  render(panel());
  await choose();
  await button("Save review plan").click();
  await button("Run").click();
  await expect.element(button("Cancel run")).toBeEnabled();
  await expect.element(button("Pause")).toBeDisabled();
  await expect.element(button("Resume")).toBeDisabled();
  await expect.element(button("Schedule Swarm")).not.toBeInTheDocument();
  await expect.element(button("Retry Review 1: model-a")).not.toBeInTheDocument();
  await expect.element(button("Reassign Review 1: model-a")).not.toBeInTheDocument();
  await expect.element(page.getByText(/Pinned reviews run manually/)).toBeVisible();
  await expect.element(page.getByText(/Swarm scheduling is unavailable on this connection/)).not.toBeInTheDocument();
  await button("Cancel run").click();
  await button("Confirm cancellation").click();
  await vi.waitFor(() => expect(client.controlSwarm).toHaveBeenLastCalledWith(expect.objectContaining({
    action: "cancel", runId: "run", expectedRunRevision: 1, expectedPolicyRevision: 3,
  })));
  await expect.element(button("Cancel run")).toBeDisabled();
  expect(client.controlSwarm.mock.calls.map(([request]) => request.action)).toEqual(["run", "cancel"]);
}, 20_000);

it("keeps review history available without launching on an older host", async () => {
  const { client, state, panel } = fixture();
  const view = render(panel());
  await choose();
  await button("Save review plan").click();
  await expect.element(button("Run")).toBeEnabled();
  state.lock = false;
  view.rerender(panel());
  await expect.element(page.getByText(/Use a host that supports pinned reviews/)).toBeVisible();
  await expect.element(button("Run")).toBeDisabled();
  await expect.element(button("Prepare two reviews")).not.toBeInTheDocument();
  expect(client.controlSwarm).not.toHaveBeenCalled();
}, 15_000);

it("does not accept a returned plan with different host model bindings", async () => {
  const { client, panel } = fixture();
  client.createSwarm.mockImplementationOnce(async definition => {
    const saved = structuredClone(definition);
    saved.readOnlyReview![0].model = "replacement";
    return { swarm: saved };
  });
  render(panel());
  await choose();
  await button("Save review plan").click();
  await expect.element(button("Check saved review")).toBeVisible();
  expect(client.controlSwarm).not.toHaveBeenCalled();
}, 15_000);

it("refuses a removed change, clears choices on disconnect and does not load checkout data for paired devices", async () => {
  const { client, state, panel } = fixture();
  const view = render(panel());
  await choose();
  state.files = [];
  await button("Save review plan").click();
  await expect.element(page.getByText(/selected change is no longer listed/)).toBeVisible();
  expect(client.createSwarm).not.toHaveBeenCalled();
  view.rerender(panel(false));
  await expect.element(button(path)).not.toBeInTheDocument();
  state.paired = true;
  view.rerender(panel());
  await expect.element(page.getByText(/Paired device: inspect runs/)).toBeVisible();
  await expect.element(button("Prepare two reviews")).not.toBeInTheDocument();
  expect(client.listCheckoutCommits).toHaveBeenCalledTimes(2);
}, 15_000);

it("retries only the original missing plan and blocks a network-enabled policy", async () => {
  const { client, state, panel } = fixture();
  state.failBeforeSave = true;
  state.network = true;
  render(panel());
  await choose();
  await button("Save review plan").click();
  await button("Check saved review").click();
  state.failBeforeSave = false;
  await button("Retry same save").click();
  await expect.element(page.getByText(/Turn off network access/)).toBeVisible();
  expect(client.createSwarm).toHaveBeenCalledTimes(2);
  expect(client.createSwarm.mock.calls[1][0]).toEqual(client.createSwarm.mock.calls[0][0]);
  await expect.element(button("Run")).toBeDisabled();
  expect(client.controlSwarm).not.toHaveBeenCalled();
}, 15_000);

it("creates restricted reviewers only after choosing a host model and rejects unconfirmed settings", async () => {
  const { client, agents, state, panel } = fixture();
  agents.length = 0;
  render(panel());
  await button("Prepare two reviews").click();
  await page.getByRole("button", {name:/Restore instructions/}).click();
  await button(path).click();
  expect(client.listProviderModels).toHaveBeenCalledWith("codex", { cwd });
  await button("Add read-only reviewer").click();
  await expect.element(button("unavailable")).not.toBeInTheDocument();
  await button("model-a").click();
  expect(client.createAgent).not.toHaveBeenCalled();
  await button("Create and select reviewer").click();
  await expect.element(button("Read-only reviewer / model-a")).toHaveAttribute("aria-pressed", "true");
  expect(client.createAgent.mock.calls[0][0]).toEqual({
    workspaceId, idempotencyKey:expect.any(String),
    config:{provider:"codex",cwd,model:"model-a",title:"Read-only reviewer",
      providerOptions:{sandbox_mode:"read-only",approval_policy:"never",web_search:"disabled"}},
  });
  await button("Add read-only reviewer").click();
  await expect.element(button("model-a")).toBeDisabled();
  await button("model-b").click();
  state.wrongOptions = true;
  await button("Create and select reviewer").click();
  await expect.element(page.getByText(/Could not confirm the read-only reviewer/)).toBeVisible();
  await expect.element(button("Save review plan")).toBeDisabled();
  expect(client.createSwarm).not.toHaveBeenCalled();
  expect(client.commandSwarmNode).not.toHaveBeenCalled();
}, 15_000);

it("reconciles existing reviewers with the host catalog at selection, save, run and dispatch", async () => {
  const { client, models, panel } = fixture();
  render(panel());
  await choose();
  for (const name of ["Retired / unavailable", "Unknown / model-x", "Ambiguous / shared"]) {
    await expect.element(button(name)).not.toBeInTheDocument();
  }
  models[1].isSelectable = false;
  await button("Save review plan").click();
  await expect.element(page.getByText(/Could not confirm the change, selectable models/)).toBeVisible();
  expect(client.createSwarm).not.toHaveBeenCalled();
  models[1].isSelectable = true;
  await button("Save review plan").click();
  await expect.element(button("Run")).toBeEnabled();
  client.listProviderModels.mockRejectedValueOnce(new Error("catalog offline"));
  await button("Run").click();
  await expect.element(page.getByText(/Reviewers changed or are unavailable/)).toBeVisible();
  expect(client.controlSwarm).not.toHaveBeenCalled();
  await button("Run").click();
  await expect.element(button("Dispatch Review 1: model-a")).toBeEnabled();
  models.splice(1, 1);
  await button("Dispatch Review 1: model-a").click();
  await expect.element(page.getByText(/Reviewers changed or are unavailable/)).toBeVisible();
  expect(client.commandSwarmNode).not.toHaveBeenCalled();
}, 20_000);

it("checks a newly selected model again before creating an idle agent", async () => {
  const { client, models, panel } = fixture();
  render(panel());
  await button("Prepare two reviews").click();
  await button("Add read-only reviewer").click();
  await button("model-a").click();
  models[0].isSelectable = false;
  await button("Create and select reviewer").click();
  await expect.element(page.getByText(/That model is no longer selectable/)).toBeVisible();
  await expect.element(button("model-a")).not.toBeInTheDocument();
  expect(client.createAgent).not.toHaveBeenCalled();
  await button("model-b").click();
  await button("Create and select reviewer").click();
  await expect.element(button("Read-only reviewer / model-b")).toHaveAttribute("aria-pressed", "true");
  expect(client.createAgent).toHaveBeenCalledOnce();
}, 15_000);
