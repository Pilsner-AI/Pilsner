// Modified for Pilsner: native invitations are explicit and never cached.
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import { Text, View } from "react-native";
import * as Clipboard from "expo-clipboard";
import * as QRCode from "qrcode";
import Svg, { Path, Rect, SvgXml } from "react-native-svg";
import { useMutation } from "@tanstack/react-query";
import Check from "lucide-react-native/icons/check";
import Copy from "lucide-react-native/icons/copy";
import Network from "lucide-react-native/icons/network";
import RotateCw from "lucide-react-native/icons/rotate-cw";
import ShieldCheck from "lucide-react-native/icons/shield-check";
import { StyleSheet, withUnistyles } from "react-native-unistyles";
import { useTranslation } from "react-i18next";
import { Alert } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { ExternalLink } from "@/components/ui/external-link";
import { LoadingSpinner } from "@/components/ui/loading-spinner";
import { useFetchQuery } from "@/data/query";
import { daemonPairingOfferQueryKey } from "@/data/daemon-pairing";
import { useDaemonConfig } from "@/hooks/use-daemon-config";
import { useHostRuntimeClient, useHostRuntimeSnapshot } from "@/runtime/host-runtime";
import { useSessionStore, type DaemonServerInfo } from "@/stores/session-store";
import type { Theme } from "@/styles/theme";
import { FormTextInput } from "@/components/ui/form-field";
import type { EditingTextInputHandle } from "@/components/ui/text-input";
import { createPilsnerPairingInvitation } from "./pilsner-pairing-invitation";
import { createPilsnerPairingQrImage } from "./pilsner-pairing-qr";

const RELAY_DOCS_URL = "https://pilsner.app/security";
export const CONNECTIVITY_DOCS_URL = "https://pilsner.app/guides/remote-development";
const TAILSCALE_DOCS_URL = `${CONNECTIVITY_DOCS_URL}#tailscale`;
const FLEX_ONE_STYLE = { flex: 1 } as const;
const ThemedLoadingSpinner = withUnistyles(LoadingSpinner);
const ThemedShieldCheck = withUnistyles(ShieldCheck);
const ThemedNetwork = withUnistyles(Network);
const foregroundMutedColorMapping = (theme: Theme) => ({
  color: theme.colors.foregroundMuted,
});
const accentBrightColorMapping = (theme: Theme) => ({ color: theme.colors.accentBright });

function canOfferSetPassword(
  serverInfo: DaemonServerInfo | null,
  serverFeatures: DaemonServerInfo["features"] | undefined,
  onOpenPassword: (() => void) | undefined,
): boolean {
  if (!onOpenPassword) return false;
  // COMPAT(daemonPasswordManagement): added in v0.19.x, remove gate after 2027-06-15.
  if (serverFeatures?.daemonPasswordManagement !== true) return false;
  if (serverInfo?.passwordManagedByEnv === true) return false;
  const permissions = serverInfo?.permissions;
  if (!permissions) return true;
  return permissions.includes("daemon.manage") && permissions.includes("access.manage");
}

export interface PairDeviceSectionProps {
  serverId: string;
  visible?: boolean;
  onClose: () => void;
  onOpenPassword?: () => void;
}

export function PairDeviceSection({ visible = true, ...props }: PairDeviceSectionProps) {
  const client = useHostRuntimeClient(props.serverId);
  const runtime = useHostRuntimeSnapshot(props.serverId);
  const features = useSessionStore((state) => state.sessions[props.serverId]?.serverInfo?.features)
    ?? client?.getLastServerInfoMessage()?.features;
  if (features?.pilsnerPairingInvitations === true) {
    return visible ? (
      <PilsnerPairingSection
        key={props.serverId}
        serverId={props.serverId}
        onClose={props.onClose}
        client={client}
        online={runtime?.connectionStatus === "online"}
      />
    ) : null;
  }
  return <LegacyPairDeviceSection {...props} />;
}

function PilsnerPairingSection({
  serverId,
  onClose,
  client,
  online,
}: {
  serverId: string;
  onClose: () => void;
  client: ReturnType<typeof useHostRuntimeClient>;
  online: boolean;
}) {
  const { t } = useTranslation();
  const [invitation] = useState(createPilsnerPairingInvitation);
  const state = useSyncExternalStore(invitation.subscribe, invitation.getState, invitation.getState);
  const [copied, setCopied] = useState(false);
  const [copyError, setCopyError] = useState(false);
  const [interact, setInteract] = useState(false);
  const canReviewInteract = client?.getLastServerInfoMessage()?.features?.pilsnerInteractPairing === true;
  const configurable = client?.getLastServerInfoMessage()?.features?.relayConfig === true;
  const { config, isLoading, patchConfig } = useDaemonConfig(configurable ? serverId : null);
  const relay = config?.relay;
  const enable = useMutation({
    mutationFn: async () => {
      const next = await patchConfig({ relay: { enabled: true } });
      if (!next?.relay?.enabled) throw new Error(t("pairing.device.relayDisabled"));
    },
  });
  useLayoutEffect(() => {
    setInteract(false);
    return () => invitation.reset();
  }, [invitation, client, online]);
  useLayoutEffect(() => {
    if (relay?.enabled === false) {
      invitation.reset();
      setInteract(false);
    }
  }, [invitation, relay?.enabled]);

  async function copy() {
    const token = invitation.getValidToken();
    if (!token || !online) return;
    try {
      if (!(await Clipboard.setStringAsync(token))) throw new Error();
      setCopied(true);
      setCopyError(false);
    } catch {
      setCopyError(true);
    }
  }

  function generate() {
    if (!client || !online) return;
    setCopied(false);
    setCopyError(false);
    void invitation.generate(() => client.getDaemonPairingOffer());
  }

  return (
    <View testID="pilsner-pairing-invitation" style={styles.offer}>
      {state.phase !== "ready" && !interact ? (
        <Text style={styles.consentDescription}>{t("pairing.device.pilsnerDescription")}</Text>
      ) : null}
      {!online ? (
        <Alert size="sm" variant="warning" description={t("workspace.terminal.hostDisconnected")} />
      ) : configurable && isLoading ? (
        <ThemedLoadingSpinner />
      ) : configurable && relay && !relay.enabled && relay.configured === true ? (
        <View style={styles.consent}>
          <Text style={styles.consentTitle}>{t("pairing.device.enableTitle")}</Text>
          <Text style={styles.consentDescription}>{t("pairing.device.enableDescription")}</Text>
          {enable.isError ? (
            <Alert size="sm" variant="error" description={t("pairing.device.relayDisabled")} />
          ) : null}
          <View style={styles.actions}>
            <Button variant="secondary" style={FLEX_ONE_STYLE} onPress={onClose}>
              {t("pairing.device.notNow")}
            </Button>
            <Button
              style={FLEX_ONE_STYLE}
              loading={enable.isPending}
              onPress={() => enable.mutate()}
            >
              {t("pairing.device.enableRelay")}
            </Button>
          </View>
        </View>
      ) : configurable && relay?.configured === false ? (
        <Alert
          size="sm"
          variant="warning"
          description={t("pairing.device.pilsnerRelayDisabled")}
          testID="pilsner-pairing-relay-disabled"
        />
      ) : interact && client && canReviewInteract ? (
        <InteractInvitation client={client} serverId={serverId} onBack={() => setInteract(false)} />
      ) : state.phase === "ready" ? (
        <>
          <Text style={styles.consentDescription}>{t("pairing.device.pilsnerPrivate")}</Text>
          <PilsnerInvitationQr
            key={state.expiresAt}
            token={state.token}
            getValidToken={invitation.getValidToken}
          />
          <Button
            variant="outline"
            leftIcon={copied ? Check : Copy}
            onPress={() => void copy()}
            testID="pilsner-pairing-invitation-copy"
          >
            {t(copied ? "pairing.device.copied" : "pairing.device.pilsnerCopy")}
          </Button>
          <Text style={styles.directHint}>
            {t("pairing.device.pilsnerCommand", { command: "pilsner host add - --name DEVICE" })}
          </Text>
          {copyError ? (
            <Alert size="sm" variant="error" description={t("pairing.device.pilsnerCopyFailed")} />
          ) : null}
        </>
      ) : (
        <>
          {state.phase === "unconfigured" ? (
            <Alert
              size="sm"
              variant="warning"
              description={t("pairing.device.pilsnerRelayDisabled")}
              testID="pilsner-pairing-relay-disabled"
            />
          ) : null}
          {state.phase === "expired" || state.phase === "error" ? (
            <Alert
              size="sm"
              variant={state.phase === "expired" ? "warning" : "error"}
              description={t(state.phase === "expired" ? "pairing.device.pilsnerExpired" : "pairing.device.failedToLoadOffer")}
            />
          ) : null}
          <Button
            variant="default"
            loading={state.phase === "loading"}
            disabled={!client}
            onPress={generate}
            testID="pilsner-pairing-invitation-generate"
          >
            {t("pairing.device.pilsnerGenerate")}
          </Button>
          {canReviewInteract && state.phase !== "loading" && state.phase !== "unconfigured" ? (
            <Button
              variant="outline"
              onPress={() => setInteract(true)}
              testID="pilsner-interact-pairing-open"
            >
              {t("pairing.device.interactReview")}
            </Button>
          ) : null}
        </>
      )}
    </View>
  );
}

function InteractInvitation({
  client,
  serverId,
  onBack,
}: {
  client: NonNullable<ReturnType<typeof useHostRuntimeClient>>;
  serverId: string;
  onBack: () => void;
}) {
  const { t } = useTranslation();
  const [invitation] = useState(createPilsnerPairingInvitation);
  const state = useSyncExternalStore(invitation.subscribe, invitation.getState, invitation.getState);
  const [review, setReview] = useState<(Awaited<ReturnType<typeof client.reviewInteractPairing>> & {
    deadline: number;
  }) | null>(null);
  const [reviewError, setReviewError] = useState(false);
  const [copied, setCopied] = useState(false);
  const [copyError, setCopyError] = useState(false);
  const current = useRef(0);

  useLayoutEffect(() => {
    const generation = ++current.current;
    const startedAt = Date.now();
    let expiry: ReturnType<typeof setTimeout> | undefined;
    const release = client.subscribeConnectionStatus((connection) => {
      if (connection.status !== "connected") {
        current.current++;
        invitation.reset();
        setReview(null);
        setReviewError(true);
      }
    });
    void client.reviewInteractPairing(serverId).then((next) => {
      if (current.current !== generation) return;
      const deadline = startedAt + next.expiresInMs;
      if (deadline <= Date.now()) {
        setReviewError(true);
        return;
      }
      expiry = setTimeout(() => {
        setReview(null);
        setReviewError(true);
      }, deadline - Date.now());
      setReview({ ...next, deadline });
    }).catch(() => {
      if (current.current === generation) setReviewError(true);
    });
    return () => {
      current.current++;
      release();
      clearTimeout(expiry);
      invitation.reset();
    };
  }, [client, invitation, serverId]);

  function confirm() {
    if (!review || Date.now() >= review.deadline || !client.isConnected) return;
    void invitation.generate(async () => {
      const offer = await client.createInteractPairing(serverId, review.reviewId);
      return { url: offer.invitation, relayEnabled: true, expiresInMs: offer.expiresInMs };
    });
  }

  function getValidToken() {
    return client.isConnected ? invitation.getValidToken() : null;
  }

  async function copy() {
    const token = getValidToken();
    if (!token) return;
    try {
      if (!(await Clipboard.setStringAsync(token))) throw new Error();
      setCopied(true);
      setCopyError(false);
    } catch {
      setCopyError(true);
    }
  }

  return (
    <View style={styles.offer} testID="pilsner-interact-pairing">
      <Text style={styles.consentTitle}>{t("pairing.device.interactTitle")}</Text>
      {state.phase === "ready" ? (
        <>
          <Text style={styles.consentDescription}>{t("pairing.device.pilsnerPrivate")}</Text>
          <PilsnerInvitationQr key={state.expiresAt} token={state.token} getValidToken={getValidToken} />
          <Button variant="outline" leftIcon={copied ? Check : Copy} onPress={() => void copy()}
            testID="pilsner-interact-pairing-copy">
            {t(copied ? "pairing.device.copied" : "pairing.device.pilsnerCopy")}
          </Button>
          {copyError ? (
            <Alert size="sm" variant="error" description={t("pairing.device.pilsnerCopyFailed")} />
          ) : null}
        </>
      ) : (
        <>
          <Text style={styles.consentDescription}>{t("pairing.device.interactDescription")}</Text>
          <Text style={styles.consentDescription}>{t("pairing.device.interactMembership")}</Text>
          {review ? <Text style={styles.directHint}>
            {t("pairing.device.interactHost", { serverId: review.serverId, relay: review.relayOrigin })}
          </Text> : null}
          {reviewError || state.phase === "error" || state.phase === "expired" ? (
            <Alert size="sm" variant="warning" description={t(
              state.phase === "expired" ? "pairing.device.pilsnerExpired" : "pairing.device.interactReviewError",
            )} />
          ) : !review ? (
            <ThemedLoadingSpinner />
          ) : (
            <Button variant="default" loading={state.phase === "loading"} onPress={confirm}
              testID="pilsner-interact-pairing-confirm">
              {t("pairing.device.interactConfirm")}
            </Button>
          )}
        </>
      )}
      <Button variant="secondary" onPress={onBack} testID="pilsner-interact-pairing-back">
        {t(state.phase === "ready" ? "common.actions.back" : "common.actions.cancel")}
      </Button>
    </View>
  );
}

function PilsnerInvitationQr({
  token,
  getValidToken,
}: {
  token: string;
  getValidToken: () => string | null;
}) {
  const { t } = useTranslation();
  const [visible, setVisible] = useState(false);
  return (
    <View style={styles.offer}>
      <Button
        variant="outline"
        accessibilityState={{ expanded: visible }}
        onPress={() => {
          if (visible) setVisible(false);
          else if (getValidToken() === token) setVisible(true);
        }}
        testID="pilsner-pairing-invitation-qr-toggle"
      >
        {t(visible ? "pairing.device.pilsnerHideQr" : "pairing.device.pilsnerShowQr")}
      </Button>
      {visible ? <PilsnerInvitationQrImage token={token} /> : null}
    </View>
  );
}

function PilsnerInvitationQrImage({ token }: { token: string }) {
  const { t } = useTranslation();
  const [tileWidth, setTileWidth] = useState(0);
  const image = useMemo(() => {
    try {
      return createPilsnerPairingQrImage(token);
    } catch {
      return null;
    }
  }, [token]);
  if (!image) return <Text style={styles.hint}>{t("pairing.device.qrUnavailable")}</Text>;
  const hint = t("pairing.device.pilsnerQrHint");
  return (
    <>
      <View
        style={[styles.pilsnerQrTile, { height: tileWidth }]}
        onLayout={({ nativeEvent }) => setTileWidth(nativeEvent.layout.width)}
        testID="pilsner-pairing-invitation-qr"
      >
        {tileWidth > 0 ? (
          <Svg
            width="100%"
            height="100%"
            viewBox={`0 0 ${image.size} ${image.size}`}
            accessible
            accessibilityRole="image"
            accessibilityLabel={t("pairing.device.qrAccessibility")}
          >
            <Rect width={image.size} height={image.size} fill="#fff" />
            <Path d={image.path} fill="#000" />
          </Svg>
        ) : null}
      </View>
      <Text style={styles.hint} accessibilityLiveRegion="polite">{hint}</Text>
    </>
  );
}

function LegacyPairDeviceSection({ serverId, onClose, onOpenPassword }: PairDeviceSectionProps) {
  const { t } = useTranslation();
  const client = useHostRuntimeClient(serverId);
  const runtimeSnapshot = useHostRuntimeSnapshot(serverId);
  const serverInfo = useSessionStore((state) => state.sessions[serverId]?.serverInfo ?? null);
  const isConnected = runtimeSnapshot?.connectionStatus === "online";
  const isDisconnected =
    runtimeSnapshot?.connectionStatus === "offline" ||
    runtimeSnapshot?.connectionStatus === "error";
  const { patchConfig } = useDaemonConfig(serverId);
  const [copied, setCopied] = useState(false);
  const serverFeatures = serverInfo?.features ?? client?.getLastServerInfoMessage()?.features;
  const supportsPairingRpc = serverFeatures?.daemonStatusRpc === true;
  const canConfigureRelay = supportsPairingRpc && serverFeatures?.relayConfig === true;
  const passwordConfigured = serverInfo?.passwordConfigured === true;
  const canSetPassword = canOfferSetPassword(serverInfo, serverFeatures, onOpenPassword);

  const pairingQuery = useFetchQuery({
    queryKey: daemonPairingOfferQueryKey(serverId),
    queryFn: async () => {
      if (!client) throw new Error(t("workspace.terminal.hostDisconnected"));
      return client.getDaemonPairingOffer();
    },
    enabled: supportsPairingRpc && Boolean(client && isConnected),
    dataShape: "value",
    staleTimeMs: 5 * 60 * 1000,
    retry: 1,
  });

  const enableRelay = useMutation({
    mutationFn: async () => {
      if (client?.getLastServerInfoMessage()?.features?.relayConfig !== true) {
        throw new Error(t("pairing.device.openOnHost"));
      }
      const config = await patchConfig({ relay: { enabled: true } });
      if (!config) throw new Error(t("workspace.terminal.hostDisconnected"));
      return pairingQuery.refetch();
    },
  });

  const qrQuery = useFetchQuery({
    queryKey: ["daemon-pairing-offer-qr", pairingQuery.data?.url],
    queryFn: () =>
      QRCode.toString(pairingQuery.data?.url ?? "", {
        type: "svg",
        errorCorrectionLevel: "M",
        margin: 1,
      }),
    enabled: Boolean(pairingQuery.data?.url),
    dataShape: "value",
    staleTimeMs: 5 * 60 * 1000,
  });

  const pairingUrl = pairingQuery.data?.url;
  const handleCopyLink = useCallback(async () => {
    if (!pairingUrl) return;
    await Clipboard.setStringAsync(pairingUrl);
    setCopied(true);
    setTimeout(() => setCopied(false), 2000);
  }, [pairingUrl]);
  const handleCopyPress = useCallback(() => {
    void handleCopyLink();
  }, [handleCopyLink]);
  const handleRetry = useCallback(() => {
    void pairingQuery.refetch();
  }, [pairingQuery]);
  const handleEnableRelay = useCallback(() => {
    enableRelay.mutate();
  }, [enableRelay]);

  const qrSvg = useMemo(() => qrQuery.data ?? null, [qrQuery.data]);

  return (
    <View testID="pair-device-content">
      <PairDeviceBody
        isPending={supportsPairingRpc && pairingQuery.isPending}
        isDisconnected={isDisconnected}
        error={pairingQuery.error}
        offer={pairingQuery.data}
        canConfigureRelay={canConfigureRelay}
        enablePending={enableRelay.isPending}
        enableError={enableRelay.error}
        qrSvg={qrSvg}
        qrError={qrQuery.isError}
        copied={copied}
        onRetry={handleRetry}
        onEnableRelay={handleEnableRelay}
        onClose={onClose}
        onCopy={handleCopyPress}
        passwordConfigured={passwordConfigured}
        canSetPassword={canSetPassword}
        onOpenPassword={onOpenPassword}
      />
    </View>
  );
}

interface PairDeviceBodyProps {
  isPending: boolean;
  isDisconnected: boolean;
  error: Error | null;
  offer: { relayEnabled: boolean; url: string } | undefined;
  canConfigureRelay: boolean;
  enablePending: boolean;
  enableError: Error | null;
  qrSvg: string | null;
  qrError: boolean;
  copied: boolean;
  onRetry: () => void;
  onEnableRelay: () => void;
  onClose: () => void;
  onCopy: () => void;
  passwordConfigured: boolean;
  canSetPassword: boolean;
  onOpenPassword?: () => void;
}

function PairDeviceBody(props: PairDeviceBodyProps) {
  const { t } = useTranslation();
  if (props.isDisconnected) {
    return (
      <OfferLoadError message={t("workspace.terminal.hostDisconnected")} onRetry={props.onRetry} />
    );
  }
  if (props.isPending) {
    return <Text style={styles.stateLine}>{t("pairing.device.loadingOffer")}</Text>;
  }
  if (props.error) {
    return <OfferLoadError message={props.error.message} onRetry={props.onRetry} />;
  }
  if (!props.offer?.relayEnabled) {
    return <RelayConsent {...props} />;
  }
  if (!props.offer.url) {
    return <Text style={styles.stateLine}>{t("pairing.device.unavailable")}</Text>;
  }
  return <PairingOffer {...props} offer={props.offer} />;
}

function OfferLoadError({ message, onRetry }: { message: string; onRetry: () => void }) {
  const { t } = useTranslation();
  return (
    <Alert size="sm" variant="error" description={message}>
      <Button variant="outline" leftIcon={RotateCw} onPress={onRetry}>
        {t("pairing.device.retry")}
      </Button>
    </Alert>
  );
}

function RelayConsent(props: PairDeviceBodyProps) {
  const { t } = useTranslation();
  let enableButtonLabel = t("pairing.device.enableRelay");
  if (props.enablePending) {
    enableButtonLabel = t("pairing.device.enablingRelay");
  } else if (props.enableError) {
    enableButtonLabel = t("pairing.device.retry");
  }
  return (
    <View style={styles.consent}>
      <View style={styles.hero}>
        <RelayHeroBadge />
        <Text style={styles.consentTitle}>{t("pairing.device.enableTitle")}</Text>
        <Text style={styles.consentDescription}>{t("pairing.device.enableDescription")}</Text>
        <ExternalLink
          href={RELAY_DOCS_URL}
          label={t("pairing.device.relayDocs")}
          accessibilityLabel={t("pairing.device.relayDocsAccessibility")}
        />
      </View>
      {props.enableError ? (
        <Alert size="sm" variant="error" description={props.enableError.message} />
      ) : null}
      {!props.canConfigureRelay ? (
        <Alert size="sm" variant="warning" description={t("pairing.device.openOnHost")} />
      ) : null}
      <View style={styles.actions}>
        <Button variant="secondary" style={FLEX_ONE_STYLE} onPress={props.onClose}>
          {t("pairing.device.notNow")}
        </Button>
        {props.canConfigureRelay ? (
          <Button
            variant="default"
            style={FLEX_ONE_STYLE}
            loading={props.enablePending}
            onPress={props.onEnableRelay}
          >
            {enableButtonLabel}
          </Button>
        ) : null}
      </View>
      <View style={styles.directRow}>
        <ThemedNetwork size={14} style={styles.directIcon} />
        <View style={styles.directContent}>
          <Text style={styles.directHint}>{t("pairing.device.directConnectionHint")}</Text>
          <ExternalLink
            href={TAILSCALE_DOCS_URL}
            label={t("pairing.device.tailscaleDocs")}
            accessibilityLabel={t("pairing.device.tailscaleDocsAccessibility")}
          />
        </View>
      </View>
    </View>
  );
}

function RelayHeroBadge() {
  return (
    <View style={styles.heroBadge}>
      <ThemedShieldCheck size={20} uniProps={accentBrightColorMapping} />
    </View>
  );
}

function PairingOffer(props: PairDeviceBodyProps & { offer: { url: string } }) {
  const { t } = useTranslation();
  const inputRef = useRef<EditingTextInputHandle>(null);
  useEffect(() => inputRef.current?.replaceText(props.offer.url), [props.offer.url]);
  return (
    <View style={styles.offer}>
      <Text style={styles.offerHint}>{t("pairing.device.hint")}</Text>
      <View style={styles.qrTile}>
        <PairingQr svg={props.qrSvg} isError={props.qrError} />
      </View>
      <View style={styles.linkRow}>
        <FormTextInput
          ref={inputRef}
          frameStyle={styles.linkFrame}
          inputStyle={styles.linkInput}
          initialValue={props.offer.url}
          readOnly
          monospace
          selectTextOnFocus
          accessibilityLabel={t("pairing.link.label")}
        />
        <Button variant="outline" leftIcon={props.copied ? Check : Copy} onPress={props.onCopy}>
          {props.copied ? t("pairing.device.copied") : t("pairing.device.copy")}
        </Button>
      </View>
      {props.passwordConfigured ? (
        <Alert
          size="sm"
          variant="info"
          description={t("pairing.device.passwordProtected")}
          testID="pairing-password-protected-alert"
        />
      ) : (
        <Alert
          size="sm"
          variant="warning"
          description={t("pairing.device.securityWarning")}
          testID="pairing-no-password-alert"
        >
          {props.canSetPassword && props.onOpenPassword ? (
            <Button
              variant="secondary"
              size="sm"
              onPress={props.onOpenPassword}
              testID="pairing-set-password-button"
            >
              {t("devices.password.setAction")}
            </Button>
          ) : null}
        </Alert>
      )}
    </View>
  );
}

function PairingQr({ svg, isError }: { svg: string | null; isError: boolean }) {
  const { t } = useTranslation();
  if (svg) {
    return (
      <SvgXml
        xml={svg}
        width="100%"
        height="100%"
        accessibilityRole="image"
        accessibilityLabel={t("pairing.device.qrAccessibility")}
      />
    );
  }
  if (isError) {
    return <Text style={styles.hint}>{t("pairing.device.qrUnavailable")}</Text>;
  }
  return <ThemedLoadingSpinner size="small" uniProps={foregroundMutedColorMapping} />;
}

const styles = StyleSheet.create((theme) => ({
  stateLine: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.base,
    textAlign: "center",
    paddingVertical: theme.spacing[6],
  },
  consent: {
    gap: theme.spacing[4],
  },
  hero: {
    alignItems: "flex-start",
    gap: theme.spacing[2],
  },
  heroBadge: {
    width: 48,
    height: 48,
    borderRadius: theme.borderRadius.full,
    backgroundColor: theme.colors.surface2,
    borderWidth: 1,
    borderColor: theme.colors.border,
    alignItems: "center",
    justifyContent: "center",
    marginBottom: theme.spacing[1],
  },
  consentTitle: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.base,
    fontWeight: theme.fontWeight.medium,
  },
  consentDescription: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.base,
    lineHeight: theme.fontSize.base * 1.5,
  },
  actions: {
    flexDirection: "row",
    gap: theme.spacing[3],
  },
  directRow: {
    flexDirection: "row",
    alignItems: "flex-start",
    gap: theme.spacing[2],
    borderTopWidth: 1,
    borderTopColor: theme.colors.border,
    paddingTop: theme.spacing[4],
  },
  directIcon: {
    color: theme.colors.foregroundMuted,
    marginTop: 1, // optical: seats the glyph on the hint's first text line
  },
  directContent: {
    flex: 1,
    alignItems: "flex-start",
    gap: theme.spacing[2],
  },
  directHint: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
    lineHeight: theme.fontSize.sm * 1.5,
  },
  offer: {
    gap: theme.spacing[3],
  },
  offerHint: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.base,
    textAlign: "center",
  },
  qrTile: {
    alignSelf: "center",
    alignItems: "center",
    justifyContent: "center",
    // Keep the padded tile inside narrow mobile sheets while retaining the
    // compact desktop size when the parent has room.
    width: "100%",
    maxWidth: 224,
    aspectRatio: 1,
    padding: theme.spacing[3],
    borderRadius: theme.borderRadius.xl,
    borderWidth: 1,
    borderColor: theme.colors.border,
    backgroundColor: theme.colors.palette.white,
  },
  pilsnerQrTile: {
    alignSelf: "center",
    width: 288,
    maxWidth: "100%",
    backgroundColor: "#fff",
  },
  linkRow: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[2],
  },
  linkFrame: {
    flex: 1,
    minWidth: 0,
  },
  linkInput: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
  },
  hint: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
  },
}));
