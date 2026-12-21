import { useEffect, useState } from "react";
import { Text, View } from "react-native";
import { useTranslation } from "react-i18next";
import { StyleSheet } from "react-native-unistyles";
import type { DaemonClient } from "@getpaseo/client/internal/daemon-client";
import { Button } from "@/components/ui/button";
import { CheckboxRow } from "@/components/ui/checkbox";
import { Field, FormTextInput } from "@/components/ui/form-field";

const MAX_WORKSPACES = 16;
type Workspace = { id: string; project: string; name: string; path: string };
export type WorkspaceGrant = { workspaces: Workspace[]; enrollmentToken: string };

async function loadWorkspaces(
  client: Pick<DaemonClient, "fetchWorkspaces">,
  isCurrent: () => boolean,
): Promise<Workspace[]> {
  const rows = new Map<string, Workspace>();
  const cursors = new Set<string>();
  let cursor: string | undefined;
  while (isCurrent()) {
    const page = await client.fetchWorkspaces({
      includeBackground: false,
      page: { limit: 50, cursor },
    });
    for (const row of page.entries) {
      if (row.background || row.archivingAt || !row.workspaceDirectory) continue;
      rows.set(row.id, {
        id: row.id,
        project: row.projectCustomName || row.projectDisplayName,
        name: row.title || row.name,
        path: row.workspaceDirectory,
      });
    }
    if (!page.pageInfo.hasMore) break;
    const next = page.pageInfo.nextCursor;
    if (!next || cursors.has(next)) throw new Error("Invalid workspace list");
    cursors.add(next);
    cursor = next;
  }
  return [...rows.values()].sort((a, b) =>
    a.project.localeCompare(b.project) || a.name.localeCompare(b.name) || a.path.localeCompare(b.path));
}

export function HubWorkspaceGrantForm({ client, onCancel, onSubmit }: {
  client: Pick<DaemonClient, "fetchWorkspaces">;
  onCancel: () => void;
  onSubmit: (grant: WorkspaceGrant) => void;
}) {
  const { t } = useTranslation();
  const [rows, setRows] = useState<Workspace[] | null>(null);
  const [failed, setFailed] = useState(false);
  const [selected, setSelected] = useState<Set<string>>(() => new Set());
  const [tokenText, setTokenText] = useState("");
  const [submitted, setSubmitted] = useState(false);
  const enrollmentToken = tokenText.trim();
  const validToken = /^[a-f0-9]{64}$/i.test(enrollmentToken);

  useEffect(() => {
    let current = true;
    void loadWorkspaces(client, () => current).then(
      (next) => { if (current) setRows(next); },
      () => { if (current) setFailed(true); },
    );
    return () => { current = false; };
  }, [client]);

  return (
    <View style={styles.form} testID="hub-registration-grant-form">
      <Text style={styles.hint}>
        {failed ? t("devices.hub.workspaceGrant.loadError") :
          !rows ? t("devices.hub.workspaceGrant.loading") :
          !rows.length ? t("devices.hub.workspaceGrant.empty") :
          t("devices.hub.workspaceGrant.choose", { max: MAX_WORKSPACES })}
      </Text>
      {rows?.map((row) => {
        const checked = selected.has(row.id);
        const title = row.project === row.name ? row.name : `${row.project} / ${row.name}`;
        return (
          <CheckboxRow
            key={row.id}
            checked={checked}
            disabled={!checked && selected.size >= MAX_WORKSPACES}
            accessibilityLabel={`${title}, ${row.path}`}
            style={styles.row}
            testID={`hub-registration-grant-workspace-${row.id}`}
            onToggle={() => setSelected((previous) => {
              const next = new Set(previous);
              if (next.has(row.id)) next.delete(row.id);
              else if (next.size < MAX_WORKSPACES) next.add(row.id);
              return next;
            })}
          >
            <View style={styles.rowText}>
              <Text style={styles.label}>{title}</Text>
              <Text style={styles.hint}>{row.path}</Text>
            </View>
          </CheckboxRow>
        );
      })}
      {rows?.length ? (
        <Field
          label={t("devices.hub.workspaceGrant.token")}
          error={submitted && !validToken ? t("devices.hub.enrollment.tokenError") : undefined}
        >
          <FormTextInput
            accessibilityLabel={t("devices.hub.workspaceGrant.token")}
            autoCapitalize="none"
            autoComplete="off"
            autoCorrect={false}
            secureTextEntry
            maxLength={256}
            onChangeText={setTokenText}
            testID="hub-registration-grant-token"
          />
        </Field>
      ) : null}
      <View style={styles.actions}>
        <Button variant="secondary" onPress={onCancel} testID="hub-registration-grant-cancel">
          {t("common.actions.cancel")}
        </Button>
        {rows?.length ? (
          <Button disabled={!selected.size} onPress={() => {
            setSubmitted(true);
            if (selected.size > 0 && validToken) {
              onSubmit({ workspaces: rows.filter((row) => selected.has(row.id)), enrollmentToken });
            }
          }} testID="hub-registration-grant-submit">
            {t("devices.hub.workspaceGrant.review")}
          </Button>
        ) : null}
      </View>
    </View>
  );
}

const styles = StyleSheet.create((theme) => ({
  form: { padding: theme.spacing[4], gap: theme.spacing[3] },
  row: { flexDirection: "row", alignItems: "center", gap: theme.spacing[3], padding: theme.spacing[2] },
  rowText: { flex: 1, minWidth: 0 },
  label: { color: theme.colors.foreground, fontSize: theme.fontSize.sm },
  hint: { color: theme.colors.foregroundMuted, fontSize: theme.fontSize.sm },
  actions: { flexDirection: "row", flexWrap: "wrap", gap: theme.spacing[2] },
}));
