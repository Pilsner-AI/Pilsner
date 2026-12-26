import { localListenOfHostTarget, parseHostTarget } from "@getpaseo/protocol/host-target";
import { hostConnectionUri, type HostConnection } from "@/types/host-connection";
import { getDesktopHost } from "@/desktop/host";

type LocalHostBridge = {
  current(): string;
  serverId?(): string | undefined;
  onMove(fn: (change: { previous: string; listen: string; serverId: string }) => void): void;
  ticket(target: string): Promise<unknown>;
};

export function localBridge(): LocalHostBridge | undefined {
  return (globalThis as { pilsnerLocalHost?: LocalHostBridge }).pilsnerLocalHost;
}

// The registry canonicalizes both loopback families to localhost. Pin both the
// dial and the ticket request to the numeric address verified by desktop main.
export function pinDesktopLoopback(connection: HostConnection): HostConnection {
  const listen = localBridge()?.current();
  if (!listen || connection.type !== "directTcp" || connection.useTls) return connection;
  const endpoint = /^(?:127\.0\.0\.1|\[::1\]):([1-9][0-9]{0,4})$/.exec(listen);
  if (!endpoint || connection.endpoint !== `localhost:${endpoint[1]}`) return connection;
  return { ...connection, endpoint: listen };
}

// Desktop main checks that this target matches the live desktop-managed daemon.
// A plain browser has no bridge and falls back to its saved host password.
export async function readDesktopManagedLocalCredential(
  host: { serverId: string; connection: HostConnection },
  invoke: (listen: string) => Promise<unknown> = async (listen) => {
    const bridge = localBridge();
    if (bridge && host.connection.type === "directTcp" && !host.connection.useTls) {
      if (bridge.current() !== listen) return undefined;
      const ticket = await bridge.ticket(listen);
      if (typeof ticket !== "string" || listen !== bridge.current()) {
        throw new Error("Local desktop host is unavailable");
      }
      return ticket;
    }
    return getDesktopHost()?.invoke?.("desktop_local_credential", { listen });
  },
): Promise<string | undefined> {
  const uri = hostConnectionUri(host.connection, host.serverId);
  const listen = uri ? localListenOfHostTarget(parseHostTarget(uri)) : null;
  if (!listen) return undefined;
  const credential = await invoke(listen);
  return typeof credential === "string" ? credential : undefined;
}
