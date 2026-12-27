import { useCallback, useLayoutEffect, useRef, useState } from "react";
import { AppState, Text, View } from "react-native";
import { useTranslation } from "react-i18next";
import { StyleSheet } from "react-native-unistyles";
import { CameraView, useCameraPermissions, type BarcodeSettings } from "expo-camera";
import type { DaemonClient } from "@getpaseo/client/internal/daemon-client";
import { isFdroidBuild } from "@/constants/build-profile";
import { isNative } from "@/constants/platform";
import { Button } from "@/components/ui/button";

const PREFIX = "pilsner-invite-v1.";
// Match the daemon's invitation limit and opaque, unpadded base64url format.
const INVITATION_LIMIT = 4096;
const QR_ONLY: BarcodeSettings = { barcodeTypes: ["qr"] };
const key = "devices.hosts.join";

type Props = {
  client?: Pick<DaemonClient, "isConnected" | "subscribeConnectionStatus">;
  onInvitation: (invitation: string) => void;
};

export function PairedHostJoinScanner(props: Props) {
  return isNative && !isFdroidBuild ? <NativeScanner {...props} /> : null;
}

function NativeScanner({ client, onInvitation }: Props) {
  const { t } = useTranslation();
  const [, requestPermission, getPermission] = useCameraPermissions({ get: false });
  const [scan, setScan] = useState<{ id: number; ready: boolean } | null>(null);
  const [message, setMessage] = useState<"scanUnavailable" | "scanInvalid" | null>(null);
  const sequence = useRef(0);
  const active = useRef<number | null>(null);

  const stop = useCallback(() => {
    active.current = null;
    setScan(null);
    setMessage(null);
  }, []);

  useLayoutEffect(() => {
    const connection = client?.subscribeConnectionStatus(({ status }) => {
      if (status !== "connected") stop();
    });
    const visibility = AppState.addEventListener("change", (status) => {
      if (status === "background") stop();
    });
    return () => {
      active.current = null;
      connection?.();
      visibility.remove();
    };
  }, [client, stop]);

  function unavailable(id: number) {
    if (active.current !== id) return;
    stop();
    setMessage("scanUnavailable");
  }

  async function begin() {
    if (active.current !== null || client?.isConnected === false || AppState.currentState === "background") {
      return;
    }
    const id = ++sequence.current;
    active.current = id;
    setMessage(null);
    setScan({ id, ready: false });
    try {
      // Android opens a permission activity even when the camera is already
      // allowed. Query first so the scanner survives the second press.
      let permission = await getPermission();
      if (active.current !== id) return;
      if (!permission.granted && permission.canAskAgain) {
        permission = await requestPermission();
        if (active.current !== id) return;
      }
      if (!permission.granted) {
        unavailable(id);
        return;
      }
      setScan({ id, ready: true });
    } catch {
      unavailable(id);
    }
  }

  function read(id: number, data: unknown) {
    if (active.current !== id || client?.isConnected === false || AppState.currentState === "background") {
      return;
    }
    if (
      typeof data !== "string" ||
      data.length <= PREFIX.length ||
      data.length > INVITATION_LIMIT ||
      !data.startsWith(PREFIX) ||
      /[^A-Za-z0-9_-]/.test(data.slice(PREFIX.length))
    ) {
      setMessage("scanInvalid");
      return;
    }
    stop();
    onInvitation(data);
  }

  return (
    <View style={styles.content}>
      {scan?.ready ? (
        <>
          <Text style={styles.hint}>{t(`${key}.scanHint`)}</Text>
          <View style={styles.cameraWindow} accessibilityElementsHidden importantForAccessibility="no-hide-descendants">
            <CameraView
              style={styles.camera}
              facing="back"
              barcodeScannerSettings={QR_ONLY}
              onBarcodeScanned={({ data }) => read(scan.id, data)}
              onMountError={() => unavailable(scan.id)}
            />
          </View>
        </>
      ) : null}
      <Button
        variant="secondary"
        style={styles.action}
        onPress={scan ? stop : () => void begin()}
      >
        {t(scan ? "common.actions.back" : `${key}.scan`)}
      </Button>
      {message ? (
        <Text style={styles.error} accessibilityLiveRegion="polite">
          {t(`${key}.${message}`)}
        </Text>
      ) : null}
    </View>
  );
}

const styles = StyleSheet.create((theme) => ({
  content: { gap: 8 },
  action: { alignSelf: "flex-start" },
  hint: { color: theme.colors.foregroundMuted },
  cameraWindow: {
    height: 220,
    overflow: "hidden",
    borderRadius: theme.borderRadius.lg,
    backgroundColor: theme.colors.surface2,
  },
  camera: { flex: 1 },
  error: { color: theme.colors.destructive },
}));
