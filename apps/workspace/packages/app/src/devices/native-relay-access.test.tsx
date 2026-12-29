/** @vitest-environment jsdom */
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { ComponentProps } from "react";
import { afterEach, expect, test, vi } from "vitest";
import { NativeRelayAccess } from "./native-relay-access";
import type { RelayLink, RelayOperations } from "./native-relay-link-contract";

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

afterEach(cleanup);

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
  expect(submitted).toBe(1);
  click(`${relayKey}.retryQueue`);
  await screen.findByText(`${queueKey}.accepted`);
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
