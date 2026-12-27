// Pilsner: use the selected host home and keep Desktop IPC in managed storage.
import { randomUUID } from "node:crypto";
import { constants } from "node:fs";
import { lstat, mkdir, open, readdir, rename, rm, writeFile } from "node:fs/promises";
import { homedir } from "node:os";
import path from "node:path";

const ATTACHMENTS_DIRNAME = "desktop-attachments";
const ATTACHMENT_ID_PATTERN = /^[A-Za-z0-9_-]{1,160}$/;
const EXTENSION_PATTERN = /^\.[A-Za-z0-9]{1,16}$/;
const DEFAULT_WINDOW_ID = 0;
const MAX_BYTES = 50 * 1024 * 1024;
const MAX_BASE64_CHARS = Math.ceil(MAX_BYTES / 3) * 4;

export interface AttachmentFileResult {
  path: string;
  byteSize: number;
}

interface WindowAttachmentState {
  /**
   * Last complete set of referenced attachment IDs reported by this window.
   * `null` means the window is open or reloading and has not reported yet, so
   * pruning must wait rather than deleting attachments that window still needs.
   */
  reportedIds: Set<string> | null;
  /**
   * Monotonic sequence incremented on every read/write touch by this window.
   * A queued GC report captures the sequence when it arrives so later reads or
   * writes that occur while it waits behind another sweep are never cleared.
   */
  touchSeq: number;
  /**
   * Attachment IDs written or read by this window since its last report, mapped
   * to the `touchSeq` of the most recent touch.
   */
  touchedAt: Map<string, number>;
}

export interface DesktopAttachmentManager {
  registerWindow(windowId: number): void;
  windowLoading(windowId: number): void;
  unregisterWindow(windowId: number): void;
  writeAttachmentBase64(
    input: { attachmentId?: unknown; base64?: unknown; extension?: unknown },
    windowId?: number,
  ): Promise<AttachmentFileResult>;
  writeAttachmentBytes(
    input: { attachmentId?: unknown; bytes?: unknown; extension?: unknown },
    windowId?: number,
  ): Promise<AttachmentFileResult>;
  copyAttachmentFileToManagedStorage(
    input: { attachmentId?: unknown; sourcePath?: unknown; extension?: unknown },
    windowId?: number,
  ): Promise<AttachmentFileResult>;
  findManagedAttachmentFile(
    input: { attachmentId?: unknown; extension?: unknown; path?: unknown },
    windowId?: number,
  ): Promise<AttachmentFileResult | null>;
  readManagedFileBase64(input: { path?: unknown }, windowId?: number): Promise<string>;
  deleteManagedAttachmentFile(input: { path?: unknown }, windowId?: number): Promise<boolean>;
  garbageCollectManagedAttachmentFiles(
    input: { referencedIds?: unknown },
    windowId?: number,
  ): Promise<number>;
}

function normalizeAttachmentId(value: unknown): string {
  if (typeof value !== "string") {
    throw new Error("Attachment id is required.");
  }
  const normalized = value.trim();
  if (!ATTACHMENT_ID_PATTERN.test(normalized)) {
    throw new Error(`Invalid attachment id: ${value}`);
  }
  return normalized;
}

function normalizeExtension(value: unknown): string {
  if (value == null || value === "") {
    return ".bin";
  }
  if (typeof value !== "string") {
    throw new Error("Attachment extension must be a string.");
  }
  const normalized = value.trim().toLowerCase();
  const extension = normalized.startsWith(".") ? normalized : `.${normalized}`;
  if (!EXTENSION_PATTERN.test(extension)) {
    throw new Error(`Invalid attachment extension: ${value}`);
  }
  return extension;
}

function parseAttachmentIdFromPath(filePath: string): string | null {
  const stem = path.parse(filePath).name;
  return ATTACHMENT_ID_PATTERN.test(stem) ? stem : null;
}

function normalizeBytes(value: unknown): Uint8Array {
  if (value instanceof Uint8Array) {
    return value;
  }
  if (value instanceof ArrayBuffer) {
    return new Uint8Array(value);
  }
  if (Array.isArray(value) && value.length <= MAX_BYTES) {
    return Uint8Array.from(value);
  }
  throw new Error("Attachment byte payload is required.");
}

function parseReferencedIds(value: unknown): Set<string> {
  if (!Array.isArray(value)) {
    return new Set();
  }
  return new Set(
    value
      .filter((entry): entry is string => typeof entry === "string")
      .map((entry) => entry.trim())
      .filter((entry) => ATTACHMENT_ID_PATTERN.test(entry)),
  );
}

/**
 * Owns `~/.paseo/desktop-attachments/` across all Electron renderer windows.
 * Each window reports only what lives in its own renderer memory; pruning deletes
 * a file only when every live window has reported and none reference or touched it.
 */
export function createDesktopAttachmentManager(home?: string): DesktopAttachmentManager {
  const windows = new Map<number, WindowAttachmentState>();
  const inFlightWriteCounts = new Map<string, number>();
  const pendingDeletes = new Map<string, Promise<void>>();
  let gcTail: Promise<void> = Promise.resolve();

  const attachmentsDirPath = () =>
    path.resolve(home ?? (process.env.PASEO_HOME?.trim() || path.join(homedir(), ".paseo")), ATTACHMENTS_DIRNAME);

  async function ensureAttachmentsDir(): Promise<string> {
    const dir = attachmentsDirPath();
    await mkdir(dir, { recursive: true, mode: 0o700 });
    if (!(await lstat(dir)).isDirectory()) throw new Error("Attachment storage must be a directory.");
    return dir;
  }

  function resolveManagedAttachmentPath(input: unknown): string {
    if (typeof input !== "string" || input.length > 4096 || !path.isAbsolute(input)) {
      throw new Error("Attachment path is required.");
    }
    const resolved = path.resolve(input);
    const { dir, name, ext } = path.parse(resolved);
    if (dir !== attachmentsDirPath() || !ATTACHMENT_ID_PATTERN.test(name) || !EXTENSION_PATTERN.test(ext)) {
      throw new Error("Attachment path must stay within desktop-managed storage.");
    }
    return resolved;
  }

  async function readBytes(file: string) {
    const info = await lstat(file);
    if (!info.isFile() || info.size > MAX_BYTES) throw new Error("Invalid managed attachment file.");
    const handle = await open(file, constants.O_RDONLY | (constants.O_NOFOLLOW ?? 0));
    try {
      const current = await handle.stat();
      if (!current.isFile() || current.size > MAX_BYTES) throw new Error("Invalid managed attachment file.");
      const bytes = Buffer.alloc(current.size);
      let offset = 0;
      while (offset < bytes.length) {
        const { bytesRead } = await handle.read(bytes, offset, bytes.length - offset, offset);
        if (bytesRead === 0) break;
        offset += bytesRead;
      }
      return bytes.subarray(0, offset);
    } finally {
      await handle.close();
    }
  }

  async function writeBytes(file: string, bytes: Uint8Array): Promise<AttachmentFileResult> {
    if (bytes.byteLength > MAX_BYTES) throw new Error("Attachment exceeds 50 MiB.");
    const temp = path.join(path.dirname(file), `.write-${randomUUID()}`);
    try {
      await writeFile(temp, bytes, { flag: "wx", mode: 0o600 });
      await rename(temp, file);
      return { path: file, byteSize: bytes.byteLength };
    } finally {
      await rm(temp, { force: true });
    }
  }

  function getOrCreateWindow(windowId: number): WindowAttachmentState {
    let state = windows.get(windowId);
    if (!state) {
      state = { reportedIds: null, touchSeq: 0, touchedAt: new Map() };
      windows.set(windowId, state);
    }
    return state;
  }

  function touchWindowAttachment(windowId: number, attachmentId: string): void {
    const state = home ? windows.get(windowId) : getOrCreateWindow(windowId);
    if (!state) return;
    state.touchSeq += 1;
    state.touchedAt.set(attachmentId, state.touchSeq);
  }

  async function withInFlightWrite<T>(
    windowId: number,
    attachmentId: string,
    write: () => Promise<T>,
  ): Promise<T> {
    touchWindowAttachment(windowId, attachmentId);
    inFlightWriteCounts.set(attachmentId, (inFlightWriteCounts.get(attachmentId) ?? 0) + 1);
    try {
      const deleting = pendingDeletes.get(attachmentId);
      if (deleting) {
        await deleting.catch(() => undefined);
      }
      return await write();
    } finally {
      const nextCount = (inFlightWriteCounts.get(attachmentId) ?? 1) - 1;
      if (nextCount <= 0) {
        inFlightWriteCounts.delete(attachmentId);
      } else {
        inFlightWriteCounts.set(attachmentId, nextCount);
      }
    }
  }

  function collectProtectedIds(): Set<string> {
    const protectedIds = new Set<string>();
    for (const state of windows.values()) {
      if (state.reportedIds) {
        for (const id of state.reportedIds) {
          protectedIds.add(id);
        }
      }
      for (const id of state.touchedAt.keys()) {
        protectedIds.add(id);
      }
    }
    for (const id of inFlightWriteCounts.keys()) {
      protectedIds.add(id);
    }
    return protectedIds;
  }

  function hasUnreportedWindow(): boolean {
    for (const state of windows.values()) {
      if (state.reportedIds === null) {
        return true;
      }
    }
    return false;
  }

  return {
    registerWindow(windowId) {
      getOrCreateWindow(windowId);
    },

    windowLoading(windowId) {
      const state = getOrCreateWindow(windowId);
      state.reportedIds = null;
    },

    unregisterWindow(windowId) {
      windows.delete(windowId);
    },

    async writeAttachmentBase64(input, windowId = DEFAULT_WINDOW_ID) {
      const base64 = typeof input.base64 === "string" ? input.base64.trim() : "";
      if (base64.length === 0 || base64.length > MAX_BASE64_CHARS ||
          base64.length % 4 !== 0 || !/^[A-Za-z0-9+/]+={0,2}$/.test(base64)) {
        throw new Error("Attachment base64 payload is required.");
      }
      const attachmentId = normalizeAttachmentId(input.attachmentId);
      const extension = normalizeExtension(input.extension);

      return await withInFlightWrite(windowId, attachmentId, async () => {
        const dirPath = await ensureAttachmentsDir();
        const targetPath = path.join(dirPath, `${attachmentId}${extension}`);
        return writeBytes(targetPath, Buffer.from(base64, "base64"));
      });
    },

    async writeAttachmentBytes(input, windowId = DEFAULT_WINDOW_ID) {
      const bytes = normalizeBytes(input.bytes);
      const attachmentId = normalizeAttachmentId(input.attachmentId);
      const extension = normalizeExtension(input.extension);

      return await withInFlightWrite(windowId, attachmentId, async () => {
        const dirPath = await ensureAttachmentsDir();
        const targetPath = path.join(dirPath, `${attachmentId}${extension}`);
        return writeBytes(targetPath, bytes);
      });
    },

    async copyAttachmentFileToManagedStorage(input, windowId = DEFAULT_WINDOW_ID) {
      if (typeof input.sourcePath !== "string" || input.sourcePath.trim().length === 0) {
        throw new Error("Attachment source path is required.");
      }
      const sourcePath = home ? resolveManagedAttachmentPath(input.sourcePath) : path.resolve(input.sourcePath.trim());
      const sourceId = home && parseAttachmentIdFromPath(sourcePath);
      if (sourceId) touchWindowAttachment(windowId, sourceId);
      const attachmentId = normalizeAttachmentId(input.attachmentId);
      const extension = normalizeExtension(input.extension);

      return await withInFlightWrite(windowId, attachmentId, async () => {
        const dirPath = await ensureAttachmentsDir();
        const targetPath = path.join(dirPath, `${attachmentId}${extension}`);
        const bytes = await readBytes(sourcePath);
        return sourcePath === targetPath ? { path: targetPath, byteSize: bytes.length } : writeBytes(targetPath, bytes);
      });
    },

    async readManagedFileBase64(input, windowId = DEFAULT_WINDOW_ID) {
      const filePath = resolveManagedAttachmentPath(input.path);
      await ensureAttachmentsDir();
      const attachmentId = parseAttachmentIdFromPath(filePath);
      if (attachmentId) {
        touchWindowAttachment(windowId, attachmentId);
      }
      const bytes = await readBytes(filePath);
      return bytes.toString("base64");
    },

    async findManagedAttachmentFile(input, windowId = DEFAULT_WINDOW_ID) {
      let targetPath: string;
      let attachmentId: string | null;
      if (typeof input.path === "string" && input.path.trim().length > 0) {
        targetPath = resolveManagedAttachmentPath(input.path);
        attachmentId = parseAttachmentIdFromPath(targetPath);
      } else {
        const normalizedId = normalizeAttachmentId(input.attachmentId);
        const extension = normalizeExtension(input.extension);
        targetPath = path.join(attachmentsDirPath(), `${normalizedId}${extension}`);
        attachmentId = normalizedId;
      }
      try {
        await ensureAttachmentsDir();
        const fileInfo = await lstat(targetPath);
        if (!fileInfo.isFile() || fileInfo.size > MAX_BYTES) {
          return null;
        }
        if (attachmentId) {
          touchWindowAttachment(windowId, attachmentId);
        }
        return {
          path: targetPath,
          byteSize: fileInfo.size,
        };
      } catch (error) {
        if ((error as NodeJS.ErrnoException | null)?.code === "ENOENT") {
          return null;
        }
        throw error;
      }
    },

    async deleteManagedAttachmentFile(input, windowId = DEFAULT_WINDOW_ID) {
      const filePath = resolveManagedAttachmentPath(input.path);
      await ensureAttachmentsDir();
      const attachmentId = parseAttachmentIdFromPath(filePath);
      const windowState = windows.get(windowId);
      if (attachmentId && windowState) {
        windowState.touchedAt.delete(attachmentId);
        windowState.reportedIds?.delete(attachmentId);
      }
      await rm(filePath, { force: true });
      return true;
    },

    async garbageCollectManagedAttachmentFiles(input, windowId = DEFAULT_WINDOW_ID) {
      if (!Array.isArray(input.referencedIds) || input.referencedIds.length > 50_000 ||
          input.referencedIds.some(id => typeof id !== "string" || !ATTACHMENT_ID_PATTERN.test(id))) {
        throw new Error("Invalid attachment references.");
      }
      const referencedIds = parseReferencedIds(input.referencedIds);
      const windowState = getOrCreateWindow(windowId);
      const snapshotTouchSeq = windowState.touchSeq;
      const previous = gcTail;
      let deletedCount = 0;

      const current = (async () => {
        await previous;
        if (windows.get(windowId) !== windowState) {
          return;
        }
        windowState.reportedIds = referencedIds;
        for (const [id, touchedSeq] of windowState.touchedAt) {
          if (touchedSeq <= snapshotTouchSeq && !inFlightWriteCounts.has(id)) {
            windowState.touchedAt.delete(id);
          }
        }

        if (hasUnreportedWindow()) {
          return;
        }

        const dirPath = await ensureAttachmentsDir();
        const entries = await readdir(dirPath, { withFileTypes: true });
        // Re-check after async readdir in case another window opened, reloaded, or wrote.
        if (hasUnreportedWindow()) {
          return;
        }
        const protectedIds = collectProtectedIds();
        const toDelete = entries.filter(
          (entry) => entry.isFile() && parseAttachmentIdFromPath(entry.name) !== null &&
            EXTENSION_PATTERN.test(path.extname(entry.name)) && !protectedIds.has(path.parse(entry.name).name),
        );

        await Promise.all(
          toDelete.map((entry) => {
            const id = path.parse(entry.name).name;
            const deletion = rm(path.join(dirPath, entry.name), { force: true }).finally(() => {
              if (pendingDeletes.get(id) === deletion) {
                pendingDeletes.delete(id);
              }
            });
            pendingDeletes.set(id, deletion);
            return deletion;
          }),
        );
        deletedCount = toDelete.length;
      })();

      gcTail = current.catch(() => undefined);
      await current;
      return deletedCount;
    },
  };
}

const defaultDesktopAttachmentManager = createDesktopAttachmentManager();

export function writeAttachmentBase64(
  input: { attachmentId?: unknown; base64?: unknown; extension?: unknown },
  windowId?: number,
): Promise<AttachmentFileResult> {
  return defaultDesktopAttachmentManager.writeAttachmentBase64(input, windowId);
}

export function writeAttachmentBytes(
  input: { attachmentId?: unknown; bytes?: unknown; extension?: unknown },
  windowId?: number,
): Promise<AttachmentFileResult> {
  return defaultDesktopAttachmentManager.writeAttachmentBytes(input, windowId);
}

export function copyAttachmentFileToManagedStorage(
  input: { attachmentId?: unknown; sourcePath?: unknown; extension?: unknown },
  windowId?: number,
): Promise<AttachmentFileResult> {
  return defaultDesktopAttachmentManager.copyAttachmentFileToManagedStorage(input, windowId);
}

export function readManagedFileBase64(
  input: { path?: unknown },
  windowId?: number,
): Promise<string> {
  return defaultDesktopAttachmentManager.readManagedFileBase64(input, windowId);
}

export function findManagedAttachmentFile(
  input: { attachmentId?: unknown; extension?: unknown; path?: unknown },
  windowId?: number,
): Promise<AttachmentFileResult | null> {
  return defaultDesktopAttachmentManager.findManagedAttachmentFile(input, windowId);
}

export function deleteManagedAttachmentFile(
  input: { path?: unknown },
  windowId?: number,
): Promise<boolean> {
  return defaultDesktopAttachmentManager.deleteManagedAttachmentFile(input, windowId);
}

export function garbageCollectManagedAttachmentFiles(
  input: { referencedIds?: unknown },
  windowId?: number,
): Promise<number> {
  return defaultDesktopAttachmentManager.garbageCollectManagedAttachmentFiles(input, windowId);
}
