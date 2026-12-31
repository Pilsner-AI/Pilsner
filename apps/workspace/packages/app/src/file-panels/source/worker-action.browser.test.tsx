import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { I18nextProvider } from "react-i18next";
import { fireEvent } from "@testing-library/react";
import { i18n } from "@/i18n/i18next";
import { expect, test, vi } from "vitest";
import { FileWorkerAction } from "./worker-action";

const host = vi.hoisted(() => ({
  capabilities: {} as Record<string, boolean>,
  run: vi.fn(),
}));
const client = {
  getLastServerInfoMessage: () => ({ features: host.capabilities }),
  runWorkspaceEditorAction: host.run,
};

vi.mock("@/runtime/host-runtime", () => ({
  useHostRuntimeClient: () => client,
  useHostRuntimeIsConnected: () => true,
}));
vi.mock("@/stores/session-store-hooks", () => ({ useWorkspaceDirectory: () => "/workspace" }));

test("editor actions are gated by host support and save state, and debug needs a click", async () => {
  vi.stubGlobal("React", React);
  const node = document.body.appendChild(document.createElement("div"));
  const root = createRoot(node);
  const hover = (disabled = false, path = "/workspace/src/main.c") =>
    <FileWorkerAction serverId="host" workspaceId="ws" path={path}
      action={{ kind: "hover", line: 2, column: 3 }} disabled={disabled} />;
  const revision = "sha256:" + "a".repeat(64);
  const debug = <FileWorkerAction serverId="host" workspaceId="ws" path="/workspace/sample.elf"
    action={{ kind: "debugNative", revision }} />;
  try {
    act(() => root.render(hover()));
    expect(node.querySelector('[data-testid="file-worker-hover"]')).toBeNull();
    host.capabilities = { pilsnerEditorHover: true, pilsnerEditorNativeDebug: true };

    act(() => root.render(hover(false, "/external/main.c")));
    expect(node.querySelector('[data-testid="file-worker-hover"]')).toBeNull();
    act(() => root.render(hover(true)));
    const disabled = node.querySelector<HTMLElement>('[data-testid="file-worker-hover"]');
    expect(disabled?.getAttribute("aria-disabled")).toBe("true");
    act(() => disabled?.click());
    expect(host.run).not.toHaveBeenCalled();

    host.run.mockResolvedValue({
      status: "debugged", entry: "0x400000", stepped: "0x400001",
      locations: { entry: { path: "src/main.rs", line: 11 }, stepped: { path: "src/main.rs", line: 14 } },
      exit: { kind: "exited", code: 42 }, output: "native fixture output",
      registers: [{ name: "rip", entry: "0x0000000000400000", stepped: "0x0000000000400001" }],
    });
    act(() => root.render(<I18nextProvider i18n={i18n}>{debug}</I18nextProvider>));
    expect(host.run).not.toHaveBeenCalled();
    await act(async () => node.querySelector<HTMLElement>('[data-testid="file-worker-debug"]')?.click());
    expect(host.run).toHaveBeenCalledExactlyOnceWith(
      { workspaceId: "ws", path: "sample.elf", action: { kind: "debugNative", revision } },
      expect.any(AbortSignal),
    );
    expect(node.textContent).toContain("native fixture output");
    expect(node.textContent).toContain("0x400000 (src/main.rs:11)");
    expect(node.textContent).toContain("0x400001 (src/main.rs:14)");
    expect(node.querySelector('[data-testid="file-worker-registers"]')?.textContent)
      .toContain("rip 0x0000000000400000 | 0x0000000000400001");
    expect(node.querySelector('[data-testid="file-worker-debug-line"]')).toBeNull();
    expect(node.querySelector('[data-testid="file-worker-breakpoint-open"]')).toBeNull();

    host.capabilities.pilsnerEditorNativeSourceStep = true;
    act(() => root.render(<I18nextProvider i18n={i18n}>{React.cloneElement(debug)}</I18nextProvider>));
    const line = node.querySelector<HTMLElement>('[data-testid="file-worker-debug-line"]');
    expect(line?.textContent).toBe("Debug: Next Source Line");
    expect(host.run).toHaveBeenCalledTimes(1);
    host.run.mockResolvedValueOnce({
      status: "debugged", entry: "0x400000", stepped: "0x400004", step: "sourceLine",
      locations: { entry: { path: "src/main.rs", line: 12 }, stepped: { path: "src/main.rs", line: 15 } },
      exit: { kind: "exited", code: 42 }, output: "",
    });
    await act(async () => line?.click());
    expect(host.run).toHaveBeenLastCalledWith(
      { workspaceId: "ws", path: "sample.elf", action: { kind: "debugNativeLine", revision } },
      expect.any(AbortSignal),
    );
    expect(node.textContent).toContain("Next source line: 0x400004 (src/main.rs:15)");
  } finally {
    act(() => root.unmount());
    node.remove();
    vi.unstubAllGlobals();
  }
});

test("runs, clears, and cancels a breakpoint only for the selected ELF revision", async () => {
  vi.stubGlobal("React", React);
  host.run.mockReset();
  host.capabilities = { pilsnerEditorNativeDebug: true, pilsnerEditorNativeSourceBreakpoint: true };
  const node = document.body.appendChild(document.createElement("div"));
  const root = createRoot(node);
  const revision = "sha256:" + "a".repeat(64);
  const source = { path: "src/main.rs", line: 15 };
  const element = (name: string) => node.querySelector<HTMLElement>(`[data-testid="file-worker-breakpoint-${name}"]`);
  const click = (name: string) => element(name)?.click();
  const enter = (name: string, value: string) => fireEvent.change(element(name)!, { target: { value } });
  const render = (selected = revision) => root.render(
    <I18nextProvider i18n={i18n}>
      <FileWorkerAction serverId="host" workspaceId="ws" path="/workspace/sample.elf"
        action={{ kind: "debugNative", revision: selected }} />
    </I18nextProvider>,
  );
  const outcome = {
    status: "debugged", entry: "0x400000", stepped: "0x400009", step: "breakpointHit",
    locations: { stepped: source }, exit: { kind: "exited", code: 42 }, output: "",
  };
  try {
    act(() => render());
    expect(element("path")).toBeNull();
    act(() => click("open"));
    act(() => { enter("path", "../private.rs"); enter("line", "15"); });
    expect(element("run")?.getAttribute("aria-disabled")).toBe("true");
    act(() => { enter("path", source.path); enter("line", "0"); });
    expect(element("run")?.getAttribute("aria-disabled")).toBe("true");
    act(() => enter("line", "15"));
    expect(host.run).not.toHaveBeenCalled();

    host.run.mockResolvedValueOnce(outcome);
    await act(async () => click("run"));
    expect(host.run).toHaveBeenCalledExactlyOnceWith(
      { workspaceId: "ws", path: "sample.elf", action: { kind: "debugNativeBreakpoint", revision, source } },
      expect.any(AbortSignal),
    );
    expect(node.textContent).toContain("Breakpoint hit: 0x400009 (src/main.rs:15)");

    host.run.mockResolvedValueOnce({ ...outcome, step: "breakpointLimit", locations: undefined });
    await act(async () => click("run"));
    expect(node.textContent).toContain("Breakpoint not reached within 128 instructions");
    act(() => click("clear"));
    expect(node.textContent).not.toContain("Breakpoint not reached");
    act(() => click("open"));
    expect((element("path") as HTMLInputElement).value).toBe("");
    act(() => { enter("path", source.path); enter("line", "15"); });

    host.run.mockImplementationOnce(() => new Promise(() => {}));
    await act(async () => click("run"));
    const signal = host.run.mock.calls.at(-1)?.[1] as AbortSignal;
    expect(signal.aborted).toBe(false);
    act(() => render("sha256:" + "b".repeat(64)));
    expect(signal.aborted).toBe(true);
    expect(element("path")).toBeNull();
  } finally {
    act(() => root.unmount());
    node.remove();
    vi.unstubAllGlobals();
  }
});
