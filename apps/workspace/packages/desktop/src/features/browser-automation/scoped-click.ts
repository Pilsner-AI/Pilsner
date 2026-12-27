import type { WebContents } from "electron";
import type { BrowserAutomationDialogEvent } from "@getpaseo/protocol/browser-automation/rpc-schemas";
import { CdpSessionQueue } from "./cdp-session-queue.js";
import {
  dialogAcceptValue,
  handledDialogEvent,
  MAX_DIALOGS_PER_COMMAND,
} from "./dialog-handling.js";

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
      if (method === "Input.dispatchMouseEvent") dispatching = true;
      return Promise.race([debuggerSession.sendCommand(method, params), interrupted!]);
    });
  }

  return {
    sendDebugCommand,
    async captureDialogs<T>(task: () => Promise<T>) {
      const result = await task();
      if (pendingDialogs.size) await Promise.race([Promise.all(pendingDialogs), interrupted!]);
      if (dialogFailure) throw dialogFailure;
      return { result, dialogs };
    },
    close,
  };
}
