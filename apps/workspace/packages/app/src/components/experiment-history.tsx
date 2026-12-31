import type { ExperimentMetric, ExperimentSnapshot } from "@getpaseo/protocol/experiment";
import { StyleSheet, Text, View } from "react-native";

function compatible(snapshot: ExperimentSnapshot, point: ExperimentMetric) {
  const { evaluator } = snapshot.definition;
  return point.name === evaluator.metricName && point.direction === evaluator.direction &&
    point.evaluatorVersion === evaluator.version && point.value.trim() !== "" &&
    Number.isFinite(Number(point.value)) && snapshot.runs.some(run => run.id === point.runId &&
      run.experimentId === snapshot.definition.id && run.baselineCommit === snapshot.definition.baselineCommit);
}

export function ExperimentHistory({ snapshot, comparison }: {
  snapshot: ExperimentSnapshot;
  comparison: ExperimentSnapshot | null;
}) {
  const points = snapshot.metricHistory?.filter(item => compatible(snapshot, item)).reverse() ?? [];
  if (points.length < 2) return null;
  const values = points.map(item => Number(item.value));
  const high = Math.max(...values);
  const low = Math.min(...values);
  const scale = Math.max(Math.abs(high), Math.abs(low)) || 1;
  const extent = high / scale - low / scale;
  const latest = points.find(item => item.runId === snapshot.runs[0]?.id);
  const previous = comparison
    ? comparison.metrics.find(item => item.runId === comparison.inspectedRunId &&
        compatible(snapshot, item) && comparison.attempts.some(a => a.id === item.attemptId &&
          a.status === "measured" && a.metricValue === item.value))
    : points.at(-2);
  const delta = latest && previous ? Number(latest.value) - Number(previous.value) : NaN;
  const improving = latest?.direction === "lowerIsBetter" ? delta < 0 : delta > 0;
  return <View style={styles.panel}>
    <Text accessibilityRole="header" style={styles.heading}>{snapshot.definition.evaluator.metricName} over {points.length} runs</Text>
    <Text style={styles.note}>Oldest to newest. {snapshot.definition.evaluator.direction === "lowerIsBetter" ? "Lower" : "Higher"} is better.</Text>
    <View style={styles.plot} accessible accessibilityRole="image"
      accessibilityLabel={"Measurements, oldest first: " + points.map(p => p.value).join(", ")}>
      {points.map((point, i) => {
        const percent = extent > 0 ? (values[i] / scale - low / scale) / extent : 0.5;
        return <View key={point.id} style={styles.track}>
          <View style={[styles.mark, { bottom: 4 + 48 * percent },
            point === latest && styles.latest, point.runId === previous?.runId && styles.previous]} />
        </View>;
      })}
    </View>
    <Text selectable style={styles.note}>Range: {low} to {high}</Text>
    {latest && previous && latest.runId !== previous.runId && Number.isFinite(delta)
      ? <View style={styles.summary}>
        <Text selectable style={styles.label}>{comparison ? "Selected" : "Previous"}: {previous.value}</Text>
        <Text selectable style={styles.value}>Latest: {latest.value}</Text>
        <Text style={styles.label}>{delta === 0 ? "Unchanged" : (improving ? "Improved by " : "Regressed by ") + Number(Math.abs(delta).toPrecision(6))}</Text>
      </View>
      : <Text style={styles.note}>Two comparable measurements are needed to show a change.</Text>}
  </View>;
}

const styles = StyleSheet.create({
  panel: { marginVertical: 12, padding: 14, gap: 8, backgroundColor: "#202938", borderRadius: 10 },
  heading: { color: "#f7f8fa", fontSize: 15, fontWeight: "700" },
  note: { color: "#b7c1d0", fontSize: 12, lineHeight: 17 },
  plot: { flexDirection: "row", height: 65, gap: 4, alignItems: "stretch" },
  track: { flex: 1, backgroundColor: "#2a3544", borderRadius: 4, justifyContent: "flex-end" },
  mark: { height: 7, borderRadius: 4, backgroundColor: "#90a4bb" },
  latest: { backgroundColor: "#ffca68" },
  previous: { backgroundColor: "#cdddf1" },
  summary: { flexDirection: "row", flexWrap: "wrap", gap: 12 },
  label: { color: "#d6e0ed", fontSize: 13, fontWeight: "600" },
  value: { color: "#ffd27e", fontSize: 13, fontWeight: "700" },
});
