import type { DaemonClient } from "@getpaseo/client";
import type { HubSwarmScheduleStatus } from "@getpaseo/protocol/schedule/rpc-schemas";
import type { ScheduleSummary, SwarmScheduleTarget } from "@getpaseo/protocol/schedule/types";
import { useLayoutEffect, useRef, useState } from "react";
import { Text, View } from "react-native";
import { StyleSheet } from "react-native-unistyles";
import { Button } from "@/components/ui/button";
import { Field, FormTextInput } from "@/components/ui/form-field";
import { copyToClipboard } from "@/utils/copy-to-clipboard";

type Props = {
  schedule: ScheduleSummary & { target: SwarmScheduleTarget };
  client: Pick<DaemonClient, "getHubSwarmSchedule" | "setHubSwarmSchedule"> | null;
  connectionEpoch?: number;
};

const healthCopy = {
  disabled: "Disabled",
  starting: "Starting",
  ready: "Listening for Hub requests",
  unavailable: "Unavailable",
};

function matchesSchedule(status: HubSwarmScheduleStatus, schedule: Props["schedule"]) {
  const target = schedule.target;
  return status.scheduleId === schedule.id && status.targetHostId === target.targetHostId &&
    status.workspaceId === target.workspaceId && status.swarmId === target.swarmId &&
    status.definitionDigest === target.definitionDigest && status.policyRevision === target.policyRevision &&
    status.maxRuns === schedule.maxRuns && !!schedule.expiresAt &&
    Date.parse(status.expiresAt) === Date.parse(schedule.expiresAt);
}

function targetAddress(status: HubSwarmScheduleStatus) {
  const { hubOrigin, workerId, scheduleId, workspaceId, swarmId, targetHostId, definitionDigest, policyRevision } = status;
  return "pilsner-swarm-v1:" + JSON.stringify({
    hubOrigin, workerId, scheduleId, workspaceId, swarmId, targetHostId, definitionDigest, policyRevision,
  });
}

export function SwarmHubPickup({ schedule, client, connectionEpoch }: Props) {
  const [status, setStatus] = useState<HubSwarmScheduleStatus | null>(null);
  const [review, setReview] = useState<HubSwarmScheduleStatus | null>(null);
  const [reviewing, setReviewing] = useState(false);
  const [name, setName] = useState("");
  const [version, setVersion] = useState("");
  const [pending, setPending] = useState<"refresh" | "change" | null>(null);
  const [message, setMessage] = useState<{ text: string; error?: boolean } | null>(null);
  const generation = useRef(0);
  const locked = useRef(false);
  const target = schedule.target;

  useLayoutEffect(() => {
    setStatus(null);
    setReview(null);
    setReviewing(false);
    setName("");
    setVersion("");
    setPending(null);
    setMessage(null);
    locked.current = false;
    return () => { generation.current++; };
  }, [client, connectionEpoch, schedule.id, schedule.updatedAt, schedule.status, schedule.maxRuns, schedule.expiresAt,
    target.targetHostId, target.workspaceId, target.swarmId, target.policyRevision, target.definitionDigest]);

  useLayoutEffect(() => {
    if (!review) return;
    const expire = () => {
      setReview(null);
      setReviewing(false);
      setMessage({ text: "The review expired. Refresh Hub status before changing pickup." });
    };
    const delay = review.reviewExpiresAt * 1000 - Date.now();
    if (delay <= 0) { expire(); return; }
    const timer = setTimeout(expire, Math.min(delay, 2_147_483_647));
    return () => clearTimeout(timer);
  }, [review]);

  const refresh = async () => {
    if (!client || locked.current) return;
    const current = generation.current;
    locked.current = true;
    setStatus(null);
    setReview(null);
    setReviewing(false);
    setPending("refresh");
    setMessage(null);
    try {
      const receipt = await client.getHubSwarmSchedule(schedule.id);
      if (generation.current !== current) return;
      if (!matchesSchedule(receipt, schedule)) throw new Error("Schedule scope changed");
      setStatus(receipt);
      setReview(receipt);
    } catch {
      if (generation.current === current) setMessage({
        error: true, text: "Could not check Hub pickup. Verify that this host is registered with Hub and this workspace is approved, then refresh.",
      });
    } finally {
      if (generation.current === current) {
        locked.current = false;
        setPending(null);
      }
    }
  };

  const toggleReview = () => {
    setMessage(null);
    setName("");
    setVersion("");
    setReviewing(!reviewing);
  };

  const copyTarget = async () => {
    if (!client || !status || !matchesSchedule(status, schedule)) return;
    const current = generation.current;
    try {
      // The address describes only the fixed routing scope; a local review grants pickup.
      await copyToClipboard(targetAddress(status));
      if (generation.current === current) setMessage({ text: "Target copied. Paste it into New Swarm trigger in this Hub." });
    } catch {
      if (generation.current === current) setMessage({ error: true, text: "Could not copy the Swarm Hub target." });
    }
  };

  const canReview = !!review && (review.enabled
    ? !!review.trigger && !!review.revision
    : review.runnable && review.runCount < review.maxRuns &&
      schedule.status === "active" && Date.parse(review.expiresAt) > Date.now());
  const revision = Number(version);
  const validConsent = /^[a-z][a-z0-9_-]{0,63}$/.test(name) &&
    /^[1-9][0-9]*$/.test(version) && Number.isSafeInteger(revision) &&
    (!review?.trigger || name === review.trigger) && (!review?.revision || revision === review.revision);
  const change = async () => {
    if (!client || locked.current || !review || !reviewing || !canReview || !validConsent ||
        !matchesSchedule(review, schedule) || review.reviewExpiresAt * 1000 <= Date.now() ||
        (!review.enabled && Date.parse(review.expiresAt) <= Date.now())) return;
    const current = generation.current;
    const enabled = !review.enabled;
    locked.current = true;
    setPending("change");
    setStatus(null);
    setReview(null);
    setReviewing(false);
    setMessage(null);
    try {
      const receipt = await client.setHubSwarmSchedule({
        scheduleId: schedule.id, reviewedRequestId: review.requestId, enabled, trigger: name, revision,
      });
      if (generation.current !== current) return;
      if (!matchesSchedule(receipt, schedule) || receipt.workerId !== review.workerId ||
          receipt.hubOrigin !== review.hubOrigin || receipt.enabled !== enabled ||
          (enabled && (receipt.trigger !== name || receipt.revision !== revision))) throw new Error("Unconfirmed change");
      setStatus(receipt);
      setMessage({ text: enabled ? "Hub pickup enabled for this Swarm schedule." : "Hub pickup disabled for this Swarm schedule." });
    } catch {
      if (generation.current === current) setMessage({
        error: true, text: "The host did not confirm the change. Refresh Hub status before trying again.",
      });
    } finally {
      if (generation.current === current) {
        locked.current = false;
        setPending(null);
      }
    }
  };

  const shown = reviewing ? review : status;
  return <View style={styles.card}>
    <Text accessibilityRole="header" style={styles.heading}>Hub Swarm pickup</Text>
    <Text style={styles.copy}>Hub requests only queue Swarm runs. They do not dispatch steps or start providers. Hub, timer, and manual invocations share one run limit and expiry. The pickup grant expires when this host restarts.</Text>
    {!client ? <Text style={styles.copy}>Reconnect to the schedule host to review Hub pickup.</Text> : <>
      {shown ? <View style={styles.details}>
        <Text style={styles.heading}>{shown.enabled ? "Pickup enabled" : "Pickup disabled"}</Text>
        <Text style={styles.copy}>Connector: {healthCopy[shown.health]}</Text>
        <Text selectable style={styles.copy}>Hub origin: {shown.hubOrigin}</Text>
        <Text selectable style={styles.copy}>Worker: {shown.workerId}</Text>
        <Text selectable style={styles.copy}>Target host: {shown.targetHostId}</Text>
        <Text selectable style={styles.copy}>Workspace: {shown.workspaceId}</Text>
        <Text selectable style={styles.copy}>Schedule: {shown.scheduleId}</Text>
        <Text selectable style={styles.copy}>Swarm: {shown.swarmId}</Text>
        <Text selectable style={styles.copy}>Definition digest: {shown.definitionDigest}</Text>
        <Text style={styles.copy}>Policy revision: {shown.policyRevision}</Text>
        <Text style={styles.copy}>Runs used: {shown.runCount} of {shown.maxRuns}</Text>
        <Text style={styles.copy}>Schedule ends: {new Date(shown.expiresAt).toLocaleString()}</Text>
        <Text selectable style={styles.copy}>Trigger name: {shown.trigger ?? (reviewing && name ? name : "Not bound")}</Text>
        <Text style={styles.copy}>Trigger revision: {shown.revision ?? (reviewing && version ? version : "Not bound")}</Text>
        {shown.lastPollAt ? <Text style={styles.copy}>Last poll: {new Date(shown.lastPollAt * 1000).toLocaleString()}</Text> : null}
        {shown.lastRunId ? <Text selectable style={styles.copy}>Last Hub run: {shown.lastRunId}</Text> : null}
      </View> : null}
      <View style={styles.actions}>
        <Button variant="outline" disabled={!!pending} loading={pending === "refresh"} onPress={() => void refresh()}
          testID="swarm-hub-refresh">Refresh Hub status</Button>
        {status ? <Button variant="outline" disabled={!!pending || reviewing} onPress={() => void copyTarget()}
          testID="swarm-hub-copy-target">Copy Swarm Hub target</Button> : null}
        {review && !reviewing ? <Button disabled={!!pending || !canReview} onPress={toggleReview}
          testID="swarm-hub-review">{review.enabled ? "Review disable pickup" : "Review enable pickup"}</Button> : null}
      </View>
      {review && !review.enabled && !canReview ? <Text style={styles.copy}>Pickup requires an active schedule with runs remaining and a future expiry.</Text> : null}
      {review && reviewing ? <View style={styles.details}>
        <Text accessibilityRole="header" style={styles.heading}>{review.enabled ? "Disable Hub Swarm pickup?" : "Enable Hub Swarm pickup?"}</Text>
        <Text style={styles.copy}>{review.enabled
          ? "Disabling refuses new Hub requests. Runs already queued and the local schedule remain."
          : "Pending requests for this exact Hub trigger can queue a Swarm run immediately."}</Text>
        <Text style={styles.copy}>Enter the exact trigger name and revision shown in Hub to confirm.</Text>
        <Field label="Exact Hub trigger name">
          <FormTextInput accessibilityLabel="Exact Hub trigger name" autoCapitalize="none" autoCorrect={false} maxLength={64}
            initialValue="" onChangeText={setName} />
        </Field>
        <Field label="Exact Hub trigger revision">
          <FormTextInput accessibilityLabel="Exact Hub trigger revision" keyboardType="number-pad" maxLength={16}
            initialValue="" onChangeText={setVersion} />
        </Field>
        <View style={styles.actions}>
          <Button variant="outline" onPress={toggleReview}>Cancel change</Button>
          <Button disabled={!!pending || !canReview || !validConsent} onPress={() => void change()}
            testID="swarm-hub-confirm">{review.enabled ? "Disable Hub Swarm pickup" : "Enable Hub Swarm pickup"}</Button>
        </View>
      </View> : null}
      {pending === "change" ? <Text role="status" style={styles.copy}>Confirming Hub pickup change...</Text> : null}
      {message ? <Text role={message.error ? "alert" : "status"} style={styles.copy}>{message.text}</Text> : null}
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
