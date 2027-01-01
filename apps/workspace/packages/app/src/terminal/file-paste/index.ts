import { checkUploadBytes, requireFileUploadMimeType, uploadByteLimit } from "@getpaseo/protocol/file-upload-types";
import { prepareTerminalPath } from "../drop/terminal-path";

/** File bytes from a paste or drop gesture, before they become a file on the host. */
export interface TerminalFile {
  fileName: string;
  mimeType: string;
  bytes: Uint8Array;
}

/** A file over the upload limit; the pane words it for the user. */
export class TerminalFileTooLargeError extends Error {
  constructor(readonly fileName: string, readonly rejectedByHost = false) {
    super(`${fileName} exceeds the upload limit`);
  }
}

/** The exact host and terminal captured when the user dropped or pasted the file. */
export interface TerminalFilePasteTarget {
  destination: { host: string; terminal: string };
  isCurrent(): boolean;
  isConnected?(): boolean;
  upload(
    file: TerminalFile,
    input: {
      signal: AbortSignal;
      onProgress(sent: number, total: number): void;
    },
  ): Promise<string>;
  /** Returns false if the stream is not ready; never queues input for another attachment. */
  paste(text: string): Promise<boolean>;
}

export type TerminalFilePasteFailure =
  | "read"
  | "size"
  | "hostSize"
  | "upload"
  | "input"
  | "notReady"
  | "disconnected"
  | "path"
  | "full";
export type TerminalFilePasteStatus =
  | { stage: "queued" | "reading" | "confirming" | "sending" | "complete" | "canceled" }
  | { stage: "uploading"; sent: number; total: number }
  | { stage: "failed"; reason: TerminalFilePasteFailure; retryable: boolean };

export interface TerminalFilePasteRow {
  id: number;
  fileName: string | null;
  destination: TerminalFilePasteTarget["destination"];
  status: TerminalFilePasteStatus;
}

type Source =
  | { kind: "upload"; read: () => Promise<TerminalFile | null> }
  | { kind: "local"; path: string };

interface Job {
  id: number;
  controller: AbortController;
  target: TerminalFilePasteTarget;
  source: Source;
}

const MAX_PENDING = 8;
const MAX_HISTORY = 8;

function raceAbort<T>(promise: Promise<T>, signal: AbortSignal): Promise<T | undefined> {
  if (signal.aborted) return Promise.resolve(undefined);
  return new Promise((resolve, reject) => {
    const cancel = () => resolve(undefined);
    signal.addEventListener("abort", cancel, { once: true });
    void promise.then(resolve, reject).finally(() => signal.removeEventListener("abort", cancel));
  });
}

/** One file at a time in gesture order; unrelated terminal typing stays live. */
export class TerminalFilePasteQueue {
  private nextId = 0;
  private tail = Promise.resolve();
  private rows: TerminalFilePasteRow[] = [];
  private pending = new Map<number, Job>();
  private listeners = new Set<() => void>();
  // Retain bytes only for the newest retryable failure, and only while its target is current.
  private retryable: { id: number; file: TerminalFile; target: TerminalFilePasteTarget } | null =
    null;

  getSnapshot = (): readonly TerminalFilePasteRow[] => this.rows;

  subscribe = (listener: () => void) => {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  };

  add(
    read: (() => Promise<TerminalFile | null>) | Promise<TerminalFile | null>,
    target: TerminalFilePasteTarget,
    fileName: string | null = null,
  ): boolean {
    if (typeof read === "function") {
      return this.enqueue({ kind: "upload", read }, target, fileName);
    }
    // Clipboard readers may settle while another job is ahead of them.
    const handled = read.then(
      (file) => ({ file }),
      (error: unknown) => ({ error }),
    );
    return this.enqueue(
      {
        kind: "upload",
        read: async () => {
          const result = await handled;
          if ("error" in result) throw result.error;
          return result.file;
        },
      },
      target,
      fileName,
    );
  }

  addPath(path: string, target: TerminalFilePasteTarget, fileName: string): boolean {
    return this.enqueue({ kind: "local", path }, target, fileName);
  }

  retry(id: number): boolean {
    const retry = this.retryable;
    if (
      !retry ||
      retry.id !== id ||
      !retry.target.isCurrent() ||
      this.pending.size >= MAX_PENDING
    ) {
      return false;
    }
    this.retryable = null;
    this.enqueue(
      { kind: "upload", read: async () => retry.file },
      retry.target,
      retry.file.fileName,
      id,
    );
    return true;
  }

  /** Interrupts work that has not started sending terminal input. */
  cancel(id?: number, invalidated = false): boolean {
    let canceled = false;
    for (const [jobId, job] of this.pending) {
      if (
        (id !== undefined && id !== jobId) ||
        this.rows.find((row) => row.id === jobId)?.status.stage === "sending"
      )
        continue;
      canceled = true;
      this.pending.delete(jobId);
      job.controller.abort();
      this.update(jobId, invalidated && job.target.isConnected?.() === false
        ? { stage: "failed", reason: "disconnected", retryable: false }
        : { stage: "canceled" });
    }
    return canceled;
  }

  invalidate(): void {
    this.cancel(undefined, true);
    this.forgetRetry();
  }

  dismiss(id: number): void {
    if (this.pending.has(id)) return;
    if (this.retryable?.id === id) this.retryable = null;
    this.rows = this.rows.filter((row) => row.id !== id);
    this.emit();
  }

  private forgetRetry() {
    if (!this.retryable) return;
    const { id } = this.retryable;
    this.retryable = null;
    this.update(id, { stage: "failed", reason: "upload", retryable: false });
  }

  private enqueue(
    source: Source,
    target: TerminalFilePasteTarget,
    fileName: string | null,
    id = ++this.nextId,
  ) {
    if (!target.isCurrent()) return false;
    if (this.pending.size >= MAX_PENDING) {
      this.rows = [
        ...this.rows,
        {
          id,
          fileName,
          destination: target.destination,
          status: { stage: "failed", reason: "full", retryable: false },
        },
      ];
      this.emit();
      return false;
    }
    const job = { id, controller: new AbortController(), target, source };
    this.pending.set(id, job);
    this.rows = this.rows.filter((row) => row.id !== id);
    this.rows = [
      ...this.rows,
      { id, fileName, destination: target.destination, status: { stage: "queued" } },
    ];
    this.emit();
    this.tail = this.tail.then(() => this.run(job));
    return true;
  }

  private async run({ id, controller, target, source }: Job) {
    const { signal } = controller;
    const current = () => !signal.aborted && target.isCurrent();
    let outcome: TerminalFilePasteStatus = { stage: "canceled" };
    let file: TerminalFile | null = null;
    let reason: TerminalFilePasteFailure = "read";
    try {
      if (!current()) return;
      let path: string;
      if (source.kind === "local") {
        path = source.path;
      } else {
        this.update(id, { stage: "reading" });
        const result = await raceAbort(source.read(), signal);
        if (!current()) return;
        if (!result) {
          this.pending.delete(id);
          this.dismiss(id); // A clipboard gesture that contained only text.
          return;
        }
        file = { ...result, mimeType: requireFileUploadMimeType(result.fileName, result.mimeType) };
        if (file.bytes.byteLength > uploadByteLimit(file.mimeType)) {
          throw new TerminalFileTooLargeError(file.fileName);
        }
        checkUploadBytes(file.mimeType, file.bytes);
        reason = "upload";
        this.update(
          id,
          { stage: "uploading", sent: 0, total: file.bytes.byteLength },
          file.fileName,
        );
        const uploaded = await raceAbort(
          target.upload(
            { ...file, fileName: toShellSafeFileName(file.fileName) },
            {
              signal,
              onProgress: (sent, total) => {
                if (current())
                  this.update(
                    id,
                    sent >= total ? { stage: "confirming" } : { stage: "uploading", sent, total },
                  );
              },
            },
          ),
          signal,
        );
        if (!current()) return;
        if (!uploaded) throw new Error("Missing uploaded path");
        path = uploaded;
      }
      if (!current()) return;
      const prepared = prepareTerminalPath(path);
      if (prepared === null) {
        outcome = { stage: "failed", reason: "path", retryable: false };
        return;
      }
      // Once past this boundary the send may have reached the terminal, even if it throws.
      reason = "input";
      this.update(id, { stage: "sending" });
      outcome = (await target.paste(`${prepared} `))
        ? { stage: "complete" }
        : { stage: "failed", reason: "notReady", retryable: false };
    } catch (error) {
      if (current() || reason === "input") {
        if (error instanceof TerminalFileTooLargeError) {
          this.update(id, { stage: "reading" }, error.fileName);
          reason = error.rejectedByHost ? "hostSize" : "size";
        }
        const retryable = reason === "upload" && file !== null && current();
        if (retryable && file) {
          this.forgetRetry();
          this.retryable = { id, target, file };
        }
        outcome = { stage: "failed", reason, retryable };
      }
    } finally {
      if (this.pending.delete(id)) {
        if (outcome.stage === "canceled" && target.isConnected?.() === false) {
          outcome = { stage: "failed", reason: "disconnected", retryable: false };
        }
        this.update(id, outcome);
      }
    }
  }

  private update(id: number, status: TerminalFilePasteStatus, fileName?: string) {
    this.rows = this.rows.map((entry) =>
      entry.id === id ? { ...entry, status, fileName: fileName ?? entry.fileName } : entry,
    );
    this.emit();
  }

  private emit() {
    const finished = this.rows.filter((row) => !this.pending.has(row.id));
    if (finished.length > MAX_HISTORY) {
      const remove = new Set(finished.slice(0, -MAX_HISTORY).map((row) => row.id));
      if (this.retryable && remove.has(this.retryable.id)) this.retryable = null;
      this.rows = this.rows.filter((row) => !remove.has(row.id));
    }
    for (const listener of this.listeners) listener();
  }
}

// The host path is pasted into a shell or TUI; keep its last segment unquotable.
function toShellSafeFileName(fileName: string): string {
  return fileName.replace(/[^\w.-]/g, "_");
}

export async function readTerminalFile(file: File): Promise<TerminalFile> {
  const mimeType = requireFileUploadMimeType(file.name, file.type);
  if (file.size > uploadByteLimit(mimeType)) throw new TerminalFileTooLargeError(file.name);
  return {
    fileName: file.name,
    mimeType,
    bytes: new Uint8Array(await file.arrayBuffer()),
  };
}

export function terminalFileFromBase64(input: {
  fileName: string;
  mimeType: string;
  data: string;
}): TerminalFile {
  const mimeType = requireFileUploadMimeType(input.fileName, input.mimeType);
  const binary = atob(input.data);
  const bytes = new Uint8Array(binary.length);
  for (let index = 0; index < binary.length; index += 1) {
    bytes[index] = binary.charCodeAt(index);
  }
  return { fileName: input.fileName, mimeType, bytes };
}

/** File extension for a clipboard image, which arrives as bytes with only a MIME type. */
export function imageExtension(mimeType: string): string {
  const subtype = mimeType.split("/")[1]?.split(/[+;]/)[0] ?? "";
  if (subtype === "jpeg") {
    return "jpg";
  }
  return subtype || "png";
}
