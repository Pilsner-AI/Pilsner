import {
  describeHostConnection,
  resolvePreferredConnection,
  type HostConnectionKind,
} from "@/hosts/connection-display";
import type { HostProfile } from "@/types/host-connection";

const displayAddress = /^(?:[a-z0-9._-]+|\[[a-f0-9:.]+\])(?::[0-9]{1,5})?$/i;

export function attentionHostHints(
  hosts: readonly HostProfile[],
  localServerId: string | null,
  kindLabel: (kind: HostConnectionKind) => string,
): Map<string, string> {
  const byLabel = new Map<string, HostProfile[]>();
  for (const host of hosts) {
    const key = host.label.trim();
    const group = byLabel.get(key);
    if (group) group.push(host);
    else byLabel.set(key, [host]);
  }
  const hints = new Map<string, string>();
  for (const group of byLabel.values()) {
    if (group.length < 2) continue;
    const base = group.map((host) => {
      const connection = resolvePreferredConnection(host);
      if (!connection) return undefined;
      const display = describeHostConnection(connection, { isLocalHost: host.serverId === localServerId });
      const endpoint = display.kind === "ssh" ? display.endpoint?.split("@").at(-1) : display.endpoint;
      return endpoint && displayAddress.test(endpoint)
        ? kindLabel(display.kind) + " " + endpoint
        : kindLabel(display.kind);
    });
    group.forEach((host, index) => {
      const hint = base[index];
      if (hint && base.indexOf(hint) === base.lastIndexOf(hint)) {
        hints.set(host.serverId, hint);
        return;
      }
      // Shared relay addresses and profiles with no safe display address still need a label.
      const number = "#" + (index + 1);
      hints.set(host.serverId, hint ? hint + " " + number : number);
    });
  }
  return hints;
}
