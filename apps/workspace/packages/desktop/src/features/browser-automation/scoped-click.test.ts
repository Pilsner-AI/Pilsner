import { EventEmitter } from "node:events";
import { describe, expect, it, vi } from "vitest";
import { createScopedBrowserClick } from "./scoped-click.js";

class FixtureDebugger extends EventEmitter {
  attached = false;
  attach = vi.fn(() => { this.attached = true; });
  detach = vi.fn(() => {
    this.attached = false;
    this.emit("detach", {}, "target closed");
  });
  isAttached = () => this.attached;
  sendCommand = vi.fn(async (_method: string, _params?: Record<string, unknown>): Promise<unknown> => {});
}

function fixture() {
  const session = new FixtureDebugger();
  const guest = { debugger: session, isDestroyed: () => false } as unknown as
    Parameters<typeof createScopedBrowserClick>[0];
  let allowed = true;
  const create = () => createScopedBrowserClick(guest, () => allowed);
  return { session, create, revoke: () => { allowed = false; } };
}

function deferred() {
  let resolve!: () => void;
  const promise = new Promise<void>((done) => { resolve = done; });
  return { resolve, promise };
}

describe("desktop browser click session", () => {
  it.each([
    ["alert", true, "accepted"],
    ["confirm", false, "dismissed"],
    ["prompt", false, "dismissed"],
    ["beforeunload", false, "dismissed"],
  ])("answers a %s while its input command still occupies the queue", async (type, accept, action) => {
    const { session, create } = fixture();
    const click = create();
    const unblock = deferred();
    session.sendCommand.mockImplementation(async (method) => {
      if (method === "Input.dispatchMouseEvent") {
        session.emit("message", {}, "Page.javascriptDialogOpening", { type, message: "fixture" });
        await unblock.promise;
      }
      if (method === "Page.handleJavaScriptDialog") unblock.resolve();
    });
    try {
      const outcome = await click.captureDialogs(() => click.sendDebugCommand("Input.dispatchMouseEvent"));
      expect(session.sendCommand.mock.calls).toEqual([
        ["Page.enable"],
        ["Runtime.evaluate", expect.objectContaining({ expression: expect.any(String) })],
        ["Input.dispatchMouseEvent", undefined],
        ["Page.handleJavaScriptDialog", { accept }],
      ]);
      expect(outcome.dialogs).toEqual([expect.objectContaining({ type, message: "fixture", action })]);
    } finally {
      click.close();
    }
    expect(session.detach).toHaveBeenCalledTimes(1);
    expect(session.listenerCount("message")).toBe(0);
    expect(session.listenerCount("detach")).toBe(0);
  });

  it("restores the prompt after the click and accepts no caller-supplied script", async () => {
    const { session, create } = fixture();
    const click = create();
    session.sendCommand.mockImplementation(async (method) => {
      if (method === "Runtime.evaluate") return { result: { objectId: "fixture-cleanup" } };
      if (method === "Runtime.callFunctionOn") {
        return { result: { value: [["prompt text", "default text"]] } };
      }
    });
    try {
      await expect(click.sendDebugCommand("Runtime.evaluate", { expression: "forbidden" }))
        .rejects.toThrow("unavailable");
      const outcome = await click.captureDialogs(() => click.sendDebugCommand("Input.dispatchMouseEvent"));
      expect(outcome.dialogs).toEqual([expect.objectContaining({
        type: "prompt", action: "dismissed", message: "prompt text", defaultValue: "default text",
      })]);
      expect(session.sendCommand).toHaveBeenCalledWith("Runtime.callFunctionOn", expect.objectContaining({
        objectId: "fixture-cleanup", returnByValue: true,
      }));
    } finally {
      click.close();
    }
  });

  it("serializes dispatch and checks authority when a queued command reaches the debugger", async () => {
    const { session, create, revoke } = fixture();
    const click = create();
    const entered = deferred();
    const unblock = deferred();
    session.sendCommand.mockImplementation(async (method) => {
      if (method === "Input.dispatchMouseEvent") {
        entered.resolve();
        await unblock.promise;
      }
    });
    try {
      const first = click.sendDebugCommand("Input.dispatchMouseEvent", { type: "mouseMoved" });
      await entered.promise;
      const later = expect(click.sendDebugCommand("Input.dispatchMouseEvent", {
        type: "mousePressed",
      })).rejects.toThrow("selection changed");
      revoke();
      unblock.resolve();
      await first;
      await later;
      expect(session.sendCommand.mock.calls.map(([method]) => method)).toEqual([
        "Page.enable", "Runtime.evaluate", "Input.dispatchMouseEvent",
      ]);
    } finally {
      click.close();
    }
  });

  it("leaves a preexisting debugger alone and recovers after external detachment", async () => {
    const { session, create } = fixture();
    session.attached = true;
    const refused = create();
    await expect(refused.sendDebugCommand("Input.dispatchMouseEvent")).rejects.toThrow("debugger is busy");
    refused.close();
    expect(session.detach).not.toHaveBeenCalled();
    session.attached = false;

    const click = create();
    const entered = deferred();
    session.sendCommand.mockImplementation(async (method) => {
      if (method === "Input.dispatchMouseEvent") {
        entered.resolve();
        await new Promise<void>(() => {});
      }
    });
    const interrupted = expect(click.sendDebugCommand("Input.dispatchMouseEvent")).rejects.toThrow("debugger detached");
    await entered.promise;
    session.detach();
    await interrupted;
    // If someone else attached after the detach notification, this click does not own that debugger.
    session.attached = true;
    click.close();
    expect(session.detach).toHaveBeenCalledTimes(1);
    session.attached = false;
    session.sendCommand.mockImplementation(async () => {});
    const next = create();
    try {
      await expect(next.sendDebugCommand("Input.dispatchMouseEvent")).resolves.toBeUndefined();
    } finally {
      next.close();
    }
  });
});
