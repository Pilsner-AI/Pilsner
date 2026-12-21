import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { within } from "@testing-library/dom";
import { expect, it, vi } from "vitest";
import type { DaemonClient } from "@getpaseo/client/internal/daemon-client";
import { i18n } from "@/i18n/i18next";
import { PairedAgentReader } from "./paired-agent-reader";

const create = vi.hoisted(() => vi.fn());
vi.mock("@getpaseo/client", () => ({ createPaseoApi: create }));
void i18n;

it("opens once on demand, bounds and refreshes reads, and clears on closure or replacement", async () => {
  vi.stubGlobal("React", React);
  const element = document.createElement("div");
  document.body.appendChild(element);
  const root = createRoot(element);
  const view = within(element);
  let emit: (value: unknown) => void = () => {};
  const connected = { status: "connected" };
  const origin = {
    isConnected: true,
    getConnectionState: () => connected,
    subscribeConnectionStatus: (fn: typeof emit) => {
      emit = fn;
      fn(connected);
      return () => {
        emit = () => {};
      };
    },
  } as unknown as DaemonClient;
  const route = new AbortController();
  const raw = "<img alt='private-binary' src='https://fixture.invalid/private'>";
  const list = vi.fn(async () => ({
    entries: [
      { agent: { id: "a", title: "Remote fixture" } },
      { agent: { id: "archived", title: "Archived fixture", archivedAt: "before" } },
    ],
  }));
  const refetch = vi.fn(async () => ({
    agentId: "a",
    projection: "projected",
    error: null,
    entries: [
      { item: { type: "assistant_message", text: raw } },
      { item: { type: "reasoning", text: "hidden reasoning" } },
    ],
  }));
  const dispose = vi.fn(async () => {});
  const makeChild = (signal: AbortSignal) => ({
    routeSignal: signal,
    agents: { list, ref: () => ({ timeline: { refetch } }) },
    dispose,
  });
  const open = vi.fn(async () => makeChild(route.signal));
  create.mockReturnValue({ hosts: { client: open }, dispose });
  const render = (serverId: string) =>
    act(() => root.render(<PairedAgentReader client={origin} serverId={serverId} />));
  const click = (name: string) => act(async () => view.getByRole("button", { name }).click());
  try {
    render("paired");
    expect(open).not.toHaveBeenCalled();
    await click("View agents");
    expect(open).toHaveBeenCalledExactlyOnceWith("paired");
    expect(list).toHaveBeenCalledExactlyOnceWith({
      scope: "active",
      filter: { includeArchived: false },
      page: { limit: 30 },
    });
    expect(view.queryByText("Archived fixture")).toBeNull();
    expect(refetch).not.toHaveBeenCalled();
    await click("Remote fixture");
    expect(refetch).toHaveBeenCalledExactlyOnceWith({
      direction: "tail",
      projection: "projected",
      limit: 24,
    });
    expect(view.getByText(raw)).toBeVisible();
    expect(element.querySelector("img")).toBeNull();
    expect(view.queryByText("hidden reasoning")).toBeNull();
    await click("Refresh");
    expect(list).toHaveBeenCalledTimes(2);
    expect(refetch).toHaveBeenCalledTimes(2);

    act(() => route.abort());
    expect(view.queryByText(raw)).toBeNull();
    expect(view.queryByText("Remote fixture")).toBeNull();
    expect(view.queryByTestId("devices-paired-agent-reader")).toBeNull();
    expect(dispose).toHaveBeenCalledTimes(1);
    expect(open).toHaveBeenCalledTimes(1);

    let finish!: (child: ReturnType<typeof makeChild>) => void;
    open.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          finish = resolve;
        }),
    );
    await click("View agents");
    render("replacement");
    await act(async () => finish(makeChild(new AbortController().signal)));
    expect(view.queryByTestId("devices-paired-agent-reader")).toBeNull();
    expect(list).toHaveBeenCalledTimes(2);

    const fresh = new AbortController();
    open.mockResolvedValueOnce(makeChild(fresh.signal));
    await click("View agents");
    expect(view.getByText("Remote fixture")).toBeVisible();
    act(() => emit({ status: "disconnected" }));
    expect(view.queryByText("Remote fixture")).toBeNull();
    expect(open).toHaveBeenCalledTimes(3);
  } finally {
    act(() => root.unmount());
    element.remove();
    vi.unstubAllGlobals();
  }
});
