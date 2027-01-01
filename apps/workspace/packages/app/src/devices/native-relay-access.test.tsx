/** @vitest-environment jsdom */
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { ComponentProps } from "react";
import { afterEach, expect, test, vi } from "vitest";
import { NativeRelayAccess } from "./native-relay-access";
import type { RelayLine, RelayLink, RelayOperations, RelayReply } from "./native-relay-link-contract";

vi.mock("react-i18next", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));
vi.mock("@/components/settings", () => ({
  SettingsCard: "section",
  SettingsRow: "div",
}));
vi.mock("@/components/ui/button", () => ({
  Button: ({ children, onPress, disabled }: ComponentProps<"button"> & { onPress: () => void }) => (
    <button type="button" disabled={disabled} onClick={onPress}>
      {children}
    </button>
  ),
}));
vi.mock("@/components/ui/form-field", () => ({
  Field: ({ children }: ComponentProps<"div">) => <div>{children}</div>,
  FormTextInput: ({
    accessibilityLabel,
    editable,
    onChangeText,
  }: {
    accessibilityLabel: string;
    editable?: boolean;
    onChangeText: (value: string) => void;
  }) => (
    <input
      aria-label={accessibilityLabel}
      disabled={editable === false}
      onChange={(event) => onChangeText(event.target.value)}
    />
  ),
}));
vi.mock("./paired-host-join-scanner", () => ({
  PairedHostJoinScanner: ({ onInvitation }: { onInvitation: (value: string) => void }) => (
    <button type="button" onClick={() => onInvitation("pilsner-invite-v1.synthetic")}>
      Scan fixture
    </button>
  ),
}));

afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

type Request = {
  [K in keyof RelayOperations]: { op: K } & RelayOperations[K]["input"];
}[keyof RelayOperations];
const registration = {
  registrationId: "reg_1",
  serverId: "srv_1",
  label: "Office host",
  enabled: true,
};
const agent = { id: "agent_1", title: "First agent", status: "idle" };
const invite = "pilsner-invite-v1.synthetic";
const joinKey = "devices.hosts.join";
const relayKey = "devices.nativeRelay";
const queueKey = "devices.hosts.agentReader.queue";

const click = (name: string) => fireEvent.click(screen.getByRole("button", { name }));
const input = (name: string, value: string) =>
  fireEvent.change(screen.getByRole("textbox", { name }), { target: { value } });

test.each(["paste", "scan", "welcome scan"])(
  "reviews a %s invitation before explicitly joining",
  async (method) => {
    const client = vi.fn(async (request: Request) => {
      switch (request.op) {
        case "list":
          return { ok: true, result: [] };
        case "review":
          return {
            ok: true,
            result: {
              reviewId: "review_1",
              serverId: "srv_1",
              relayOrigin: "wss://example.test",
              expiresAt: Date.now() + 10000,
            },
          };
        case "join":
          return { ok: true, result: registration };
        default:
          throw new Error("Unexpected fixture call");
      }
    });
    render(
      <NativeRelayAccess
        link={client as RelayLink}
        initialInvitation={method === "welcome scan" ? invite : undefined}
      />,
    );
    if (method !== "welcome scan") {
      await waitFor(() =>
        expect(
          (screen.getByRole("button", { name: `${joinKey}.open` }) as HTMLButtonElement).disabled,
        ).toBe(false),
      );
      click(`${joinKey}.open`);
      if (method === "paste") {
        input(`${joinKey}.invitation`, invite);
        click(`${joinKey}.preview`);
      } else {
        click("Scan fixture");
      }
    }
    await screen.findByText(`${joinKey}.previewTitle`);
    expect(screen.queryByRole("textbox", { name: `${joinKey}.invitation` })).toBeNull();
    expect(client.mock.calls.map(([request]) => request.op)).toEqual(["list", "review"]);
    expect(client).toHaveBeenLastCalledWith({ op: "review", invitation: invite });
    input(`${joinKey}.device`, "Phone");
    click(`${joinKey}.confirm`);
    await screen.findByText(registration.label);
    expect(client).toHaveBeenLastCalledWith({
      op: "join",
      reviewId: "review_1",
      deviceName: "Phone",
    });
  },
);

test("pages conversations and only retries an uncertain queue on explicit press with the same id", async () => {
  const earlier = { epoch: "epoch_1", seq: 41 };
  const newer = { epoch: "epoch_1", seq: 42 };
  let submitted = 0;
  const client = vi.fn(async (request: Request) => {
    switch (request.op) {
      case "list":
        return { ok: true, result: [registration] };
      case "agents":
        return { ok: true, result: { agents: [agent], nextCursor: null, canQueue: true } };
      case "timeline":
        return {
          ok: true,
          result: {
            lines: [{ role: "assistant", text: request.direction }],
            earlier: request.direction === "tail" ? earlier : null,
            newer: request.direction === "tail" ? newer : null,
            canQueue: true,
          },
        };
      case "queue":
        return ++submitted === 1
          ? { ok: false, error: "uncertain" }
          : { ok: true, result: { accepted: true } };
      default:
        throw new Error("Unexpected fixture call");
    }
  });
  render(<NativeRelayAccess link={client as RelayLink} />);
  await screen.findByText(registration.label);
  click(`${relayKey}.read`);
  await screen.findByText(agent.title);
  click(agent.title);
  await screen.findByText("tail");
  expect(screen.queryByRole("textbox", { name: `${queueKey}.label` })).toBeNull();
  click(`${relayKey}.earlier`);
  await screen.findByText("before");
  expect(client).toHaveBeenLastCalledWith({
    op: "timeline",
    registrationId: registration.registrationId,
    agentId: agent.id,
    direction: "before",
    cursor: earlier,
  });
  click(`${relayKey}.newer`);
  await screen.findByText("after");
  click(`${relayKey}.switchInteract`);
  input(`${queueKey}.label`, "Queue this message");
  click(`${queueKey}.send`);
  await screen.findByText(`${queueKey}.uncertain`);
  vi.useFakeTimers();
  await tick(60_000);
  expect(submitted).toBe(1);
  expect(client.mock.calls.filter(([request]) => request.op === "timeline")).toHaveLength(3);
  await act(async () => click(`${relayKey}.retryQueue`));
  expect(screen.getByText(`${queueKey}.accepted`)).toBeTruthy();
  const writes = client.mock.calls
    .map(([request]) => request)
    .filter((request) => request.op === "queue");
  expect(writes).toEqual([
    {
      op: "queue",
      registrationId: registration.registrationId,
      agentId: agent.id,
      prompt: "Queue this message",
      messageId: expect.any(String),
    },
    writes[0],
  ]);
});

type TimelineReply = RelayReply<RelayOperations["timeline"]["output"]>;
type QueueReply = RelayReply<RelayOperations["queue"]["output"]>;
const accepted = { ok: true, result: { accepted: true } } satisfies QueueReply;
const older = { epoch: "epoch_1", seq: 10 };
const previousAnswer = { role: "assistant", text: "Same answer" } satisfies RelayLine;
const page = (lines: RelayLine[], canQueue = true): TimelineReply => ({
  ok: true,
  result: { lines, earlier: older, newer: null, canQueue },
});
const tick = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms));

async function openConversation({
  timeline = () => page([previousAnswer]),
  queue = () => accepted,
  canQueue = true,
}: {
  timeline?: (direction: "tail" | "before" | "after") => TimelineReply | Promise<TimelineReply>;
  queue?: () => QueueReply | Promise<QueueReply>;
  canQueue?: boolean;
} = {}) {
  const client = vi.fn(async (request: Request) => {
    if (request.op === "list") return { ok: true, result: [registration] };
    if (request.op === "agents") {
      return { ok: true, result: { agents: [agent], nextCursor: null, canQueue } };
    }
    if (request.op === "timeline") return timeline(request.direction);
    if (request.op === "queue") return queue();
    throw new Error("Unexpected fixture call");
  });
  const view = render(<NativeRelayAccess link={client as RelayLink} />);
  await screen.findByText(registration.label);
  click(`${relayKey}.read`);
  await screen.findByText(agent.title);
  click(agent.title);
  await screen.findByText(previousAnswer.text);
  vi.useFakeTimers();
  if (canQueue) click(`${relayKey}.switchInteract`);
  const calls = () => client.mock.calls.map(([request]) => request);
  return {
    ...view,
    reads: () => calls().filter((request) => request.op === "timeline"),
    writes: () => calls().filter((request) => request.op === "queue"),
  };
}

async function sendPrompt() {
  input(`${queueKey}.label`, "Follow-up");
  await act(async () => click(`${queueKey}.send`));
}

test("host queue errors preserve the draft and reuse the message ID on explicit retry", async () => {
  const conversation = await openConversation({ queue: () => ({ ok: false, error: "hostError" }) });
  await sendPrompt();
  expect(screen.getByText(`${queueKey}.hostError`)).toBeTruthy();
  expect(screen.queryByRole("button", { name: `${relayKey}.retryQueue` })).toBeNull();
  const draft = screen.getByRole<HTMLInputElement>("textbox", { name: `${queueKey}.label` });
  expect(draft.value).toBe("Follow-up");
  await act(async () => click(`${relayKey}.refresh`));
  await tick(60_000);
  expect(conversation.reads()).toHaveLength(2);
  const [original] = conversation.writes();
  expect(conversation.writes()).toHaveLength(1);
  expect(draft.value).toBe("Follow-up");
  await act(async () => click(`${queueKey}.send`));
  expect(conversation.writes()).toEqual([original, original]);
  input(`${queueKey}.label`, "An edited draft");
  await act(async () => click(`${queueKey}.send`));
  expect(conversation.writes()[2]?.messageId).not.toBe(original?.messageId);
});

test("refreshes the same tail until a delayed answer, preserving a new draft", async () => {
  let reads = 0;
  const userLine = { role: "user", text: "Follow-up" } satisfies RelayLine;
  const conversation = await openConversation({
    timeline: () => {
      switch (++reads) {
        case 1:
        case 2:
          return page([previousAnswer]);
        case 3:
          return page([previousAnswer, userLine]);
        default:
          return page([previousAnswer, userLine, previousAnswer]);
      }
    },
  });
  await sendPrompt();
  expect(screen.getByText(`${queueKey}.accepted`)).toBeTruthy();
  input(`${queueKey}.label`, "My next draft");
  await tick(499);
  expect(reads).toBe(1);
  await tick(1);
  expect(reads).toBe(2);
  expect(screen.getAllByText(previousAnswer.text)).toHaveLength(1);
  await tick(1000);
  expect(reads).toBe(3);
  expect(screen.getAllByText(previousAnswer.text)).toHaveLength(1);
  await tick(2000);
  expect(screen.getAllByText(previousAnswer.text)).toHaveLength(2);
  expect(screen.getAllByText(userLine.text)).toHaveLength(1);
  await tick(60_000);
  expect(conversation.reads().map((request) => request.direction)).toEqual(Array(4).fill("tail"));
  expect(conversation.writes()).toHaveLength(1);
  const draft = screen.getByRole<HTMLInputElement>("textbox", { name: `${queueKey}.label` });
  expect(draft.value).toBe("My next draft");
});

test("stops after five reads when the tail is unchanged", async () => {
  const conversation = await openConversation();
  await sendPrompt();
  await tick(60_000);
  expect(conversation.reads()).toHaveLength(6);
  expect(conversation.writes()).toHaveLength(1);
  expect(screen.getAllByText(previousAnswer.text)).toHaveLength(1);
});

test("discards an in-flight automatic tail after manual paging", async () => {
  const pendingRead = Promise.withResolvers<TimelineReply>();
  let first = true;
  const conversation = await openConversation({
    timeline: (direction) => {
      if (direction === "before") return page([{ role: "assistant", text: "Earlier history" }]);
      if (!first) return pendingRead.promise;
      first = false;
      return page([previousAnswer]);
    },
  });
  await sendPrompt();
  await tick(500);
  await act(async () => click(`${relayKey}.earlier`));
  expect(screen.getByText("Earlier history")).toBeTruthy();
  await act(async () => pendingRead.resolve(page([{ role: "assistant", text: "Stale tail" }])));
  expect(screen.queryByText("Stale tail")).toBeNull();
  expect(screen.getByText("Earlier history")).toBeTruthy();
  await tick(60_000);
  expect(conversation.reads().map((request) => request.direction)).toEqual(["tail", "tail", "before"]);
});

test("acceptance arriving after a manual refresh does not start automatic reads", async () => {
  const pendingQueue = Promise.withResolvers<QueueReply>();
  const conversation = await openConversation({ queue: () => pendingQueue.promise });
  await sendPrompt();
  await act(async () => click(`${relayKey}.refresh`));
  await act(async () => pendingQueue.resolve(accepted));
  expect(screen.getByText(`${queueKey}.accepted`)).toBeTruthy();
  await tick(60_000);
  expect(conversation.reads()).toHaveLength(2);
  expect(conversation.writes()).toHaveLength(1);
});

test.each(["back", "unmount", "observe"])("cancels scheduled reads on %s", async (action) => {
  const conversation = await openConversation();
  await sendPrompt();
  if (action === "back") click("common.actions.back");
  if (action === "unmount") conversation.unmount();
  if (action === "observe") click(`${relayKey}.switchObserve`);
  await tick(60_000);
  expect(conversation.reads()).toHaveLength(1);
});

test.each(["denied", "observe only"])("stops when an automatic read returns %s", async (status) => {
  let first = true;
  const conversation = await openConversation({
    timeline: () => {
      if (!first) {
        return status === "denied"
          ? { ok: false, error: "unavailable" }
          : page([previousAnswer], false);
      }
      first = false;
      return page([previousAnswer]);
    },
  });
  await sendPrompt();
  await tick(60_000);
  expect(conversation.reads()).toHaveLength(2);
  expect(conversation.writes()).toHaveLength(1);
  expect(screen.queryByRole("textbox")).toBeNull();
  if (status === "denied") {
    expect(screen.getByText(`${relayKey}.error.unavailable`)).toBeTruthy();
    expect(screen.queryByText(previousAnswer.text)).toBeNull();
  } else {
    expect(screen.getByText(previousAnswer.text)).toBeTruthy();
    expect(screen.queryByRole("button", { name: `${relayKey}.switchInteract` })).toBeNull();
  }
});

test("an observe-only agent list cannot start a queue or a refresh cycle", async () => {
  const conversation = await openConversation({ canQueue: false });
  expect(screen.queryByRole("button", { name: `${relayKey}.switchInteract` })).toBeNull();
  await tick(60_000);
  expect(conversation.reads()).toHaveLength(1);
  expect(conversation.writes()).toHaveLength(0);
});

test.each(["denied", "disconnected"])(
  "drops relay content, cursors and interaction when refresh is %s",
  async (failure) => {
    let available = true;
    const client = vi.fn(async (request: Request) => {
      if (request.op === "list") return { ok: true, result: [registration] };
      if (!available) {
        if (failure === "disconnected") throw new Error("Disconnected");
        return { ok: false, error: "unavailable" };
      }
      if (request.op === "agents") {
        return { ok: true, result: { agents: [agent], nextCursor: "more", canQueue: true } };
      }
      if (request.op === "timeline") {
        return {
          ok: true,
          result: {
            lines: [{ role: "assistant", text: "Private reply" }],
            earlier: { epoch: "epoch_1", seq: 1 },
            newer: { epoch: "epoch_1", seq: 2 },
            canQueue: true,
          },
        };
      }
      throw new Error("Unexpected fixture call");
    });
    render(<NativeRelayAccess link={client as RelayLink} />);
    await screen.findByText(registration.label);
    click(`${relayKey}.read`);
    await screen.findByText(agent.title);
    click(agent.title);
    await screen.findByText("Private reply");
    click(`${relayKey}.switchInteract`);
    input(`${queueKey}.label`, "Private draft");
    available = false;
    click(`${relayKey}.refresh`);
    await screen.findByText(`${relayKey}.error.unavailable`);
    expect(screen.queryByText("Private reply")).toBeNull();
    expect(screen.queryByText(agent.title)).toBeNull();
    expect(screen.queryByRole("textbox")).toBeNull();
    for (const action of ["earlier", "newer", "moreAgents", "switchInteract", "switchObserve"]) {
      expect(screen.queryByText(`${relayKey}.${action}`)).toBeNull();
    }
    available = true;
    click(`${relayKey}.refresh`);
    await screen.findByText(agent.title);
    expect(client).toHaveBeenLastCalledWith({ op: "agents", registrationId: "reg_1" });
    click(agent.title);
    await screen.findByText(`${relayKey}.switchInteract`);
    expect(screen.queryByRole("textbox")).toBeNull();
    click("common.actions.back");
    available = false;
    click(`${relayKey}.moreAgents`);
    await screen.findByText(`${relayKey}.error.unavailable`);
    expect(screen.queryByText(agent.title)).toBeNull();
    expect(screen.queryByText(`${relayKey}.moreAgents`)).toBeNull();
  },
);
