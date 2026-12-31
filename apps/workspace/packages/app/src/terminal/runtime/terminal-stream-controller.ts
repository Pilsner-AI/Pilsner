import type { DaemonClient } from "@getpaseo/client/internal/daemon-client";
import type { SubscribeTerminalRequest } from "@getpaseo/protocol/messages";
import type { TerminalOutputData } from "./terminal-emulator-runtime";
import { i18n } from "@/i18n/i18next";

export type TerminalStreamControllerClient = Pick<
  DaemonClient,
  "observeTerminal" | "sendTerminalInput"
>;

export interface TerminalStreamControllerSize {
  rows: number;
  cols: number;
}

export interface TerminalStreamControllerStatus {
  terminalId: string | null;
  isAttaching: boolean;
  error: string | null;
  failure?: "observation" | "exited";
}

export interface TerminalStreamControllerOptions {
  client: TerminalStreamControllerClient;
  getPreferredSize: () => TerminalStreamControllerSize | null;
  onOutput: (input: { terminalId: string; data: TerminalOutputData }) => void;
  onExit?: (terminalId: string) => void;
  onReplay?: (input: {
    terminalId: string;
    replay: import("@getpaseo/client").TerminalReplayEvent;
  }) => void;
  getRestoreOptions?: () => SubscribeTerminalRequest["restore"] | undefined;
  onStatusChange?: (status: TerminalStreamControllerStatus) => void;
}

export class TerminalStreamController {
  private subscription: ReturnType<DaemonClient["observeTerminal"]> | null = null;
  private terminalId: string | null = null;
  private retryTarget: string | null = null;
  private readyForInput = false;
  private disposed = false;

  constructor(private readonly options: TerminalStreamControllerOptions) {}

  canSendInput(terminalId: string): boolean {
    return this.readyForInput && this.terminalId === terminalId && !this.disposed;
  }

  retryObservation(terminalId: string): boolean {
    if (this.disposed || terminalId !== this.retryTarget) return false;
    this.setTerminal({ terminalId });
    return true;
  }

  private receive: Parameters<DaemonClient["observeTerminal"]>[1] = (event) => {
    if (this.disposed || event.terminalId !== this.terminalId) {
      return;
    }
    if (event.type === "replay") {
      this.options.onReplay?.({ terminalId: event.terminalId, replay: event.replay });
      return;
    }
    if (event.type === "output" && event.data.length > 0) {
      this.options.onOutput({ terminalId: event.terminalId, data: event.data });
    }
  };

  setTerminal(input: { terminalId: string | null }): void {
    if (this.disposed || (input.terminalId === this.terminalId && !this.retryTarget)) {
      return;
    }
    const nextTerminalId = input.terminalId;
    this.retryTarget = null;
    this.readyForInput = false;
    this.terminalId = nextTerminalId;
    void this.subscription?.release().catch(console.error);
    this.subscription = null;
    if (!nextTerminalId) {
      this.options.onStatusChange?.({ terminalId: null, isAttaching: false, error: null });
      return;
    }
    this.options.onStatusChange?.({ terminalId: nextTerminalId, isAttaching: true, error: null });
    let subscription: ReturnType<DaemonClient["observeTerminal"]>;
    try {
      const restore = this.options.getRestoreOptions?.();
      const preferredSize = restore?.size ?? this.options.getPreferredSize();
      if (preferredSize)
        this.options.client.sendTerminalInput(nextTerminalId, {
          type: "resize",
          ...preferredSize,
          intent: "claim",
        });
      subscription = this.options.client.observeTerminal(
        nextTerminalId,
        this.receive,
        restore ? { restore } : undefined,
      );
    } catch (error) {
      this.failAttach(nextTerminalId, error);
      return;
    }
    this.subscription = subscription;
    subscription.subscribe({
      snapshot: () => {},
      error: (error) => {
        if (this.subscription === subscription) this.failAttach(nextTerminalId, error);
      },
      update: (message) => {
        if (message.type !== "terminal_stream_exit" || this.subscription !== subscription) return;
        if (message.payload.error)
          this.failAttach(nextTerminalId, new Error(message.payload.error));
        else this.handleTerminalExit({ terminalId: nextTerminalId });
      },
    });
    void subscription.ready
      .then((payload) => {
        if (this.disposed || this.subscription !== subscription) {
          return;
        }
        if (payload.error) {
          this.failAttach(nextTerminalId, new Error(payload.error));
          return;
        }
        this.readyForInput = true;
        this.options.onStatusChange?.({
          terminalId: nextTerminalId,
          isAttaching: false,
          error: null,
        });
        return;
      })
      .catch((error: unknown) => {
        if (this.disposed || this.subscription !== subscription) {
          return;
        }
        this.failAttach(nextTerminalId, error);
      });
  }

  private failAttach(terminalId: string, error: unknown): void {
    this.terminalId = null;
    this.retryTarget = terminalId;
    this.readyForInput = false;
    void this.subscription?.release().catch(console.error);
    this.subscription = null;
    this.options.onStatusChange?.({
      terminalId,
      isAttaching: false,
      failure: "observation",
      error:
        error instanceof Error ? error.message : i18n.t("workspace.terminal.unableToSubscribe"),
    });
  }

  handleTerminalExit(input: { terminalId: string }): void {
    if (this.disposed || input.terminalId !== this.terminalId) {
      return;
    }
    this.readyForInput = false;
    this.options.onExit?.(input.terminalId);
    this.terminalId = null;
    void this.subscription?.release().catch(console.error);
    this.subscription = null;
    this.options.onStatusChange?.({
      terminalId: input.terminalId,
      isAttaching: false,
      error: i18n.t("workspace.terminal.exited"),
      failure: "exited",
    });
  }

  dispose(): void {
    if (this.disposed) {
      return;
    }
    this.disposed = true;
    this.terminalId = null;
    this.retryTarget = null;
    this.readyForInput = false;
    void this.subscription?.release().catch(console.error);
    this.subscription = null;
    this.options.onStatusChange?.({ terminalId: null, isAttaching: false, error: null });
  }
}
