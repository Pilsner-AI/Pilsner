import type { DaemonClient } from "@getpaseo/client";
import type { CheckoutCommit } from "@getpaseo/protocol/messages";
import type { SwarmDefinition } from "@getpaseo/protocol/swarm";
import { randomUUID } from "expo-crypto";
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { StyleSheet, Text, TextInput, View } from "react-native";

import { SwarmButton } from "./swarm-node-controls";
import {
  changeReviewPlan, checkReviewers, distinctPair, matchesReviewPlan, readOnlyReviewer,
  reviewerRequest, reviewLimits, reviewPaths, reviewQuestions, loadReviewCatalog, type Reviewer,
} from "./swarm-change-review-model";

type Props = {
  client: Pick<DaemonClient, "listCheckoutCommits" | "fetchAgents" | "fetchAgent" | "createSwarm" | "listSwarms" |
    "listProviderModels" | "createAgent">;
  workspaceId: string;
  cwd: string;
  onSaved: (saved: SwarmDefinition) => void;
  onCancel: () => void;
};

export function SwarmChangeReview({ client, workspaceId, cwd, onSaved, onCancel }: Props) {
  const [commits, setCommits] = useState<CheckoutCommit[]>([]);
  const [agents, setAgents] = useState<Reviewer[]>([]);
  const [models, setModels] = useState<string[]>([]);
  const [model, setModel] = useState("");
  const creationKeys = useRef(new Map<string, string>());
  const [sha, setSha] = useState("");
  const [path, setPath] = useState("");
  const [pair, setPair] = useState<Reviewer[]>([]);
  const [minutes, setMinutes] = useState("15");
  const [cents, setCents] = useState("50");
  const [question, setQuestion] = useState<typeof reviewQuestions[number]>(reviewQuestions[0]);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(true);
  const [pending, setPending] = useState<SwarmDefinition | null>(null);
  const [canRetry, setCanRetry] = useState(false);
  const epoch = useRef(0);
  const commit = commits.find(item => item.sha === sha);
  const budget = reviewLimits(minutes, cents);
  const ready = !!budget && !!commit && !!path && pair.length === 2 && distinctPair(pair[0], pair[1]);

  useLayoutEffect(() => () => { epoch.current++; }, [client, cwd, workspaceId]);

  const load = async () => {
    const id = ++epoch.current;
    setBusy(true);
    setError("");
    setCommits([]);
    setAgents([]);
    setSha("");
    setPath("");
    setPair([]);
    setModels([]);
    setModel("");
    try {
      const [history, roster, catalog] = await Promise.all([
        client.listCheckoutCommits(cwd),
        client.fetchAgents({ filter: { workspaceId }, page: { limit: 200 } }),
        loadReviewCatalog(client, cwd).catch(() => null),
      ]);
      if (id !== epoch.current) return;
      setCommits(history.commits.filter(item => reviewPaths(item).length).slice(0, 12));
      if (!catalog) {
        setError("Could not confirm selectable Codex models. Check the host's provider settings and refresh.");
        return;
      }
      setAgents(roster.entries.flatMap(({ agent }) => {
        const reviewer = readOnlyReviewer(agent, workspaceId, cwd, catalog);
        return reviewer ? [reviewer] : [];
      }));
    } catch {
      if (id === epoch.current) setError("Could not read commits and reviewers. Check this workspace and refresh.");
    } finally {
      if (id === epoch.current) setBusy(false);
    }
  };
  useEffect(() => { void load(); }, [client, cwd, workspaceId]);

  const loadModels = async () => {
    if (busy || pending) return;
    const id = ++epoch.current;
    setBusy(true);
    setError("");
    try {
      const catalog = await loadReviewCatalog(client, cwd);
      if (id !== epoch.current) return;
      setModels(catalog.ids);
    } catch {
      if (id === epoch.current) setError("No Codex models are available. Check the host's provider settings and try again.");
    } finally {
      if (id === epoch.current) setBusy(false);
    }
  };

  const createReviewer = async () => {
    if (busy || pending || !models.includes(model) || pair.length >= 2 ||
        pair.some(item => item.model.toLowerCase() === model.toLowerCase())) return;
    const id = ++epoch.current;
    const key = creationKeys.current.get(model) ?? randomUUID();
    creationKeys.current.set(model, key);
    setBusy(true);
    setError("");
    try {
      const catalog = await loadReviewCatalog(client, cwd);
      if (id !== epoch.current) return;
      if (!catalog.ids.includes(model)) {
        setModel("");
        setModels(catalog.ids);
        setError("That model is no longer selectable. Choose another model.");
        return;
      }
      const created = await client.createAgent(reviewerRequest(workspaceId, cwd, model, key));
      if (id !== epoch.current) return;
      const reviewer = readOnlyReviewer(created, workspaceId, cwd, catalog);
      if (!reviewer || reviewer.model !== model || pair.some(item => !distinctPair(item, reviewer))) throw new Error();
      setAgents(items => [...items.filter(item => item.id !== reviewer.id), reviewer]);
      setPair(items => [...items, reviewer]);
      setModels([]);
      setModel("");
      creationKeys.current.delete(model);
    } catch {
      if (id === epoch.current) setError("Could not confirm the read-only reviewer. Refresh the list before creating another.");
    } finally {
      if (id === epoch.current) setBusy(false);
    }
  };

  const save = async () => {
    if (busy || !ready || !budget || (pending && !canRetry)) return;
    const id = ++epoch.current;
    const plan = pending ?? changeReviewPlan("swarm_review_" + randomUUID(), workspaceId, {sha, path},
      [pair[0], pair[1]], question, budget);
    setBusy(true);
    setError("");
    try {
      const [current] = await Promise.all([client.listCheckoutCommits(cwd), checkReviewers(client, plan, cwd)]);
      if (id !== epoch.current) return;
      if (!current.commits.some(item => item.sha === sha && reviewPaths(item).includes(path))) {
        setError("The selected change is no longer listed. Refresh and choose a current change.");
        return;
      }
      setPending(plan);
      setCanRetry(false);
      try {
        const { swarm } = await client.createSwarm(plan);
        if (id !== epoch.current) return;
        if (!matchesReviewPlan(plan, swarm)) throw new Error();
        onSaved(swarm);
      } catch {
        if (id === epoch.current) setError("Save not confirmed. Check this plan before retrying.");
      }
    } catch {
      if (id === epoch.current) setError("Could not confirm the change, selectable models and both read-only reviewers. Refresh before saving.");
    } finally {
      if (id === epoch.current) setBusy(false);
    }
  };

  const recover = async () => {
    if (!pending || busy) return;
    const id = ++epoch.current;
    setBusy(true);
    try {
      const { swarms } = await client.listSwarms(workspaceId);
      if (id !== epoch.current) return;
      const saved = swarms.find(item => item.id === pending.id);
      if (!saved) {
        setCanRetry(true);
        setError("This plan was not found. Retry with the same ID or close and check the Swarm list.");
      } else if (matchesReviewPlan(pending, saved)) onSaved(saved);
      else setError("The saved plan differs from this review. Close and check the Swarm list.");
    } catch {
      if (id === epoch.current) setError("The host did not confirm this plan. Reconnect and check the Swarm list.");
    } finally {
      if (id === epoch.current) setBusy(false);
    }
  };

  const locked = busy || !!pending;
  return <View style={styles.panel}>
    <View style={styles.row}>
      <Text accessibilityRole="header" style={styles.title}>Two independent reviews</Text>
      <SwarmButton title="Close review setup" onPress={onCancel} />
    </View>
    <Text style={styles.hint}>Review a file at one commit, excluding later commits and uncommitted edits. This guides reviewers; it does not restrict which files they can read.</Text>
    {!pending ? <SwarmButton title="Refresh changes and reviewers" disabled={busy} onPress={() => void load()} /> : null}
    <Text style={styles.label}>1. Select a commit and file</Text>
    <Text style={styles.hint}>Up to 12 recent commits and 32 eligible relative paths per commit.</Text>
    {!busy && !commits.length ? <Text style={styles.hint}>No supported committed changes found.</Text> : null}
    {commits.map(item => <SwarmButton key={item.sha} title={item.sha.slice(0, 12) + "  " + item.subject.slice(0, 80)}
      disabled={locked} pressed={sha === item.sha} onPress={() => { setSha(item.sha); setPath(""); }} />)}
    {commit ? <>
      <Text selectable style={styles.hint}>{sha}</Text>
      <View style={styles.row}>{reviewPaths(commit).slice(0, 32).map(file =>
        <SwarmButton key={file} title={file} pressed={path === file} disabled={locked} onPress={() => setPath(file)} />)}</View>
    </> : null}
    <Text style={styles.label}>2. Ask both reviewers</Text>
    {reviewQuestions.map(item => <SwarmButton key={item} title={item} disabled={locked}
      pressed={question === item} onPress={() => setQuestion(item)} />)}
    <Text style={styles.label}>3. Choose two different models</Text>
    <Text style={styles.hint}>Only Codex agents in this workspace with a selectable host model, read-only sandbox, approval policy "never" and web search disabled are listed. Aliases are shown under the same model ID.</Text>
    {!busy && !agents.some(a => agents.some(b => distinctPair(a, b))) ?
      <Text style={styles.warning}>Choose or create two read-only reviewers with different models.</Text> : null}
    <View style={styles.row}>{agents.map(agent => {
      const selected = pair.some(item => item.id === agent.id);
      return <SwarmButton key={agent.id} title={agent.title + " / " + agent.model}
        pressed={selected} disabled={locked || !selected && (pair.length >= 2 || pair.some(item => !distinctPair(item, agent)))}
        onPress={() => setPair(selected ? pair.filter(item => item.id !== agent.id) : [...pair, agent])} />;
    })}</View>
    {pair.length < 2 && !pending ? models.length ? <View style={styles.panel}>
      <Text style={styles.hint}>Create a new Codex agent with read-only access, no permission prompts and web search off. No review runs until you dispatch it.</Text>
      <View style={styles.row}>{models.map(name =>
        <SwarmButton key={name} title={name} pressed={model === name}
          disabled={busy || pair.some(item => item.model.toLowerCase() === name.toLowerCase())}
          onPress={() => setModel(name)} />)}</View>
      <View style={styles.row}>
        <SwarmButton title="Create and select reviewer" disabled={busy || !model ||
          pair.some(item => item.model.toLowerCase() === model.toLowerCase())} onPress={() => void createReviewer()} />
        <SwarmButton title="Cancel new reviewer" disabled={busy} onPress={() => { setModels([]); setModel(""); }} />
      </View>
    </View> : <SwarmButton title="Add read-only reviewer" disabled={busy} onPress={() => void loadModels()} /> : null}
    <Text style={styles.label}>4. Set review limits</Text>
    <View style={styles.row}>
      <View style={styles.field}>
        <Text style={styles.hint}>Minutes (1-60)</Text>
        <TextInput accessibilityLabel="Review minutes" style={styles.input} keyboardType="number-pad"
          editable={!locked} value={minutes} onChangeText={setMinutes} />
      </View>
      <View style={styles.field}>
        <Text style={styles.hint}>Cents per reviewer (1-2500)</Text>
        <TextInput accessibilityLabel="Cents per reviewer" style={styles.input} keyboardType="number-pad"
          editable={!locked} value={cents} onChangeText={setCents} />
      </View>
    </View>
    <Text style={styles.hint} accessibilityLiveRegion="polite">{budget ?
      "Two local steps, one attempt each. Total reservation: $" + (budget.providerBudgetCents / 100).toFixed(2) +
      " for up to " + minutes + " minutes. Saving does not start a run." :
      "Use whole minutes and cents within the limits above."}</Text>
    {error ? <Text accessibilityRole="alert" style={styles.warning}>{error}</Text> : null}
    {pending && !canRetry ? <SwarmButton title="Check saved review" disabled={busy} onPress={() => void recover()} /> :
      <SwarmButton title={pending ? "Retry same save" : "Save review plan"} disabled={busy || !ready} onPress={() => void save()} />}
  </View>;
}

const styles = StyleSheet.create({
  panel: { gap: 10, padding: 12, borderRadius: 9, borderWidth: 1, borderColor: "#3b4b59", backgroundColor: "#151e28" },
  row: { flexDirection: "row", flexWrap: "wrap", alignItems: "center", gap: 8 },
  field: { flexGrow: 1, gap: 4, minWidth: 110 },
  title: { fontWeight: "700", fontSize: 17, color: "#f0f4f9", flexShrink: 1 },
  label: { color: "#e8edf6", fontWeight: "700", marginTop: 4 },
  hint: { color: "#b3c0ce", fontSize: 13, lineHeight: 19 },
  warning: { color: "#f2bf70" },
  input: { color: "#edf1f6", backgroundColor: "#101620", padding: 9, borderWidth: 1, borderColor: "#526375", borderRadius: 6 },
});
