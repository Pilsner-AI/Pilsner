import { describe, expect, it } from "vitest";
import type { HostRuntimeSnapshot } from "@/runtime/host-runtime";
import { canEditHostSettings, canSubmitHostSettingsEdit } from "./host-settings-access";

type Snapshot = NonNullable<Parameters<typeof canEditHostSettings>[0]>;
type Client = NonNullable<HostRuntimeSnapshot["client"]>;
type Greeting = NonNullable<ReturnType<Client["getLastServerInfoMessage"]>>;

const serverId = "srv_current";

function session() {
  let info: Greeting | null = null;
  let connected = true;
  const client = {
    get isConnected() {
      return connected;
    },
    getLastServerInfoMessage: () => info,
  } as Client;
  const online: Snapshot = {
    client,
    connectionStatus: "online",
    clientGeneration: 1,
    connectionEpoch: 1,
  };
  return {
    online,
    setConnected(next: boolean) {
      connected = next;
    },
    inform(fields: Partial<Greeting> | null) {
      info = fields && {
        status: "server_info",
        protocolVersion: 1,
        serverId,
        hostname: "Fixture",
        version: "0.2.0-beta.5",
        ...fields,
      };
    },
  };
}

describe("editing host settings", () => {
  it("uses the Pilsner session's explicit edit capability", () => {
    const { online, inform } = session();
    inform({ features: { pilsnerProjection: true, pilsnerDaemonSettings: true } });
    expect(canEditHostSettings(online, serverId)).toBe(true);
    for (const advertised of [undefined, false]) {
      inform({ features: { pilsnerProjection: true, pilsnerDaemonSettings: advertised } });
      expect(canEditHostSettings(online, serverId)).toBe(false);
    }
  });

  it("preserves legacy defaults but respects advertised permission restrictions", () => {
    const { online, inform } = session();
    inform({});
    expect(canEditHostSettings(online, serverId)).toBe(true);
    inform({ permissions: ["daemon.read"] });
    expect(canEditHostSettings(online, serverId)).toBe(false);
    inform({ permissions: ["daemon.manage"] });
    expect(canEditHostSettings(online, serverId)).toBe(true);
    inform({ features: { pilsnerDaemonSettings: false }, permissions: ["daemon.manage"] });
    expect(canEditHostSettings(online, serverId)).toBe(false);
  });

  it("ignores stale greetings during disconnect and waits for a matching fresh greeting", () => {
    const { online, inform, setConnected } = session();
    inform({ features: { pilsnerProjection: true, pilsnerDaemonSettings: true } });
    expect(canEditHostSettings({ ...online, connectionStatus: "connecting" }, serverId)).toBe(false);
    setConnected(false);
    expect(canEditHostSettings(online, serverId)).toBe(false);
    setConnected(true);
    inform(null);
    expect(canEditHostSettings(online, serverId)).toBe(false);
    inform({ serverId: "srv_other", features: { pilsnerDaemonSettings: true } });
    expect(canEditHostSettings(online, serverId)).toBe(false);
  });

  it("won't submit a stale click or confirmation after a reconnect or client replacement", () => {
    const { online, inform } = session();
    inform({ features: { pilsnerProjection: true, pilsnerDaemonSettings: true } });
    expect(canSubmitHostSettingsEdit(online, online, serverId)).toBe(true);
    const reconnected = { ...online, connectionEpoch: 2 };
    expect(canSubmitHostSettingsEdit(online, reconnected, serverId)).toBe(false);
    expect(canSubmitHostSettingsEdit(reconnected, reconnected, serverId)).toBe(true);
    expect(canSubmitHostSettingsEdit(online, session().online, serverId)).toBe(false);
    inform({ features: { pilsnerProjection: true } });
    expect(canSubmitHostSettingsEdit(reconnected, reconnected, serverId)).toBe(false);
  });
});
