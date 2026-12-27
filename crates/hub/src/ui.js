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
    throw new Error(data.error ?? response.statusText);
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

async function listTriggers() {
  const version = accessVersion;
  const received = await request(withinOrg("/triggers"));
  if (version !== accessVersion) return;
  entries = received;
  const choose = field("trigger-list");
  choose.replaceChildren(new Option("New trigger", ""), ...entries.map((t) => new Option(t.name + " / revision " + t.version, t.name)));
  const current = entries.find((entry) => entry.name === field("name").value);
  if (current) {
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
  ["uncertain", ["Delivery unconfirmed", "The service may have received the reply. Hub will not retry it."]],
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
  message.textContent = retry ? "Hub queued another attempt after a definite delivery failure." : explanation;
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

function showReplyControls(run) {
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

function confirmReplyAction(action) {
  if (!replyControls || (action === "retry" && !replyControls.retry)) return;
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
  }
}

function showRunDetail(run) {
  const stamp = (value) => new Date(value).toLocaleString();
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
    ["Status", run.status], ...(run.sequence ? [["Workflow steps", showWorkflowSteps(run.sequence)]] : []),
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
}

async function loadRunDetail(entry) {
  selectedRunEntry = entry;
  const version = ++runDetailVersion;
  field("run-detail").hidden = false;
  showReplyControls(null);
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
      fillTable("runs", rows, [row => row.project_slug ? row.project_slug + " / " + row.trigger : row.trigger, "source", "workspace", row => row.worker ?? "Unassigned", "status", completionReply, row => formatRunDuration(row.duration_ms), "created_ms"], runReviewButton);
    } else {
      fillTable("unmatched", rows.map(row => ({ ...row, reason: explain(row.reason)[0] })),
        ["source", "reason", "received_ms"], reviewButton);
    }
    text(view + "-status", rows.length ? "" : "No " + (view === "runs" ? "runs" : "unmatched events") + " on this page.");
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
async function open() {
  const version = accessVersion;
  const results = await Promise.allSettled([listTriggers(), refreshActivity()]);
  if (version !== accessVersion) return;
  const successes = results.filter(({ status }) => status === "fulfilled").length;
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
  savedScheduleVersion++;
  field("saved-schedule-review").hidden = !field("trigger-list").value;
  field("saved-schedule-occurrences").hidden = true;
  field("saved-schedule-occurrences").replaceChildren();
  text("saved-schedule-status", "");
}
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
handle("refresh-triggers","click",listTriggers,"editor-status");
const formFields = ["source", "connection", "audience", "users", "resource", "contains", "target_kind",
  "workspace", "daemon", "cwd", "provider", "model", "mode", "thinking", "continuation",
  "continuation_key", "prompt", "max_runtime", "idle_timeout"];
const formProviders = ["slack", "discord"];
const formInput = (key) => field("form-" + key);
let formDraft = null;
let formDirty = false;
let formVersion = 0;
const formActive = () => !field("trigger-form-fields").hidden;
const formRequest = (yaml, fields) => request(withinOrg("/trigger-form"), {
  method: "POST", headers: {"content-type":"application/json"}, body: JSON.stringify({yaml, fields}),
});

function formView(active) {
  field("trigger-form-fields").hidden = !active;
  field("trigger-yaml-label").hidden = active;
  field("trigger-view-form").setAttribute("aria-pressed", String(active));
  field("trigger-view-yaml").setAttribute("aria-pressed", String(!active));
}

function renderForm() {
  const source = formInput("source").value;
  const service = source.split(".")[0], named = ["github","slack","discord","linear"].includes(service);
  const actor = named || service === "manual";
  const everyone = formInput("audience").value === "everyone";
  field("form-connection-label").hidden = !named;
  field("form-audience-label").hidden = !actor;
  field("form-users-label").hidden = !actor || formInput("audience").value !== "specific";
  field("form-resource-label").hidden = !named;
  field("form-contains-label").hidden = !named;
  const resources = {github: "Repository", slack: "Slack workspace", discord: "Server ID", linear: "Linear project"};
  text("form-resource-caption", resources[service] ?? "Resource");
  text("form-users-caption", service === "github" ? "GitHub logins" : "User IDs");
  text("form-audience-note", everyone && ["linear.comment_created","linear.issue_assigned"].includes(source)
    ? "Everyone matches no users for this Linear event. Use Specific people and enter their Linear UUIDs." : "");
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
  formInput("source").replaceChildren(...result.sources.map(source => new Option(source, source)));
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
  formDraft = yaml;
  formDirty = false;
  renderForm();
  formView(true);
}

async function applyForm() {
  if (!formActive() || !formDirty) return;
  const editor = field("yaml"), yaml = editor.value, version = formVersion;
  if (formDraft !== yaml) throw new Error("The YAML draft changed. Open Form again.");
  const fields = Object.fromEntries(formFields.map(key => [key, formInput(key).value]));
  fields.users = fields.users.split(",").map(value => value.trim()).filter(Boolean);
  fields.tools = {};
  for (const provider of formProviders) {
    if (!formInput(provider + "-enabled").checked) continue;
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

handle("trigger-view-form","click",async () => { await loadForm(); text("editor-status",""); },"editor-status");
handle("trigger-view-yaml","click",async () => { await applyForm(); ++formVersion; formView(false); },"editor-status");
handle("trigger-form-apply","click",async () => { await applyForm(); text("editor-status","Form applied to the draft."); },"editor-status");
field("trigger-form-fields").addEventListener("input", (event) => {
  formDirty = true;
  ++formVersion;
  if (event.target === formInput("source")) {
    for (const key of ["connection","resource","contains","users"]) formInput(key).value = "";
    formInput("audience").value = resourceKeyForForm(formInput("source").value) ? "everyone" : "unchanged";
    if (formInput("source").value === "linear.issue_entered_scope") formInput("audience").value = "unchanged";
  }
  renderForm();
});
const resourceKeyForForm = (source) => /^(github|slack|discord|linear)\./.test(source);
for (const id of ["trigger-list", "org", "token"]) field(id).addEventListener(id === "trigger-list" ? "change" : "input", () => {
  ++formVersion;
  formView(false);
});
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
  if (["sort", "status"].includes(name)) return views.includes("runs");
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
