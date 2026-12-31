import { readAttachmentBytes } from "@/attachments/service";
import type { AttachmentMetadata } from "@/attachments/types";
import { isWeb } from "@/constants/platform";

export type ImageReviewAction = "copy" | "save";
export type ImageReviewResult = "done" | "canceled" | "unavailable" | "unsupported" | "failed";

export interface ImageReviewTarget {
  metadata: AttachmentMetadata;
  isCurrent: () => boolean;
  authorize?: (signal: AbortSignal) => Promise<boolean>;
}

const extensions = new Map([
  ["image/png", ".png"],
  ["image/jpeg", ".jpg"],
  ["image/gif", ".gif"],
  ["image/webp", ".webp"],
  ["image/avif", ".avif"],
]);

export function canReviewImage(metadata: AttachmentMetadata) {
  return extensions.has(metadata.mimeType);
}

function suggestedName(metadata: AttachmentMetadata) {
  const suffix = extensions.get(metadata.mimeType) ?? ".img";
  const name = (metadata.fileName?.split(/[/\\]/).pop() ?? "")
    .replace(/[<>:"|?*\u0000-\u001f\u007f]/g, "_")
    .replace(/^[. ]+|[. ]+$/g, "")
    .slice(0, 100);
  if (metadata.mimeType === "image/jpeg" && /\.jpeg$/i.test(name)) return name;
  return name.toLowerCase().endsWith(suffix) ? name : `${name || "image"}${suffix}`;
}

function isNativeDirectoryPickerCancellation(error: unknown): boolean {
  if (!error || typeof error !== "object") return false;
  const { code, message } = error as { code?: unknown; message?: unknown };
  if (code === "ERR_PICKER_CANCELLED" || code === "ERR_FILE_PICKING_CANCELLED") return true;

  // Android's Expo error code comes from the exception class name, which R8 can obfuscate.
  // The exact native message still identifies a cancellation of this picker.
  const canceled = "The file picker was cancelled by the user";
  return (
    message === canceled ||
    message ===
      "Call to function 'FileSystem.pickDirectoryAsync' has been rejected.\n\u2192 Caused by: " +
        canceled
  );
}

type SavePicker = (options: { suggestedName: string }) => Promise<{
  createWritable(): Promise<{
    write(blob: Blob): Promise<void>;
    close(): Promise<void>;
    abort(): Promise<void>;
  }>;
}>;

export async function runImageReviewAction(
  action: ImageReviewAction,
  target: ImageReviewTarget,
  signal: AbortSignal,
  isOpen: () => boolean,
): Promise<ImageReviewResult> {
  const isCurrent = () => !signal.aborted && isOpen() && target.isCurrent();
  if (!isCurrent() || !canReviewImage(target.metadata)) return "unavailable";
  let unavailable = false;
  async function loadBytes(): Promise<Uint8Array> {
    try {
      if (!isCurrent()) throw new Error();
      const bytes = await readAttachmentBytes(target.metadata);
      if (
        !isCurrent() ||
        bytes.length === 0 ||
        (target.metadata.byteSize != null && bytes.length !== target.metadata.byteSize)
      )
        throw new Error();
      if (target.authorize && !(await target.authorize(signal))) throw new Error();
      if (!isCurrent()) throw new Error();
      return bytes;
    } catch {
      unavailable = true;
      throw new Error("Image unavailable");
    }
  }

  function asBlob(bytes: Uint8Array) {
    const buffer = new ArrayBuffer(bytes.byteLength);
    new Uint8Array(buffer).set(bytes);
    return new Blob([buffer], { type: target.metadata.mimeType });
  }

  const name = suggestedName(target.metadata);
  try {
    if (!isWeb) {
      if (action === "copy") {
        if (target.metadata.mimeType !== "image/png" && target.metadata.mimeType !== "image/jpeg") {
          return "unsupported";
        }
        const { setImageAsync } = await import("expo-clipboard");
        if (typeof setImageAsync !== "function" || typeof btoa !== "function") return "unsupported";
        const bytes = await loadBytes();
        const chunks: string[] = [];
        // Encode one bounded chunk at a time without overflowing the argument stack.
        for (let index = 0; index < bytes.length; index += 8192) {
          chunks.push(String.fromCharCode(...bytes.subarray(index, index + 8192)));
        }
        const encoded = btoa(chunks.join(""));
        if (!isCurrent()) return "unavailable";
        await setImageAsync(encoded);
      } else {
        const { Directory } = await import("expo-file-system");
        if (typeof Directory.pickDirectoryAsync !== "function") return "unsupported";
        if (!isCurrent()) return "unavailable";
        const directory = await Directory.pickDirectoryAsync().catch((error: unknown) => {
          if (isNativeDirectoryPickerCancellation(error)) return null;
          throw error;
        });
        if (!directory) return "canceled";
        const bytes = await loadBytes();
        if (!isCurrent()) return "unavailable";
        const file = directory.createFile(name, target.metadata.mimeType);
        try {
          file.write(bytes);
        } catch (error) {
          try {
            file.delete();
          } catch {
            // Storage access may have been withdrawn after the destination was selected.
          }
          throw error;
        }
      }
      return isCurrent() ? "done" : "unavailable";
    }

    if (action === "copy") {
      const clipboard = navigator.clipboard;
      if (
        typeof clipboard?.write !== "function" ||
        typeof ClipboardItem !== "function" ||
        target.metadata.mimeType !== "image/png" ||
        (typeof ClipboardItem.supports === "function" && !ClipboardItem.supports("image/png"))
      ) {
        return "unsupported";
      }
      // Supply the checked bytes later, but invoke the clipboard inside the click gesture.
      const blob = Promise.resolve()
        .then(loadBytes)
        .then((bytes) => {
          if (!isCurrent()) throw new Error("Image unavailable");
          return asBlob(bytes);
        });
      try {
        await clipboard.write([new ClipboardItem({ "image/png": blob })]);
      } finally {
        // Construction or a permission check can fail before the browser observes the promise.
        void blob.catch(() => undefined);
      }
    } else {
      const pick = (window as Window & { showSaveFilePicker?: SavePicker }).showSaveFilePicker;
      if (typeof pick !== "function") return "unsupported";
      const handle = await pick.call(window, { suggestedName: name }).catch((error: unknown) => {
        if (error instanceof DOMException && error.name === "AbortError") return null;
        throw error;
      });
      if (!handle) return "canceled";
      const blob = asBlob(await loadBytes());
      if (!isCurrent()) return "unavailable";
      const writer = await handle.createWritable();
      let committed = false;
      try {
        if (!isCurrent()) return "unavailable";
        await writer.write(blob);
        // The picker stages writes until close. Access or the displayed file
        // may have changed while the destination was processing the bytes.
        if (!isCurrent() || (target.authorize && !(await target.authorize(signal)))) {
          return "unavailable";
        }
        if (!isCurrent()) return "unavailable";
        await writer.close();
        committed = true;
        return "done";
      } finally {
        // A revoked/stale target must never commit the staged file.
        if (!committed) await writer.abort().catch(() => undefined);
      }
    }
    return isCurrent() ? "done" : "unavailable";
  } catch (error) {
    if (unavailable || !isCurrent()) return "unavailable";
    if ((error as { code?: string } | null)?.code === "ERR_UNAVAILABLE") return "unsupported";
    return "failed";
  }
}
