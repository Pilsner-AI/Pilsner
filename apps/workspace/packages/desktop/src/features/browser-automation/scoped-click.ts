import type { WebContents } from "electron";
import type { BrowserAutomationDialogEvent } from "@getpaseo/protocol/browser-automation/rpc-schemas";
import { CdpSessionQueue } from "./cdp-session-queue.js";
import {
  dialogAcceptValue,
  handledDialogEvent,
  MAX_DIALOGS_PER_COMMAND,
} from "./dialog-handling.js";

// Only the main world of the selected guest can intercept the page's unsupported
// synchronous prompt(). Return cleanup as a debugger object rather than a page global.
const installPrompt = `(() => {
  const original = Object.getOwnPropertyDescriptor(window, "prompt");
  if (!original?.configurable || typeof original.value !== "function") return null;
  const prompts = [];
  const replacement = (message = "", defaultValue = "") => {
    if (prompts.length < ${MAX_DIALOGS_PER_COMMAND}) {
      prompts.push([String(message).slice(0, 1024), String(defaultValue).slice(0, 1024)]);
    }
    return null;
  };
  Object.defineProperty(window, "prompt", { ...original, value: replacement });
  const restore = () => {
    if (Object.getOwnPropertyDescriptor(window, "prompt")?.value === replacement) {
      Object.defineProperty(window, "prompt", original);
    }
  };
  // A detached debugger cannot call cleanup. Restore independently in that case.
  const timer = setTimeout(restore, 5000);
  return () => {
    clearTimeout(timer);
    restore();
    return prompts;
  };
})()`;
const promptObjectGroup = "pilsner-scoped-click-prompt";

type ClickGuest = Pick<WebContents, "debugger" | "isDestroyed">;
const queues = new WeakMap<ClickGuest, CdpSessionQueue>();
const INPUT_TIMEOUT_MS = 5000;

function getQueue(guest: ClickGuest): CdpSessionQueue {
  const existing = queues.get(guest);
  if (existing) return existing;
  const queue = new CdpSessionQueue();
  queues.set(guest, queue);
  return queue;
}

export function createScopedBrowserClick(guest: ClickGuest, authorize: () => boolean) {
  const queue = getQueue(guest);
  const debuggerSession = guest.debugger;
  let attached = false;
  let closed = false;
  let dispatching = false;
  let promptObject: string | undefined;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let cancel: ((error: Error) => void) | undefined;
  let interrupted: Promise<never> | undefined;
  let dialogFailure: Error | undefined;
  const dialogs: BrowserAutomationDialogEvent[] = [];
  const pendingDialogs = new Set<Promise<void>>();

  function invalidate(error: Error) {
    closed = true;
    clearTimeout(timer);
    cancel?.(error);
  }

  function onDetach() {
    attached = false;
    invalidate(new Error("The browser debugger detached."));
  }

  async function finishPrompt() {
    const objectId = promptObject;
    promptObject = undefined;
    if (!objectId || !attached || guest.isDestroyed() || !debuggerSession.isAttached()) return;
    try {
      const response = await Promise.race([
        debuggerSession.sendCommand("Runtime.callFunctionOn", {
          objectId, functionDeclaration: "function () { return this(); }", returnByValue: true,
        }),
        interrupted!,
      ]) as { result?: { value?: unknown } };
      const entries = response.result?.value;
      if (Array.isArray(entries) && !closed && authorize()) {
        for (const entry of entries.slice(0, MAX_DIALOGS_PER_COMMAND - dialogs.length)) {
          if (Array.isArray(entry) && typeof entry[0] === "string" && typeof entry[1] === "string") {
            dialogs.push(handledDialogEvent({
              type: "prompt", message: entry[0].slice(0, 1024), defaultPrompt: entry[1].slice(0, 1024),
            }));
          }
        }
      }
    } catch {
      // A navigation or detach may have already destroyed the old document.
    } finally {
      void debuggerSession.sendCommand("Runtime.releaseObjectGroup", { objectGroup: promptObjectGroup })
        .catch(() => {});
    }
  }

  function close() {
    invalidate(new Error("The browser click ended."));
    debuggerSession.removeListener("message", onMessage);
    debuggerSession.removeListener("detach", onDetach);
    if (attached && !guest.isDestroyed() && debuggerSession.isAttached()) debuggerSession.detach();
    attached = false;
  }

  function assertCurrent() {
    if (closed || guest.isDestroyed() || !authorize()) {
      throw new Error("The browser selection changed.");
    }
  }

  function onMessage(_event: unknown, method: string, params: Record<string, unknown>, sessionId?: string) {
    if (method !== "Page.javascriptDialogOpening" || sessionId || !dispatching || !attached ||
        closed || guest.isDestroyed() || !authorize()) return;
    const dialog = handledDialogEvent(params ?? {});
    // The input command can be blocked on the dialog, so its response must bypass the queue.
    const response = debuggerSession.sendCommand("Page.handleJavaScriptDialog", {
      accept: dialogAcceptValue(dialog.type),
    }).then(() => {
      if (dialogs.length < MAX_DIALOGS_PER_COMMAND) dialogs.push(dialog);
    }).catch(() => {
      dialogFailure = new Error("The browser dialog could not be handled.");
      invalidate(dialogFailure);
    }).finally(() => pendingDialogs.delete(response));
    pendingDialogs.add(response);
  }

  async function sendDebugCommand(method: string, params?: Record<string, unknown>) {
    if (method !== "Emulation.setFocusEmulationEnabled" && method !== "Input.dispatchMouseEvent") {
      throw new Error("This browser debugger command is unavailable.");
    }
    return queue.run(async () => {
      assertCurrent();
      if (!attached) {
        if (debuggerSession.isAttached()) throw new Error("The browser debugger is busy.");
        debuggerSession.attach("1.3");
        attached = true;
        debuggerSession.on("message", onMessage);
        debuggerSession.on("detach", onDetach);
        interrupted = new Promise<never>((_resolve, reject) => { cancel = reject; });
        timer = setTimeout(() => {
          invalidate(new Error("The browser input timed out."));
        }, INPUT_TIMEOUT_MS);
        try {
          await Promise.race([debuggerSession.sendCommand("Page.enable"), interrupted]);
        } catch (error) {
          close();
          throw error;
        }
      }
      assertCurrent();
      if (method === "Input.dispatchMouseEvent" && !dispatching) {
        const response = await Promise.race([
          debuggerSession.sendCommand("Runtime.evaluate", {
            expression: installPrompt, objectGroup: promptObjectGroup,
          }),
          interrupted!,
        ]) as { result?: { objectId?: string } } | undefined;
        promptObject = response?.result?.objectId;
        assertCurrent();
        dispatching = true;
      }
      return Promise.race([debuggerSession.sendCommand(method, params), interrupted!]);
    });
  }

  return {
    sendDebugCommand,
    async captureDialogs<T>(task: () => Promise<T>) {
      try {
        const result = await task();
        if (pendingDialogs.size) await Promise.race([Promise.all(pendingDialogs), interrupted!]);
        if (dialogFailure) throw dialogFailure;
        return { result, dialogs };
      } finally {
        await finishPrompt();
      }
    },
    close,
  };
}
