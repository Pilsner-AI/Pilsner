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
  const raw =
    "<img alt='private-binary' src='https://fixture.invalid/private'>";
  const list = vi.fn(async () => ({
    entries: [
      { agent: { id: "a", title: "Remote fixture" } },
      {
        agent: {
          id: "archived",
          title: "Archived fixture",
          archivedAt: "before",
        },
      },
    ],
  }));
  const boundary = (seq: number) => ({ epoch: "first", seq });
  const tail = {
    agentId: "a",
    projection: "projected",
    error: null,
    reset: false,
    epoch: "first",
    startCursor: boundary(50),
    endCursor: boundary(73),
    hasOlder: true,
    hasNewer: false,
    entries: [
      { item: { type: "assistant_message", text: raw } },
      { item: { type: "reasoning", text: "hidden reasoning" } },
    ],
  };
  const refetch = vi.fn(async () => tail);
  const dispose = vi.fn(async () => {});
  const makeChild = (signal: AbortSignal) => ({
    routeSignal: signal,
    agents: { list, ref: () => ({ timeline: { refetch } }) },
    dispose,
  });
  const open = vi.fn(async () => makeChild(route.signal));
  create.mockReturnValue({ hosts: { client: open }, dispose });
  const render = (serverId: string) =>
    act(() =>
      root.render(<PairedAgentReader client={origin} serverId={serverId} />)
    );
  const click = (name: string) =>
    act(async () => view.getByRole("button", { name }).click());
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
    expect(view.queryByTestId("devices-paired-agent-queue")).toBeNull();
    expect(refetch).toHaveBeenCalledExactlyOnceWith({
      direction: "tail",
      projection: "projected",
      limit: 24,
    });
    expect(view.getByText(raw)).toBeVisible();
    expect(element.querySelector("img")).toBeNull();
    expect(view.queryByText("hidden reasoning")).toBeNull();
    expect(view.queryByTestId("devices-paired-agent-newer")).toBeNull();
    refetch.mockResolvedValueOnce({
      ...tail,
      entries: [],
      startCursor: boundary(26),
      endCursor: boundary(49),
      hasNewer: true,
    });
    await click("Earlier messages");
    expect(refetch).toHaveBeenLastCalledWith({
      direction: "before",
      cursor: boundary(50),
      projection: "projected",
      limit: 24,
    });
    expect(view.queryByText(raw)).toBeNull();
    expect(view.getByText("No recent messages.")).toBeVisible();
    expect(view.getByTestId("devices-paired-agent-older")).toBeVisible();
    expect(view.getByTestId("devices-paired-agent-newer")).toBeVisible();
    expect(refetch).toHaveBeenCalledTimes(2);

    await click("Newer messages");
    expect(refetch).toHaveBeenLastCalledWith({
      direction: "after",
      cursor: boundary(49),
      projection: "projected",
      limit: 24,
    });
    expect(view.getByText(raw)).toBeVisible();

    for (const invalid of [
      { ...tail, reset: true },
      { ...tail, epoch: "second" },
    ]) {
      refetch.mockResolvedValueOnce(invalid);
      await click("Earlier messages");
      expect(view.queryByText(raw)).toBeNull();
      expect(view.queryByTestId("devices-paired-agent-transcript")).toBeNull();
      expect(view.queryByTestId("devices-paired-agent-older")).toBeNull();
      expect(
        view.getByText("Could not read agents on this host.")
      ).toBeVisible();
      await click("Refresh");
      expect(refetch).toHaveBeenLastCalledWith({
        direction: "tail",
        projection: "projected",
        limit: 24,
      });
      expect(view.getByText(raw)).toBeVisible();
    }
    expect(list).toHaveBeenCalledTimes(3);
    expect(refetch).toHaveBeenCalledTimes(7);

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
        })
    );
    await click("View agents");
    render("replacement");
    await act(async () => finish(makeChild(new AbortController().signal)));
    expect(view.queryByTestId("devices-paired-agent-reader")).toBeNull();
    expect(list).toHaveBeenCalledTimes(3);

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

it("queues exact text only on Interact, preserves a retry ID, and drops the draft on agent change", async () => {
  vi.stubGlobal("React", React);
  const element = document.createElement("div");
  document.body.appendChild(element);
  const root = createRoot(element);
  const view = within(element);
  const connected = { status: "connected" };
  const origin = {
    isConnected: true,
    getConnectionState: () => connected,
    subscribeConnectionStatus: () => () => {},
  } as unknown as DaemonClient;
  const route = new AbortController();
  let reject!: (error: Error) => void;
  const send =
    vi.fn<
      (
        text: string,
        options: { messageId: string; activeTurnBehavior: string }
      ) => Promise<void>
    >();
  send.mockImplementationOnce(
    () =>
      new Promise((_, fail) => {
        reject = fail;
      })
  );
  const reply = (id: string) =>
    Promise.resolve({
      agentId: id,
      projection: "projected",
      error: null,
      entries: [],
      epoch: "one",
      hasOlder: true,
      startCursor: { epoch: "one", seq: 123 },
    });
  const first = { agent: { id: "a", title: "Agent One" } };
  const second = { agent: { id: "b", title: "Agent Two" } };
  const directory = (entries: (typeof first)[], nextCursor: string | null) => ({
    entries,
    pageInfo: { hasMore: !!nextCursor, nextCursor },
  });
  const list = vi.fn(async () => directory([first, second], "second-page"));
  const history = vi.fn(reply);
  const child = {
    routeSignal: route.signal,
    canQueuePrompt: true,
    agents: {
      list,
      ref: (id: string) => ({ timeline: { refetch: () => history(id) }, send }),
    },
  };
  create.mockReturnValue({
    hosts: { client: async () => child },
    dispose: async () => {},
  });
  const click = (name: string) =>
    act(async () => view.getByRole("button", { name }).click());
  const input = () =>
    view.getByRole<HTMLTextAreaElement>("textbox", {
      name: "Message to queue",
    });
  const setValue = Object.getOwnPropertyDescriptor(
    HTMLTextAreaElement.prototype,
    "value"
  )?.set;
  if (!setValue) throw new Error("Missing textarea setter");
  function edit(text: string) {
    act(() => {
      setValue!.call(input(), text);
      input().dispatchEvent(
        new InputEvent("input", { bubbles: true, data: text })
      );
    });
  }
  try {
    act(() =>
      root.render(<PairedAgentReader client={origin} serverId="paired" />)
    );
    await click("View agents");
    expect(view.queryByTestId("devices-paired-agent-queue")).toBeNull();
    await click("Agent One");
    edit("界".repeat(4097));
    expect(view.getByText("Enter a message of at most 12 KiB.")).toBeVisible();
    await click("Queue message");
    expect(send).not.toHaveBeenCalled();

    const exact = "  keep spacing\nand newlines  ";
    edit(exact);
    await click("Queue message");
    expect(view.getByText("Queueing…")).toBeVisible();
    await click("Queue message");
    expect(send).toHaveBeenCalledTimes(1);
    const firstSend = send.mock.calls[0];
    expect(firstSend[0]).toBe(exact);
    expect(firstSend[1]).toEqual({
      messageId: expect.stringMatching(/^[-_A-Za-z0-9]{1,128}$/),
      activeTurnBehavior: "queue",
    });
    await act(async () =>
      reject(new Error("private payload must not be shown"))
    );
    expect(view.queryByText("private payload must not be shown")).toBeNull();
    expect(view.getByText(/Could not confirm/)).toBeVisible();
    expect(input().value).toBe(exact);
    await click("Queue message");
    expect(send.mock.calls[1]).toEqual(firstSend);
    expect(view.getByText("Message queued.")).toBeVisible();
    expect(input().value).toBe("");

    edit("unsent text for agent one");
    await click("Earlier messages");
    expect(input().value).toBe("unsent text for agent one");
    list.mockResolvedValueOnce(directory([second, first], "second-page"));
    await click("Refresh");
    expect(input().value).toBe("unsent text for agent one");
    expect(history).toHaveBeenLastCalledWith("a");
    expect(send).toHaveBeenCalledTimes(2);
    expect(view.queryByTestId("devices-paired-agents-previous")).toBeNull();
    const priorReads = history.mock.calls.length;
    list.mockResolvedValueOnce(directory([], "third-page"));
    await click("Next agents");
    expect(list).toHaveBeenLastCalledWith({
      scope: "active",
      filter: { includeArchived: false },
      page: { limit: 30, cursor: "second-page" },
    });
    expect(view.getByText("No active agents.")).toBeVisible();
    expect(view.queryByText("Agent One")).toBeNull();
    expect(view.queryByTestId("devices-paired-agent-queue")).toBeNull();
    expect(view.getByTestId("devices-paired-agents-next")).toBeVisible();
    expect(history).toHaveBeenCalledTimes(priorReads);
    list.mockResolvedValueOnce(directory([], "second-page"));
    await click("Refresh");
    expect(list).toHaveBeenLastCalledWith({
      scope: "active",
      filter: { includeArchived: false },
      page: { limit: 30, cursor: "second-page" },
    });
    expect(view.queryByTestId("devices-paired-agents-next")).toBeNull();
    await click("Previous agents");
    expect(list).toHaveBeenLastCalledWith({
      scope: "active",
      filter: { includeArchived: false },
      page: { limit: 30 },
    });
    expect(history).toHaveBeenCalledTimes(priorReads);
    expect(view.queryByTestId("devices-paired-agent-queue")).toBeNull();
    await click("Agent Two");
    expect(input().value).toBe("");
    edit("for agent two");
    await click("Queue message");
    expect(send.mock.calls[2][1].messageId).not.toBe(firstSend[1].messageId);
    act(() => route.abort());
    expect(view.queryByTestId("devices-paired-agent-queue")).toBeNull();
  } finally {
    act(() => root.unmount());
    element.remove();
    vi.unstubAllGlobals();
  }
});
