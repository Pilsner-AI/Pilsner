import { useEffect, useRef, useState } from "react";
import { ScrollView, Text, TextInput, View } from "react-native";
import { StyleSheet } from "react-native-unistyles";
import { useTranslation } from "react-i18next";
import { EditorSourceLocationSchema } from "@getpaseo/protocol/messages";
import type {
  WorkspaceEditorActionRequest,
  WorkspaceEditorActionResult,
} from "@getpaseo/protocol/messages";
import { Button } from "@/components/ui/button";
import { isWeb } from "@/constants/platform";
import { useHostRuntimeClient, useHostRuntimeIsConnected } from "@/runtime/host-runtime";
import { useWorkspaceDirectory } from "@/stores/session-store-hooks";

type Action = Extract<WorkspaceEditorActionRequest["action"], { kind: "hover" | "debugNative" }>;

/** Only the daemon can authorize this path. Avoid offering actions on external previews. */
export function editorRelativePath(root: string | null | undefined, path: string): string | null {
  if (!root?.startsWith("/")) return null;
  const prefix = root.replace(/\/+$/, "") + "/";
  const relative = path.startsWith("/") ? (path.startsWith(prefix) ? path.slice(prefix.length) : "") : path;
  return relative.split("/").every((part) =>
    part && part !== "." && part !== ".." && !/[:\\]/.test(part),
  ) ? relative : null;
}

export function FileWorkerAction({
  serverId, workspaceId, path, action, disabled,
}: {
  serverId: string;
  workspaceId: string;
  path: string;
  action: Action;
  disabled?: boolean;
}) {
  const client = useHostRuntimeClient(serverId);
  const connected = useHostRuntimeIsConnected(serverId);
  const root = useWorkspaceDirectory(serverId, workspaceId);
  const relative = editorRelativePath(root, path);
  const features = client?.getLastServerInfoMessage?.()?.features;
  const available = action.kind === "hover"
    ? features?.pilsnerEditorHover && /\.(c|h|cc|cpp|cxx|hh|hpp|hxx)$/.test(relative ?? "")
    : features?.pilsnerEditorNativeDebug;
  if (!isWeb || !client || !connected || !relative || !available) return null;
  const position = action.kind === "hover" ? `:${action.line}:${action.column}` : `:${action.revision}`;
  return (
    <ActionButton
      key={`${serverId}:${workspaceId}:${relative}:${action.kind}${position}`}
      client={client}
      input={{ workspaceId, path: relative, action }}
      disabled={disabled}
      sourceStep={action.kind === "debugNative" && features?.pilsnerEditorNativeSourceStep === true}
      sourceBreakpoint={action.kind === "debugNative" && features?.pilsnerEditorNativeSourceBreakpoint === true}
    />
  );
}

type Input = Omit<WorkspaceEditorActionRequest, "type" | "requestId">;

function ActionButton({ client, input, disabled, sourceStep, sourceBreakpoint }: {
  client: NonNullable<ReturnType<typeof useHostRuntimeClient>>;
  input: Input;
  disabled?: boolean;
  sourceStep: boolean;
  sourceBreakpoint: boolean;
}) {
  const { t } = useTranslation();
  const current = useRef<AbortController | null>(null);
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<WorkspaceEditorActionResult | null>(null);
  const [breakpointOpen, setBreakpointOpen] = useState(false);
  const [breakpointPath, setBreakpointPath] = useState("");
  const [breakpointLine, setBreakpointLine] = useState("");
  const target = /^[0-9]+$/.test(breakpointLine)
    ? EditorSourceLocationSchema.safeParse({ path: breakpointPath, line: Number(breakpointLine) })
    : null;
  useEffect(() => {
    setBusy(false);
    setResult(null);
    return () => {
      current.current?.abort();
      current.current = null;
    };
  }, [client, disabled, sourceBreakpoint]);

  async function run(action = input.action) {
    if (disabled || current.current) return;
    const controller = new AbortController();
    current.current = controller;
    setBusy(true);
    setResult(null);
    try {
      const reply = await client.runWorkspaceEditorAction({ ...input, action }, controller.signal);
      if (!controller.signal.aborted) setResult(reply);
    } catch {
      if (!controller.signal.aborted) setResult({ status: "failed" });
    } finally {
      if (current.current === controller) {
        current.current = null;
        setBusy(false);
      }
    }
  }

  const debug = input.action.kind === "debugNative";
  const blocked = disabled || busy;
  function clearBreakpoint() {
    setBreakpointOpen(false);
    setBreakpointPath("");
    setBreakpointLine("");
    setResult(null);
  }
  return (
    <View style={styles.container}>
      <View style={styles.action}>
        <Button
          size="sm"
          variant="outline"
          onPress={() => void run()}
          disabled={disabled || busy}
          testID={debug ? "file-worker-debug" : "file-worker-hover"}
        >
          {t(debug ? "panels.file.worker.debug" : "panels.file.worker.hover")}
        </Button>
        {sourceStep && input.action.kind === "debugNative" ? (
          <Button
            size="sm"
            variant="outline"
            onPress={() => {
              if (input.action.kind === "debugNative") {
                void run({ kind: "debugNativeLine", revision: input.action.revision });
              }
            }}
            disabled={disabled || busy}
            testID="file-worker-debug-line"
          >
            {t("panels.file.worker.debugLine")}
          </Button>
        ) : null}
        {sourceBreakpoint && !breakpointOpen ? (
          <Button size="sm" variant="outline" onPress={() => setBreakpointOpen(true)}
            disabled={blocked} testID="file-worker-breakpoint-open">
            {t("panels.file.worker.breakpointOpen")}
          </Button>
        ) : null}
        {busy || disabled ? (
          <Text style={styles.text}>
            {t(busy ? "panels.file.worker.running" : "panels.file.worker.saveFirst")}
          </Text>
        ) : null}
      </View>
      {sourceBreakpoint && breakpointOpen && input.action.kind === "debugNative" ? (
        <View style={styles.action}>
          <TextInput accessibilityLabel={t("panels.file.worker.breakpointPath")}
            placeholder={t("panels.file.worker.breakpointPath")} value={breakpointPath}
            onChangeText={(text) => { setBreakpointPath(text); setResult(null); }}
            autoCapitalize="none" autoCorrect={false} editable={!blocked} maxLength={4096}
            style={[styles.field, styles.pathField]} testID="file-worker-breakpoint-path" />
          <TextInput accessibilityLabel={t("panels.file.worker.breakpointLine")}
            placeholder={t("panels.file.worker.breakpointLine")} value={breakpointLine}
            onChangeText={(text) => { setBreakpointLine(text); setResult(null); }}
            inputMode="numeric" editable={!blocked} maxLength={10}
            style={[styles.field, styles.lineField]} testID="file-worker-breakpoint-line" />
          <Button size="sm" variant="outline" disabled={blocked || !target?.success}
            onPress={() => {
              if (input.action.kind === "debugNative" && target?.success) {
                void run({ kind: "debugNativeBreakpoint", revision: input.action.revision, source: target.data });
              }
            }} testID="file-worker-breakpoint-run">
            {t("panels.file.worker.breakpointRun")}
          </Button>
          <Button size="sm" variant="outline" disabled={blocked} onPress={clearBreakpoint}
            testID="file-worker-breakpoint-clear">
            {t("panels.file.worker.breakpointClear")}
          </Button>
        </View>
      ) : null}
      {result && !disabled ? <ActionResult result={result} /> : null}
    </View>
  );
}

function ActionResult({ result }: { result: WorkspaceEditorActionResult }) {
  const { t } = useTranslation();
  let content: string;
  switch (result.status) {
    case "hover":
      content = result.text ?? t("panels.file.worker.emptyHover");
      break;
    case "debugged": {
      const stop = (key: "entry" | "stepped") => {
        const source = result.locations?.[key];
        return source ? `${result[key]} (${source.path}:${source.line})` : result[key];
      };
      const outcome = result.exit.kind === "replacedExecutable"
        ? t("panels.file.worker.replacedExecutable")
        : t(result.exit.kind === "exited" ? "panels.file.worker.exited" : "panels.file.worker.signaled", { code: result.exit.code });
      const stops = result.step === "sourceLine" ? "debugLineStops"
        : result.step === "sourceBoundary" ? "debugLineBoundary"
        : result.step?.startsWith("breakpoint") ? result.step : "debugStops";
      content = [
        t(`panels.file.worker.${stops}`, { entry: stop("entry"), stepped: stop("stepped") }),
        result.step === "instruction" ? t("panels.file.worker.debugLineFallback") : null,
        outcome,
        result.output,
      ].filter(Boolean).join("\n");
      break;
    }
    default:
      content = t(`panels.file.worker.${result.status}`);
  }
  return (
    <ScrollView style={styles.result}>
      <Text selectable accessibilityLiveRegion="polite" style={styles.text}>{content}</Text>
      {result.status === "debugged" && result.registers ? (
        <View testID="file-worker-registers">
          <Text style={styles.text}>{t("panels.file.worker.debugRegisters")}</Text>
          {result.registers.map(({ name, entry, stepped }) => (
            <Text selectable key={name} style={styles.register}>{name.padEnd(3)} {entry} | {stepped}</Text>
          ))}
        </View>
      ) : null}
    </ScrollView>
  );
}

const styles = StyleSheet.create((theme) => ({
  container: { paddingHorizontal: theme.spacing[3], paddingVertical: theme.spacing[1], gap: theme.spacing[1] },
  action: { flexDirection: "row", flexWrap: "wrap", alignItems: "center", gap: theme.spacing[2] },
  result: { maxHeight: 128, flexGrow: 0 },
  text: { color: theme.colors.foreground, fontSize: theme.fontSize.sm },
  register: { color: theme.colors.foreground, fontSize: theme.fontSize.sm, fontFamily: theme.fontFamily.mono },
  field: {
    borderWidth: 1, borderColor: theme.colors.border, borderRadius: theme.borderRadius.sm,
    paddingHorizontal: theme.spacing[2], paddingVertical: theme.spacing[1],
    color: theme.colors.foreground, fontSize: theme.fontSize.sm,
  },
  pathField: { minWidth: 144, flexGrow: 1 },
  lineField: { width: 72 },
}));
