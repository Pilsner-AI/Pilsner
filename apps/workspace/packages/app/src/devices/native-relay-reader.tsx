import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { Text, View } from "react-native";
import { useTranslation } from "react-i18next";
import { StyleSheet } from "react-native-unistyles";
import { Button } from "@/components/ui/button";
import { Field, FormTextInput } from "@/components/ui/form-field";
import type {
  RelayAgent,
  RelayCursor,
  RelayFailure,
  RelayLine,
  RelayLink,
  RelayRegistration,
} from "./native-relay-link-contract";

const key = "devices.nativeRelay";
const queueKey = "devices.hosts.agentReader.queue";
const maxPromptBytes = 12 * 1024;
const refreshDelays = [500, 1000, 2000, 4000, 8000];
type RefreshCycle = { timer?: ReturnType<typeof setTimeout> };

function hasNewAnswer(previous: RelayLine[], current: RelayLine[]) {
  // A bounded tail can lose its oldest lines as newer messages arrive.
  let overlap = Math.min(previous.length, current.length);
  while (
    overlap > 0 &&
    !current.slice(0, overlap).every((line, index) => {
      const old = previous[previous.length - overlap + index];
      return line.role === old.role && line.text === old.text;
    })
  ) {
    overlap--;
  }
  // Without an overlap we cannot distinguish new rows from replaced history.
  return (
    (overlap > 0 || previous.length === 0) &&
    current.slice(overlap).some((line) => line.role === "assistant")
  );
}

export function NativeRelayReader({
  link,
  host,
  onBack,
}: {
  link: RelayLink;
  host: RelayRegistration;
  onBack: () => void;
}) {
  const { t } = useTranslation();
  const [agents, setAgents] = useState<RelayAgent[]>([]);
  const [agent, setAgent] = useState<RelayAgent | null>(null);
  const [cursor, setCursor] = useState<string | null>(null);
  const [canQueue, setCanQueue] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<RelayFailure | null>(null);
  const pending = useRef(false);
  const generation = useRef(0);

  const invalidate = useCallback((failure: RelayFailure) => {
    // A failed read can mean the host revoked this device. Drop the whole view,
    // including the conversation's cursors and composer, until a fresh list succeeds.
    setAgent(null);
    setAgents([]);
    setCursor(null);
    setCanQueue(false);
    setError(failure);
  }, []);

  const load = useCallback(
    async (next?: string) => {
      if (pending.current) return;
      const request = generation.current;
      pending.current = true;
      setBusy(true);
      setError(null);
      try {
        const reply = await link({
          op: "agents",
          registrationId: host.registrationId,
          ...(next ? { cursor: next } : {}),
        });
        if (request !== generation.current) return;
        if (!reply.ok) {
          invalidate(reply.error);
          return;
        }
        setAgents((previous) =>
          next
            ? [
                ...new Map(
                  [...previous, ...reply.result.agents].map((item) => [item.id, item]),
                ).values(),
              ]
            : reply.result.agents,
        );
        setCursor(reply.result.nextCursor);
        setCanQueue(reply.result.canQueue);
      } catch {
        if (request === generation.current) invalidate("unavailable");
      } finally {
        if (request === generation.current) {
          pending.current = false;
          setBusy(false);
        }
      }
    },
    [host.registrationId, invalidate, link],
  );

  useEffect(() => {
    void load();
    return () => {
      generation.current++;
      pending.current = false;
    };
  }, [load]);
  return (
    <View style={styles.content} testID="native-relay-reader">
      <View style={styles.actions}>
        <Button variant="secondary" onPress={agent ? () => setAgent(null) : onBack}>
          {t("common.actions.back")}
        </Button>
      </View>
      {agent ? (
        <Conversation
          key={JSON.stringify([host.registrationId, agent.id])}
          link={link}
          registrationId={host.registrationId}
          agent={agent}
          listAllowsQueue={canQueue}
          onReadFailure={invalidate}
        />
      ) : (
        <>
          <Text style={styles.heading}>{host.label || host.serverId}</Text>
          {agents.map((result) => (
            <View key={result.id} style={styles.content}>
              <Button variant="secondary" disabled={busy} onPress={() => setAgent(result)}>
                {result.title || result.id}
              </Button>
              {result.status ? <Text style={styles.note}>{result.status}</Text> : null}
            </View>
          ))}
          {!busy && !error && agents.length === 0 ? (
            <Text style={styles.note}>{t(`${key}.noAgents`)}</Text>
          ) : null}
          <View style={styles.actions}>
            {cursor ? (
              <Button variant="secondary" disabled={busy} onPress={() => void load(cursor)}>
                {t(`${key}.moreAgents`)}
              </Button>
            ) : null}
            <Button variant="secondary" disabled={busy} loading={busy} onPress={() => void load()}>
              {t(`${key}.refresh`)}
            </Button>
          </View>
          {error ? (
            <Text accessibilityLiveRegion="polite" style={styles.error}>
              {t(`${key}.error.${error}`)}
            </Text>
          ) : null}
        </>
      )}
    </View>
  );
}

function Conversation({
  link,
  registrationId,
  agent,
  listAllowsQueue,
  onReadFailure,
}: {
  link: RelayLink;
  registrationId: string;
  agent: RelayAgent;
  listAllowsQueue: boolean;
  onReadFailure: (failure: RelayFailure) => void;
}) {
  const { t } = useTranslation();
  const [lines, setLines] = useState<RelayLine[]>([]);
  const [earlier, setEarlier] = useState<RelayCursor | null>(null);
  const [newer, setNewer] = useState<RelayCursor | null>(null);
  const [canQueue, setCanQueue] = useState(false);
  const [interactive, setInteractive] = useState(false);
  const [busy, setBusy] = useState(false);
  const pending = useRef(false);
  const generation = useRef(0);
  const action = useRef(0);
  const latestTail = useRef<RelayLine[]>([]);
  const refresh = useRef<RefreshCycle | null>(null);

  const cancelRefresh = useCallback(() => {
    action.current++;
    clearTimeout(refresh.current?.timer);
    refresh.current = null;
  }, []);

  const load = useCallback(
    async (
      direction: "tail" | "before" | "after",
      cursor?: RelayCursor,
      automatic?: RefreshCycle,
    ) => {
      if (pending.current) return;
      const request = generation.current;
      const current = () =>
        request === generation.current && (!automatic || refresh.current === automatic);
      if (!automatic) {
        pending.current = true;
        setBusy(true);
      }
      try {
        const reply = await link({
          op: "timeline",
          registrationId,
          agentId: agent.id,
          direction,
          ...(cursor ? { cursor } : {}),
        });
        if (!current()) return;
        if (!reply.ok) {
          cancelRefresh();
          onReadFailure(reply.error);
          return;
        }
        const page = reply.result;
        setCanQueue(page.canQueue);
        if (!page.canQueue) {
          cancelRefresh();
          setInteractive(false);
        }
        if (direction === "tail") latestTail.current = page.lines;
        setLines((previous) =>
          direction === "before"
            ? [...page.lines, ...previous]
            : direction === "after"
              ? [...previous, ...page.lines]
              : page.lines,
        );
        if (direction !== "after") setEarlier(page.earlier);
        if (direction !== "before") setNewer(page.newer);
        return page;
      } catch {
        if (current()) {
          cancelRefresh();
          onReadFailure("unavailable");
        }
      } finally {
        if (!automatic && request === generation.current) {
          pending.current = false;
          setBusy(false);
        }
      }
    },
    [agent.id, cancelRefresh, link, onReadFailure, registrationId],
  );

  useLayoutEffect(() => {
    latestTail.current = [];
    setLines([]);
    setEarlier(null);
    setNewer(null);
    setCanQueue(false);
    setInteractive(false);
    void load("tail");
    return () => {
      cancelRefresh();
      generation.current++;
      pending.current = false;
    };
  }, [cancelRefresh, load]);

  useLayoutEffect(() => {
    if (!listAllowsQueue) cancelRefresh();
  }, [cancelRefresh, listAllowsQueue]);

  const manualLoad = (direction: "tail" | "before" | "after", cursor?: RelayCursor) => {
    cancelRefresh();
    void load(direction, cursor);
  };

  function beginQueue() {
    cancelRefresh();
    const started = action.current;
    const baseline = latestTail.current;
    return () => {
      if (action.current !== started) return;
      const cycle: RefreshCycle = {};
      refresh.current = cycle;
      function schedule(attempt: number) {
        cycle.timer = setTimeout(async () => {
          if (refresh.current !== cycle) return;
          const page = await load("tail", undefined, cycle);
          if (refresh.current !== cycle) return;
          if (
            !page?.canQueue ||
            hasNewAnswer(baseline, page.lines) ||
            attempt + 1 >= refreshDelays.length
          ) {
            cancelRefresh();
            return;
          }
          schedule(attempt + 1);
        }, refreshDelays[attempt]);
      }
      schedule(0);
    };
  }
  return (
    <>
      <Text style={styles.heading}>{agent.title || agent.id}</Text>
      <Text style={styles.note}>
        {t(`${key}.${interactive && listAllowsQueue && canQueue ? "interact" : "observe"}`)}
      </Text>
      <View style={styles.actions}>
        {earlier ? (
          <Button variant="secondary" disabled={busy} onPress={() => manualLoad("before", earlier)}>
            {t(`${key}.earlier`)}
          </Button>
        ) : null}
        {newer ? (
          <Button variant="secondary" disabled={busy} onPress={() => manualLoad("after", newer)}>
            {t(`${key}.newer`)}
          </Button>
        ) : null}
        <Button
          variant="secondary"
          disabled={busy}
          loading={busy}
          onPress={() => manualLoad("tail")}
        >
          {t(`${key}.refresh`)}
        </Button>
      </View>
      {lines.map((line, index) => (
        <View key={index} style={styles.line}>
          <Text style={styles.note}>{t(`${key}.${line.role}`)}</Text>
          <Text style={styles.message} selectable>
            {line.text}
          </Text>
        </View>
      ))}
      {!busy && lines.length === 0 ? (
        <Text style={styles.note}>{t(`${key}.noMessages`)}</Text>
      ) : null}
      {listAllowsQueue && canQueue ? (
        <>
          <View style={styles.actions}>
            <Button
              variant="secondary"
              onPress={() => {
                cancelRefresh();
                setInteractive((value) => !value);
              }}
            >
              {t(`${key}.${interactive ? "switchObserve" : "switchInteract"}`)}
            </Button>
          </View>
          <View style={!interactive ? styles.hidden : undefined}>
            <Prompt
              link={link}
              registrationId={registrationId}
              agentId={agent.id}
              enabled={interactive && !busy}
              beginQueue={beginQueue}
            />
          </View>
        </>
      ) : null}
    </>
  );
}

function Prompt({
  link,
  registrationId,
  agentId,
  enabled,
  beginQueue,
}: {
  link: RelayLink;
  registrationId: string;
  agentId: string;
  enabled: boolean;
  beginQueue: () => () => void;
}) {
  const { t } = useTranslation();
  const [text, setText] = useState("");
  const [status, setStatus] = useState<"idle" | "pending" | "accepted" | RelayFailure>("idle");
  const [inputKey, setInputKey] = useState(0);
  const id = useRef<string | null>(null);
  const pending = useRef(false);
  const active = useRef(true);
  const tooLong = new TextEncoder().encode(text).byteLength > maxPromptBytes;

  useLayoutEffect(() => {
    active.current = true;
    return () => {
      active.current = false;
    };
  }, []);
  async function send() {
    if (!enabled || pending.current || !text.trim() || tooLong) return;
    const refreshAfterAcceptance = beginQueue();
    pending.current = true;
    setStatus("pending");
    try {
      const messageId = (id.current ??= globalThis.crypto.randomUUID());
      const reply = await link({ op: "queue", registrationId, agentId, prompt: text, messageId });
      if (!active.current) return;
      if (reply.ok && reply.result.accepted === true) {
        id.current = null;
        setText("");
        setInputKey((key) => key + 1);
        setStatus("accepted");
        refreshAfterAcceptance();
      } else {
        setStatus(reply.ok ? "uncertain" : reply.error);
      }
    } catch {
      if (active.current) setStatus("uncertain");
    } finally {
      pending.current = false;
    }
  }
  return (
    <View style={styles.content} testID="native-relay-prompt">
      <Field label={t(`${queueKey}.label`)} error={tooLong ? t(`${queueKey}.tooLong`) : undefined}>
        <FormTextInput
          key={inputKey}
          accessibilityLabel={t(`${queueKey}.label`)}
          placeholder={t(`${queueKey}.placeholder`)}
          multiline
          editable={status !== "pending"}
          onChangeText={(value) => {
            if (pending.current || text === value) return;
            id.current = null;
            setText(value);
            setStatus("idle");
          }}
        />
      </Field>
      <Button
        disabled={!enabled || !text.trim() || tooLong || status === "pending"}
        onPress={() => void send()}
      >
        {t(status === "uncertain" ? `${key}.retryQueue` : `${queueKey}.send`)}
      </Button>
      {status !== "idle" ? (
        <Text accessibilityLiveRegion="polite" style={styles.note}>
          {t(
            status === "invalid" || status === "unavailable"
              ? `${key}.error.${status}`
              : `${queueKey}.${status}`,
          )}
        </Text>
      ) : null}
    </View>
  );
}

const styles = StyleSheet.create((theme) => ({
  content: { width: "100%", gap: theme.spacing[3] },
  actions: { flexDirection: "row", flexWrap: "wrap", gap: theme.spacing[2] },
  heading: { color: theme.colors.foreground, fontWeight: "600" },
  message: { color: theme.colors.foreground },
  note: { color: theme.colors.foregroundMuted },
  error: { color: theme.colors.destructive },
  line: {
    padding: theme.spacing[3],
    backgroundColor: theme.colors.surface2,
    borderRadius: theme.borderRadius.lg,
    gap: theme.spacing[1],
  },
  hidden: { display: "none" },
}));
