import { useCallback, useRef } from "react";
import * as DocumentPicker from "expo-document-picker";
import { File } from "expo-file-system";
import { FILE_UPLOAD_MIME_TYPES, fileUploadExtensions, requireFileUploadMimeType } from "@getpaseo/protocol/file-upload-types";
import { getDesktopHost, isElectronRuntime } from "@/desktop/host";
import { isWeb } from "@/constants/platform";
import { getMimeTypeFromPath } from "@/attachments/file-types";
import {
  readDesktopFileBytes,
  selectedFileFromWebFile,
  type SelectedFile,
} from "@/attachments/selected-file";

function pickerTypes(imagesOnly: boolean) {
  return FILE_UPLOAD_MIME_TYPES.filter((mime) => !imagesOnly || mime.startsWith("image/"));
}

async function pickFilesWithDesktopDialog(imagesOnly: boolean): Promise<SelectedFile[] | null> {
  const dialog = getDesktopHost()?.dialog;
  const dialogOpen = dialog?.open;
  if (typeof dialogOpen !== "function") {
    throw new Error("Desktop dialog API is not available.");
  }

  const selection = await dialogOpen({
    directory: false,
    multiple: !imagesOnly,
    filters: [{
      name: imagesOnly ? "Images" : "Supported attachments",
      extensions: fileUploadExtensions(imagesOnly),
    }],
  });

  if (!selection) {
    return null;
  }

  const paths = Array.isArray(selection) ? selection : [selection];
  if (paths.length === 0) {
    return null;
  }

  const result: SelectedFile[] = [];

  for (const filePath of paths) {
    const fileName = filePath.split(/[\\/]/).pop() ?? filePath;
    const mimeType = getMimeTypeFromPath(filePath);
    result.push({ fileName, mimeType, readBytes: () => readDesktopFileBytes(filePath) });
  }

  return result;
}

function pickFilesWithWebInput(imagesOnly: boolean): Promise<SelectedFile[] | null> {
  return new Promise((resolve) => {
    const input = document.createElement("input");
    input.type = "file";
    input.accept = pickerTypes(imagesOnly).join(",");
    input.multiple = !imagesOnly;
    input.style.display = "none";

    input.addEventListener("change", async () => {
      const files = Array.from(input.files ?? []);
      if (files.length === 0) {
        resolve(null);
        return;
      }

      resolve(files.map(selectedFileFromWebFile));
    });

    input.addEventListener("cancel", () => {
      resolve(null);
    });

    document.body.appendChild(input);
    input.click();

    // Clean up after a short delay to allow the change event to fire
    setTimeout(() => {
      input.remove();
    }, 60_000);
  });
}

async function pickFilesWithDocumentPicker(imagesOnly: boolean): Promise<SelectedFile[] | null> {
  const result = await DocumentPicker.getDocumentAsync({
    type: pickerTypes(imagesOnly),
    multiple: !imagesOnly,
    copyToCacheDirectory: true,
  });

  if (result.canceled || result.assets.length === 0) {
    return null;
  }

  return result.assets.map((asset) => {
    const mimeType = requireFileUploadMimeType(asset.name, asset.mimeType);
    if (imagesOnly && !mimeType.startsWith("image/")) throw new Error("Choose an image file.");
    return { fileName: asset.name, mimeType, readBytes: () => new File(asset.uri).bytes() };
  });
}

export function useFilePicker(imagesOnly = false) {
  const isPickingRef = useRef(false);

  const pickFiles = useCallback(async (): Promise<SelectedFile[] | null> => {
    if (isPickingRef.current) {
      return null;
    }
    isPickingRef.current = true;

    try {
      if (isWeb && isElectronRuntime()) {
        return await pickFilesWithDesktopDialog(imagesOnly);
      }

      if (isWeb) {
        return await pickFilesWithWebInput(imagesOnly);
      }

      return await pickFilesWithDocumentPicker(imagesOnly);
    } catch (error) {
      console.error("[FilePicker] Failed to pick files:", error);
      throw error;
    } finally {
      isPickingRef.current = false;
    }
  }, [imagesOnly]);

  return { pickFiles };
}
