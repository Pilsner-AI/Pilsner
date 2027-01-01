// Pilsner mobile delivery checks, separate from the host's delivery counters.
import { useCallback, useEffect, useRef, useState, useSyncExternalStore } from "react";
import { AppState, Linking } from "react-native";
import { SettingsCard, SettingsRow, SettingsSection } from "@/components/settings";
import { Button } from "@/components/ui/button";
import { readPushPermission, requestPushPermission } from "@/push-notifications";
import {
  getEmptyPushRegistrationHealth, getPushRegistrationHealth, retryPushRegistration, retryPushRemoval,
  subscribePushRegistration, type PushPermission,
} from "@/push-notifications/internal/health";

type ConnectionHealth = ReturnType<typeof getPushRegistrationHealth>;

export function registrationNotice(health: ConnectionHealth): string {
  if (!health.connected) return "Connect to a host before retrying registration.";
  if (health.checking) return "Checking registration for connected hosts.";
  if (health.failed) return health.sent
    ? "Registration was sent to some hosts. At least one registration could not be sent."
    : "Registration could not be sent. Check your connection and retry.";
  if (health.sent) return "Registration was sent to at least one connected host. This does not confirm that an alert reached this device.";
  return "Registration has not been sent to a connected host.";
}

export function DevicePushHealth({ enabled }: { enabled: boolean }) {
  const health = useSyncExternalStore(subscribePushRegistration, getPushRegistrationHealth, getEmptyPushRegistrationHealth);
  const [permission, setPermission] = useState<PushPermission | null>(null);
  const [pending, setPending] = useState(false);
  const [settingsError, setSettingsError] = useState(false);
  const epoch = useRef(0);
  const update = useCallback(async () => {
    const generation = ++epoch.current;
    const result = await readPushPermission();
    if (epoch.current === generation) setPermission(result);
  }, []);
  useEffect(() => {
    void update();
    const event = AppState.addEventListener("change", (state) => {
      if (state === "active") void update();
    });
    return () => { epoch.current += 1; event.remove(); };
  }, [update]);

  async function allow() {
    if (!enabled || pending || permission !== "ask") return;
    setPending(true);
    const generation = ++epoch.current;
    try {
      const next = await requestPushPermission();
      if (generation === epoch.current) {
        setPermission(next);
        if (next === "allowed") retryPushRegistration();
      }
    } catch {
      if (generation === epoch.current) setPermission("unavailable");
    } finally {
      setPending(false);
    }
  }
  async function openSettings() {
    setSettingsError(false);
    try { await Linking.openSettings(); } catch { setSettingsError(true); }
  }

  const descriptions: Record<PushPermission, string> = {
    allowed: "The operating system allows alerts from Pilsner.",
    ask: "Allow notifications if you want alerts from connected hosts while the app is in the background.",
    blocked: "The operating system blocks alerts. You can allow them in device settings.",
    unsupported: "This build cannot register for mobile push.",
    unconfigured: "This Android build cannot receive background alerts. You can still review activity in Needs you. Ask your app distributor for a build with background alerts.",
    unavailable: "Could not check notification permission. Check again or review your device settings.",
  };
  return <SettingsSection title="Mobile delivery on this device" testID="notification-device-health">
    <SettingsCard>
      <SettingsRow label={permission === "unconfigured" ? "Android push setup" : "Device permission"}
        hint={permission ? descriptions[permission] : "Checking device permission."}
        error={settingsError ? "Could not open device settings." : undefined}>
        {permission === "ask" ? <Button variant="outline" disabled={!enabled || pending} onPress={() => void allow()} testID="notification-device-permission">
          {pending ? "Requesting permission" : "Allow notifications"}
        </Button> : null}
        {permission === "blocked" ? <Button variant="outline" onPress={() => void openSettings()}>Open device settings</Button> : null}
        {permission === "unavailable" ? <Button variant="outline" onPress={() => void update()}>Check permission</Button> : null}
      </SettingsRow>
      {health.removalFailed > 0 ? <SettingsRow label="Host registration"
        hint={!enabled ? "A host did not confirm removal. You may still receive alerts until it does." : "A host did not confirm removal of an old notification registration."}>
        <Button variant="outline" onPress={retryPushRemoval} testID="notification-device-retry-removal">
          Retry removal
        </Button>
      </SettingsRow> : permission !== "unconfigured" ? <SettingsRow label="Host registration"
        hint={!enabled ? "Notifications are paused in Pilsner. Reconnect any offline hosts to update them." : permission === "allowed" ? registrationNotice(health) : permission === "unsupported" ? "Push registration is unavailable in this build." : "Device permission is needed before push registration."}>
        {permission === "allowed" ? <Button variant="outline" onPress={retryPushRegistration} disabled={!enabled || !health.connected || health.checking > 0}
          testID="notification-device-retry">
          Retry registration
        </Button> : null}
      </SettingsRow> : null}
      {permission !== "unconfigured" ? <SettingsRow hint="Hosts also need a delivery method enabled in their Mobile notifications settings. Retrying registration does not send a test alert." /> : null}
    </SettingsCard>
  </SettingsSection>;
}
