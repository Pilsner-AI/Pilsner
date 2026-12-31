import { useSyncExternalStore } from "react";
import { ScrollView, Text, View } from "react-native";
import { useTranslation } from "react-i18next";
import { StyleSheet } from "react-native-unistyles";
import { Button } from "@/components/ui/button";
import type { TerminalFilePasteQueue, TerminalFilePasteStatus } from "./index";

export function TerminalFileTransfers({ queue }: { queue: TerminalFilePasteQueue }) {
  const { t } = useTranslation();
  const rows = useSyncExternalStore(queue.subscribe, queue.getSnapshot, queue.getSnapshot);
  if (!rows.length) return null;
  const label = (status: TerminalFilePasteStatus) => {
    if (status.stage === "uploading") return t("workspace.terminal.uploadingFile");
    if (status.stage === "failed") {
      if (status.reason === "disconnected") {
        return t("workspace.terminal.pasteFileFailed", {
          reason: t("workspace.terminal.hostDisconnected"),
        });
      }
      return t(`workspace.terminal.transfer.${status.reason}`);
    }
    return t(`workspace.terminal.transfer.${status.stage}`);
  };
  const current = rows.filter((row) =>
    ["reading", "uploading", "confirming", "sending"].includes(row.status.stage),
  );
  const queued = rows.filter((row) => row.status.stage === "queued");
  const history = rows.filter((row) => !current.includes(row) && !queued.includes(row)).reverse();
  return (
    <ScrollView style={styles.list} testID="terminal-file-transfers">
      {[...current, ...queued, ...history].map(({ id, fileName, destination, status }) => {
        const busy =
          status.stage === "queued" ||
          status.stage === "reading" ||
          status.stage === "uploading" ||
          status.stage === "confirming";
        const final = !busy && status.stage !== "sending";
        return (
          <View key={id} style={styles.row} testID={`terminal-file-transfer-${id}`}>
            <View style={styles.description}>
              <Text style={styles.name} numberOfLines={1}>
                {t("workspace.terminal.transfer.destination", {
                  file: fileName ?? t("workspace.terminal.transfer.file"),
                  host: destination.host,
                  terminal: destination.terminal,
                })}
              </Text>
              <View style={styles.details}>
                <Text
                  accessibilityLiveRegion="polite"
                  role="status"
                  style={styles.detail}
                  testID={status.stage === "uploading" ? "terminal-file-uploading" : undefined}
                >
                  {label(status)}
                </Text>
                {status.stage === "uploading" && status.total > 0 ? (
                  <View
                    role="progressbar"
                    aria-valuemin={0}
                    aria-valuemax={100}
                    aria-valuenow={Math.floor((status.sent / status.total) * 100)}
                  >
                    <Text style={styles.detail}>
                      {Math.floor((status.sent / status.total) * 100)}%
                    </Text>
                  </View>
                ) : null}
              </View>
            </View>
            {busy ? (
              <Button variant="ghost" size="sm" onPress={() => queue.cancel(id)}>
                {t("common.actions.cancel")}
              </Button>
            ) : null}
            {status.stage === "failed" && status.retryable ? (
              <Button variant="outline" size="sm" onPress={() => queue.retry(id)}>
                {t("common.actions.retry")}
              </Button>
            ) : null}
            {final ? (
              <Button variant="ghost" size="sm" onPress={() => queue.dismiss(id)}>
                {t("common.actions.dismiss")}
              </Button>
            ) : null}
          </View>
        );
      })}
    </ScrollView>
  );
}

const styles = StyleSheet.create((theme) => ({
  list: { flexGrow: 0, maxHeight: 146, backgroundColor: theme.colors.surface1 },
  row: {
    flexDirection: "row",
    alignItems: "center",
    paddingHorizontal: theme.spacing[3],
    paddingVertical: theme.spacing[1],
    borderTopWidth: 1,
    borderTopColor: theme.colors.border,
    gap: theme.spacing[2],
  },
  description: { flex: 1, minWidth: 0 },
  name: { color: theme.colors.foreground, fontSize: theme.fontSize.sm },
  details: { flexDirection: "row", gap: theme.spacing[2], flexWrap: "wrap" },
  detail: { color: theme.colors.foregroundMuted, fontSize: theme.fontSize.sm },
}));
