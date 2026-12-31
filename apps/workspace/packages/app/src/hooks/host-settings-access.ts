import type { HostRuntimeSnapshot } from "@/runtime/host-runtime";

type Connection = Pick<HostRuntimeSnapshot, "client" | "connectionStatus" | "connectionEpoch" | "clientGeneration">;

export function canEditHostSettings(connection: Connection | null, serverId: string): boolean {
  const client = connection?.client;
  if (connection?.connectionStatus !== "online" || !client?.isConnected) return false;
  const info = client.getLastServerInfoMessage();
  if (!info || info.serverId !== serverId) return false;
  if (info.permissions !== undefined && !info.permissions.includes("daemon.manage")) return false;
  const advertised = info.features?.pilsnerDaemonSettings;
  if (advertised !== undefined) return advertised === true;
  // Legacy non-Pilsner hosts may not advertise a settings-edit flag.
  return info.features?.pilsnerProjection !== true;
}

export function canSubmitHostSettingsEdit(
  rendered: Connection | null,
  current: Connection | null,
  serverId: string,
): boolean {
  return Boolean(
    rendered &&
      current &&
      rendered.client === current.client &&
      rendered.clientGeneration === current.clientGeneration &&
      rendered.connectionEpoch === current.connectionEpoch &&
      canEditHostSettings(current, serverId),
  );
}
