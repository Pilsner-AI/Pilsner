import { useCallback, useLayoutEffect, useRef, useState } from "react";
import { AppState, Pressable, StyleSheet, Text, TextInput, View } from "react-native";
import { copyToClipboard } from "@/utils/copy-to-clipboard";

export function useSwarmManagedApproval(scope: string | null) {
  const input = useRef<TextInput>(null);
  const approval = useRef<{ scope: string; value: string } | null>(null);
  const [validScope, setValidScope] = useState<string | null>(null);
  const clear = useCallback(() => {
    approval.current = null;
    input.current?.clear();
    setValidScope(null);
  }, []);

  useLayoutEffect(() => {
    clear();
    if (scope === null) return;
    const subscription = AppState.addEventListener("change", (state) => {
      if (state !== "active") clear();
    });
    return () => {
      approval.current = null;
      subscription.remove();
    };
  }, [scope, clear]);

  return {
    input,
    scope,
    clear,
    ready: scope !== null && validScope === scope,
    change(value: string) {
      const valid = scope !== null && value.length === 43 && /^[A-Za-z0-9_-]+$/.test(value);
      approval.current = valid ? { scope, value } : null;
      setValidScope(valid ? scope : null);
    },
    take() {
      const value = scope !== null && approval.current?.scope === scope ? approval.current.value : undefined;
      clear();
      return value;
    },
  };
}

export function SwarmManagedApprovalField({ label, target, approval, review }: {
  label: string;
  target: string;
  approval: ReturnType<typeof useSwarmManagedApproval>;
  review?: () => Promise<string>;
}) {
  const [resource, setResource] = useState("");
  const [pending, setPending] = useState(false);
  const [notice, setNotice] = useState("");
  const revision = useRef(0);
  useLayoutEffect(() => {
    setResource("");
    setNotice("");
    setPending(false);
    return () => { revision.current += 1; };
  }, [approval.scope]);
  const prepare = async () => {
    if (!review || pending) return;
    const current = ++revision.current;
    setNotice("");
    setPending(true);
    try {
      const value = await review();
      if (current === revision.current) setResource(value);
    } catch {
      if (current === revision.current) setNotice("Could not prepare the request. Refresh the swarm and review your changes.");
    } finally {
      if (current === revision.current) setPending(false);
    }
  };
  const copy = async () => {
    const current = revision.current;
    try {
      await copyToClipboard(resource);
      if (current === revision.current) setNotice("Approval request copied.");
    } catch {
      if (current === revision.current) setNotice("Select the request above to copy it.");
    }
  };
  return <View style={styles.field}>
    <Text style={styles.hint}>{target}</Text>
    {review ? <>
      {resource ? <>
        <Text style={styles.hint}>Share this request and the proposed change with your administrator.</Text>
        <Text selectable style={styles.resource}>{resource}</Text>
      </> : null}
      <Pressable accessibilityRole="button" disabled={pending} onPress={resource ? copy : prepare} style={styles.review}>
        <Text style={styles.action}>{resource ? "Copy approval request" : pending ? "Preparing request..." : "Prepare approval request"}</Text>
      </Pressable>
      {notice ? <Text accessibilityLiveRegion="polite" style={styles.hint}>{notice}</Text> : null}
    </> : null}
    <Text style={styles.hint}>{label} (43 characters)</Text>
    <TextInput ref={approval.input} onChangeText={approval.change} accessibilityLabel={label}
      secureTextEntry autoComplete="off" autoCapitalize="none" autoCorrect={false} spellCheck={false}
      textContentType="none" importantForAutofill="no" style={styles.input} />
  </View>;
}

const styles = StyleSheet.create({
  review: { alignSelf: "flex-start", paddingVertical: 9, paddingHorizontal: 10, backgroundColor: "#2c394b", borderRadius: 8 },
  action: { color: "#f7f8fa", fontSize: 13, fontWeight: "600" },
  resource: { color: "#e2e8f0", fontSize: 12, lineHeight: 17, flexShrink: 1 },
  field: { gap: 4 },
  hint: { color: "#abb8c8", fontSize: 12, lineHeight: 17 },
  input: { color: "#f7f8fa", borderWidth: 1, borderColor: "#68798f", borderRadius: 8, padding: 8, fontSize: 13 },
});
