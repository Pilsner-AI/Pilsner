import React, { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { within } from "@testing-library/dom";
import type { DaemonClient } from "@getpaseo/client/internal/daemon-client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { i18n } from "@/i18n/i18next";
import type { PendingPermission } from "@/types/shared";
import { GraphicalQuestionCard } from "./graphical-question-card";

void i18n;
vi.mock("@/components/markdown/renderer", () => ({
  MarkdownRenderer: () => <span>Unexpected Markdown renderer</span>,
}));

beforeEach(() => vi.stubGlobal("React", React));

const permission: PendingPermission = {
  key: "perm-1",
  agentId: "agent-1",
  request: {
    id: "perm-1",
    provider: "codex",
    name: "request_user_input",
    kind: "question",
    metadata: { pilsnerQuestion: true },
    input: { ignored: "not part of the protected answer" },
    acceptsMessage: false,
  },
};
const privateQuestion = "Choose a color ![private image](https://example.invalid/image)";
const reply = [
  {
    header: "Color",
    question: privateQuestion,
    choices: ["Blue", "Red"],
    multiple: true,
  },
  {
    header: "Note",
    question: "Private free-text question",
    choices: [],
    multiple: false,
  },
];

function clientFixture(negotiated = true) {
  let connection = { status: "connected" };
  const serverInfo = { features: { pilsnerGraphicalQuestions: negotiated } };
  const listeners = new Set<() => void>();
  const inspect = vi.fn(async () => reply);
  const respond = vi.fn(async () => ({}));
  const client = {
    subscribeConnectionStatus(listener: () => void) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    getConnectionState: () => connection,
    getLastServerInfoMessage: () => serverInfo,
    inspectPermissionQuestions: inspect,
    respondToPermissionAndWait: respond,
  } as unknown as DaemonClient;
  return {
    client,
    inspect,
    respond,
    connect(status: string) {
      connection = { status };
      listeners.forEach((listener) => listener());
    },
  };
}

const mounted: { root: Root; element: HTMLDivElement }[] = [];
afterEach(() => {
  for (const { root, element } of mounted.splice(0)) {
    act(() => root.unmount());
    element.remove();
  }
});

function mount(fixture: ReturnType<typeof clientFixture>) {
  const element = document.createElement("div");
  document.body.appendChild(element);
  const root = createRoot(element);
  mounted.push({ root, element });
  const render = (next = permission, client = fixture.client) =>
    act(() => root.render(<GraphicalQuestionCard client={client} permission={next} />));
  render();
  return { element, render, view: within(element) };
}

it("inspects only after View questions and sends only answers keyed by header", async () => {
  const fixture = clientFixture();
  const { element, view } = mount(fixture);
  expect(fixture.inspect).not.toHaveBeenCalled();
  expect(view.queryByText(privateQuestion)).toBeNull();
  expect(view.queryByRole("button", { name: /allow|accept|submit/i })).toBeNull();
  await act(async () => view.getByRole("button", { name: "View questions" }).click());
  expect(fixture.inspect).toHaveBeenCalledExactlyOnceWith("agent-1", "perm-1");
  expect(view.getByText(privateQuestion)).toBeVisible();
  expect(element.querySelector("img")).toBeNull();
  expect(view.queryByText("Unexpected Markdown renderer")).toBeNull();
  expect(document.activeElement).toBe(view.getByTestId("question-form-current-question"));
  expect(view.getByRole("button", { name: "Next" })).toHaveAttribute("aria-disabled", "true");

  act(() => view.getByRole("checkbox", { name: "Blue" }).click());
  act(() => view.getByRole("checkbox", { name: "Red" }).click());
  act(() => view.getByRole("button", { name: "Next" }).click());
  const input = view.getByRole<HTMLInputElement>("textbox", {
    name: "Private free-text question",
  });
  const setValue = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set;
  if (!setValue) throw new Error("Missing input value setter");
  act(() => {
    setValue.call(input, "my answer");
    input.dispatchEvent(new InputEvent("input", { bubbles: true, data: "my answer" }));
  });
  await act(async () => view.getByRole("button", { name: "Submit" }).click());
  expect(fixture.respond).toHaveBeenCalledExactlyOnceWith(
    "agent-1",
    "perm-1",
    {
      behavior: "allow",
      updatedInput: { answers: { Color: "Blue, Red", Note: "my answer" } },
    },
    15000,
  );
  expect(element.textContent).not.toContain("Private free-text question");
});

it("never inspects an unsupported peer and denies without extra fields", async () => {
  const unsupported = clientFixture(false);
  const empty = mount(unsupported);
  expect(empty.view.queryByRole("button", { name: "View questions" })).toBeNull();
  expect(unsupported.inspect).not.toHaveBeenCalled();
  const fixture = clientFixture();
  const { view } = mount(fixture);
  await act(async () => view.getByRole("button", { name: "Dismiss" }).click());
  expect(fixture.inspect).not.toHaveBeenCalled();
  expect(fixture.respond).toHaveBeenCalledExactlyOnceWith(
    "agent-1",
    "perm-1",
    { behavior: "deny" },
    15000,
  );
});

it("drops late replies on reconnect and clears revealed text and selections on identity change", async () => {
  const fixture = clientFixture();
  let resolve!: (result: typeof reply) => void;
  fixture.inspect.mockImplementationOnce(
    () =>
      new Promise((done) => {
        resolve = done;
      }),
  );
  const { render, view } = mount(fixture);
  act(() => view.getByRole("button", { name: "View questions" }).click());
  await act(async () => {
    fixture.connect("disconnected");
    fixture.connect("connected");
    resolve(reply);
  });
  expect(view.queryByText(privateQuestion)).toBeNull();
  expect(fixture.inspect).toHaveBeenCalledTimes(1);
  await act(async () => view.getByRole("button", { name: "View questions" }).click());
  expect(view.getByText(privateQuestion)).toBeVisible();
  act(() => view.getByRole("checkbox", { name: "Blue" }).click());

  render({ ...permission, agentId: "agent-2" });
  expect(view.queryByText(privateQuestion)).toBeNull();
  await act(async () => view.getByRole("button", { name: "View questions" }).click());
  expect(fixture.inspect).toHaveBeenLastCalledWith("agent-2", "perm-1");
  expect(view.getByRole("checkbox", { name: "Blue" })).toHaveAttribute("aria-checked", "false");

  render({ ...permission, request: { ...permission.request, id: "perm-2" } });
  expect(view.queryByText(privateQuestion)).toBeNull();
  await act(async () => view.getByRole("button", { name: "View questions" }).click());
  expect(fixture.inspect).toHaveBeenLastCalledWith("agent-1", "perm-2");

  const other = clientFixture();
  render(permission, other.client);
  expect(view.queryByText(privateQuestion)).toBeNull();
  expect(other.inspect).not.toHaveBeenCalled();
});

it("shows a safe error and lets the user retry a failed inspection", async () => {
  const fixture = clientFixture();
  fixture.inspect.mockRejectedValueOnce(new Error(privateQuestion));
  const { view } = mount(fixture);
  await act(async () => view.getByRole("button", { name: "View questions" }).click());
  expect(view.queryByText(privateQuestion)).toBeNull();
  expect(view.getByText("Could not load questions. Try again.")).toBeVisible();
  await act(async () => view.getByRole("button", { name: "View questions" }).click());
  expect(view.getByText(privateQuestion)).toBeVisible();
  await act(async () => view.getByRole("button", { name: "Dismiss" }).click());
  expect(fixture.respond).toHaveBeenCalledExactlyOnceWith(
    "agent-1",
    "perm-1",
    { behavior: "deny" },
    15000,
  );
});
