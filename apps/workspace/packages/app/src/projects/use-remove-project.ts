import { useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import type { TFunction } from "i18next";
import { useToast } from "@/contexts/toast-context";
import {
  getCurrentProjectRemoveReadiness,
  removeProjectFromHosts,
  type ProjectRemoveTarget,
} from "@/projects/project-remove";
import { getHostRuntimeStore } from "@/runtime/host-runtime";
import { selectHostFeature } from "@/runtime/host-features";
import { useSessionStore } from "@/stores/session-store";
import { confirmDialog } from "@/utils/confirm-dialog";
import {
  getCurrentProjectRemoveImpact,
  type ProjectRemoveImpact,
} from "@/workspace/archive-impact";

export type RemoveProjectOutcome = "removed" | "canceled" | "failed" | "busy";

export function formatProjectRemoveConfirmationMessage(
  t: TFunction,
  input: { projectName: string; impact: ProjectRemoveImpact },
): string {
  const { projectName, impact } = input;
  if (impact.workspaceCount === 0 && impact.activeAgentCount === 0) {
    return t("sidebar.project.confirmations.removeMessage", { projectName });
  }

  const workspaces = t("sidebar.project.confirmations.workspaceCount", {
    count: impact.workspaceCount,
  });

  if (impact.activeAgentCount === 0) {
    return t("sidebar.project.confirmations.removeMessageWithWorkspaces", {
      projectName,
      workspaces,
    });
  }

  const agents = t("sidebar.project.confirmations.agentCount", {
    count: impact.activeAgentCount,
  });

  if (impact.runningAgentCount === 0) {
    return t("sidebar.project.confirmations.removeMessageWithAgents", {
      projectName,
      workspaces,
      agents,
    });
  }

  const runningAgents = t("sidebar.project.confirmations.runningAgentCount", {
    count: impact.runningAgentCount,
  });

  return t("sidebar.project.confirmations.removeMessageWithRunningAgents", {
    projectName,
    workspaces,
    runningAgents,
    agents,
  });
}

/**
 * Confirms and removes a project from its participating hosts, surfacing readiness or transport
 * failures through toasts and notifying `onRemoved` only while the same target stays mounted.
 */
export function useRemoveProject(input: {
  displayName: string;
  hosts: readonly ProjectRemoveTarget[];
  targetKey?: string;
  onRemoved?: () => void;
}) {
  const { displayName, hosts, targetKey, onRemoved } = input;
  const { t } = useTranslation();
  const toast = useToast();
  const [isRemoving, setIsRemoving] = useState(false);
  const isRemovingRef = useRef(false);
  const mountedRef = useRef(true);
  const activeTargetKeyRef = useRef(targetKey);

  useEffect(() => {
    activeTargetKeyRef.current = targetKey;
  }, [targetKey]);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const removeProject = useCallback((): Promise<RemoveProjectOutcome> => {
    if (isRemovingRef.current) {
      return Promise.resolve("busy");
    }

    const startedKey = activeTargetKeyRef.current;

    return (async (): Promise<RemoveProjectOutcome> => {
      isRemovingRef.current = true;
      try {
        if (getCurrentProjectRemoveReadiness({ hosts }).kind === "needs_host_update") {
          toast.error(t("sidebar.project.toasts.updateHostToRemove"));
          return "failed";
        }

        const runtime = getHostRuntimeStore();
        const supported = useSessionStore.getState();
        const targets = await Promise.all(
          hosts.map(async (host) => {
            if (!selectHostFeature(supported, host.serverId, "projectArchiveRemoval")) return host;
            const client = runtime.getClient(host.serverId);
            if (!client) throw new Error(t("sidebar.project.toasts.hostDisconnected"));
            return { ...host, plan: await client.previewProjectRemoval(host.projectId) };
          }),
        );
        const impact = getCurrentProjectRemoveImpact(targets.filter((target) => !target.plan));
        for (const { plan } of targets) {
          if (!plan) continue;
          impact.workspaceCount += plan.workspaces.length;
          impact.activeAgentCount += plan.agents.length;
          impact.runningAgentCount += plan.running.length;
        }
        if (!mountedRef.current || activeTargetKeyRef.current !== startedKey) return "canceled";
        const confirmed = await confirmDialog({
          title: t("sidebar.project.confirmations.removeTitle"),
          message: formatProjectRemoveConfirmationMessage(t, { projectName: displayName, impact }),
          confirmLabel: t("sidebar.project.confirmations.removeConfirm"),
          cancelLabel: t("sidebar.project.confirmations.cancel"),
          destructive: true,
        });
        if (!confirmed || !mountedRef.current || activeTargetKeyRef.current !== startedKey) {
          return "canceled";
        }

        const readiness = getCurrentProjectRemoveReadiness({ hosts });
        if (readiness.kind === "needs_host_update") {
          toast.error(t("sidebar.project.toasts.updateHostToRemove"));
          return "failed";
        }
        setIsRemoving(true);
        const outcome = await removeProjectFromHosts({
          targets,
          getClient: (serverId) => getHostRuntimeStore().getClient(serverId),
        });
        if (outcome.kind !== "host_disconnected") {
          const failed = outcome.kind === "failed" ? new Set(outcome.serverIds) : new Set<string>();
          for (const target of targets) {
            if (target.plan && !failed.has(target.serverId)) {
              runtime.removeProjectSnapshot(target.serverId, target.projectId, target.plan.workspaces);
            }
          }
        }
        if (outcome.kind === "host_disconnected") {
          if (mountedRef.current) {
            toast.error(t("sidebar.project.toasts.hostDisconnected"));
          }
          return "failed";
        }
        if (outcome.kind === "failed") {
          if (mountedRef.current) {
            toast.error(t("sidebar.project.toasts.removeFailed"));
          }
          return "failed";
        }
        if (mountedRef.current && activeTargetKeyRef.current === startedKey) {
          onRemoved?.();
        }
        return "removed";
      } catch (error) {
        if (mountedRef.current) {
          toast.error(
            error instanceof Error ? error.message : t("sidebar.project.toasts.removeFailed"),
          );
        }
        return "failed";
      } finally {
        isRemovingRef.current = false;
        if (mountedRef.current) {
          setIsRemoving(false);
        }
      }
    })();
  }, [displayName, hosts, onRemoved, t, toast]);

  return { isRemoving, removeProject };
}
