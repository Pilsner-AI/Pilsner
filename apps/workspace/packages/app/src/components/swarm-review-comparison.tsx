import { useState } from "react";
import { StyleSheet, Text, TextInput, View, useWindowDimensions } from "react-native";
import type { SwarmInspect } from "@getpaseo/protocol/swarm";
import { copyToClipboard } from "@/utils/copy-to-clipboard";
import { SwarmButton } from "./swarm-node-controls";
import {
  collectReviewers, comparisonResult, emptyClaim, formatFollowUp, independentReviewers, quoteLimit,
  repeatedEvidence, reviewControlLimit, sourceReference, sourceReferenceLimit, supportedClaim, type Claim, type Control, type ReviewerRecord,
} from "./swarm-review-comparison-model";

export function SwarmReviewComparison({detail, workspaceId, runId}: {
  detail: SwarmInspect;
  workspaceId: string;
  runId: string;
}) {
  if (detail.swarm.workspaceId !== workspaceId || detail.runId !== runId) return null;
  const reviewers = collectReviewers(detail, workspaceId, runId);
  // Retire draft evidence if any of the authorized report records change.
  return <Comparison key={JSON.stringify([workspaceId, detail.swarm.id, runId, reviewers])}
    reviewers={reviewers} runId={runId} />;
}

function Comparison({reviewers, runId}: {reviewers: ReviewerRecord[]; runId: string}) {
  const [open, setOpen] = useState(false);
  const [leftId, setLeftId] = useState("");
  const [rightId, setRightId] = useState("");
  const [controls, setControls] = useState<Control[]>([]);
  const [nextId, setNextId] = useState(1);
  const [controlName, setControlName] = useState("");
  const [copied, setCopied] = useState<{ text: string; message: string } | null>(null);
  const width = useWindowDimensions().width;
  const left = reviewers.find((record) => record.id === leftId);
  const right = reviewers.find((record) => record.id === rightId);
  const pair = left && right && independentReviewers(left, right) ? { left, right } : null;
  const repeats = pair ? repeatedEvidence(controls, pair.left, pair.right) : null;
  const followUp = pair ? formatFollowUp(runId, controls, pair.left, pair.right) : null;
  const twoModels = reviewers.some((record) => reviewers.some((other) => independentReviewers(record, other)));
  const setClaim = (id: number, side: "left" | "right", claim: Claim) =>
    setControls((rows) => rows.map((row) => row.id === id ? {...row, [side]: claim} : row));
  const choose = (side: "left" | "right", record: ReviewerRecord) => {
    if (side === "left" && leftId !== record.id) {
      setLeftId(record.id);
      if (right && !independentReviewers(record, right)) setRightId("");
    } else if (side === "right" && rightId !== record.id) {
      setRightId(record.id);
    } else return;
    setControls((rows) => rows.map((row) => ({...row, left: emptyClaim, right: emptyClaim})));
  };
  const normalized = controlName.trim();
  const duplicate = controls.some((row) => row.name.toLowerCase() === normalized.toLowerCase());

  return <View style={styles.panel} testID="review-comparison">
    <View style={styles.row}>
      <Text accessibilityRole="header" style={styles.title}>Compare reviewer evidence</Text>
      <SwarmButton title={open ? "Close comparison" : "Open comparison"} expanded={open} onPress={() => setOpen(!open)} />
    </View>
    {!open ? null : !twoModels ? <Text style={styles.note}>
      This run needs two completed, locally recorded reports from different reviewers and models. Older or unattributed records are unavailable.
    </Text> : <>
      <Text selectable style={styles.note}>Run {runId}. The models shown are the recorded settings at execution. This comparison is local to this panel. It does not submit a verdict or start follow-up work.</Text>
      <Text style={styles.heading}>First reviewer</Text>
      <View style={styles.row}>
        {reviewers.map((r) => <SwarmButton key={r.id} title={recordTitle(r)} label={`First reviewer: ${recordTitle(r)}`}
          pressed={leftId === r.id} onPress={() => choose("left", r)} />)}
      </View>
      <Text style={styles.heading}>Second reviewer</Text>
      <View style={styles.row}>
        {reviewers.map((r) => <SwarmButton key={r.id} title={recordTitle(r)} label={`Second reviewer: ${recordTitle(r)}`}
          disabled={!left || !independentReviewers(left, r)} pressed={rightId === r.id} onPress={() => choose("right", r)} />)}
      </View>
      {!pair ? <Text style={styles.note}>Choose two different reviewers with different recorded models.</Text> : <>
        <View style={[styles.reports, width >= 700 && styles.columns]}>
          <Report record={pair.left} title="First recorded report" />
          <Report record={pair.right} title="Second recorded report" />
        </View>
        <Text style={styles.heading}>Operator-defined controls</Text>
        <Text style={styles.note}>Classify the two reports yourself. A classification needs an exact quote from its report. Missing or unmatched evidence stays incomplete.</Text>
        <View style={styles.row}>
          <TextInput accessibilityLabel="New control" placeholder="Describe the control" placeholderTextColor="#a2afbd" style={styles.input}
            value={controlName} maxLength={100} onChangeText={setControlName} />
          <SwarmButton title="Add control" disabled={!normalized || duplicate || controls.length >= reviewControlLimit} onPress={() => {
            if (!normalized || duplicate || controls.length >= reviewControlLimit) return;
            setControls([...controls, {id: nextId, name: normalized, left: emptyClaim, right: emptyClaim}]);
            setNextId(nextId + 1);
            setControlName("");
          }} />
        </View>
        {controls.map((control) => <View key={control.id} style={styles.control}>
          <View style={styles.row}>
            <Text accessibilityRole="header" selectable style={styles.heading}>{control.name}</Text>
            <Text style={styles.result} accessibilityLiveRegion="polite">{repeats?.has(control.id)
              ? "Same evidence as: " + repeats.get(control.id)?.name
              : comparisonResult(control, pair.left, pair.right)}</Text>
            <SwarmButton title="Remove" label={`Remove ${control.name}`} onPress={() => setControls(controls.filter((row) => row.id !== control.id))} />
          </View>
          <View style={[styles.reports, width >= 700 && styles.columns]}>
            <ClaimInput title="First reviewer" control={control.name} claim={control.left} report={pair.left.report} onChange={(claim) => setClaim(control.id, "left", claim)} />
            <ClaimInput title="Second reviewer" control={control.name} claim={control.right} report={pair.right.report} onChange={(claim) => setClaim(control.id, "right", claim)} />
          </View>
        </View>)}
        {controls.length ? <View style={styles.row}>
          <SwarmButton title="Copy follow-up" disabled={!followUp} onPress={() => {
            if (!followUp) return;
            void copyToClipboard(followUp).then(
              () => setCopied({text: followUp, message: "Follow-up copied."}),
              () => setCopied({text: followUp, message: "Could not copy follow-up."}),
            );
          }} />
          <Text style={styles.note} accessibilityLiveRegion="polite">
            {followUp && copied?.text === followUp ? copied.message :
              "Copy dissent for human review. Matching verdicts, quotes and references are included once, with all control names."}
          </Text>
        </View> : null}
      </>}
    </>}
  </View>;
}

const recordTitle = (r: ReviewerRecord) => `${r.title} / ${r.provider}: ${r.model}`;

function Report({record, title}: {record: ReviewerRecord; title: string}) {
  return <View style={styles.report}>
    <Text accessibilityRole="header" style={styles.heading}>{title}</Text>
    <Text selectable style={styles.note}>{recordTitle(record)}</Text>
    <Text selectable style={styles.note}>Attempt {record.id} / Agent {record.agentId}</Text>
    <Text selectable style={styles.body}>{record.report}</Text>
  </View>;
}

function ClaimInput({title, control, claim, report, onChange}: {
  title: string;
  control: string;
  claim: Claim;
  report: string;
  onChange: (claim: Claim) => void;
}) {
  const valid = supportedClaim(claim, report);
  const reference = sourceReference(claim, report);
  return <View style={styles.report}>
    <Text style={styles.heading}>{title}</Text>
    <View style={styles.row}>
      <SwarmButton title="Supports" label={`${title} supports ${control}`} pressed={claim.finding === "supports"}
        onPress={() => onChange({...claim, finding: "supports"})} />
      <SwarmButton title="Disputes" label={`${title} disputes ${control}`} pressed={claim.finding === "disputes"}
        onPress={() => onChange({...claim, finding: "disputes"})} />
      <SwarmButton title="Clear" label={`Clear ${title} classification for ${control}`} onPress={() => onChange(emptyClaim)} />
    </View>
    <TextInput accessibilityLabel={`${title} exact quote for ${control}`} multiline maxLength={quoteLimit}
      placeholder="Paste an exact excerpt from this report" placeholderTextColor="#a2afbd"
      style={[styles.input, styles.quote]} value={claim.quote} onChangeText={(quote) => onChange({...claim, quote})} />
    <Text style={styles.note} accessibilityLiveRegion="polite">
      {valid ? "Quote found in report." : claim.quote.trim() ? claim.finding ? "Quote does not match this report." : "Choose a classification." : "No quote recorded."}
    </Text>
    {valid ? <>
      <TextInput accessibilityLabel={`${title} source reference for ${control}`}
        autoCapitalize="none" autoCorrect={false} maxLength={sourceReferenceLimit}
        placeholder="Optional: src/file.ts:12" placeholderTextColor="#a2afbd" style={styles.input}
        value={claim.reference ?? ""} onChangeText={(value) => onChange({...claim, reference: value})} />
      <Text style={styles.note} accessibilityLiveRegion="polite">
        {claim.reference ? reference ? "Source reference found in this quote." :
          "Enter the exact relative file path and optional line from this quote." :
          "Use the relative file reference exactly as quoted."}
      </Text>
    </> : null}
  </View>;
}

const styles = StyleSheet.create({
  panel: {gap: 10, borderWidth: 1, borderColor:"#3b4b59", borderRadius: 9, padding: 12, backgroundColor:"#151e28"},
  row: {flexDirection:"row", flexWrap:"wrap", alignItems:"center", gap:8},
  reports: {gap: 10},
  columns: {flexDirection:"row"},
  report: {flex:1, minWidth:0, padding:10, gap:6, backgroundColor:"#111923", borderRadius:7},
  title: {flexShrink:1, color:"#f0f4f9", fontSize:16, fontWeight:"700"},
  heading: {color:"#e8edf6", fontWeight:"700", flexShrink:1},
  body: {color:"#edf1f6", lineHeight:21},
  note: {color:"#b3c0ce", fontSize:13, lineHeight:19},
  input: {flexGrow:1, minWidth:130, color:"#edf1f6", backgroundColor:"#101620",
    padding:9, borderRadius:6, borderWidth:1, borderColor:"#526375"},
  quote: {minHeight:65, textAlignVertical:"top"},
  result: {color:"#f2bf70", fontWeight:"600", flexShrink:1},
  control: {gap:8, borderTopWidth:1, borderColor:"#3b4b59", paddingTop:9},
});
