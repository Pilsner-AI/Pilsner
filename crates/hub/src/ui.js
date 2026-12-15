"use strict";
const field = (id) => document.getElementById(id);
const text = (id, message) => { field(id).textContent = message; };
const initialYaml = field("yaml").value;
let editingRevision = 0;
let entries = [];
let reviewVersion = 0;
let selectedEvent = null;
let scheduleVersion = 0;
let scheduleDraft = null;
const org = () => encodeURIComponent(field("org").value.trim());
const name = () => encodeURIComponent(field("name").value.trim());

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
  entries = await request(withinOrg("/triggers"));
  const choose = field("trigger-list");
  choose.replaceChildren(new Option("New trigger", ""), ...entries.map((t) => new Option(t.name + " / revision " + t.version, t.name)));
  const current = entries.find((entry) => entry.name === field("name").value);
  if (current) {
    choose.value = current.name;
    field("yaml").value = current.authored;
    editingRevision = current.version;
    clearSchedule();
  }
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
  ["sent", ["Sent", "The receiving service confirmed delivery."]],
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

async function refreshActivity() {
  const requestedOrg = org();
  const requestedKey = field("token").value;
  const status = encodeURIComponent(field("filter").value);
  const activity = await request(withinOrg("/activity?summary=true" + (status ? "&status=" + status : "")));
  if (org() !== requestedOrg || field("token").value !== requestedKey) return;
  fillTable("runs", activity.runs, ["trigger", "source", "workspace", "status", completionReply, "created_ms"]);
  fillTable("unmatched", activity.unmatched.map((row) => ({
    ...row, reason: explain(row.reason)[0],
  })), ["source", "reason", "received_ms"], reviewButton);
  text("activity-status", activity.runs.length ? "" : "No runs match the current filter.");
}
async function open() {
  const results = await Promise.allSettled([listTriggers(), refreshActivity()]);
  const successes = results.filter(({ status }) => status === "fulfilled").length;
  if (!successes) throw results[0].reason;
  text("access-status", successes === 2 ? "Organization open." : "Organization open; key has limited access.");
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
  clearSchedule();
  text("editor-status","");
},"editor-status");
function clearSchedule() {
  scheduleVersion++;
  scheduleDraft = null;
  field("schedule-result").hidden = true;
  field("schedule-insert").hidden = true;
  text("schedule-status", "");
}
for (const id of ["schedule-preset", "schedule-weekday", "schedule-time", "schedule-zone", "yaml", "org", "token"]) {
  field(id).addEventListener("input", clearSchedule);
}
field("schedule-preset").addEventListener("change", () => {
  field("schedule-weekday-label").hidden = field("schedule-preset").value !== "weekly";
});
handle("schedule-preview","click",async () => {
  clearSchedule();
  const version = scheduleVersion;
  const preset = field("schedule-preset").value;
  const draft = field("yaml").value;
  const input = { preset, draft, time: field("schedule-time").value, timezone: field("schedule-zone").value.trim() };
  if (preset === "weekly") input.weekday = field("schedule-weekday").value;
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
handle("trigger-editor","submit",async () => {
  const saved = await request(draftPath(), { method:"PUT", headers:{"if-match":String(editingRevision)},body:field("yaml").value });
  text("editor-status","Saved revision " + saved.version + ".");
  await listTriggers();
},"editor-status");
handle("validate","click",async () => {
  await request(draftPath("/validate"), {method:"POST",body:field("yaml").value});
  text("editor-status","The trigger is valid.");
},"editor-status");
handle("rotate","click",async () => {
  const info = await request(draftPath("/webhook"), {method:"POST"});
  text("editor-status",info.path + "\nNew webhook key (shown once): " + info.secret);
},"editor-status");
handle("refresh-activity","click",refreshActivity,"activity-status");
handle("filter","change",refreshActivity,"activity-status");
function clearActivity() {
  closeEvent();
  field("runs").replaceChildren();
  field("unmatched").replaceChildren();
  text("activity-status", "");
}
field("org").addEventListener("input", clearActivity);
field("token").addEventListener("input", clearActivity);
handle("close-event","click",async () => {
  const receipt = selectedEvent?.receipt_id;
  closeEvent();
  const control = [...field("unmatched").querySelectorAll("button")].find((button) => button.dataset.receipt === receipt);
  (control ?? field("refresh-activity")).focus();
},"event-status");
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
