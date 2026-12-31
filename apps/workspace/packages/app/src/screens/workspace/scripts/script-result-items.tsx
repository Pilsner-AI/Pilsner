import { useCallback } from "react";
import { useTranslation } from "react-i18next";
import { DropdownMenuHint, DropdownMenuItem } from "@/components/ui/dropdown-menu";
import type { WorkspaceDescriptor } from "@/stores/session-store";
import type { WorkspaceScriptActions } from "./use-workspace-script-actions";

export function ScriptResultItems({
  script,
  actions,
}: {
  script: WorkspaceDescriptor["scripts"][number];
  actions: WorkspaceScriptActions;
}) {
  const { t } = useTranslation();
  const { getScriptRun, checkScriptRun } = actions;
  const { scriptName } = script;
  const run = getScriptRun(scriptName, script.terminalId);
  const terminalId = run?.terminalId;
  const check = useCallback(() => {
    if (terminalId) checkScriptRun(scriptName, terminalId);
  }, [checkScriptRun, scriptName, terminalId]);
  if (!run) return null;

  const result = run.result;
  const label = run.checking ? t("workspace.scripts.result.checking")
    : result?.status === "exited" ? t("workspace.scripts.result.exited", { code: result.exitCode })
    : result?.status === "signaled" ? t("workspace.scripts.result.signaled", { signal: result.signal })
    : result?.status === "unavailable" ? t(`workspace.scripts.result.${result.reason}`)
    : result ? t(`workspace.scripts.result.${result.status}`)
    : null;
  const mayCheck = !run.checking && (!result || result.status === "pending" ||
    result.status === "timeout" || result.status === "checkFailed" ||
    (result.status === "unavailable" &&
      (result.reason === "waitFailed" || result.reason === "workerUnavailable")));

  return (
    <>
      {label ? <DropdownMenuHint>{label}</DropdownMenuHint> : null}
      {mayCheck ? (
        <DropdownMenuItem
          closeOnSelect={false}
          onSelect={check}
          testID={`workspace-script-${scriptName}-check-result`}
        >
          {t("workspace.scripts.result.check")}
        </DropdownMenuItem>
      ) : null}
    </>
  );
}
