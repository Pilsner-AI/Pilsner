import type { ExperimentDefinition } from "@getpaseo/protocol/experiment";
import { useState } from "react";
import { Text, View } from "react-native";
import { StyleSheet } from "react-native-unistyles";
import { Button } from "@/components/ui/button";
import { Field, FormTextInput } from "@/components/ui/form-field";
import { buildExperimentSchedule, experimentCadences } from "@/schedules/experiment-schedule";

export function ExperimentScheduleForm({ definition, destination, disabled, onSave, onClose }: {
  definition: ExperimentDefinition;
  destination: { label: string; serverId: string; workspaceId: string };
  disabled: boolean;
  onSave: (request: ReturnType<typeof buildExperimentSchedule>) => Promise<void>;
  onClose: () => void;
}) {
  const [cadenceIndex, setCadenceIndex] = useState(1);
  const [count, setCount] = useState("3");
  const [days, setDays] = useState("7");
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState("");
  async function submit() {
    if (saving || disabled) return;
    setSaving(true);
    setError("");
    try {
      await onSave(buildExperimentSchedule(definition, { ...destination, cadenceIndex, count, days, now: Date.now() }));
    } catch (error) { setError(error instanceof Error ? error.message : "Could not schedule the experiment."); }
    finally { setSaving(false); }
  }
  return <View style={styles.card}>
    <Text accessibilityRole="header" style={styles.heading}>Schedule built-in experiment</Text>
    <Text style={styles.copy}>Host: {destination.label}</Text>
    <Text selectable style={styles.copy}>Workspace: {destination.workspaceId}</Text>
    <Text selectable style={styles.copy}>Pinned baseline: {definition.baselineCommit}</Text>
    <Text style={styles.copy}>Each run has up to {definition.budget.wallClockSeconds} seconds. This schedule uses the saved evaluator and never starts an agent.</Text>
    <Field label="Cadence">
      <View style={styles.actions}>{experimentCadences.map(({ label }, index) => (
        <Button key={label} variant={cadenceIndex === index ? "default" : "outline"} aria-pressed={cadenceIndex === index} disabled={disabled || saving} onPress={() => setCadenceIndex(index)}>{label}</Button>
      ))}</View>
    </Field>
    <Field label="Run limit (1 to 32)">
      <FormTextInput accessibilityLabel="Experiment run limit" keyboardType="number-pad" initialValue={count} onChangeText={setCount} editable={!disabled && !saving} />
    </Field>
    <Field label="Schedule duration in days (1 to 30)">
      <FormTextInput accessibilityLabel="Experiment schedule duration" keyboardType="number-pad" initialValue={days} onChangeText={setDays} editable={!disabled && !saving} />
    </Field>
    {error ? <Text accessibilityRole="alert" style={styles.copy}>{error}</Text> : null}
    <View style={styles.actions}>
      <Button variant="outline" disabled={saving} onPress={onClose}>Cancel scheduling</Button>
      <Button disabled={disabled || saving} loading={saving} onPress={() => void submit()}>Create experiment schedule</Button>
    </View>
  </View>;
}

const styles = StyleSheet.create((theme) => ({
  card: { padding: 12, gap: 10, borderRadius: 12, backgroundColor: theme.colors.surface1 },
  heading: { color: theme.colors.foreground, fontWeight: "700" },
  copy: { color: theme.colors.foregroundMuted, fontSize: 13 },
  actions: { flexDirection: "row", flexWrap: "wrap", gap: 6 },
}));
