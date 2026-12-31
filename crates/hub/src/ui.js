"use strict";
const field = (id) => document.getElementById(id);
const text = (id, message) => { field(id).textContent = message; };
const initialYaml = field("yaml").value;
let editingRevision = 0;
let entries = [];
let reviewVersion = 0;
let selectedEvent = null;
let runDetailVersion = 0;
let selectedRunEntry = null;
let replyControls = null;
let pendingReplyAction = null;
let outcomeControls = null;
let pendingOutcomeAction = null;
let pendingNoticeAction = null;
let activityEntryCounter = 0;
let activityHistoryVersion = 0;
const activityEntries = new Map();
const activityHistoryLimit = 32;
const pageTrailLimit = 32;
const firstActivityPage = { index: 0, cursor: null, previous: null };
const activityHistorySession = [...crypto.getRandomValues(new Uint32Array(4))].join("-");
let savedScheduleVersion = 0;
let scheduleVersion = 0;
let scheduleDraft = null;
let accessVersion = 0;
let activitySearch = "";
const activityPages = Object.fromEntries(["runs", "unmatched"].map(view => [
  view, { version: 0, position: firstActivityPage, trail: new Set(), next: null, busy: false, loaded: false },
]));
const linkFields = [
  ["view", "activity-view", "both", ["both", "runs", "unmatched"]],
  ["provider", "activity-provider", "", null],
  ["range", "activity-range", "all", ["all", "24h", "7d", "30d"]],
  ["dir", "activity-direction", "desc", ["desc", "asc"]],
  ["sort", "activity-sort", "received_at", ["received_at", "status", "duration"]],
  ["needs_attention", "activity-attention", "", ["", "true"]],
  ["status", "filter", "", null],
  ["reason", "activity-reason", "", ["", "no_trigger_for_source", "trigger_filters_rejected"]],
];
const org = () => encodeURIComponent(field("org").value.trim());
const name = () => encodeURIComponent(field("name").value.trim());
const linkedRun = (() => {
  const params = new URLSearchParams(location.hash.slice(1));
  const organization = params.get("org"), run = params.get("run");
  if (!/^[a-z][a-z0-9_-]{0,63}$/.test(organization ?? "") ||
      !/^[a-f\d]{8}(?:-[a-f\d]{4}){3}-[a-f\d]{12}$/.test(run ?? "")) return null;
  field("org").value = organization;
  text("access-status", "Enter an organization access key to review the linked run.");
  return { organization, run };
})();

async function request(path, options = {}) {
  const token = field("token").value;
  if (!token) throw new Error("Enter an organization access key.");
  const response = await fetch(path, {
    ...options, credentials: "omit",
    headers: { authorization: "Bearer " + token, ...options.headers },
  });
  if (response.status === 204) return null;
  if (!response.ok) {
    const data = await response.json().catch(() => ({}));
    throw Object.assign(new Error(data.error ?? response.statusText), {status: response.status});
  }
  if (response.headers.get("content-type")?.includes("json")) return response.json();
  return null;
}
const withinOrg = (path = "") => "/v1/organizations/" + org() + path;
const draftPath = (suffix = "") => withinOrg("/triggers/" + name() + suffix);
const handle = (id, event, fn, status) => field(id).addEventListener(event, async (e) => {
  e.preventDefault();
  try { await fn(); } catch (error) { text(status, error.message); }
});

async function listTriggers({preserveDraft = false} = {}) {
  const version = accessVersion;
  const received = await request(withinOrg("/triggers"));
  if (version !== accessVersion) return;
  entries = received.filter(row => !row.swarm_schedule && !row.manual_swarm);
  listSwarmTriggers(received.filter(row => row.swarm_schedule || row.manual_swarm));
  const choose = field("trigger-list");
  const selected = choose.value;
  choose.replaceChildren(new Option("New trigger", ""), ...entries.map((t) => new Option(t.name + " / revision " + t.version, t.name)));
  const current = entries.find((entry) => entry.name === field("name").value);
  if (preserveDraft) {
    if (entries.some(entry => entry.name === selected)) choose.value = selected;
  } else if (current) {
    choose.value = current.name;
    field("yaml").value = current.authored;
    editingRevision = current.version;
    clearSchedule();
    scheduleAgentChoices();
  }
  clearSavedSchedule();
}

function fillTable(id, rows, columns, action) {
  const elements = rows.map((row) => {
    const tr = document.createElement("tr");
    for (const column of columns) {
      const td = document.createElement("td");
      if (typeof column === "function") {
        td.append(column(row));
      } else {
        const value = row[column];
        td.textContent = column.endsWith("_ms") ? new Date(value).toLocaleString() : value ?? "";
      }
      tr.append(td);
    }
    if (action) {
      const td = document.createElement("td");
      td.append(action(row));
      tr.append(td);
    }
    return tr;
  });
  field(id).replaceChildren(...elements);
}

const replyStates = new Map([
  ["waiting", ["Waiting for run", "Hub queues the reply when the run finishes."]],
  ["ready", ["Ready to send", "The reply is queued for delivery."]],
  ["sending", ["Sending", "Hub is attempting delivery."]],
  ["sent", ["Sent", "Delivery is recorded as sent."]],
  ["failed", ["Failed", "Delivery failed. Hub will not retry it."]],
  ["uncertain", ["Delivery unconfirmed", "The service may have received the reply. Hub will not retry it automatically."]],
]);

function completionReply(row) {
  if (row.reply_state == null) return "No reply queued";
  const state = replyStates.get(row.reply_state);
  if (!state) return "Status unavailable";
  const [label, explanation] = state;
  const detail = document.createElement("details");
  detail.className = "reply-detail";
  const summary = document.createElement("summary");
  const attempts = row.reply_attempts;
  const retry = row.reply_state === "ready" && Number.isSafeInteger(attempts) && attempts > 0;
  summary.textContent = retry ? "Retry queued" : label;
  const message = document.createElement("p");
  message.textContent = retry ? "Hub queued another delivery attempt." : explanation;
  detail.append(summary, message);
  if (Number.isSafeInteger(attempts) && attempts >= 0) {
    const count = document.createElement("p");
    count.textContent = "Send attempts: " + attempts;
    detail.append(count);
  }
  if (row.reply_state === "uncertain") {
    const reference = document.createElement("p");
    reference.textContent = "Check the original thread for run " + row.run_id + ".";
    detail.append(reference);
  }
  return detail;
}

const noticeLabels = {review_needed:"Review needed", budget_exhausted:"Budget exhausted", evaluator_blocked:"Evaluator blocked"};
const selectedNotices = (container) =>
  [...field(container).querySelectorAll("input:checked")].map(input => input.value);
const reviewNotices = (kinds) => kinds.map(kind => noticeLabels[kind]).join(", ");

function outcomeDelivery(delivery, attempts) {
  if (delivery == null) return "No notification queued";
  const state = replyStates.get(delivery);
  if (!state) return "Status unavailable";
  const label = delivery === "ready" && attempts > 0 ? "Retry queued" : state[0];
  return Number.isSafeInteger(attempts) ? label + " (send attempts: " + attempts + ")" : label;
}

const reasons = {
  no_trigger_for_source: ["No trigger for this source", "Enable a trigger that accepts this event source."],
  trigger_filters_rejected: ["Did not pass trigger filters", "Check the source, connection, and filters in the trigger YAML."],
};
const explain = (reason) => reasons[reason] ?? ["Unmatched event", "Check trigger configuration."];
const receiptPath = (receipt) => withinOrg("/activity/unmatched/" + encodeURIComponent(receipt));

function reviewButton(row) {
  const button = document.createElement("button");
  button.type = "button";
  button.className = "quiet";
  button.textContent = row.replay_receipt_id ? "Review replay" : "Review";
  button.setAttribute("aria-label", button.textContent + " " + row.source + " receipt " + row.receipt_id);
  button.dataset.receipt = row.receipt_id;
  button.addEventListener("click", async () => {
    clearActivityNavigation();
    closeEvent();
    const version = reviewVersion;
    try {
      const detail = await request(receiptPath(row.receipt_id));
      if (version !== reviewVersion) return;
      showEvent(detail);
      field("event-detail-title").focus();
    } catch (error) {
      if (version === reviewVersion) text("activity-status", error.message);
    }
  });
  return button;
}

function closeEvent() {
  reviewVersion++;
  selectedEvent = null;
  field("event-detail").hidden = true;
}

function showEvent(detail) {
  selectedEvent = detail;
  text("event-receipt", detail.receipt_id);
  text("event-source", detail.source);
  text("event-connection", detail.connection ?? "None");
  text("event-received", new Date(detail.received_ms).toLocaleString());
  text("event-reason", explain(detail.reason).join(". "));
  text("event-status", detail.replay_receipt_id ? "Replay receipt: " + detail.replay_receipt_id : "");
  field("replay-guidance").hidden = !detail.can_replay;
  field("replay-event").hidden = !detail.can_replay;
  field("replay-event").disabled = false;
  field("event-detail").hidden = false;
}

const runPath = (run) => withinOrg("/activity/runs/" + encodeURIComponent(run));
const runRowControls = () => [...field("runs").querySelectorAll("button[data-run]")];
const runControl = (id) => runRowControls().find(button => button.dataset.run === id);

function runReviewButton(row) {
  const button = document.createElement("button");
  button.type = "button";
  button.className = "quiet";
  button.textContent = "Review";
  button.setAttribute("aria-label", "Review run " + row.trigger + " " + row.run_id);
  button.dataset.run = row.run_id;
  button.addEventListener("click", () => openRunDetail(row.run_id));
  return button;
}

function hideRunDetail(restoreFocus = false) {
  const entry = selectedRunEntry;
  selectedRunEntry = null;
  runDetailVersion++;
  field("run-detail").hidden = true;
  showReplyControls(null);
  showOutcomeControls(null);
  field("run-detail-fields").replaceChildren();
  text("run-detail-status", "");
  if (restoreFocus && entry) (runControl(entry.id) ?? field("refresh-activity")).focus();
}

function saveActivityHistory(kind, entry = {}, replace = false) {
  // Keep row IDs and cursors in this tab's memory, never in the URL or history state.
  const key = activityHistorySession + ":" + ++activityEntryCounter;
  const pages = Object.fromEntries(Object.entries(activityPages).map(([view, page]) => [view, page.position]));
  const saved = { ...entry, url: location.href, pages };
  activityEntries.set(key, saved);
  if (activityEntries.size > activityHistoryLimit) {
    activityEntries.delete(activityEntries.keys().next().value);
  }
  history[replace ? "replaceState" : "pushState"]({ [kind]: key }, "");
  return saved;
}

function rememberActivityPage() {
  if (!activityEntries.has(history.state?.runEntry ?? history.state?.activityPage)) {
    saveActivityHistory("activityPage", {}, true);
  }
}

function clearActivityNavigation() {
  activityEntries.clear();
  activityHistoryVersion++;
  hideRunDetail();
  if (history.state?.runEntry || history.state?.activityPage) history.replaceState(null, "");
}

function openRunDetail(id) {
  if (selectedRunEntry?.id === id) return;
  closeEvent();
  rememberActivityPage();
  const entry = saveActivityHistory("runEntry", {
    id, opener: selectedRunEntry?.opener ?? id, depth: (selectedRunEntry?.depth ?? 0) + 1,
    anchor: selectedRunEntry?.anchor ?? history.state?.activityPage,
  });
  loadRunDetail(entry);
}

function runNeighbour(id, shift) {
  const rows = runRowControls();
  const index = rows.findIndex(button => button.dataset.run === id);
  return index < 0 ? undefined : rows[index + shift]?.dataset.run;
}

function activityNeighbourPage(view, shift) {
  const page = activityPages[view];
  const position = page.position;
  if (shift < 0 && position.index > 0) return position.previous ?? firstActivityPage;
  if (shift > 0 && page.next) return { index: position.index + 1, cursor: page.next, previous: position };
  return null;
}

function runNeighbourPage(id, shift) {
  if (!runControl(id)) return null;
  const position = activityPages.runs.position;
  // At the end of the retained trail, do not skip runs by jumping pages.
  if (shift < 0 && position.previous === null) return null;
  return activityNeighbourPage("runs", shift);
}

function paintRunDetailNavigation() {
  const id = selectedRunEntry?.id;
  for (const [direction, shift] of [["prev", -1], ["next", 1]]) {
    field("run-detail-" + direction).disabled = activityPages.runs.busy || !id
      || !(runNeighbour(id, shift) || runNeighbourPage(id, shift));
  }
}

async function moveRunDetail(shift) {
  const origin = selectedRunEntry;
  if (!origin || activityPages.runs.busy) return;
  const id = runNeighbour(origin.id, shift);
  if (id) return openRunDetail(id);
  const target = runNeighbourPage(origin.id, shift);
  if (!target) return;
  const version = ++activityHistoryVersion;
  if (!await loadActivityPage("runs", target) || version !== activityHistoryVersion) return;
  const controls = runRowControls();
  const adjacent = controls.at(shift < 0 ? -1 : 0);
  if (adjacent) {
    openRunDetail(adjacent.dataset.run);
  } else {
    const page = origin.pages.runs;
    await loadActivityPage("runs", page);
    if (version === activityHistoryVersion) text("run-detail-status", "No adjacent run is available.");
  }
}

function formatRunDuration(ms) {
  if (!Number.isSafeInteger(ms) || ms < 0) return "Unavailable";
  const seconds = Math.floor(ms / 1000);
  const minutes = Math.floor(seconds / 60);
  const hours = Math.floor(minutes / 60);
  const pad = (value) => String(value).padStart(2, "0");
  if (seconds < 60) return seconds + "s";
  if (minutes < 60) return minutes + "m " + pad(seconds % 60) + "s";
  if (hours < 24) return hours + "h " + pad(minutes % 60) + "m";
  return Math.floor(hours / 24) + "d " + (hours % 24) + "h";
}

function showWorkflowSteps(sequence) {
  const progress = document.createElement("div");
  const label = document.createElement("p");
  const list = document.createElement("ol");
  const statuses = {
    active: "Active", waiting: "Waiting", succeeded: "Succeeded", failed: "Failed",
    timed_out: "Timed out", interrupted: "Interrupted", skipped: "Skipped",
  };
  progress.className = "workflow-steps";
  const count = sequence.steps.length;
  label.textContent = sequence.active_position == null
    ? count + (count === 1 ? " step" : " steps")
    : "Step " + (sequence.active_position + 1) + " of " + count;
  for (const [index, step] of sequence.steps.entries()) {
    const item = document.createElement("li");
    const id = document.createElement("span");
    const status = document.createElement("span");
    id.textContent = step.id;
    status.textContent = statuses[step.status] ?? "Unavailable";
    if (index === sequence.active_position) item.setAttribute("aria-current", "step");
    item.append(id, status);
    list.append(item);
  }
  progress.append(label, list);
  return progress;
}

function clearNoticeAction() {
  pendingNoticeAction = null;
  field("notice-confirm").hidden = true;
  text("notice-confirm-description", "");
}

function noticeDelivery(notice) {
  const receipt = document.createElement("div");
  receipt.textContent = outcomeDelivery(notice.delivery, notice.attempts);
  if (!notice.delivery_id) return receipt;
  const reference = document.createElement("code");
  reference.textContent = notice.delivery_id;
  receipt.append(document.createElement("br"), reference);
  const label = noticeLabels[notice.kind];
  if (!label || notice.delivery !== "uncertain" || !notice.reconciliation ||
      !Number.isSafeInteger(notice.attempts) || notice.attempts < 1) return receipt;
  const controls = document.createElement("div");
  controls.className = "notice-actions";
  for (const action of ["delivered", "retry"]) {
    if (action === "retry" && !notice.reconciliation.can_retry) continue;
    const button = document.createElement("button");
    button.type = "button";
    button.className = "quiet";
    button.textContent = action === "retry" ? "Retry notice" : "Mark notice delivered";
    button.setAttribute("aria-label", button.textContent + ": " + label);
    button.addEventListener("click", () => {
      if (!button.isConnected || field("notice-confirm-submit").disabled) return;
      pendingReplyAction = pendingOutcomeAction = null;
      field("reply-confirm").hidden = field("outcome-confirm").hidden = true;
      pendingNoticeAction = { notice, action, button };
      text("notice-confirm-description", label + ". Delivery ID " + notice.delivery_id +
        ". Attempt " + notice.attempts + ". " + (action === "retry"
          ? "Check the receiver first. Retrying uses this same ID and could deliver the notice twice."
          : "Confirm that the receiver recorded this ID. Hub will not send the notice again."));
      field("notice-confirm").hidden = false;
      field("notice-confirm-submit").focus();
    });
    controls.append(button);
  }
  receipt.append(controls);
  return receipt;
}

function showReplyControls(run) {
  clearNoticeAction();
  field("notice-confirm-submit").disabled = field("notice-confirm-cancel").disabled = false;
  replyControls = run?.reply_reconciliation && Number.isSafeInteger(run.reply_attempts) ? {
    attempts: run.reply_attempts,
    retry: run.reply_reconciliation.can_retry,
  } : null;
  pendingReplyAction = null;
  field("reply-reconcile").hidden = !replyControls;
  field("reply-retry").hidden = !replyControls?.retry;
  field("reply-confirm").hidden = true;
  for (const id of ["reply-delivered", "reply-retry", "reply-confirm-submit", "reply-confirm-cancel"]) {
    field(id).disabled = false;
  }
}

function showOutcomeControls(run) {
  const outcome = run?.workflow_outcome;
  outcomeControls = outcome?.reconciliation && typeof outcome.delivery_id === "string"
    && Number.isSafeInteger(outcome.attempts) ? {
      attempts: outcome.attempts, id: outcome.delivery_id, retry: outcome.reconciliation.can_retry,
    } : null;
  pendingOutcomeAction = null;
  field("outcome-reconcile").hidden = !outcomeControls;
  field("outcome-retry").hidden = !outcomeControls?.retry;
  field("outcome-confirm").hidden = true;
  for (const id of ["outcome-delivered", "outcome-retry", "outcome-confirm-submit", "outcome-confirm-cancel"]) {
    field(id).disabled = false;
  }
}

function confirmOutcomeAction(action) {
  if (!outcomeControls || (action === "retry" && !outcomeControls.retry)) return;
  clearNoticeAction();
  pendingReplyAction = null;
  field("reply-confirm").hidden = true;
  pendingOutcomeAction = action;
  text("outcome-confirm-description", action === "delivered"
    ? "Confirm that the receiver recorded this outcome delivery ID. Hub will not send it again."
    : "Confirm that you checked the receiver and could not verify delivery. A retry keeps the same delivery ID, but the receiver could process it twice.");
  field("outcome-confirm").hidden = false;
  field("outcome-confirm-submit").focus();
}

async function reconcileNotice() {
  const pending = pendingNoticeAction, entry = selectedRunEntry;
  if (!pending || !entry || !pending.button.isConnected || field("notice-confirm-submit").disabled) return;
  const { notice, action } = pending;
  const version = runDetailVersion, access = accessVersion;
  field("notice-confirm-submit").disabled = field("notice-confirm-cancel").disabled = true;
  let message;
  try {
    await request(runPath(entry.id) + "/notice-reconciliation", {
      method: "POST", headers: { "content-type": "application/json" },
      body: JSON.stringify({ action, kind: notice.kind, delivery_id: notice.delivery_id, expected_attempts: notice.attempts }),
    });
    message = noticeLabels[notice.kind] + (action === "retry" ? ": retry queued." : ": recorded as delivered.");
  } catch (error) {
    message = error instanceof TypeError ? "Could not confirm the notice action. Check the receiver before retrying." : error.message;
  }
  if (version !== runDetailVersion || access !== accessVersion) return;
  await loadRunDetail(entry);
  if (selectedRunEntry === entry && access === accessVersion && !field("run-detail-fields").hidden) {
    text("run-detail-status", message);
    field("run-detail-title").focus();
    loadActivityPage("runs").catch(() => {});
  }
}

async function reconcileOutcome() {
  const entry = selectedRunEntry, controls = outcomeControls, action = pendingOutcomeAction;
  if (!entry || !controls || !action || field("outcome-confirm-submit").disabled) return;
  const version = runDetailVersion, access = accessVersion;
  for (const id of ["outcome-delivered", "outcome-retry", "outcome-confirm-submit", "outcome-confirm-cancel"]) {
    field(id).disabled = true;
  }
  let message;
  try {
    await request(runPath(entry.id) + "/outcome-reconciliation", {
      method: "POST", headers: { "content-type": "application/json" },
      body: JSON.stringify({ action, delivery_id: controls.id, expected_attempts: controls.attempts }),
    });
    message = action === "retry" ? "Another outcome delivery attempt was queued." : "Outcome notification recorded as delivered.";
  } catch (error) {
    message = error instanceof TypeError
      ? "The outcome action could not be confirmed. Check its current status."
      : error.message;
  }
  if (version !== runDetailVersion || access !== accessVersion) return;
  await loadRunDetail(entry);
  if (selectedRunEntry === entry && access === accessVersion && !field("run-detail-fields").hidden) {
    text("run-detail-status", message);
    loadActivityPage("runs").catch(() => {});
  }
}

function confirmReplyAction(action) {
  if (!replyControls || (action === "retry" && !replyControls.retry)) return;
  clearNoticeAction();
  pendingOutcomeAction = null;
  field("outcome-confirm").hidden = true;
  pendingReplyAction = action;
  text("reply-confirm-description", action === "delivered"
    ? "Confirm that you found this reply in the original thread. Hub will record it as sent."
    : "Confirm that you checked the thread and did not find the reply. A new attempt could post a duplicate.");
  field("reply-confirm").hidden = false;
  field("reply-confirm-submit").focus();
}

async function reconcileReply() {
  const entry = selectedRunEntry, controls = replyControls, action = pendingReplyAction;
  if (!entry || !controls || !action || field("reply-confirm-submit").disabled) return;
  const version = runDetailVersion, access = accessVersion;
  for (const id of ["reply-delivered", "reply-retry", "reply-confirm-submit", "reply-confirm-cancel"]) {
    field(id).disabled = true;
  }
  let message;
  try {
    await request(runPath(entry.id) + "/reply-reconciliation", {
      method: "POST", headers: { "content-type": "application/json" },
      body: JSON.stringify({ action, expected_attempts: controls.attempts }),
    });
    message = action === "retry" ? "Another delivery attempt was queued." : "Reply recorded as delivered.";
  } catch (error) {
    message = error instanceof TypeError
      ? "The reply action could not be confirmed. Check its current status."
      : error.message;
  }
  if (version !== runDetailVersion || access !== accessVersion) return;
  await loadRunDetail(entry);
  if (selectedRunEntry === entry && access === accessVersion && !field("run-detail-fields").hidden) {
    text("run-detail-status", message);
    if (field("activity-attention").value) {
      loadActivityPage("runs").catch(() => {}); // Keep the resolved detail open while the list updates.
    }
  }
}

function showRunDetail(run) {
  const stamp = (value) => new Date(value).toLocaleString();
  const swarmAdmission = run.swarm_schedule && typeof run.swarm_run_id === "string"
    ? run.swarm_run_id : null;
  let session = null;
  if (/^pilsner:\/\/h\/srv_[a-f\d]{32}\/agent\/agt_[a-f\d]{32}$/i.test(run.session_url ?? "")) {
    session = document.createElement("a");
    session.href = run.session_url;
    session.textContent = "Open agent in Pilsner";
  }
  const pairs = [
    ["Run", run.run_id], ...(run.project_slug ? [["Project", run.project_slug]] : []),
    [run.project_slug ? "Workflow" : "Trigger", run.trigger], ["Revision", run.revision],
    ["Source", run.source], ["Workspace", run.workspace], ["Worker", run.worker ?? "Unassigned"],
    [run.workflow_outcome || run.swarm_schedule ? "Dispatch status" : "Status", run.status],
    ...(run.sequence ? [["Workflow steps", showWorkflowSteps(run.sequence)]] : []),
    ...(run.workflow_outcome ? [
      ["Workflow outcome", run.workflow_outcome.status ??
        (Date.now() >= run.workflow_outcome.expires_ms ? "Reporting window expired" : "Awaiting worker report")],
      ...(run.workflow_outcome.delivery ? [["Outcome notification", outcomeDelivery(run.workflow_outcome.delivery, run.workflow_outcome.attempts)],
        ["Outcome delivery ID", run.workflow_outcome.delivery_id]] : []),
    ] : []),
    ...(run.workflow_notices ?? []).map(notice => [noticeLabels[notice.kind] ?? "Workflow notification",
      noticeDelivery(notice)]),
    ...(run.swarm_schedule ? [["Tracks", "Follow detailed execution and review in Pilsner Swarms."],
      ...(swarmAdmission ? [["Swarm run", swarmAdmission]] : [])] : []),
    ...(session ? [["Agent session", session]] : []),
    ["Duration", formatRunDuration(run.duration_ms)], ["Attempts", run.attempts], ["Created", stamp(run.created_ms)],
    ["Updated", stamp(run.status_changed_ms)], ["Deadline", stamp(run.deadline_ms)],
    ...(run.idle_deadline_ms != null ? [["Idle deadline", stamp(run.idle_deadline_ms)]] : []),
    ...(run.timeout_kind === "idle" ? [["Timed out", "Agent was idle"]] : []),
    ...(run.timeout_kind === "runtime" ? [["Timed out", "Maximum runtime reached"]] : []),
    ["Completion reply", completionReply(run)],
  ];
  const fields = field("run-detail-fields");
  fields.replaceChildren(...pairs.flatMap(([label, value]) => {
    const term = document.createElement("dt"), data = document.createElement("dd");
    term.textContent = label;
    if (value instanceof Node) data.append(value);
    else data.textContent = value;
    return [term, data];
  }));
  fields.hidden = false;
  showReplyControls(run);
  showOutcomeControls(run);
}

async function loadRunDetail(entry) {
  selectedRunEntry = entry;
  const version = ++runDetailVersion;
  field("run-detail").hidden = false;
  showReplyControls(null);
  showOutcomeControls(null);
  field("run-detail-fields").hidden = true;
  field("run-detail-fields").replaceChildren();
  field("retry-run-detail").hidden = true;
  paintRunDetailNavigation();
  text("run-detail-status", "Loading run...");
  field("run-detail-title").focus();
  try {
    const run = await request(runPath(entry.id));
    if (version !== runDetailVersion) return;
    showRunDetail(run);
    text("run-detail-status", "");
  } catch (error) {
    if (version !== runDetailVersion) return;
    text("run-detail-status", error.message);
    field("retry-run-detail").hidden = false;
  }
}

function navigateActivityHistory() {
  const entry = activityEntries.get(history.state?.runEntry ?? history.state?.activityPage);
  if (entry?.url !== location.href) return false;
  const opener = selectedRunEntry?.opener;
  const version = ++activityHistoryVersion;
  closeEvent();
  hideRunDetail();
  Promise.allSettled(visibleViews().map(view => {
    const current = activityPages[view];
    const target = entry.pages[view];
    if (!current.busy && current.loaded && current.position === target) return true;
    return loadActivityPage(view, target);
  })).then(results => {
    if (version !== activityHistoryVersion) return;
    const runs = results[visibleViews().indexOf("runs")];
    if (entry.id && runs?.status === "fulfilled" && runs.value) loadRunDetail(entry);
    else if (opener) (runControl(opener) ?? field("refresh-activity")).focus();
  });
  return true;
}

function showPageControls(view) {
  const page = activityPages[view];
  field(view + "-prev").disabled = page.busy || page.position.index === 0;
  text(view + "-prev", page.position.index && !page.position.previous ? "First page" : "Previous");
  field(view + "-next").disabled = page.busy || !page.next;
  text(view + "-page", page.loaded ? "Page " + (page.position.index + 1) : "");
  if (view === "runs") paintRunDetailNavigation();
}

function pageQuery(view, cursor) {
  const query = new URLSearchParams({ summary: "true", view, limit: "25" });
  const filters = { provider: checkedValues("activity-provider").join(","), range: field("activity-range").value,
    dir: field("activity-direction").value, cursor, q: activitySearch };
  if (view === "runs") {
    filters.sort = field("activity-sort").value;
    filters.needs_attention = field("activity-attention").value;
    filters.status = checkedValues("filter").join(",");
    filters.trigger = field("activity-trigger").value.trim();
    filters.project = field("activity-project").value.trim();
    filters.worker = field("activity-worker").value.trim();
  } else {
    filters.reason = field("activity-reason").value;
  }
  for (const [key, value] of Object.entries(filters)) if (value) query.set(key, value);
  return "/activity?" + query;
}

async function loadActivityPage(view, position = activityPages[view].position) {
  const page = activityPages[view];
  const version = ++page.version;
  page.busy = true;
  showPageControls(view);
  text(view + "-status", "Loading activity...");
  try {
    const activity = await request(withinOrg(pageQuery(view, position.cursor)));
    if (version !== page.version) return false;
    page.position = position;
    if (position !== firstActivityPage && position.previous) {
      page.trail.add(position);
      if (page.trail.size > pageTrailLimit) {
        // Detach the oldest chain link even when an entry still references it.
        const expired = page.trail.values().next().value;
        page.trail.delete(expired);
        expired.previous = null;
      }
    }
    page.next = activity.next_cursor;
    page.loaded = true;
    const rows = activity[view];
    if (view === "runs") {
      fillTable("runs", rows, [row => row.project_slug ? row.project_slug + " / " + row.trigger : row.trigger, "source", "workspace", row => row.worker ?? "Unassigned", "status", completionReply, row => outcomeDelivery(row.outcome_delivery?.state, row.outcome_delivery?.attempts), row => formatRunDuration(row.duration_ms), "created_ms"], runReviewButton);
    } else {
      fillTable("unmatched", rows.map(row => ({ ...row, reason: explain(row.reason)[0] })),
        ["source", "reason", "received_ms"], reviewButton);
    }
    const empty = view === "runs"
      ? "No runs " + (field("activity-attention").value ? "need attention " : "") + "on this page."
      : "No unmatched events on this page.";
    text(view + "-status", rows.length ? "" : empty);
    return true;
  } catch (error) {
    if (version !== page.version) return false;
    text(view + "-status", error.message);
    throw error;
  } finally {
    if (version === page.version) {
      page.busy = false;
      showPageControls(view);
    }
  }
}

async function refreshActivity() {
  const version = accessVersion;
  const results = await Promise.allSettled(visibleViews().map(view => loadActivityPage(view)));
  if (version !== accessVersion) return;
  if (results.every(result => result.status === "rejected")) throw results[0].reason;
}
let directConnections = {};
async function open() {
  const version = accessVersion;
  const results = await Promise.allSettled([listTriggers(), refreshActivity(), request(withinOrg("/direct-connections"))]);
  if (version !== accessVersion) return;
  directConnections = results[2].status === "fulfilled" ? results[2].value : {};
  const successes = results.slice(0,2).filter(({ status }) => status === "fulfilled").length;
  if (!successes) throw results[0].reason;
  text("access-status", successes === 2 ? "Organization open." : "Organization open; key has limited access.");
  if (linkedRun?.organization === field("org").value.trim() && results[1].status === "fulfilled") {
    openRunDetail(linkedRun.run);
  }
}
handle("access","submit",open,"access-status");
handle("create","click",async () => {
  await request("/v1/organizations", { method: "POST", headers: {"content-type":"application/json"},
    body: JSON.stringify({id:field("org").value,title:field("org").value}) });
  await open();
},"access-status");
handle("trigger-list","change",async () => {
  const selected = entries.find((entry) => entry.name === field("trigger-list").value);
  editingRevision = selected?.version ?? 0;
  field("name").value = selected?.name ?? "review";
  field("yaml").value = selected?.authored ?? initialYaml;
  scheduleAgentChoices();
  clearSchedule();
  clearSavedSchedule();
  text("editor-status","");
},"editor-status");
function clearSavedSchedule() {
  resetResearchDispatch();
  savedScheduleVersion++;
  field("saved-schedule-review").hidden = !field("trigger-list").value;
  field("saved-schedule-occurrences").hidden = true;
  field("saved-schedule-occurrences").replaceChildren();
  text("saved-schedule-status", "");
}

let pendingResearchRequest = null;
function selectedResearch() {
  return entries.find(row => row.name === field("trigger-list").value && row.enabled && row.manual_research);
}
function resetResearchDispatch() {
  clearTimeout(pendingResearchRequest?.timer);
  pendingResearchRequest = null;
  field("research-dispatch").hidden = !selectedResearch();
  field("research-run-confirmation").hidden = true;
  field("research-run-review").hidden = false;
  field("research-offer-review").hidden = false;
  field("research-offer").hidden = true;
  field("research-offer-fallback").hidden = true;
  field("research-offer-code").value = "";
  text("research-offer-info", "");
  field("research-run-confirm").disabled = false;
  field("research-run-back").disabled = false;
  text("research-run-scope", "");
  text("research-run-status", "");
}
function reviewResearchRequest(transfer) {
  const row = selectedResearch();
  if (!row || pendingResearchRequest) return;
  const review = row.manual_research;
  const target = review.target;
  pendingResearchRequest = {row, org: org(), delivery: crypto.randomUUID(), transfer};
  text("research-run-heading", transfer ? "Reserve one Swarm measurement?" : "Queue one measurement?");
  text("research-run-note", transfer
    ? "Only this worker can claim the transfer. It expires in at most ten minutes. Nothing starts until a host owner confirms dispatch in Swarms."
    : "The owning host may start immediately if pickup is enabled. This uses one run from the schedule's limit.");
  text("research-run-confirm", transfer ? "Create Swarm transfer" : "Queue measurement");
  field("research-offer-review").hidden = true;
  text("research-run-scope", [
    "Saved trigger: " + row.name + " / revision " + row.version,
    "Workspace: " + review.workspace, "Worker: " + target.worker, "Schedule: " + target.schedule_id,
    "Experiment: " + target.experiment_id, "Host: " + target.target_host_id,
    ...(row.notify ? ["Dispatch notification connection: " + row.notify] : []),
  ].join("\n"));
  field("research-run-review").hidden = true;
  field("research-run-confirmation").hidden = false;
  field("research-run-heading").focus();
}
handle("research-run-review", "click", () => reviewResearchRequest(false), "research-run-status");
handle("research-offer-review", "click", () => reviewResearchRequest(true), "research-run-status");
handle("research-run-back", "click", () => {
  const transfer = pendingResearchRequest?.transfer;
  resetResearchDispatch();
  field(transfer ? "research-offer-review" : "research-run-review").focus();
}, "research-run-status");
handle("research-run-confirm", "click", async () => {
  const pending = pendingResearchRequest;
  if (!pending || pending.row !== selectedResearch() || pending.org !== org() || field("research-run-confirm").disabled) return;
  field("research-run-confirm").disabled = true;
  field("research-run-back").disabled = true;
  const path = withinOrg("/triggers/" + encodeURIComponent(pending.row.name) + (pending.transfer ? "/swarm-offer" : "/dispatch"));
  try {
    const receipt = await request(path, {method: "POST", headers: {"content-type": "application/json"},
      body: JSON.stringify({delivery_key: pending.delivery, reviewed_research: pending.row.manual_research})});
    if (pending !== pendingResearchRequest) return;
    if (pending.transfer) {
      showResearchOffer(pending, receipt?.offer);
      await refreshActivity().catch(() => {});
      return;
    }
    if (receipt?.run_ids?.length !== 1) throw new Error();
    field("research-run-confirmation").hidden = true;
    text("research-run-status", "Measurement queued. Hub run: " + receipt.run_ids[0] + ". Refresh triggers to request another.");
    await refreshActivity().catch(() => {});
  } catch {
    if (pending !== pendingResearchRequest) return;
    field("research-run-confirm").disabled = false;
    field("research-run-back").disabled = false;
    text("research-run-status", "Request not confirmed. Check activity or retry this same request. If the trigger changed, refresh and review again.");
  }
}, "research-run-status");
function showResearchOffer(pending, offer) {
  const {target, workspace, revision} = pending.row.manual_research;
  const remaining = offer?.expires_ms - Date.now();
  if (!offer || offer.workspace !== workspace || offer.trigger !== pending.row.name || offer.revision !== revision ||
      !Number.isSafeInteger(offer.expires_ms) || remaining <= 0 || remaining > 615000 ||
      typeof offer.run_id !== "string" || !/^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/.test(offer.run_id) ||
      Object.keys(target).some(key => target[key] !== offer.target?.[key])) throw new Error();
  pending.offer = offer;
  pending.code = "pilsner-swarm-research-v1:" + JSON.stringify({
    hubOrigin:location.origin, runId:offer.run_id, workspaceId:workspace, workerId:target.worker,
    scheduleId:target.schedule_id, trigger:offer.trigger, revision, expiresMs:offer.expires_ms,
    experimentId:target.experiment_id, hostId:target.target_host_id,
  });
  field("research-run-confirmation").hidden = true;
  field("research-offer").hidden = false;
  field("research-offer-copy").disabled = false;
  field("research-offer-cancel").disabled = false;
  field("research-offer-heading").focus();
  text("research-offer-info", offer.trigger + " / revision " + revision + " · Expires " + new Date(offer.expires_ms).toLocaleString());
  text("research-run-status", "");
  pending.timer = setTimeout(() => {
    if (pendingResearchRequest !== pending) return;
    resetResearchDispatch();
    text("research-run-status", "Transfer expired. Review a new transfer if this step is still needed.");
  }, remaining);
}

handle("research-offer-copy", "click", async () => {
  const pending = pendingResearchRequest;
  if (!pending?.code || pending.org !== org() || pending.row !== selectedResearch() || Date.now() >= pending.offer.expires_ms) return;
  try {
    await navigator.clipboard.writeText(pending.code);
    if (pending === pendingResearchRequest) text("research-run-status", "Copied. Paste this transfer in Swarms on the registered host.");
  } catch {
    if (pending !== pendingResearchRequest) return;
    field("research-offer-fallback").hidden = false;
    field("research-offer-code").value = pending.code;
    field("research-offer-code").select();
    text("research-run-status", "Select and copy the transfer code.");
  }
}, "research-run-status");

handle("research-offer-cancel", "click", async () => {
  const pending = pendingResearchRequest;
  if (!pending?.offer || pending.org !== org() || pending.row !== selectedResearch()) return;
  field("research-offer-copy").disabled = true;
  field("research-offer-cancel").disabled = true;
  try {
    await request(withinOrg("/triggers/" + encodeURIComponent(pending.row.name) + "/swarm-offer/cancel"),
      {method:"POST",headers:{"content-type":"application/json"},body:JSON.stringify({offer:pending.offer})});
    if (pending !== pendingResearchRequest) return;
    resetResearchDispatch();
    text("research-run-status", "Unused Swarm transfer canceled.");
    field("research-offer-review").focus();
    await refreshActivity().catch(() => {});
  } catch {
    if (pending !== pendingResearchRequest) return;
    field("research-offer-cancel").disabled = false;
    text("research-run-status", "Cancellation not confirmed. Check Activity. If already claimed, stop the run in Swarms.");
  }
}, "research-run-status");
for (const id of ["org", "token"]) field(id).addEventListener("input", clearSavedSchedule);
handle("saved-schedule-review","click",async () => {
  clearSavedSchedule();
  const version = savedScheduleVersion;
  const name = field("trigger-list").value;
  if (!name) return;
  text("saved-schedule-status", "Reading the saved schedule...");
  try {
    const saved = await request(withinOrg("/triggers/" + encodeURIComponent(name) + "/schedule"));
    if (version !== savedScheduleVersion) return;
    const prefix = "Saved revision " + saved.revision + ": ";
    const descriptions = {
      none: "No schedule.",
      disabled: "The trigger is disabled.",
      exhausted: "No remaining occurrences.",
    };
    if (saved.status !== "scheduled") {
      text("saved-schedule-status", prefix + descriptions[saved.status]);
      return;
    }
    text("saved-schedule-status", prefix + "Calendar times in " + saved.timezone + ". Active runs can cause Hub to skip a tick.");
    const list = field("saved-schedule-occurrences");
    list.replaceChildren(...saved.occurrences.map(({ local, utc, overdue }) => {
      const item = document.createElement("li");
      const time = document.createElement("time");
      time.dateTime = utc;
      time.textContent = local.replace("T", " ") + " (" + utc.replace("T", " ") + ")";
      item.append(time);
      if (overdue) item.append(" (overdue)");
      return item;
    }));
    list.hidden = false;
  } catch (error) {
    if (version === savedScheduleVersion) text("saved-schedule-status", error.message);
  }
},"saved-schedule-status");
function clearSchedule() {
  scheduleVersion++;
  scheduleDraft = null;
  field("schedule-result").hidden = true;
  field("schedule-insert").hidden = true;
  text("schedule-status", "");
}
for (const id of ["schedule-preset", "schedule-weekdays", "schedule-time", "schedule-additional-times", "schedule-zone", "schedule-month", "schedule-calendar-kind", "schedule-calendar-day", "schedule-calendar-ordinal", "schedule-calendar-weekday", "schedule-start", "schedule-rule", "yaml", "org", "token"]) {
  field(id).addEventListener("input", clearSchedule);
}
function subdailyPreset(preset) {
  return preset === "minutely" || preset === "hourly";
}
function paintScheduleCalendar() {
  const preset = field("schedule-preset").value;
  const monthly = preset === "monthly";
  const yearly = preset === "yearly";
  const calendar = monthly || yearly;
  const kind = field("schedule-calendar-kind");
  field("schedule-calendar-ordinal-option").disabled = !monthly;
  if (!monthly && kind.value === "weekday") kind.value = "day";
  field("schedule-weekdays").hidden = preset !== "weekly";
  field("schedule-month-label").hidden = !yearly;
  field("schedule-calendar-kind-label").hidden = !calendar;
  field("schedule-calendar-day-label").hidden = !calendar || kind.value !== "day";
  field("schedule-calendar-ordinal-label").hidden = !monthly || kind.value !== "weekday";
  field("schedule-calendar-weekday-label").hidden = !monthly || kind.value !== "weekday";
  field("schedule-calendar-note").hidden = !calendar;
  const subdaily = subdailyPreset(preset);
  const custom = preset === "custom";
  field("schedule-time-label").hidden = subdaily || custom;
  field("schedule-additional-times-label").hidden = calendar || subdaily || custom;
  field("schedule-clock-note").hidden = !subdaily;
  for (const id of ["schedule-start-label", "schedule-rule-label", "schedule-custom-note"]) {
    field(id).hidden = !custom;
  }
}
field("schedule-preset").addEventListener("change", paintScheduleCalendar);
field("schedule-calendar-kind").addEventListener("change", paintScheduleCalendar);
handle("schedule-preview","click",async () => {
  clearSchedule();
  const version = scheduleVersion;
  const preset = field("schedule-preset").value;
  const draft = field("yaml").value;
  const subdaily = subdailyPreset(preset);
  const custom = preset === "custom";
  const input = { preset, draft, timezone: field("schedule-zone").value.trim() };
  if (!subdaily && !custom) input.time = field("schedule-time").value;
  if (preset === "weekly") input.weekdays = checkedValues("schedule-weekdays");
  const additional = field("schedule-additional-times").value.trim();
  if (custom) {
    input.start = field("schedule-start").value.trim();
    input.rule = field("schedule-rule").value.trim();
  } else if (preset === "monthly" || preset === "yearly") {
    if (preset === "yearly") input.month = Number(field("schedule-month").value);
    const kind = field("schedule-calendar-kind").value;
    input.calendar = { kind };
    if (kind === "day") input.calendar.day = Number(field("schedule-calendar-day").value);
    if (kind === "weekday") {
      input.calendar.ordinal = Number(field("schedule-calendar-ordinal").value);
      input.calendar.weekday = field("schedule-calendar-weekday").value;
    }
  } else if (!subdaily && additional) input.additional_times = additional.split(",").map(time => time.trim());
  text("schedule-status", "Calculating the next occurrences...");
  try {
    const preview = await request(withinOrg("/schedule-presets/preview"), {
      method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(input),
    });
    if (version !== scheduleVersion) return;
    text("schedule-heading", "Next occurrences in " + preview.recurrence.timezone);
    field("schedule-occurrences").replaceChildren(...preview.occurrences.map(({ local, utc }) => {
      const item = document.createElement("li");
      const time = document.createElement("time");
      time.dateTime = utc;
      time.textContent = local.replace("T", " ") + " (" + utc.replace("T", " ") + ")";
      item.append(time);
      return item;
    }));
    field("schedule-empty").hidden = preview.occurrences.length !== 0;
    text("schedule-fragment", preview.yaml);
    field("schedule-result").hidden = false;
    if (preview.updated_draft && field("yaml").value === draft) {
      scheduleDraft = { draft, updated: preview.updated_draft };
      field("schedule-insert").hidden = false;
      text("schedule-status", "");
    } else {
      text("schedule-status", "Add the YAML by hand if you want to change this draft. Existing schedules are kept.");
    }
  } catch (error) {
    if (version === scheduleVersion) text("schedule-status", error.message);
  }
},"schedule-status");
handle("schedule-insert","click",async () => {
  const editor = field("yaml");
  if (!scheduleDraft || editor.value !== scheduleDraft.draft) {
    clearSchedule();
    throw new Error("The draft changed. Preview the schedule again.");
  }
  editor.value = scheduleDraft.updated;
  clearSchedule();
  text("schedule-status", "Schedule added to the draft. Save the trigger when ready.");
  editor.focus();
},"schedule-status");
handle("refresh-triggers","click",async () => { closeForm(); resetSwarmWebhook(); await listTriggers(); },"editor-status");

const swarmTrigger = (key) => field("swarm-trigger-" + key);
const swarmInputKeys = {
  workspace: "workspaceId", worker: "workerId", schedule: "scheduleId", swarm: "swarmId",
  host: "targetHostId", revision: "policyRevision", digest: "definitionDigest",
};
let swarmEntries = [];
let swarmDraftVersion = 0;
let swarmDraftReview = null;
let swarmPublishing = false;
let swarmRequest = null;
let swarmWebhookReview = null;

function showSwarmScope(id, trigger, workspace, target, version, sources, notify, notices) {
  const facts = [
    ["Organization", decodeURIComponent(org())], ["Trigger", trigger], ["Hub revision", version],
    ["Workspace", workspace], ["Hub worker", target.worker], ["Schedule", target.schedule_id],
    ["Swarm", target.swarm_id], ["Target host", target.target_host_id], ["Policy revision", target.policy_revision],
    ["Definition", target.definition_digest],
    ...(sources ? [["Request sources", sources.join("; ")]] : []),
    ...(notify ? [["Dispatch notification connection", notify]] : []),
    ...(notices?.length ? [["Additional notifications", reviewNotices(notices)]] : []),
  ];
  field(id).replaceChildren(...facts.flatMap(([label, value]) => {
    const term = document.createElement("dt"), definition = document.createElement("dd");
    term.textContent = label;
    definition.textContent = value;
    return [term, definition];
  }));
}

function swarmTarget(values) {
  const revision = String(values.policyRevision);
  if (!values.workspaceId || new TextEncoder().encode(values.workspaceId).length > 512 ||
      /[\p{Cc}]/u.test(values.workspaceId)) throw new Error("Enter the exact Swarm workspace ID.");
  if (!/^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i.test(values.workerId)) throw new Error("Enter the Hub worker UUID.");
  if (!/^sch_[0-9a-f]{32}$/.test(values.scheduleId)) throw new Error("Enter the exact saved Swarm schedule ID.");
  if (!/^swarm_[A-Za-z0-9._-]{1,250}$/.test(values.swarmId)) throw new Error("Enter the exact saved Swarm ID.");
  if (!/^srv_[0-9a-f]{32}$/.test(values.targetHostId)) throw new Error("Enter the exact Swarm target host ID.");
  if (!/^[1-9]\d*$/.test(revision) || !Number.isSafeInteger(Number(revision))) throw new Error("Enter a positive Swarm policy revision.");
  if (!/^[0-9a-f]{64}$/.test(values.definitionDigest)) throw new Error("Enter the exact 64-character lowercase hex definition digest.");
  return {
    worker: values.workerId, schedule_id: values.scheduleId, swarm_id: values.swarmId,
    target_host_id: values.targetHostId, policy_revision: Number(revision), definition_digest: values.definitionDigest,
  };
}

function clearSwarmDraftReview() {
  resetSwarmWebhook();
  ++swarmDraftVersion;
  swarmDraftReview = null;
  swarmTrigger("review").hidden = true;
  swarmTrigger("facts").replaceChildren();
  text("swarm-trigger-status", "");
}

function readSwarmDraft() {
  if (swarmTrigger("import").value.trim()) throw new Error("Apply or clear the pasted Swarm target first.");
  const name = swarmTrigger("name").value.trim();
  if (!/^[a-z][a-z0-9_-]{0,63}$/.test(name)) throw new Error("Enter a lowercase Swarm trigger name.");
  const values = Object.fromEntries(Object.entries(swarmInputKeys).map(([field, key]) => [key, swarmTrigger(field).value.trim()]));
  const sources = {"manual.run": {}};
  const labels = ["Manual request"];
  if (swarmTrigger("recurring").checked) {
    const raw = swarmTrigger("interval").value.trim(), seconds = Number(raw);
    if (!/^\d+$/.test(raw) || seconds < 60 || seconds > 604800) {
      throw new Error("Enter a whole-number interval from 60 to 604800 seconds.");
    }
    sources["schedule.tick"] = {every_seconds: seconds};
    labels.push("Recurring Hub interval: every " + seconds + " seconds");
  }
  if (swarmTrigger("webhook").checked) {
    sources["webhook.received"] = {};
    labels.push("Authenticated webhook");
  }
  return {name, workspace: values.workspaceId, target: swarmTarget(values), sources, labels,
    notify: swarmTrigger("notify").value.trim(), notices: selectedNotices("swarm-trigger-notices")};
}

function paintSwarmSources() {
  const enabled = swarmTrigger("recurring").checked;
  swarmTrigger("interval-label").hidden = !enabled;
  swarmTrigger("interval-help").hidden = !enabled;
  swarmTrigger("interval").disabled = !enabled;
}
paintSwarmSources();
swarmTrigger("recurring").addEventListener("change", paintSwarmSources);
swarmTrigger("import").addEventListener("input", clearSwarmDraftReview);
swarmTrigger("form").addEventListener("input", clearSwarmDraftReview);
field("swarm-trigger").addEventListener("toggle", () => { if (!field("swarm-trigger").open) clearSwarmDraftReview(); });
handle("swarm-trigger-apply", "click", () => {
  clearSwarmDraftReview();
  const prefix = "pilsner-swarm-v1:";
  const raw = swarmTrigger("import").value.trim();
  const invalid = "Paste a target from Copy Swarm Hub target in Pilsner Schedules.";
  let values;
  try { if (raw.startsWith(prefix) && raw.length <= 4096) values = JSON.parse(raw.slice(prefix.length)); }
  catch { throw new Error(invalid); }
  const keys = ["hubOrigin", ...Object.values(swarmInputKeys)];
  if (!values || typeof values !== "object" || Object.keys(values).length !== keys.length ||
      !keys.every(key => Object.hasOwn(values, key) && (key === "policyRevision"
        ? Number.isSafeInteger(values[key]) : typeof values[key] === "string" && values[key] === values[key].trim()))) {
    throw new Error(invalid);
  }
  if (values.hubOrigin !== location.origin) throw new Error("That Swarm schedule belongs to another Hub.");
  swarmTarget(values);
  for (const [field, key] of Object.entries(swarmInputKeys)) swarmTrigger(field).value = values[key];
  swarmTrigger("import").value = "";
  text("swarm-trigger-status", "Target filled. Name the trigger and review its scope.");
  swarmTrigger("name").focus();
}, "swarm-trigger-status");

handle("swarm-trigger-form", "submit", async () => {
  if (swarmPublishing) return;
  clearSwarmDraftReview();
  const version = swarmDraftVersion;
  const draft = readSwarmDraft();
  const path = withinOrg("/triggers/" + encodeURIComponent(draft.name));
  const body = JSON.stringify({
    name: draft.name, on: draft.sources,
    run: {target: {workspace: draft.workspace}, swarm_schedule: draft.target,
      ...(draft.notify ? {notify: draft.notify} : {}),
      ...(draft.notices.length ? {notify_events: draft.notices} : {})},
  });
  text("swarm-trigger-status", "Validating the Swarm trigger...");
  try {
    await request(path + "/validate", {method: "POST", body});
    if (version !== swarmDraftVersion) return;
    swarmDraftReview = {draft, body, path};
    showSwarmScope("swarm-trigger-facts", draft.name, draft.workspace, draft.target, "1 (new trigger)", draft.labels, draft.notify, draft.notices);
    swarmTrigger("review").hidden = false;
    text("swarm-trigger-status", "Validated. Review the exact scope before publishing.");
    swarmTrigger("review-title").focus();
  } catch (error) {
    if (version === swarmDraftVersion) text("swarm-trigger-status", error.message);
  }
}, "swarm-trigger-status");
handle("swarm-trigger-cancel", "click", () => {
  clearSwarmDraftReview();
  swarmTrigger("validate").focus();
}, "swarm-trigger-status");
handle("swarm-trigger-publish", "click", async () => {
  if (!swarmDraftReview || swarmPublishing) return;
  const reviewed = swarmDraftReview;
  clearSwarmDraftReview();
  if (JSON.stringify(readSwarmDraft()) !== JSON.stringify(reviewed.draft)) throw new Error("The scope changed. Review it again before publishing.");
  const version = swarmDraftVersion;
  swarmPublishing = true;
  swarmTrigger("validate").disabled = true;
  text("swarm-trigger-status", "Publishing the reviewed Swarm trigger...");
  try {
    const result = await request(reviewed.path, {method: "PUT", headers: {"if-match": "0"}, body: reviewed.body});
    if (version !== swarmDraftVersion) return;
    if (result?.version !== 1) throw new Error("Hub did not confirm a new revision. Refresh triggers before retrying.");
    swarmTrigger("form").reset();
    paintSwarmSources();
    text("swarm-trigger-status", "Swarm trigger published as revision 1.");
    try {
      await listTriggers({preserveDraft: true});
      if (version !== swarmDraftVersion) return;
      swarmTrigger("list").value = reviewed.draft.name;
      resetSwarmRequest();
      swarmTrigger("list").focus();
    } catch {
      if (version === swarmDraftVersion) text("swarm-trigger-status", "Swarm trigger published as revision 1. Refresh to update the list.");
    }
  } catch (error) {
    if (version === swarmDraftVersion) text("swarm-trigger-status", error.message);
  } finally {
    swarmPublishing = false;
    swarmTrigger("validate").disabled = false;
  }
}, "swarm-trigger-status");

function selectedSwarmTrigger() {
  return swarmEntries.find(row => row.name === swarmTrigger("list").value);
}

function resetSwarmRequest() {
  resetSwarmWebhook();
  swarmRequest = null;
  const row = selectedSwarmTrigger();
  field("swarm-dispatch").hidden = !row;
  field("swarm-run-review").hidden = !row?.enabled || !row.manual_swarm;
  field("swarm-run-confirmation").hidden = true;
  field("swarm-run-confirm").disabled = false;
  field("swarm-run-back").disabled = false;
  field("swarm-run-scope").replaceChildren();
  text("swarm-run-status", row && !row.enabled ? "This Swarm trigger is disabled." : "");
}

function listSwarmTriggers(next) {
  swarmEntries = next;
  const list = swarmTrigger("list");
  const previous = list.value;
  list.replaceChildren(new Option("Choose a Swarm trigger", ""), ...next.map(row =>
    new Option(row.name + " / revision " + row.version + (row.enabled ? "" : " (disabled)"), row.name)));
  if (next.some(row => row.name === previous)) list.value = previous;
  resetSwarmRequest();
}

handle("swarm-trigger-list", "change", resetSwarmRequest, "swarm-run-status");
handle("swarm-run-review", "click", () => {
  const row = selectedSwarmTrigger();
  if (!row?.enabled || !row.manual_swarm || row.version !== row.manual_swarm.revision || swarmRequest) return;
  resetSwarmWebhook();
  swarmRequest = {row, access: accessVersion, delivery: crypto.randomUUID()};
  showSwarmScope("swarm-run-scope", row.name, row.manual_swarm.workspace, row.manual_swarm.target, row.version, ["Manual request"], row.notify);
  text("swarm-run-status", "");
  field("swarm-run-review").hidden = true;
  field("swarm-run-confirmation").hidden = false;
  field("swarm-run-heading").focus();
}, "swarm-run-status");

function resetSwarmWebhook() {
  swarmWebhookReview = null;
  const row = selectedSwarmTrigger();
  field("swarm-webhook").hidden = !row?.enabled || row.swarm_webhook !== true || !row.manual_swarm;
  field("swarm-webhook-review").hidden = false;
  field("swarm-webhook-confirmation").hidden = true;
  field("swarm-webhook-confirm").disabled = false;
  field("swarm-webhook-cancel").disabled = false;
  field("swarm-webhook-scope").replaceChildren();
  field("swarm-webhook-result").hidden = true;
  field("swarm-webhook-secret").value = "";
  text("swarm-webhook-path", "");
  text("swarm-webhook-status", "");
}
window.addEventListener("pagehide", resetSwarmWebhook);
document.addEventListener("visibilitychange", () => {
  if (document.hidden) resetSwarmWebhook();
});
handle("swarm-webhook-review", "click", () => {
  const row = selectedSwarmTrigger();
  if (!row?.enabled || row.swarm_webhook !== true || !row.manual_swarm || row.version !== row.manual_swarm.revision) return;
  resetSwarmRequest();
  swarmWebhookReview = {row, access: accessVersion};
  showSwarmScope("swarm-webhook-scope", row.name, row.manual_swarm.workspace, row.manual_swarm.target,
    row.version, ["Authenticated webhook"]);
  field("swarm-webhook-review").hidden = true;
  field("swarm-webhook-confirmation").hidden = false;
  field("swarm-webhook-heading").focus();
}, "swarm-webhook-status");
for (const id of ["swarm-webhook-cancel", "swarm-webhook-hide"]) handle(id, "click", () => {
  resetSwarmWebhook();
  field("swarm-webhook-review").focus();
}, "swarm-webhook-status");
handle("swarm-webhook-confirm", "click", async () => {
  const pending = swarmWebhookReview;
  if (!pending || pending.row !== selectedSwarmTrigger() || pending.access !== accessVersion ||
      field("swarm-webhook-confirm").disabled) return;
  field("swarm-webhook-confirm").disabled = true;
  field("swarm-webhook-cancel").disabled = true;
  const escapedName = encodeURIComponent(pending.row.name);
  const endpoint = withinOrg("/triggers/" + escapedName + "/webhook");
  const expectedPath = "/hooks/" + org() + "/" + escapedName;
  try {
    const result = await request(endpoint, {method: "POST", cache: "no-store", headers: {"if-match": String(pending.row.version)}});
    if (pending !== swarmWebhookReview) return;
    if (result?.path !== expectedPath || !/^[0-9a-f]{64}$/.test(result?.secret ?? "")) throw new Error();
    resetSwarmWebhook();
    field("swarm-webhook-review").hidden = true;
    text("swarm-webhook-path", expectedPath);
    field("swarm-webhook-secret").value = result.secret;
    field("swarm-webhook-result").hidden = false;
    field("swarm-webhook-result-title").focus();
  } catch (error) {
    if (pending !== swarmWebhookReview) return;
    resetSwarmWebhook();
    field("swarm-webhook-review").hidden = true;
    text("swarm-webhook-status", error.status === 409
      ? "Swarm trigger changed. Refresh triggers and review key rotation again."
      : "Rotation not confirmed. Refresh triggers and review again before requesting another key.");
    field("refresh-triggers").focus();
  }
}, "swarm-webhook-status");
handle("swarm-run-back", "click", () => {
  resetSwarmRequest();
  field("swarm-run-review").focus();
}, "swarm-run-status");
handle("swarm-run-confirm", "click", async () => {
  const pending = swarmRequest;
  const button = field("swarm-run-confirm");
  if (!pending || pending.row !== selectedSwarmTrigger() || pending.access !== accessVersion || button.disabled) return;
  button.disabled = true;
  field("swarm-run-back").disabled = true;
  const path = withinOrg("/triggers/" + encodeURIComponent(pending.row.name) + "/dispatch");
  try {
    const receipt = await request(path, {method: "POST", headers: {"content-type": "application/json"},
      body: JSON.stringify({delivery_key: pending.delivery, reviewed_swarm: pending.row.manual_swarm})});
    if (pending !== swarmRequest) return;
    if (receipt?.run_ids?.length !== 1 || typeof receipt.run_ids[0] !== "string") throw new Error();
    resetSwarmRequest();
    field("swarm-run-review").hidden = true;
    text("swarm-run-status", "Swarm request queued in Hub. Hub run: " + receipt.run_ids[0] +
      ". Follow host admission in Activity. Refresh triggers to request another.");
    swarmTrigger("list").focus();
    await refreshActivity().catch(() => {});
  } catch (error) {
    if (pending !== swarmRequest) return;
    if (error.status === 409) {
      resetSwarmRequest();
      field("swarm-run-review").hidden = true;
      text("swarm-run-status", "Swarm trigger changed. Refresh triggers and review it again.");
      field("refresh-triggers").focus();
      return;
    }
    button.disabled = false;
    field("swarm-run-back").disabled = false;
    text("swarm-run-status", "Request not confirmed. Check Activity or retry this same request.");
    button.focus();
  }
}, "swarm-run-status");

const experimentTrigger = (key) => field("experiment-trigger-" + key);
let experimentReview = null;
let experimentVersion = 0;
let experimentPublishing = false;

function clearExperimentReview() {
  ++experimentVersion;
  experimentReview = null;
  experimentTrigger("review").hidden = true;
  experimentTrigger("facts").replaceChildren();
  experimentTrigger("occurrences").replaceChildren();
  text("experiment-trigger-status", "");
}

function validateResearchTarget(draft) {
  if (!draft.workspace || new TextEncoder().encode(draft.workspace).length > 512 || /[\p{Cc}]/u.test(draft.workspace)) throw new Error("Enter the exact Research workspace ID.");
  if (!/^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i.test(draft.worker)) throw new Error("Enter the Hub worker UUID.");
  if (!/^sch_[0-9a-f]{32}$/.test(draft.schedule_id)) throw new Error("Enter the exact saved Research schedule ID.");
  if (!/^[A-Za-z0-9._-]{1,128}$/.test(draft.experiment_id)) throw new Error("Enter the exact Research experiment ID.");
  if (!/^srv_[0-9a-f]{32}$/.test(draft.target_host_id)) throw new Error("Enter the exact Research target host ID.");
}

experimentTrigger("import").addEventListener("input", clearExperimentReview);
handle("experiment-trigger-apply", "click", async () => {
  clearExperimentReview();
  const prefix = "pilsner-research-v1:";
  const raw = experimentTrigger("import").value.trim();
  const invalid = "Paste a target from Copy Hub target in Pilsner Schedules.";
  let value;
  try {
    if (raw.startsWith(prefix) && raw.length <= 4096) value = JSON.parse(raw.slice(prefix.length));
  } catch { throw new Error(invalid); }
  const keys = ["hubOrigin", "workerId", "workspaceId", "scheduleId", "experimentId", "targetHostId"];
  if (!value || Object.keys(value).length !== keys.length || !keys.every(key =>
      typeof value[key] === "string" && value[key].trim() === value[key])) throw new Error(invalid);
  if (value.hubOrigin !== location.origin) throw new Error("That schedule belongs to another Hub.");
  validateResearchTarget({workspace:value.workspaceId, worker:value.workerId, schedule_id:value.scheduleId,
    experiment_id:value.experimentId, target_host_id:value.targetHostId});
  for (const [key, val] of Object.entries({workspace:value.workspaceId, worker:value.workerId,
      schedule:value.scheduleId, experiment:value.experimentId, host:value.targetHostId})) {
    experimentTrigger(key).value = val;
  }
  experimentTrigger("import").value = "";
  text("experiment-trigger-status", "Target filled. Choose a name and signal, then review the trigger.");
  experimentTrigger("name").focus();
}, "experiment-trigger-status");

function readExperimentTrigger() {
  if (experimentTrigger("import").value.trim()) throw new Error("Apply or clear the pasted target first.");
  const read = (key) => experimentTrigger(key).value.trim();
  const draft = {
    name: read("name"), workspace: read("workspace"), worker: read("worker"),
    schedule_id: read("schedule"), experiment_id: read("experiment"), target_host_id: read("host"),
    signal: read("signal"), notify: read("notify"), notices: selectedNotices("experiment-trigger-notices"),
  };
  if (draft.signal === "daily") Object.assign(draft, {time: read("time"), timezone: read("zone")});
  if (directMessageSources.has(draft.signal)) {
    draft.connection = read("connection");
    draft.senders = read("senders").split(",").map(id => id.trim());
    if (!/^[a-z][a-z0-9_-]{0,63}$/.test(draft.connection) || !draft.senders.every(Boolean) || draft.senders.length > 128) {
      throw new Error("Enter a configured connection and 1 to 128 exact sender IDs.");
    }
  }
  if (!/^[a-z][a-z0-9_-]{0,63}$/.test(draft.name)) throw new Error("Enter a lowercase Research trigger name.");
  validateResearchTarget(draft);
  if ((!directMessageSources.has(draft.signal) && !["manual", "daily"].includes(draft.signal)) || (draft.signal === "daily" && (!draft.time || !draft.timezone))) {
    throw new Error("Choose a Hub signal and enter its time and time zone if scheduled.");
  }
  return draft;
}

function showExperimentReview(draft, occurrences) {
  const direct = directMessageSources.get(draft.signal);
  const facts = [
    ["Organization", decodeURIComponent(org())], ["Trigger", draft.name], ["Workspace", draft.workspace],
    ["Hub worker", draft.worker], ["Research schedule", draft.schedule_id], ["Experiment", draft.experiment_id],
    ["Target host", draft.target_host_id], ["Hub signal", direct ? direct[0] + " direct message" :
      draft.signal === "daily" ? `Daily at ${draft.time} (${draft.timezone})` : "Manual dispatch"],
  ];
  if (direct) facts.push(["Connection", draft.connection], ["Authorized senders", draft.senders.join(", ")],
    ["Command for revision 1", "/pilsner research " + draft.name + " 1"]);
  if (draft.notify) facts.push(["Dispatch notification connection", draft.notify]);
  if (draft.notices.length) facts.push(["Additional notifications", reviewNotices(draft.notices)]);
  experimentTrigger("facts").replaceChildren(...facts.flatMap(([label, value]) => {
    const term = document.createElement("dt");
    const definition = document.createElement("dd");
    term.textContent = label;
    definition.textContent = value;
    return [term, definition];
  }));
  const times = experimentTrigger("occurrences");
  times.replaceChildren(...occurrences.slice(0, 5).map(({local, utc}) => {
    const item = document.createElement("li");
    const time = document.createElement("time");
    time.dateTime = utc;
    time.textContent = local.replace("T", " ") + " (" + utc.replace("T", " ") + ")";
    item.append(time);
    return item;
  }));
  times.hidden = !occurrences.length;
  experimentTrigger("review").hidden = false;
  experimentTrigger("review-title").focus();
}

handle("experiment-trigger-form", "submit", async () => {
  if (experimentPublishing) return;
  clearExperimentReview();
  const version = experimentVersion;
  const draft = readExperimentTrigger();
  const path = withinOrg("/triggers/" + encodeURIComponent(draft.name));
  let events = {"manual.run": {}};
  let occurrences = [];
  text("experiment-trigger-status", "Validating the Research trigger...");
  try {
    if (draft.signal === "daily") {
      const preview = await request(withinOrg("/schedule-presets/preview"), {
        method: "POST", headers: {"content-type": "application/json"},
        body: JSON.stringify({preset: "daily", time: draft.time, timezone: draft.timezone}),
      });
      if (version !== experimentVersion) return;
      const {start, timezone, rule} = preview.recurrence;
      events = {"schedule.tick": {recurrence: {start, timezone, rule}}};
      occurrences = preview.occurrences;
    } else if (directMessageSources.has(draft.signal)) {
      events = {[draft.signal]: {connection: draft.connection, filters: {from_users: draft.senders}}};
    }
    const yaml = JSON.stringify({
      name: draft.name, on: events,
      run: {
        target: {workspace: draft.workspace},
        experiment_schedule: {worker: draft.worker, schedule_id: draft.schedule_id,
          experiment_id: draft.experiment_id, target_host_id: draft.target_host_id},
        ...(draft.notify ? {notify: draft.notify} : {}),
        ...(draft.notices.length ? {notify_events: draft.notices} : {}),
      },
    }, null, 2);
    await request(path + "/validate", {method: "POST", body: yaml});
    if (version !== experimentVersion) return;
    experimentReview = {snapshot: JSON.stringify(draft), yaml, path};
    showExperimentReview(draft, occurrences);
    text("experiment-trigger-status", "Validated. Review the exact target before publishing.");
  } catch (error) {
    if (version === experimentVersion) text("experiment-trigger-status", error.message);
  }
}, "experiment-trigger-status");

handle("experiment-trigger-publish", "click", async () => {
  if (!experimentReview || experimentPublishing) return;
  const reviewed = experimentReview;
  clearExperimentReview();
  if (JSON.stringify(readExperimentTrigger()) !== reviewed.snapshot) throw new Error("The target changed. Review it again before publishing.");
  const version = experimentVersion;
  experimentPublishing = true;
  experimentTrigger("validate").disabled = true;
  text("experiment-trigger-status", "Publishing the reviewed Research trigger...");
  try {
    const result = await request(reviewed.path, {method: "PUT", headers: {"if-match": "0"}, body: reviewed.yaml});
    if (version !== experimentVersion) return;
    if (result?.version !== 1) throw new Error("Hub did not confirm the new revision. Refresh triggers before trying again.");
    experimentTrigger("form").reset();
    updateExperimentSignal();
    text("experiment-trigger-status", "Research trigger published as revision 1.");
    try {
      await listTriggers({preserveDraft: true});
    } catch {
      if (version === experimentVersion) text("experiment-trigger-status", "Research trigger published as revision 1. Refresh to update the list.");
    }
  } catch (error) {
    if (version === experimentVersion) text("experiment-trigger-status", error.message);
  } finally {
    experimentPublishing = false;
    experimentTrigger("validate").disabled = false;
  }
}, "experiment-trigger-status");

function updateExperimentSignal() {
  const daily = experimentTrigger("signal").value === "daily";
  const direct = directMessageSources.get(experimentTrigger("signal").value);
  for (const key of ["connection", "senders"]) {
    experimentTrigger(key + "-label").hidden = !direct;
    experimentTrigger(key).required = Boolean(direct);
  }
  experimentTrigger("sender-help").hidden = !direct;
  experimentTrigger("sender-help").textContent = direct ?
    direct[1] + ": " + direct[2] + " Only the exact command shown at review can request this saved schedule." : "";
  for (const key of ["time", "zone"]) {
    experimentTrigger(key + "-label").hidden = !daily;
    experimentTrigger(key).required = daily;
  }
}
experimentTrigger("form").addEventListener("input", (event) => {
  if (event.target === experimentTrigger("signal")) {
    experimentTrigger("connection").value = directConnections[event.target.value] ?? "";
  }
  if (event.target === experimentTrigger("signal") || event.target === experimentTrigger("connection")) {
    experimentTrigger("senders").value = "";
  }
  clearExperimentReview();
  updateExperimentSignal();
});
handle("experiment-trigger-cancel", "click", () => {
  clearExperimentReview();
  experimentTrigger("validate").focus();
}, "experiment-trigger-status");
field("experiment-trigger").addEventListener("toggle", () => {
  if (!field("experiment-trigger").open) clearExperimentReview();
});
for (const id of ["org", "token"]) field(id).addEventListener("input", () => {
  clearExperimentReview();
  experimentTrigger("import").value = "";
  experimentTrigger("form").reset();
  updateExperimentSignal();
});

const formFields = ["source", "connection", "audience", "users", "resource", "contains", "target_kind",
  "workspace", "daemon", "cwd", "provider", "model", "mode", "thinking", "continuation",
  "continuation_key", "prompt", "max_runtime", "idle_timeout"];
const formProviders = ["slack", "discord"];
const directMessageSources = new Map([
  ["telegram.message", ["Telegram", "Telegram user IDs", "Enter positive numeric user IDs, separated by commas."]],
  ["whatsapp.message", ["WhatsApp", "WhatsApp sender numbers", "Use digits with the country code and separate entries with commas. Omit the plus sign and punctuation."]],
  ["signal.message", ["Signal", "Signal account UUIDs", "Use lowercase account UUIDs with hyphens, separated by commas."]],
]);
const formInput = (key) => field("form-" + key);
let formDraft = null;
let formDirty = false;
let formVersion = 0;
let lastFormSource = "";
const formActive = () => !field("trigger-form-fields").hidden;
const formRequest = (yaml, fields) => request(withinOrg("/trigger-form"), {
  method: "POST", headers: {"content-type":"application/json"}, body: JSON.stringify({yaml, fields}),
});

function formView(active) {
  field("trigger-form-fields").hidden = !active;
  field("trigger-yaml-label").hidden = active;
  field("direct-message-entry").hidden = active;
  field("trigger-view-form").setAttribute("aria-pressed", String(active));
  field("trigger-view-yaml").setAttribute("aria-pressed", String(!active));
}

function renderForm() {
  const source = formInput("source").value;
  const service = source.split(".")[0], named = resourceKeyForForm(source);
  const direct = directMessageSources.get(source);
  const actor = named || service === "manual";
  const everyone = formInput("audience").value === "everyone";
  field("form-connection-label").hidden = !named && !direct;
  field("form-audience-label").hidden = Boolean(direct) || !actor;
  field("form-users-label").hidden = !direct && (!actor || formInput("audience").value !== "specific");
  field("form-resource-label").hidden = !named;
  field("form-contains-label").hidden = !named && !direct;
  field("form-message-note").hidden = !direct;
  field("form-message-connection-note").hidden = !direct;
  field("form-message-users-note").hidden = !direct;
  text("form-connection-caption", direct ? direct[0] + " connection slug" : "Connection");
  text("form-message-users-note", direct ? direct[2] + " Enter 1 to 128 approved senders." : "");
  text("form-contains-caption", direct ? "Command text contains (optional)" : "Text contains");
  const resources = {github: "Repository", slack: "Slack workspace", discord: "Server ID", linear: "Linear project"};
  text("form-resource-caption", resources[service] ?? "Resource");
  text("form-users-caption", direct?.[1] ?? (service === "github" ? "GitHub logins" : "User IDs"));
  for (const [key, description] of [["connection", "connection"], ["users", "users"]]) {
    const input = formInput(key);
    if (direct) {
      input.setAttribute("aria-required", "true");
      input.setAttribute("aria-describedby", "form-message-" + description + "-note");
    } else {
      input.removeAttribute("aria-required");
      input.removeAttribute("aria-describedby");
    }
  }
  text("form-audience-note", everyone && ["linear.comment_created","linear.issue_assigned"].includes(source)
    ? "Everyone matches no users for this Linear event. Use Specific people and enter their Linear UUIDs." : "");
  field("form-tools").hidden = Boolean(direct);
  text("form-conversation-option", direct ? "Continue for the same sender" : "Same conversation");
  for (const option of ["key", "revision"]) {
    const control = field("form-" + option + "-option");
    control.disabled = Boolean(direct);
    control.hidden = Boolean(direct) || option === "revision";
  }
  const directory = formInput("target_kind").value === "directory";
  field("form-workspace-label").hidden = directory;
  field("form-daemon-label").hidden = !directory;
  field("form-cwd-label").hidden = !directory;
  field("form-continuation-key-label").hidden = formInput("continuation").value !== "key";
  for (const provider of formProviders) {
    formInput(provider + "-settings").hidden = !formInput(provider + "-enabled").checked;
  }
}

async function loadForm() {
  const editor = field("yaml"), yaml = editor.value, version = ++formVersion;
  const result = await formRequest(yaml);
  if (editor.value !== yaml || version !== formVersion) return;
  const directOptions = result.sources.filter(source => directMessageSources.has(source));
  const otherOptions = result.sources.filter(source => !directMessageSources.has(source));
  formInput("source").replaceChildren(...otherOptions.map(source => new Option(source, source)));
  if (directOptions.length) {
    const group = document.createElement("optgroup");
    group.label = "Direct messages";
    group.append(...directOptions.map(source => new Option(directMessageSources.get(source)[0] + " direct message", source)));
    formInput("source").append(group);
  }
  for (const key of formFields) {
    formInput(key).value = key === "users" ? result.fields.users.join(", ") : result.fields[key];
  }
  for (const provider of formProviders) {
    const grant = result.fields.tools?.[provider];
    const connection = formInput(provider + "-connection");
    const available = result.connections?.[provider] ?? [];
    const choices = available.map(slug => new Option(slug, slug));
    if (grant?.connection && !available.includes(grant.connection)) {
      choices.push(new Option(grant.connection + " (unavailable)", grant.connection));
    }
    connection.replaceChildren(new Option("Select a connection", ""), ...choices);
    connection.value = grant?.connection ?? "";
    formInput(provider + "-enabled").checked = Boolean(grant);
    formInput(provider + "-channels").value = grant?.channels.join(", ") ?? "";
    for (const action of ["read", "post"]) {
      formInput(provider + "-" + action).checked = grant?.actions.includes(action) ?? false;
    }
  }
  lastFormSource = result.fields.source;
  formDraft = yaml;
  formDirty = field("name").value.trim() !== result.fields.name;
  renderForm();
  formView(true);
}

async function applyForm() {
  if (!formActive() || !formDirty) return;
  const editor = field("yaml"), yaml = editor.value, version = formVersion;
  if (formDraft !== yaml) throw new Error("The YAML draft changed. Open Form again.");
  const fields = Object.fromEntries(formFields.map(key => [key, formInput(key).value]));
  fields.name = field("name").value.trim();
  if (field("trigger-list").value && field("trigger-list").value !== fields.name) {
    throw new Error("Choose New trigger to save under a different name.");
  }
  fields.users = fields.users.split(",").map(value => value.trim());
  if (!directMessageSources.has(fields.source)) fields.users = fields.users.filter(Boolean);
  fields.tools = {};
  for (const provider of formProviders) {
    if (directMessageSources.has(fields.source) || !formInput(provider + "-enabled").checked) continue;
    fields.tools[provider] = {
      connection: formInput(provider + "-connection").value,
      channels: formInput(provider + "-channels").value.split(",").map(id => id.trim()).filter(Boolean),
      actions: ["read", "post"].filter(action => formInput(provider + "-" + action).checked),
    };
  }
  const result = await formRequest(yaml, fields);
  if (version !== formVersion || editor.value !== yaml) throw new Error("The draft changed. Review the form again.");
  editor.value = formDraft = result.yaml;
  formDirty = false;
  clearSchedule();
  scheduleAgentChoices();
}

handle("trigger-view-form","click",async () => { if (!formActive()) { await loadForm(); text("editor-status",""); } },"editor-status");
handle("trigger-view-yaml","click",async () => { await applyForm(); closeForm(); },"editor-status");
handle("trigger-form-apply","click",async () => { await applyForm(); text("editor-status","Form applied to the draft."); },"editor-status");
field("name").addEventListener("input", () => {
  if (formActive()) {
    formDirty = true;
    ++formVersion;
  }
});
field("trigger-form-fields").addEventListener("input", (event) => {
  formDirty = true;
  ++formVersion;
  if (event.target === formInput("source")) {
    const source = formInput("source").value, direct = directMessageSources.has(source);
    for (const key of ["connection","resource","contains","users"]) formInput(key).value = "";
    if (direct) formInput("connection").value = directConnections[source] ?? "";
    formInput("audience").value = direct ? "specific" :
      resourceKeyForForm(source) && source !== "linear.issue_entered_scope" ? "everyone" : "unchanged";
    if (direct || directMessageSources.has(lastFormSource)) {
      formInput("continuation").value = "new";
      formInput("continuation_key").value = "";
      for (const provider of formProviders) {
        formInput(provider + "-enabled").checked = false;
        formInput(provider + "-connection").value = "";
        formInput(provider + "-channels").value = "";
        for (const action of ["read", "post"]) formInput(provider + "-" + action).checked = false;
      }
    }
    lastFormSource = source;
  } else if (event.target === formInput("connection") && directMessageSources.has(lastFormSource)) {
    for (const key of ["contains","users"]) formInput(key).value = "";
  }
  renderForm();
});
const resourceKeyForForm = (source) => /^(github|slack|discord|linear)\./.test(source);
function closeForm() {
  ++formVersion;
  formView(false);
}

for (const id of ["trigger-list", "org", "token"]) {
  field(id).addEventListener(id === "trigger-list" ? "change" : "input", closeForm);
}
let agentChoiceGeneration = 0;
let agentChoiceTimer;
let agentChoices = null;
const agentSelect = (name) => field("trigger-agent-" + name);
const preferred = { provider: "", model: "", mode: "", thinking: "" };

function setAgentOptions(name, choices, keep) {
  const select = agentSelect(name);
  const options = [...new Set(choices)].sort().map(id => new Option(id, id));
  if (name !== "provider") options.unshift(new Option("Default", ""));
  if (keep && !choices.includes(keep)) options.unshift(new Option(keep + " (unavailable)", keep));
  select.replaceChildren(...options);
  if (keep || name !== "provider") select.value = keep;
}

function renderAgentChoices() {
  const providers = agentChoices?.choices.catalogs.flatMap(catalog => catalog.providers) ?? [];
  setAgentOptions("provider", providers.map(provider => provider.id), preferred.provider);
  const selected = providers.filter(provider => provider.id === agentSelect("provider").value);
  setAgentOptions("model", selected.flatMap(provider => Object.keys(provider.models)), preferred.model);
  const model = agentSelect("model").value;
  const matchingModel = selected.filter(provider => !model || Object.hasOwn(provider.models, model));
  setAgentOptions("mode", matchingModel.flatMap(provider => provider.modes), preferred.mode);
  const mode = agentSelect("mode").value;
  const matchingMode = matchingModel.filter(provider => !mode || provider.modes.includes(mode));
  setAgentOptions("thinking", matchingMode.flatMap(provider => provider.models[model || provider.default_model] ?? []), preferred.thinking);
  const thinking = agentSelect("thinking").value;
  agentSelect("apply").disabled = !matchingMode.some(provider => !thinking ||
    (provider.models[model || provider.default_model] ?? []).includes(thinking));
}

async function loadAgentChoices() {
  const version = ++agentChoiceGeneration;
  const yaml = field("yaml").value;
  agentChoices = null;
  agentSelect("fields").hidden = true;
  agentSelect("apply").hidden = true;
  text("trigger-agent-status", "Reading agent choices...");
  try {
    const result = await request(withinOrg("/trigger-agent-draft"), {
      method: "POST", headers: {"content-type":"application/json"}, body: JSON.stringify({yaml}),
    });
    if (version !== agentChoiceGeneration) return;
    agentChoices = result;
    Object.assign(preferred, {provider: result.agent.provider, model: result.agent.model ?? "",
      mode: result.agent.mode ?? "", thinking: result.agent.thinkingOptionId ?? ""});
    renderAgentChoices();
    agentSelect("fields").hidden = false;
    agentSelect("apply").hidden = !result.choices.online;
    text("trigger-agent-status", result.choices.online ? "Choices for " + result.workspace + "." :
      "No connected worker for " + result.workspace + ". Current settings are kept.");
  } catch (error) {
    if (version === agentChoiceGeneration) text("trigger-agent-status", error.message);
  }
}

function scheduleAgentChoices() {
  ++agentChoiceGeneration;
  clearTimeout(agentChoiceTimer);
  if (field("trigger-agent-choices").open) agentChoiceTimer = setTimeout(loadAgentChoices, 220);
}
field("trigger-agent-choices").addEventListener("toggle", scheduleAgentChoices);
for (const id of ["yaml", "org", "token"]) field(id).addEventListener("input", scheduleAgentChoices);
handle("trigger-agent-refresh", "click", loadAgentChoices, "trigger-agent-status");
for (const choice of ["provider", "model", "mode", "thinking"]) agentSelect(choice).addEventListener("change", () => {
  const value = agentSelect(choice).value;
  if (choice === "provider") Object.assign(preferred, { model: "", mode: "", thinking: "" });
  if (choice === "model" || choice === "mode") preferred.thinking = "";
  preferred[choice] = value;
  renderAgentChoices();
});
handle("trigger-agent-apply", "click", async () => {
  const version = agentChoiceGeneration;
  const editor = field("yaml");
  const yaml = editor.value;
  const selection = {provider: agentSelect("provider").value, model: agentSelect("model").value || null,
    mode: agentSelect("mode").value || null, thinkingOptionId: agentSelect("thinking").value || null};
  const result = await request(withinOrg("/trigger-agent-draft"), {method:"POST", headers:{"content-type":"application/json"},
    body:JSON.stringify({yaml, selection})});
  if (version !== agentChoiceGeneration || yaml !== editor.value) return;
  editor.value = result.yaml;
  ++formVersion;
  formView(false);
  clearSchedule();
  text("trigger-agent-status", "Agent choices added to the draft. Save when ready.");
},"trigger-agent-status");
handle("trigger-editor","submit",async () => {
  await applyForm();
  const saved = await request(draftPath(), { method:"PUT", headers:{"if-match":String(editingRevision)},body:field("yaml").value });
  text("editor-status","Saved revision " + saved.version + ".");
  await listTriggers();
  if (formActive()) await loadForm();
},"editor-status");
handle("validate","click",async () => {
  await applyForm();
  await request(draftPath("/validate"), {method:"POST",body:field("yaml").value});
  text("editor-status","The trigger is valid.");
},"editor-status");
handle("rotate","click",async () => {
  const info = await request(draftPath("/webhook"), {method:"POST"});
  text("editor-status",info.path + "\nNew webhook key (shown once): " + info.secret);
},"editor-status");
handle("refresh-activity","click",refreshActivity,"activity-status");
function resetActivityPage(view) {
  const page = activityPages[view];
  page.version++;
  page.position = firstActivityPage;
  page.trail.clear();
  page.next = null;
  page.loaded = page.busy = false;
  field(view).replaceChildren();
  text(view + "-status", "");
  showPageControls(view);
}
function filterActivity(views) {
  closeEvent();
  clearActivityNavigation();
  for (const view of views) {
    resetActivityPage(view);
    if (visibleViews().includes(view)) {
      loadActivityPage(view).catch(() => {}); // Each page owns its error state.
    }
  }
}
function visibleViews() {
  const view = field("activity-view").value;
  return view === "both" ? ["runs", "unmatched"] : [view];
}
function paintViews() {
  for (const view of Object.keys(activityPages)) {
    field(view + "-section").hidden = !visibleViews().includes(view);
  }
}
function activityChoices(id) {
  return [...field(id).querySelectorAll('input[type="checkbox"]')];
}
function checkedValues(id) {
  return activityChoices(id).filter(input => input.checked).map(input => input.value);
}
function paintActivityCount(id) {
  const count = checkedValues(id).length;
  text(id + "-count", count ? "(" + count + " selected)" : "(all)");
}
function setActivityChoices(id, values) {
  for (const input of activityChoices(id)) input.checked = values.has(input.value);
  paintActivityCount(id);
}
function appliesToActivityLink(name) {
  const views = visibleViews();
  if (["sort", "status", "needs_attention"].includes(name)) return views.includes("runs");
  if (name === "reason") return views.includes("unmatched");
  return true;
}
function writeActivityLink(replace = false) {
  const query = new URLSearchParams();
  for (const [name, id, fallback, allowed] of linkFields) {
    if (!appliesToActivityLink(name)) continue;
    const value = allowed ? field(id).value : checkedValues(id).join(",");
    if ((!allowed || allowed.includes(value)) && value !== fallback) query.set(name, value);
  }
  const next = location.pathname + (query.size ? "#activity?" + query : "");
  if (next !== location.pathname + location.search + location.hash) {
    if (replace) history.replaceState(null, "", next);
    else history.pushState(null, "", next);
  }
}
function restoreActivityLink(navigated = false) {
  const query = new URLSearchParams(location.hash.startsWith("#activity?") ? location.hash.slice(10) : "");
  for (const [name, id, fallback, allowed] of linkFields) {
    const value = appliesToActivityLink(name) ? query.get(name) : null;
    if (allowed) {
      field(id).value = allowed.includes(value) ? value : fallback;
    } else {
      setActivityChoices(id, new Set((value ?? "").split(",").map(part => part.trim())));
    }
  }
  writeActivityLink(true);
  paintViews();
  if (navigated) {
    clearPrivateActivityFilters();
    clearActivityNavigation();
    closeEvent();
    for (const view of Object.keys(activityPages)) resetActivityPage(view);
    if (field("token").value && field("org").value) refreshActivity().catch(() => {});
  }
}
function clearPrivateActivityFilters() {
  activitySearch = "";
  for (const id of ["activity-search", "activity-trigger", "activity-project", "activity-worker"]) field(id).value = "";
}
restoreActivityLink();
clearActivityNavigation();
window.addEventListener("popstate", () => {
  if (!navigateActivityHistory()) restoreActivityLink(true);
});
handle("activity-search-form", "submit", async () => {
  activitySearch = field("activity-search").value.trim();
  filterActivity(["runs", "unmatched"]);
}, "activity-status");
function changeActivityFilter(id, views) {
  if (linkFields.some(([, fieldId]) => fieldId === id)) {
    clearActivityNavigation();
    writeActivityLink();
  }
  paintViews();
  filterActivity(views);
}
for (const [id, views] of [
  ["activity-view", ["runs", "unmatched"]], ["activity-direction", ["runs", "unmatched"]],
  ["activity-sort", ["runs"]],
  ["activity-attention", ["runs"]],
  ["activity-range", ["runs", "unmatched"]],
  ["activity-trigger", ["runs"]], ["activity-project", ["runs"]], ["activity-worker", ["runs"]],
  ["activity-reason", ["unmatched"]],
]) {
  field(id).addEventListener("change", () => changeActivityFilter(id, views));
}
for (const [id, views] of [["activity-provider", ["runs", "unmatched"]], ["filter", ["runs"]]]) {
  field(id).addEventListener("change", () => {
    paintActivityCount(id);
    changeActivityFilter(id, views);
  });
  field(id + "-clear").addEventListener("click", () => {
    setActivityChoices(id, new Set());
    changeActivityFilter(id, views);
  });
}
field("filter-failures").addEventListener("click", () => {
  setActivityChoices("filter", new Set(["failed", "timed_out", "rejected"]));
  changeActivityFilter("filter", ["runs"]);
});
for (const view of ["runs", "unmatched"]) {
  for (const direction of ["prev", "next"]) {
    handle(view + "-" + direction, "click", async () => {
      const page = activityPages[view];
      if (page.busy) return;
      const position = activityNeighbourPage(view, direction === "prev" ? -1 : 1);
      if (!position) return;
      rememberActivityPage();
      const version = ++activityHistoryVersion;
      if (view === "unmatched") closeEvent();
      const loaded = await loadActivityPage(view, position);
      if (!loaded || version !== activityHistoryVersion) return;
      hideRunDetail();
      saveActivityHistory("activityPage");
    }, view + "-status");
  }
}
function clearActivity() {
  accessVersion++;
  directConnections = {};
  entries = [];
  listSwarmTriggers([]);
  clearSwarmDraftReview();
  swarmTrigger("form").reset();
  paintSwarmSources();
  swarmTrigger("import").value = "";
  editingRevision = 0;
  field("trigger-list").replaceChildren(new Option("New trigger", ""));
  field("name").value = "review";
  field("yaml").value = initialYaml;
  formDraft = null;
  for (const key of formFields) formInput(key).value = "";
  text("editor-status", "");
  clearSchedule();
  scheduleAgentChoices();
  resetResearchDispatch();
  clearPrivateActivityFilters();
  clearActivityNavigation();
  closeEvent();
  for (const view of Object.keys(activityPages)) resetActivityPage(view);
  text("activity-status", "");
  text("access-status", "");
}
field("org").addEventListener("input", clearActivity);
field("token").addEventListener("input", clearActivity);
handle("close-run", "click", () => {
  if (!selectedRunEntry) return;
  if (activityEntries.has(selectedRunEntry.anchor)) {
    history.go(-selectedRunEntry.depth);
  } else {
    // A long detail chain can outlive the originating history entry.
    hideRunDetail(true);
    saveActivityHistory("activityPage", {}, true);
  }
}, "run-detail-status");
handle("retry-run-detail", "click", () => {
  if (selectedRunEntry) return loadRunDetail(selectedRunEntry);
}, "run-detail-status");
for (const [direction, shift] of [["prev", -1], ["next", 1]]) {
  handle("run-detail-" + direction, "click", () => moveRunDetail(shift), "run-detail-status");
}
handle("close-event","click",async () => {
  const receipt = selectedEvent?.receipt_id;
  closeEvent();
  const control = [...field("unmatched").querySelectorAll("button")].find((button) => button.dataset.receipt === receipt);
  (control ?? field("refresh-activity")).focus();
},"event-status");
handle("reply-delivered", "click", () => confirmReplyAction("delivered"), "run-detail-status");
handle("reply-retry", "click", () => confirmReplyAction("retry"), "run-detail-status");
handle("reply-confirm-submit", "click", reconcileReply, "run-detail-status");
handle("reply-confirm-cancel", "click", () => {
  const focus = pendingReplyAction === "retry" ? "reply-retry" : "reply-delivered";
  pendingReplyAction = null;
  field("reply-confirm").hidden = true;
  field(focus).focus();
}, "run-detail-status");
handle("outcome-delivered", "click", () => confirmOutcomeAction("delivered"), "run-detail-status");
handle("outcome-retry", "click", () => confirmOutcomeAction("retry"), "run-detail-status");
handle("outcome-confirm-submit", "click", reconcileOutcome, "run-detail-status");
handle("notice-confirm-submit", "click", reconcileNotice, "run-detail-status");
handle("notice-confirm-cancel", "click", () => {
  const button = pendingNoticeAction?.button;
  clearNoticeAction();
  button?.focus();
}, "run-detail-status");
handle("outcome-confirm-cancel", "click", () => {
  const focus = pendingOutcomeAction === "retry" ? "outcome-retry" : "outcome-delivered";
  pendingOutcomeAction = null;
  field("outcome-confirm").hidden = true;
  field(focus).focus();
}, "run-detail-status");
handle("replay-event","click",async () => {
  const detail = selectedEvent;
  if (!detail?.can_replay || field("replay-event").disabled) return;
  const version = reviewVersion;
  field("replay-event").disabled = true;
  try {
    const result = await request(receiptPath(detail.receipt_id) + "/replay", { method: "POST" });
    if (version !== reviewVersion) return;
    showEvent({ ...detail, can_replay: false, replay_receipt_id: result.receipt_id });
    text("event-status", "Replay receipt: " + result.receipt_id + ". Runs recorded: " + result.run_ids.length + ".");
    field("event-detail-title").focus();
    await refreshActivity().catch(error => {
      if (version === reviewVersion) text("activity-status", error.message);
    });
  } catch (error) {
    if (version === reviewVersion) text("event-status", error.message);
  } finally {
    if (version === reviewVersion) field("replay-event").disabled = false;
  }
},"event-status");
