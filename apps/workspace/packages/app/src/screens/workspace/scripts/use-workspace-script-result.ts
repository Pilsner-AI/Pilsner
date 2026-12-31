import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { DaemonClient } from "@getpaseo/client/internal/daemon-client";
import type { WorkspaceScriptRunResult } from "@getpaseo/protocol/messages";

type ScriptResultClient = Pick<DaemonClient, "waitForWorkspaceScript">;

export type WorkspaceScriptDisplayResult =
  | WorkspaceScriptRunResult
  | { status: "unsupported" | "checkFailed" };

interface TrackedRun {
  terminalId: string;
  result: WorkspaceScriptDisplayResult;
  checking: boolean;
}

export function useWorkspaceScriptResult({
  client,
  serverId,
  workspaceId,
  supportsWait,
  connectionEpoch,
  connected,
}: {
  client: ScriptResultClient | null;
  serverId: string;
  workspaceId: string;
  supportsWait: boolean;
  connectionEpoch: number | undefined;
  connected: boolean;
}) {
  // A result belongs to the connection that authorized the lookup.
  const scope = useMemo(
    () => ({ workspaceId }),
    [client, serverId, workspaceId, supportsWait, connectionEpoch, connected],
  );
  const currentScope = useRef<typeof scope | null>(scope);
  currentScope.current = scope;
  const requests = useMemo(() => new Map<string, AbortController>(), [scope]);
  useEffect(() => {
    currentScope.current = scope;
    return () => {
      if (currentScope.current === scope) currentScope.current = null;
      for (const request of requests.values()) request.abort();
      requests.clear();
    };
  }, [requests, scope]);
  const [state, setState] = useState<{
    scope: typeof scope;
    runs: ReadonlyMap<string, TrackedRun>;
  }>();

  const wait = useCallback((scriptName: string, terminalId: string, timeoutMs: number) => {
    if (currentScope.current !== scope) return;
    requests.get(scriptName)?.abort();
    const controller = new AbortController();
    requests.set(scriptName, controller);

    function save(result: WorkspaceScriptDisplayResult, checking = false) {
      if (currentScope.current !== scope || requests.get(scriptName) !== controller) return;
      setState((previous) => ({
        scope,
        runs: new Map(previous?.scope === scope ? previous.runs : []).set(scriptName, {
          terminalId,
          result,
          checking,
        }),
      }));
    }

    if (!client || !supportsWait || !connected) {
      save({ status: !client || !connected ? "checkFailed" : "unsupported" });
      requests.delete(scriptName);
      return;
    }
    save({ status: "pending" }, true);
    void client.waitForWorkspaceScript(
      { workspaceId: scope.workspaceId, scriptName, terminalId, timeoutMs },
      { signal: controller.signal },
    ).then(
      (response) => save(response.result),
      () => save({ status: "checkFailed" }),
    ).finally(() => {
      if (requests.get(scriptName) === controller) requests.delete(scriptName);
    });
  }, [client, connected, requests, scope, supportsWait]);

  const getRun = useCallback((scriptName: string, activeTerminalId?: string | null) => {
    const run = state?.scope === scope ? state.runs.get(scriptName) : undefined;
    if (activeTerminalId && (!run || run.terminalId !== activeTerminalId)) {
      return supportsWait && connected
        ? { terminalId: activeTerminalId, result: null, checking: false }
        : null;
    }
    return run ?? null;
  }, [connected, scope, state, supportsWait]);

  const isCurrentScope = useCallback(() => currentScope.current === scope, [scope]);
  return { getRun, wait, isCurrentScope };
}
