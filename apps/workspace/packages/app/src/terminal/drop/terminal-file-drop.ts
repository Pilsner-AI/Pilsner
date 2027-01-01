import { requireFileUploadMimeType } from "@getpaseo/protocol/file-upload-types";
import { readDesktopFileBytes } from "@/attachments/selected-file";
import type { DroppedItem } from "@/components/file-drop/types";
import type { DesktopHostBridge } from "@/desktop/host";
import { readTerminalFile, type TerminalFile } from "../file-paste";

function getLegacyFilePath(file: File): string | null {
  const path = Reflect.get(file, "path");
  return typeof path === "string" && path.length > 0 ? path : null;
}

/** Where the client's own filesystem holds a dropped file; null for files that are only bytes. */
function getClientFilePath(file: File, bridge: DesktopHostBridge | null): string | null {
  const getPathForFile = bridge?.webUtils?.getPathForFile;
  if (typeof getPathForFile === "function") {
    try {
      const path = getPathForFile(file);
      if (typeof path === "string" && path.length > 0) {
        return path;
      }
    } catch {
      // Fall through to the legacy Electron File.path property if present.
    }
  }
  return getLegacyFilePath(file);
}

function fileNameFromPath(path: string): string {
  return path.split(/[/\\]/).findLast((segment) => segment.length > 0) ?? path;
}

async function readDesktopFile(path: string): Promise<TerminalFile> {
  return {
    fileName: fileNameFromPath(path),
    mimeType: requireFileUploadMimeType(fileNameFromPath(path)),
    bytes: await readDesktopFileBytes(path),
  };
}

/** How a dropped item reaches the terminal. */
export type TerminalDropDelivery =
  | { kind: "path"; path: string; fileName: string }
  | { kind: "upload"; fileName: string; read: () => Promise<TerminalFile> };

/**
 * A dropped file pastes its own path only when the host is the machine the file
 * sits on. Anywhere else the host cannot read the client's disk, so the bytes are
 * uploaded if the host accepts its type, then the resulting path is pasted.
 */
export function routeTerminalDrop(
  item: DroppedItem,
  input: { hostIsLocal: boolean; bridge: DesktopHostBridge | null },
): TerminalDropDelivery {
  if (item.kind === "desktop-path") {
    const fileName = fileNameFromPath(item.path);
    return input.hostIsLocal
      ? { kind: "path", path: item.path, fileName }
      : { kind: "upload", fileName, read: () => readDesktopFile(item.path) };
  }
  const clientPath = input.hostIsLocal ? getClientFilePath(item.file, input.bridge) : null;
  return clientPath
    ? { kind: "path", path: clientPath, fileName: item.file.name }
    : { kind: "upload", fileName: item.file.name, read: () => readTerminalFile(item.file) };
}
