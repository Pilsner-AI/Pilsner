import type { DaemonClient } from "@getpaseo/client";
import type { HubExperimentScheduleStatus } from "@getpaseo/protocol/schedule/rpc-schemas";
import type { ExperimentScheduleTarget, ScheduleSummary } from "@getpaseo/protocol/schedule/types";
import { useLayoutEffect, useRef, useState } from "react";
import { Text, View } from "react-native";
import { StyleSheet } from "react-native-unistyles";
import { CheckboxRow } from "@/components/ui/checkbox";
import { Button } from "@/components/ui/button";
import { resolveScheduleTitle } from "@/utils/schedule-format";
import { copyToClipboard } from "@/utils/copy-to-clipboard";

type Props = {
  schedule: ScheduleSummary & { target: ExperimentScheduleTarget };
  serverId: string;
  client: Pick<DaemonClient, "getHubExperimentSchedule" | "setHubExperimentSchedule"> | null;
  connected: boolean;
  connectionEpoch?: number;
  pairedHubSupported?: boolean;
};

const healthCopy = {
  disabled: "Disabled",
  starting: "Starting",
  ready: "Listening for Hub requests",
  unavailable: "Unavailable",
};

function displayTime(seconds: number): string {
  const date = new Date(seconds * 1000);
  return Number.isNaN(date.getTime()) ? "Unknown" : date.toLocaleString();
}

function canEnablePickup(schedule: ScheduleSummary) {
  return schedule.status === "active" && schedule.maxRuns != null && schedule.maxRuns >= 1 && schedule.maxRuns <= 32 &&
    !!schedule.expiresAt && Date.parse(schedule.expiresAt) > Date.now();
}

export function ExperimentHubPickup({ schedule, serverId, client, connected, connectionEpoch, pairedHubSupported }: Props) {
  const [allowPairedTransfers, setAllowPairedTransfers] = useState(false);
  const [status, setStatus] = useState<HubExperimentScheduleStatus | null>(null);
  const [review, setReview] = useState<HubExperimentScheduleStatus | null>(null);
  const [showConfirmation, setShowConfirmation] = useState(false);
  const [showIdentifiers, setShowIdentifiers] = useState(false);
  const [pending, setPending] = useState<"refresh" | "change" | null>(null);
  const [note, setNote] = useState("");
  const [error, setError] = useState(false);
  const lock = useRef(false);
  const generation = useRef(0);
  const target = schedule.target;
  const sameHost = target.targetHostId === serverId;
  const checkScope = (receipt: HubExperimentScheduleStatus) => (
    receipt.scheduleId === schedule.id && receipt.workspaceId === target.workspaceId &&
    receipt.experimentId === target.experimentId && receipt.targetHostId === target.targetHostId &&
    !!receipt.workerId && !!receipt.hubOrigin
  );

  useLayoutEffect(() => {
    setStatus(null);
    setReview(null);
    setShowConfirmation(false);
    setAllowPairedTransfers(false);
    setPending(null);
    setNote("");
    setError(false);
    lock.current = false;
    return () => { generation.current++; };
  }, [client, connected, connectionEpoch, pairedHubSupported, serverId, schedule.id, schedule.status, schedule.updatedAt,
    schedule.maxRuns, schedule.expiresAt, target.workspaceId, target.experimentId, target.targetHostId]);

  useLayoutEffect(() => {
    if (!review) return;
    const expire = () => {
      setReview(null);
      setShowConfirmation(false);
      setNote("The review expired. Refresh Hub status before changing pickup.");
    };
    const delay = review.reviewExpiresAt * 1000 - Date.now();
    if (delay <= 0) { expire(); return; }
    const timeout = setTimeout(expire, Math.min(delay, 2_147_483_647));
    return () => clearTimeout(timeout);
  }, [review]);

  const refresh = async () => {
    if (!client || !connected || !sameHost || lock.current) return;
    const current = generation.current;
    lock.current = true;
    setPending("refresh");
    setStatus(null);
    setReview(null);
    setShowConfirmation(false);
    setNote("");
    setError(false);
    try {
      const receipt = await client.getHubExperimentSchedule(schedule.id);
      if (generation.current !== current) return;
      if (!checkScope(receipt)) throw new Error("Schedule scope changed");
      setStatus(receipt);
      if (receipt.reviewExpiresAt * 1000 > Date.now()) setReview(receipt);
      else setNote("The review expired. Refresh Hub status before changing pickup.");
    } catch {
      if (generation.current !== current) return;
      setError(true);
      setNote("Could not check Hub pickup. Verify that this host is registered with Hub and the workspace is approved, then refresh.");
    } finally {
      if (generation.current === current) {
        lock.current = false;
        setPending(null);
      }
    }
  };

  const canEnable = canEnablePickup(schedule);
  const toggleReview = () => {
    setNote("");
    setError(false);
    setShowIdentifiers(false);
    setAllowPairedTransfers(false);
    setShowConfirmation(!showConfirmation);
  };

  const copyTarget = async () => {
    if (!status || !sameHost || !connected || !checkScope(status)) return;
    const current = generation.current;
    // A setup target is a routing address, never the receipt or an authorization.
    const { hubOrigin, workerId, scheduleId, workspaceId, experimentId, targetHostId } = status;
    try {
      await copyToClipboard("pilsner-research-v1:" + JSON.stringify({
        hubOrigin, workerId, scheduleId, workspaceId, experimentId, targetHostId,
      }));
      if (current !== generation.current) return;
      setError(false);
      setNote("Target copied. Open New Research trigger in this Hub and paste it there.");
    } catch {
      if (current !== generation.current) return;
      setError(true);
      setNote("Clipboard unavailable. Enter the schedule and worker IDs in New Research trigger.");
    }
  };

  const change = async () => {
    if (!client || !connected || !sameHost || !showConfirmation || !review || lock.current) return;
    if (review.reviewExpiresAt * 1000 <= Date.now() || (!review.enabled && !canEnablePickup(schedule))) {
      setReview(null);
      setShowConfirmation(false);
      setNote("This schedule or review is no longer eligible. Refresh Hub status.");
      return;
    }
    const current = generation.current;
    const enabled = !review.enabled;
    const paired = enabled && pairedHubSupported && schedule.maxRuns === 1 && allowPairedTransfers;

    lock.current = true;
    setPending("change");
    setStatus(null);
    setReview(null);
    setShowConfirmation(false);
    setNote("");
    setError(false);
    try {
      const receipt = await client.setHubExperimentSchedule({
        scheduleId: schedule.id, enabled, reviewedRequestId: review.requestId,
        ...(paired ? { allowPairedTransfers: true } : {}),
      });
      if (generation.current !== current) return;
      if (!checkScope(receipt) || receipt.enabled !== enabled ||
          receipt.workerId !== review.workerId || receipt.hubOrigin !== review.hubOrigin ||
          receipt.allowPairedTransfers !== (paired ? true : undefined)) throw new Error("Unconfirmed Hub change");
      setStatus(receipt);
      setNote(enabled ? "Hub pickup enabled for this saved schedule." : "Hub pickup disabled for this saved schedule.");
    } catch {
      if (generation.current !== current) return;
      setError(true);
      setNote("The host did not confirm the change. Refresh Hub status before trying again.");
    } finally {
      if (generation.current === current) {
        lock.current = false;
        setPending(null);
      }
    }
  };

  return <View style={styles.card}>
    <Text accessibilityRole="header" style={styles.heading}>Hub measurement pickup</Text>
    <Text style={styles.copy}>Let this host accept Hub requests for this measurement. Hub and timed runs share the same run limit and expiry.</Text>
    {!sameHost ? <Text style={styles.copy}>Open this schedule on its target host to review Hub pickup.</Text>
      : !connected ? <Text style={styles.copy}>Reconnect to the schedule host to review Hub pickup.</Text>
        : !client ? <Text style={styles.copy}>Hub pickup controls are unavailable on this connection. Use a supported local owner connection.</Text>
          : <>
            {status ? <View style={styles.details}>
              <Text style={styles.heading}>{status.enabled ? "Pickup enabled" : "Pickup disabled"}</Text>
              <Text style={styles.copy}>Connector: {healthCopy[status.health]}</Text>
              {status.allowPairedTransfers ? <Text style={styles.copy}>Paired Hub transfers allowed for this one-use schedule. Restart clears this choice.</Text> : null}
              <Text selectable style={styles.copy}>Hub: {status.hubOrigin}</Text>
              <Text selectable style={styles.copy}>Worker: {status.workerId}</Text>
              <Text style={styles.copy}>Last poll: {status.lastPollAt ? displayTime(status.lastPollAt) : "Not reported"}</Text>
              <Text selectable style={styles.copy}>Last Hub run: {status.lastRunId ?? "Not reported"}</Text>
            </View> : null}
            <View style={styles.actions}>
              <Button variant="outline" disabled={!!pending} loading={pending === "refresh"} onPress={() => void refresh()}>Refresh Hub status</Button>
              {status ? <Button variant="outline" disabled={!!pending} onPress={() => void copyTarget()}>Copy Hub target</Button> : null}
              {review ? <Button disabled={!!pending || (!review.enabled && !canEnable)} aria-expanded={showConfirmation}
                onPress={toggleReview}>{showConfirmation ? "Close review" : review.enabled ? "Review disable pickup" : "Review enable pickup"}</Button> : null}
            </View>
            {status && !status.enabled && !canEnable ? <Text style={styles.copy}>Only an active schedule with a run limit and future expiry can be enabled.</Text> : null}
            {showConfirmation && review ? <View style={styles.details}>
              <Text accessibilityRole="header" style={styles.heading}>{review.enabled ? "Disable Hub pickup?" : "Enable Hub pickup?"}</Text>
              <Text style={styles.heading}>{resolveScheduleTitle(schedule)}</Text>
              <Text style={styles.copy}>Hub: {review.hubOrigin} · Worker {review.workerId.slice(-8)}</Text>
              <Text style={styles.copy}>Run limit: {schedule.maxRuns}. Ends {schedule.expiresAt ? new Date(schedule.expiresAt).toLocaleString() : "when the limit is reached"}.</Text>
              <Button variant="outline" aria-expanded={showIdentifiers} onPress={() => setShowIdentifiers(!showIdentifiers)}>
                {showIdentifiers ? "Hide target IDs" : "Show target IDs"}
              </Button>
              {showIdentifiers ? <View style={styles.details}>
                <Text selectable style={styles.copy}>Schedule: {review.scheduleId}</Text>
                <Text selectable style={styles.copy}>Workspace: {review.workspaceId}</Text>
                <Text selectable style={styles.copy}>Experiment: {review.experimentId}</Text>
                <Text selectable style={styles.copy}>Target host: {review.targetHostId}</Text>
              </View> : null}
              <Text style={styles.copy}>{review.enabled ? "Stop accepting new Hub requests here. Measurements already accepted and the local schedule can still run." : "Queued Hub requests can start immediately. Pickup turns off when this host restarts."}</Text>
              {!review.enabled && canEnable && pairedHubSupported && schedule.maxRuns === 1 ? <>
                <CheckboxRow accessibilityLabel="Allow paired Hub transfers" checked={allowPairedTransfers}
                  onToggle={() => setAllowPairedTransfers(value => !value)}>
                  <Text style={styles.copy}>Allow paired Hub transfers</Text>
                </CheckboxRow>
                <Text style={styles.copy}>Allow paired workspace Editors with Interact access to place a Hub transfer for this exact schedule and measurement. Hub and timed runs share its single use and expiry. Keep the result in Research on this host. Restart clears this choice.</Text>
              </> : null}
              <View style={styles.actions}>
                <Button variant="outline" onPress={toggleReview}>Cancel change</Button>
                <Button disabled={!review.enabled && !canEnable} onPress={() => void change()}>{review.enabled ? "Disable Hub pickup" : "Enable Hub pickup"}</Button>
              </View>
            </View> : null}
            {pending === "change" ? <Text role="status" style={styles.copy}>Confirming Hub pickup change...</Text> : null}
            {note ? <Text role={error ? "alert" : "status"} style={styles.copy}>{note}</Text> : null}
          </>}
  </View>;
}

const styles = StyleSheet.create((theme) => ({
  card: { padding: 12, gap: 9, borderRadius: 12, backgroundColor: theme.colors.surface1 },
  details: { gap: 5 },
  heading: { color: theme.colors.foreground, fontWeight: "700" },
  copy: { color: theme.colors.foregroundMuted, fontSize: 13 },
  actions: { flexDirection: "row", flexWrap: "wrap", gap: 6 },
}));
