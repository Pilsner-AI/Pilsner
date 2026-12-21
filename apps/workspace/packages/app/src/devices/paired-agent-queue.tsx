import { useLayoutEffect, useRef, useState } from "react";
import { Text, View } from "react-native";
import { useTranslation } from "react-i18next";
import { StyleSheet } from "react-native-unistyles";
import type { PaseoApi } from "@getpaseo/client";
import { Button } from "@/components/ui/button";
import { Field, FormTextInput } from "@/components/ui/form-field";
import type { EditingTextInputHandle } from "@/components/ui/text-input";

const MAX_PROMPT_BYTES = 12 * 1024;
const encoder = new TextEncoder();

type Status = "idle" | "pending" | "accepted" | "uncertain";

export function PairedPromptQueue({
  route,
  signal,
  agentId,
  enabled,
}: {
  route: PaseoApi;
  signal: AbortSignal;
  agentId: string;
  enabled: boolean;
}) {
  const { t } = useTranslation();
  const input = useRef<EditingTextInputHandle | null>(null);
  const active = useRef(false);
  const pending = useRef(false);
  const draft = useRef("");
  const id = useRef<string | null>(null);
  const [text, setText] = useState("");
  const [status, setStatus] = useState<Status>("idle");
  useLayoutEffect(() => {
    active.current = true;
    return () => {
      active.current = false;
    };
  }, []);

  const tooLong = encoder.encode(text).byteLength > MAX_PROMPT_BYTES;
  const label = t("devices.hosts.agentReader.queue.label");
  const busy = status === "pending";

  function edit(value: string) {
    if (pending.current || value === draft.current) return;
    draft.current = value;
    id.current = null;
    setText(value);
    setStatus("idle");
  }

  async function send() {
    const value = draft.current;
    if (
      !enabled ||
      pending.current ||
      !active.current ||
      signal.aborted ||
      !value.trim() ||
      encoder.encode(value).byteLength > MAX_PROMPT_BYTES
    )
      return;
    const messageId = (id.current ??= globalThis.crypto.randomUUID());
    pending.current = true;
    setStatus("pending");
    try {
      await route.agents.ref(agentId).send(value, { messageId, activeTurnBehavior: "queue" });
      if (active.current && !signal.aborted) {
        draft.current = "";
        id.current = null;
        input.current?.replaceText("");
        setText("");
        setStatus("accepted");
      }
    } catch {
      if (active.current && !signal.aborted) setStatus("uncertain");
    } finally {
      pending.current = false;
    }
  }

  return (
    <View style={styles.composer} testID="devices-paired-agent-queue">
      <Field
        label={label}
        error={tooLong ? t("devices.hosts.agentReader.queue.tooLong") : undefined}
      >
        <FormTextInput
          ref={input}
          multiline
          accessibilityLabel={label}
          placeholder={t("devices.hosts.agentReader.queue.placeholder")}
          editable={!busy}
          onChangeText={edit}
          style={styles.input}
        />
      </Field>
      <View style={styles.actions}>
        <Button onPress={() => void send()} disabled={!enabled || busy || !text.trim() || tooLong}>
          {t("devices.hosts.agentReader.queue.send")}
        </Button>
      </View>
      {status !== "idle" ? (
        <Text accessibilityLiveRegion="polite" style={styles.note}>
          {t(`devices.hosts.agentReader.queue.${status}`)}
        </Text>
      ) : null}
    </View>
  );
}

const styles = StyleSheet.create((theme) => ({
  composer: {
    gap: theme.spacing[2],
    borderTopWidth: 1,
    borderTopColor: theme.colors.border,
    paddingTop: theme.spacing[3],
  },
  input: { minHeight: 72, textAlignVertical: "top" },
  actions: { flexDirection: "row", flexWrap: "wrap" },
  note: { color: theme.colors.foregroundMuted },
}));
