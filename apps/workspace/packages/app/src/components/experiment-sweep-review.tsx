import type { ExperimentSweep, ExperimentSweepResult } from "@getpaseo/protocol/experiment";
import { StyleSheet, Text, View } from "react-native";

export function SweepReview({ plan, result, metric }: {
  plan: ExperimentSweep;
  result: ExperimentSweepResult;
  metric: string;
}) {
  const entries = [plan.find, ...plan.replacements];
  if (entries.length !== result.trials.length || result.selected >= entries.length) {
    return <Text accessibilityRole="alert" style={styles.hint}>Incomplete trial evidence. Refresh the ledger.</Text>;
  }
  const best = result.selected;
  return <View style={styles.box}>
    <Text accessibilityRole="header" style={styles.title}>Trial results</Text>
    <Text selectable style={styles.hint}>{plan.path}</Text>
    {result.trials.map((trial, index) => (
      <View key={trial.digest} style={[styles.trial, index === best && best > 0 && styles.chosen]}>
        <View style={styles.row}>
          <Text style={styles.title}>{index === 0 ? "Original" : "Alternative " + index}</Text>
          <Text style={styles.number}>{trial.value} {metric}</Text>
        </View>
        <Text selectable style={styles.code}>{JSON.stringify(entries[index])}</Text>
      </View>
    ))}
    {best > 0 ? <>
      <Text style={styles.title}>Best alternative: {best}</Text>
      <Text selectable style={styles.removed}>- {plan.find}</Text>
      <Text selectable style={styles.added}>+ {entries[best]}</Text>
      <Text selectable style={styles.hint}>Candidate digest: {result.trials[best].digest}</Text>
      <Text style={styles.hint}>Keep records the reviewed alternative. Your working files are unchanged.</Text>
    </> : <Text style={styles.hint}>No single alternative beat the original. Discard this run to try another sweep.</Text>}
  </View>;
}

const styles = StyleSheet.create({
  box: { marginVertical: 10, gap: 8 },
  title: { color: "#f7f8fa", fontSize: 13, fontWeight: "700" },
  hint: { color: "#b7c1d0", fontSize: 12, lineHeight: 18 },
  trial: { borderLeftWidth: 3, borderLeftColor: "#465365", paddingLeft: 10, paddingVertical: 6, gap: 4 },
  chosen: { borderLeftColor: "#f1b24a", backgroundColor: "#302a24" },
  row: { flexDirection: "row", justifyContent: "space-between", flexWrap: "wrap", gap: 6, paddingRight: 8 },
  number: { color: "#ffd27e", fontSize: 13, fontWeight: "700", fontVariant: ["tabular-nums"] },
  code: { color: "#d7dee8", fontSize: 13, lineHeight: 18 },
  added: { color: "#8bdfaf", backgroundColor: "#1b352e", padding: 6, borderRadius: 5 },
  removed: { color: "#ffb6b6", backgroundColor: "#39242a", padding: 6, borderRadius: 5 },
});
