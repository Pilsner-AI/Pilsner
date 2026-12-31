import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { ExperimentDefinition } from "@getpaseo/protocol/experiment";
import { afterEach, expect, it, vi } from "vitest";
import { ExperimentsPanel } from "./experiments-panel";

const fixture = vi.hoisted(() => ({ available: false, client: {} }));
vi.mock("@/runtime/host-runtime", () => ({
  isHostRuntimeConnected: () => true,
  useHostRuntimeSnapshot: () => ({ client: fixture.client, connectionEpoch: 1 }),
  useHosts: () => [{ serverId: "bun-fixture-host", label: "Bun fixture host" }],
}));

afterEach(cleanup);

it("offers Bun only when advertised and waits for owner confirmation before launching", async () => {
  const serverId = "bun-fixture-host";
  const workspaceId = "bun-fixture-workspace";
  const experiments: ExperimentDefinition[] = [];
  const controlExperiment = vi.fn(() => new Promise(() => {}));
  Object.assign(fixture.client, {
    getLastServerInfoMessage: () => ({ serverId, experimentLaunchReceipts: 1,
      features: { experimentBunEvaluator: fixture.available, experimentSchedules: true } }),
    listExperiments: async () => ({ experiments }),
    createExperiment: async (experiment: ExperimentDefinition) => {
      experiments.push(experiment);
      return { experiment };
    },
    inspectExperiment: async () => ({ definition: experiments[0], runs: [], attempts: [], artifacts: [], metrics: [] }),
    controlExperiment,
  });
  const queryClient = new QueryClient();
  const panel = () => <QueryClientProvider client={queryClient}>
    <ExperimentsPanel serverId={serverId} workspaceId={workspaceId} visible onClose={() => {}} />
  </QueryClientProvider>;
  const button = (name: string) => screen.getByRole("button", { name });
  const rendered = render(panel());
  await screen.findByRole("button", { name: "Create experiment" });
  expect(screen.queryByRole("button", { name: "Bun evaluator" })).toBeNull();

  fixture.available = true;
  rendered.rerender(panel());
  fireEvent.click(button("Bun evaluator"));
  fireEvent.change(screen.getByRole("textbox", { name: "Protected Bun file (.js or .ts)" }), {
    target: { value: "checks/metric.ts" },
  });
  fireEvent.click(button("Create experiment"));
  await waitFor(() => expect(button("Launch")).toBeEnabled());
  expect(experiments[0]?.allowedCommands).toEqual(["bun checks/metric.ts"]);
  expect(screen.queryByRole("button", { name: "Schedule experiment" })).toBeNull();
  expect(screen.queryByRole("button", { name: "Add to swarm" })).toBeNull();

  fireEvent.click(button("Launch"));
  await screen.findByRole("heading", { name: "Confirm Bun evaluator" });
  expect(controlExperiment).not.toHaveBeenCalled();
  fireEvent.click(button("Cancel confirmation"));
  expect(controlExperiment).not.toHaveBeenCalled();
  fireEvent.click(button("Launch"));
  fireEvent.click(button("Run Bun evaluator"));
  await waitFor(() => expect(controlExperiment).toHaveBeenCalledWith(expect.objectContaining({
    action: "launch", experimentId: experiments[0]?.id, targetHostId: serverId,
  })));
});
