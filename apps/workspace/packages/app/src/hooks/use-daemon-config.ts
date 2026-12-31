import { useCallback, useMemo } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import type { MutableDaemonConfig, MutableDaemonConfigPatch } from "@getpaseo/protocol/messages";
import { useReplicaQuery } from "@/data/query";
import { daemonConfigQueryKey } from "@/data/daemon-config";
import {
  useHostRuntimeClient,
  useHostRuntimeIsConnected,
  useHostRuntimeSnapshot,
  useHostRuntimeStore,
} from "@/runtime/host-runtime";
import { useSessionStore } from "@/stores/session-store";
import { canEditHostSettings, canSubmitHostSettingsEdit } from "./host-settings-access";

interface UseDaemonConfigResult {
  config: MutableDaemonConfig | null;
  isLoading: boolean;
  patchConfig: (patch: MutableDaemonConfigPatch) => Promise<MutableDaemonConfig | undefined>;
}

export function useDaemonConfig(serverId: string | null): UseDaemonConfigResult {
  const { t } = useTranslation();
  const queryClient = useQueryClient();
  const client = useHostRuntimeClient(serverId ?? "");
  const isConnected = useHostRuntimeIsConnected(serverId ?? "");
  const queryKey = useMemo(() => daemonConfigQueryKey(serverId), [serverId]);

  const configQuery = useReplicaQuery({
    queryKey,
    enabled: Boolean(serverId && client && isConnected),
    pushEvent: "status:daemon_config_changed",
    queryFn: async () => {
      if (!client) {
        throw new Error(t("workspace.terminal.hostDisconnected"));
      }
      const result = await client.getDaemonConfig();
      return result.config;
    },
  });

  const patchConfig = useCallback(
    async (patch: MutableDaemonConfigPatch) => {
      if (!client) {
        return undefined;
      }
      const result = await client.patchDaemonConfig(patch);
      queryClient.setQueryData(queryKey, result.config);
      return result.config;
    },
    [client, queryClient, queryKey],
  );

  return {
    config: configQuery.data ?? null,
    isLoading: configQuery.isLoading,
    patchConfig,
  };
}

/** Host settings screens can keep rendering query data while the session's edit access changes. */
export function useEditableDaemonConfig(serverId: string) {
  const config = useDaemonConfig(serverId);
  const { t } = useTranslation();
  const store = useHostRuntimeStore();
  const active = useHostRuntimeSnapshot(serverId);
  // Subscribe to new greetings, but don't authorize edits with the session replica's cached one.
  const advertisedInfo = useSessionStore((state) => state.sessions[serverId]?.serverInfo);
  const canEdit = useMemo(
    () => canEditHostSettings(active, serverId),
    [active, advertisedInfo, serverId],
  );
  const patchConfig = useCallback<UseDaemonConfigResult["patchConfig"]>(
    (patch) => {
      if (!canSubmitHostSettingsEdit(active, store.getSnapshot(serverId), serverId)) {
        return Promise.reject(new Error(t("settings.host.editOnHost")));
      }
      return config.patchConfig(patch);
    },
    [active, config.patchConfig, serverId, store, t],
  );
  return { ...config, canEdit, patchConfig };
}
