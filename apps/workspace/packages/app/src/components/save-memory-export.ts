import type { MemoryExportScope, MemoryRecord, SharedMemoryExportRecord } from "@getpaseo/protocol/memory";
import { randomUUID } from "expo-crypto";
import { File, Paths } from "expo-file-system";
import * as Sharing from "expo-sharing";
import { Platform } from "react-native";

export async function saveMemoryExport(
  scope: MemoryExportScope,
  workspaceId: string,
  records: readonly (MemoryRecord | SharedMemoryExportRecord)[],
  current: () => boolean,
) {
  if (!current()) return;
  const content = JSON.stringify({ formatVersion: 1, workspaceId, scope, records }, null, 2);
  const name = "pilsner-memory-" + scope + "-" + new Date().toISOString().slice(0, 10);
  const filename = name + ".json";
  if (Platform.OS === "web") {
    const url = URL.createObjectURL(new Blob([content], { type: "application/json" }));
    const link = document.createElement("a");
    link.href = url;
    link.download = filename;
    document.body.appendChild(link);
    link.click();
    link.remove();
    setTimeout(() => URL.revokeObjectURL(url), 60_000);
    return;
  }
  if (!(await Sharing.isAvailableAsync())) {
    throw new Error("File sharing is unavailable on this device.");
  }
  // The panel may have closed or changed workspace while Android checked sharing support.
  if (!current()) return;
  const file = new File(Paths.cache, name + "-" + randomUUID() + ".json");
  try {
    file.create();
    file.write(content);
    await Sharing.shareAsync(file.uri, { mimeType: "application/json", dialogTitle: filename });
  } finally {
    if (file.exists) file.delete();
  }
}
