const el = (id) => document.getElementById(id);
let scope = { org: "", machine: "", token: "", abort: new AbortController() };
let auditAfter = 0;
const id = (value) => encodeURIComponent(value.trim());
const machine = (session) => `/machines/${id(session.machine)}`;
const text = (value) => String(value ?? "-");
const human = (text) => String(text).replaceAll("_", " ");
const utc = (seconds) => {
  const date = new Date(Number.isSafeInteger(seconds) ? seconds * 1000 : NaN);
  return Number.isNaN(date.getTime()) ? "-" : date.toISOString().replace(".000Z", "Z");
};

function message(value, error = false) {
  el("notice").textContent = value;
  el("notice").classList.toggle("error", error);
}

async function request(path, options = {}, session = scope) {
  if (!session.org || !session.token) throw new Error("Connect with a management token first.");
  session.abort.signal.throwIfAborted();
  const { decode = (response) => response.json(), ...init } = options;
  const response = await fetch(`/v1/organizations/${id(session.org)}${path}`, {
    ...init,
    cache: "no-store",
    credentials: "omit",
    signal: session.abort.signal,
    headers: { Authorization: `Bearer ${session.token}`, "Content-Type": "application/json", ...options.headers },
  });
  const payload = response.status === 204 ? null : await decode(response).catch(() => null);
  session.abort.signal.throwIfAborted();
  if (!response.ok) throw Object.assign(new Error(human(payload?.detail || payload?.error || `request failed (${response.status})`)), { status: response.status, code: payload?.code ?? payload?.error });
  return payload;
}

function action(target, handler) {
  const element = el(target);
  element.addEventListener(element.tagName === "FORM" ? "submit" : "click", async (event) => {
    event.preventDefault();
    try { await handler(new FormData(element.tagName === "FORM" ? element : undefined), scope); }
    catch (error) { if (error.name !== "AbortError") message(error.message, true); }
  });
}

async function refresh(session) {
  const detail = await request(machine(session) + "/license", {}, session);
  el("edition").textContent = detail.edition === "enterprise" ? "Enterprise" : "No active Enterprise license";
  el("reason").textContent = human(detail.reason);
  el("expiration").textContent = utc(detail.expires_at);
  el("revision").textContent = text(detail.revision);
}

const FLEET_LIMIT = 25;
const fleetFields = ["revision", "expiration", "capacity", "assigned", "enrolled"];
const fleetStates = new Map([
  ["unenrolled", "Not enrolled"],
  ["unavailable", "No current lease"],
  ["pending", "Awaiting fetch"],
  ["served", "Served"],
]);
let fleet = { busy: false, after: "", next: "" };

function fleetNote(value, error = false) {
  el("fleet-note").textContent = value;
  el("fleet-note").classList.toggle("error", error);
}

function fleetControls() {
  el("fleet-results").setAttribute("aria-busy", String(fleet.busy));
  el("fleet-refresh").disabled = fleet.busy || !scope.org || !scope.token;
  el("fleet-pages").hidden = !fleet.after && !fleet.next;
  el("fleet-first").disabled = fleet.busy || !fleet.after;
  el("fleet-next").disabled = fleet.busy || !fleet.next;
}

function clearFleet() {
  el("fleet-summary").hidden = true;
  for (const field of fleetFields) el(`fleet-${field}`).textContent = "";
  el("fleet-rows").replaceChildren();
}

function resetFleet() {
  fleet = { busy: false, after: "", next: "" };
  clearFleet();
  fleetControls();
}

function element(tag, value, className) {
  const node = document.createElement(tag);
  if (value !== undefined) node.textContent = value;
  if (className) node.className = className;
  return node;
}

function machineRow(machine) {
  const row = element("li", undefined, "fleet-machine");
  const identity = element("div", undefined, "fleet-identity");
  const badge = element("span", fleetStates.get(machine.state), `fleet-state ${machine.state}`);
  identity.append(element("strong", machine.machine_id), badge);
  const facts = element("dl", undefined, "fleet-machine-facts");
  const fields = [
    ["Enrolled (UTC)", utc(machine.enrolled_at)],
    ["Policy revision", text(machine.policy_revision)],
    ["Policy expires (UTC)", utc(machine.policy_expires_at)],
    ["Last fetch (UTC)", utc(machine.last_fetch_at)],
    ["Fetched license revision", text(machine.last_fetched_license_revision)],
    ["Fetched policy revision", text(machine.last_fetched_policy_revision)],
  ];
  for (const [label, value] of fields) {
    const item = element("div");
    item.append(element("dt", label), element("dd", value));
    facts.append(item);
  }
  row.append(identity, facts);
  return row;
}

async function loadFleet(after = "") {
  if (fleet.busy || !scope.org || !scope.token) return;
  const current = fleet;
  const session = scope;
  current.busy = true;
  fleetControls();
  fleetNote("Loading fleet inventory...");
  try {
    const query = new URLSearchParams({ limit: String(FLEET_LIMIT) });
    if (after) query.set("after", after);
    const page = await request(`/machines?${query}`, {}, session);
    if (current !== fleet) return;
    const rows = page?.machines;
    let previous = after;
    if (page?.organization_id !== session.org || !Array.isArray(rows) || rows.length > FLEET_LIMIT ||
        !rows.every((row) => {
          const machineId = row?.machine_id;
          if (typeof machineId !== "string" || machineId <= previous || !fleetStates.has(row.state)) return false;
          previous = machineId;
          return true;
        }) || (page.next_after != null && (!rows.length || page.next_after !== previous))) {
      throw new Error("Invalid fleet page");
    }
    const values = [
      text(page.license_revision), utc(page.expires_at), text(page.max_machines),
      text(page.assigned), text(page.enrolled),
    ];
    fleetFields.forEach((field, index) => { el(`fleet-${field}`).textContent = values[index]; });
    el("fleet-summary").hidden = false;
    el("fleet-rows").replaceChildren(...rows.map(machineRow));
    current.after = after;
    current.next = page.next_after ?? "";
    fleetNote(rows.length
      ? `Showing ${rows.length} ${rows.length === 1 ? "machine" : "machines"} for ${session.org}.`
      : `No machines on this page for ${session.org}.`);
  } catch (error) {
    if (current !== fleet || error.name === "AbortError") return;
    clearFleet();
    current.after = current.next = "";
    fleetNote("Could not load the fleet inventory. Check your management access and refresh to try again.", true);
  } finally {
    if (current === fleet) {
      current.busy = false;
      fleetControls();
    }
  }
}

action("fleet-refresh", () => loadFleet());
action("fleet-first", () => loadFleet());
action("fleet-next", () => { if (fleet.next) return loadFleet(fleet.next); });

const MAX_BATCH = 2 * 1024 * 1024;
const rolloutFile = el("rollout-file");
let rollout = {};

const groupId = el("group-id");
const groupLicense = el("group-license");
const groupMachines = el("group-machines");
const rolloutTarget = el("rollout-target");
const validMachineId = (value) => typeof value === "string" && /^[A-Za-z0-9_.:@-]{1,128}$/.test(value);
let group = {};

function groupNote(message, error = false) {
  el("group-note").textContent = message;
  el("group-note").classList.toggle("error", error);
}

function groupPath(id) {
  return "/machine-groups/" + encodeURIComponent(id);
}

function groupReady() {
  const loaded = group.loaded;
  return loaded?.current && loaded.machine_ids.length > 0 && !group.dirty && !group.busy && loaded.group_id === groupId.value.trim();
}

function groupControls() {
  const connected = Boolean(scope.org && scope.token);
  const locked = rollout.busy === "publishing" || !!scope.installing;
  groupId.disabled = !connected || locked;
  el("group-load-button").disabled = !connected || locked || !groupId.value.trim();
  el("group-save").hidden = !group.loaded;
  el("group-save-button").disabled = locked || !!group.busy;
  groupLicense.disabled = locked || !!group.busy;
  groupMachines.disabled = locked || !!group.busy;
}

function resetGroup(note) {
  group = {};
  groupLicense.value = "";
  groupMachines.value = "";
  groupNote(note);
  groupControls();
}

function renderGroup(result, expected, session) {
  const members = result?.machine_ids;
  if (result?.organization_id !== session.org || result.group_id !== expected ||
      !Number.isSafeInteger(result.revision) || result.revision < 0 ||
      !Number.isSafeInteger(result.license_revision) || result.license_revision < 0 ||
      typeof result.current !== "boolean" || !Array.isArray(members) || members.length > 100 ||
      !members.every(validMachineId) || new Set(members).size !== members.length) throw new Error("Invalid machine group");
  group.loaded = result;
  group.dirty = false;
  groupLicense.value = result.license_revision || "";
  groupMachines.value = members.join("\n");
  if (result.revision === 0) {
    groupNote("Group not found. Save to create it.");
  } else {
    groupNote("Group " + expected + " / revision " + result.revision + " / " + members.length +
      (members.length === 1 ? " machine." : " machines.") +
      (!result.current ? " Reload or save against the current license before a rollout." :
       !members.length ? " This group is disabled." : ""));
  }
}

groupId.addEventListener("input", () => {
  resetGroup("Load the selected group.");
  resetRollout("Preview again after selecting a group.");
});

for (const input of [groupLicense, groupMachines]) {
  input.addEventListener("input", () => {
    group.dirty = true;
    groupNote("Unsaved group changes. Save or reload before using this group.");
    resetRollout("Preview again after saving the group.");
  });
}
rolloutTarget.addEventListener("change", () => resetRollout("Preview the selected target before publishing."));

action("group-load", async (_, session) => {
  const selected = groupId.value.trim();
  if (!validMachineId(selected) || selected === "." || selected === "..") {
    groupNote("Enter a valid machine group ID.", true);
    return;
  }
  resetGroup("Loading machine group...");
  const current = group;
  current.busy = true;
  resetRollout("Preview again after loading the group.");
  try {
    let result;
    try {
      result = await request(groupPath(selected), {}, session);
    } catch (error) {
      if (error.status !== 404 || !["machine_group_not_found"].includes(error.code)) throw error;
      result = { organization_id: session.org, group_id: selected, revision: 0,
        license_revision: Number(el("fleet-revision").textContent) || 0, machine_ids: [], current: false };
    }
    if (current === group) renderGroup(result, selected, session);
  } catch {
    if (current === group) groupNote("Could not load the group. Check your management access and try again.", true);
  } finally {
    if (current === group) {
      current.busy = false;
      rolloutControls();
    }
  }
});

action("group-save", async (_, session) => {
  const current = group;
  const loaded = current.loaded;
  if (!loaded || current.busy || session.installing || rollout.busy === "publishing") return;
  const revision = Number(groupLicense.value);
  const members = groupMachines.value.trim().split(/[\s,]+/).filter(Boolean);
  if (!Number.isSafeInteger(revision) || revision < 1 || members.length > 100 ||
      !members.every(validMachineId) || new Set(members).size !== members.length) {
    groupNote("Enter a valid license revision and up to 100 distinct enrolled machine IDs.", true);
    return;
  }
  current.busy = true;
  resetRollout("Preview again after saving the group.");
  try {
    const response = await request(groupPath(loaded.group_id), { method: "PUT", body: JSON.stringify({
      expected_revision: loaded.revision, license_revision: revision, machine_ids: members,
    }) }, session);
    if (current === group) renderGroup(response, loaded.group_id, session);
  } catch {
    if (current === group) {
      resetGroup("Reload the machine group.");
      groupNote("Could not confirm the group change. Reload the group and check the current license and access before retrying.", true);
    }
  } finally {
    if (current === group) {
      current.busy = false;
      rolloutControls();
    }
  }
});

function rolloutNote(value, error = false) {
  el("rollout-note").textContent = value;
  el("rollout-note").classList.toggle("error", error);
}

function rolloutControls() {
  const connected = Boolean(scope.org && scope.token);
  const grouped = rolloutTarget.value === "group";
  const ready = !grouped || groupReady();
  rolloutTarget.disabled = !connected || rollout.busy === "publishing";
  rolloutFile.disabled = !connected || rollout.busy === "publishing";
  el("rollout-group").hidden = !grouped;
  el("rollout-group").textContent = groupReady()
    ? "Group " + group.loaded.group_id + " / group revision " + group.loaded.revision
    : "Load a current, nonempty machine group to preview this target.";
  el("rollout-preview").disabled = !connected || !ready || !rolloutFile.files.length || !!rollout.busy || !!scope.installing || restore.busy === "publishing";
  el("rollout-publish").disabled = !rollout.body || !ready || !!rollout.busy || !!scope.installing || restore.busy === "publishing";
  groupControls();
  historyControls();
  el("rollout-review").setAttribute("aria-busy", String(!!rollout.busy));
}

function resetRollout(note) {
  rollout = {};
  el("rollout-review").hidden = true;
  el("rollout-summary").textContent = "";
  el("rollout-machines").replaceChildren();
  rolloutNote(note);
  rolloutControls();
}

rolloutFile.addEventListener("change", () => resetRollout(
  rolloutFile.files.length ? "Preview the selected batch before publishing." : "Choose a policy batch to preview.",
));

function reviewRollout(result, review, preview) {
  const revision = result?.license_revision;
  const machines = result?.machines;
  if (result?.organization_id !== scope.org || revision !== review.revision || result.preview !== preview ||
      !Array.isArray(machines) || machines.length !== review.ids.size) throw new Error("Invalid rollout response");
  const remaining = new Set(review.ids);
  if (!machines.every((row) => row && remaining.delete(row.machine_id) &&
      Number.isSafeInteger(row.revision) && row.revision > 0 && typeof row.changed === "boolean")) {
    throw new Error("Invalid rollout response");
  }
  const changed = machines.filter((row) => row.changed).length;
  el("rollout-result-title").textContent = preview ? "Preview" : "Publish result";
  el("rollout-summary").textContent = "License revision " + revision + " / " + changed +
    (preview ? " to update" : " updated") + " / " + (machines.length - changed) + " unchanged";
  el("rollout-machines").replaceChildren(...machines.map((row) => {
    const item = element("li", undefined, "rollout-machine");
    item.append(element("strong", row.machine_id), element("span", "Policy revision " + row.revision),
      element("span", row.changed ? (preview ? "Will update" : "Updated") : "Unchanged", "fleet-state"));
    return item;
  }));
  el("rollout-review").hidden = false;
}

action("rollout-form", async (_, session) => {
  if (rollout.busy || session.installing || !session.org || !session.token) return;
  const grouped = rolloutTarget.value === "group";
  if (grouped && !groupReady()) return;
  const target = grouped ? group.loaded : null;
  const file = rolloutFile.files[0];
  resetRollout("Reading policy batch...");
  const current = rollout;
  current.busy = "previewing";
  rolloutControls();
  try {
    if (!file || !file.size || file.size > MAX_BATCH) {
      rolloutNote("Choose a nonempty JSON policy batch no larger than 2 MiB.", true);
      return;
    }
    const body = await file.text();
    if (current !== rollout) return;
    let batch;
    try { batch = JSON.parse(body); } catch { /* Report validation without echoing file content. */ }
    const { license_revision: revision, policies } = batch ?? {};
    if (!Number.isSafeInteger(revision) || revision < 1 || !Array.isArray(policies) || !policies.length ||
        !policies.every((entry) => typeof entry?.machine_id === "string" && entry.machine_id &&
          typeof entry.signed === "string" && entry.signed)) {
      rolloutNote("The JSON batch must include a license revision and signed policies for named machines.", true);
      return;
    }
    const ids = new Set(policies.map((entry) => entry.machine_id));
    if (ids.size !== policies.length) {
      rolloutNote("The batch contains more than one policy for the same machine.", true);
      return;
    }
    let endpoint = "/policy-rollouts";
    let prepared = body;
    if (target) {
      if (revision !== target.license_revision || ids.size !== target.machine_ids.length ||
          !target.machine_ids.every((id) => ids.has(id))) {
        rolloutNote("The batch must match the loaded group membership and license revision.", true);
        return;
      }
      endpoint = groupPath(target.group_id) + endpoint;
      prepared = JSON.stringify({ group_revision: target.revision, license_revision: revision, policies });
    }
    const result = await request(endpoint + "/preview", { method: "POST", body: prepared }, session);
    if (current !== rollout) return;
    reviewRollout(result, { revision, ids }, true);
    Object.assign(current, { file, revision, ids, body: prepared, endpoint, target });
    rolloutNote("Review the preview, then choose Publish batch when ready.");
  } catch (error) {
    if (current !== rollout) return;
    if (target && (error.status === 409 || error.status === 404)) {
      resetGroup("Reload the group after a membership or license change.");
    }
    rolloutNote(error.status === 401 || error.status === 403
      ? "You do not have access to preview policy rollouts."
      : "Could not preview this batch. Check the file and current license, then preview again.", true);
  } finally {
    if (current === rollout) {
      current.busy = null;
      rolloutControls();
    }
  }
});

action("rollout-publish", async (_, session) => {
  const current = rollout;
  if (!current.body || rolloutFile.files[0] !== current.file || current.busy || session.installing || restore.busy === "publishing") return;
  if (current.target && (!groupReady() || group.loaded !== current.target)) {
    resetRollout("Reload the group and preview again before publishing.");
    return;
  }
  const body = current.body;
  current.body = null;
  current.busy = "publishing";
  rolloutNote("Publishing policy batch...");
  rolloutControls();
  try {
    const result = await request(current.endpoint, { method: "POST", body }, session);
    if (current !== rollout) return;
    reviewRollout(result, current, false);
    clearHistory("Reload policy history after the policy rollout.");
    void loadHistory();
    rolloutNote("Policy batch published. The fleet will show a policy as served after management returns it to a machine.");
    resetFleet();
    void loadFleet();
  } catch (error) {
    if (current !== rollout) return;
    const denied = error.status === 401 || error.status === 403;
    if (current.target && (error.status === 409 || error.status === 404)) {
      resetGroup("Reload the group after a membership or license change.");
    }
    resetRollout("");
    rolloutNote(denied
      ? "You do not have access to publish policy rollouts. Preview again after restoring access."
      : "Could not confirm publication. Refresh the fleet and preview the batch again before retrying.", true);
  } finally {
    if (current === rollout) {
      current.busy = null;
      rolloutControls();
    }
  }
});

const HISTORY_LIMIT = 25;
const restoreFile = el("restore-file");
const revisionNumber = (value) => Number.isSafeInteger(value) && value > 0;
const policyPath = (session) => machine(session) + "/policy";
let historyView = {};
let restore = {};

function historyNote(value, error = false) {
  el("history-note").textContent = value;
  el("history-note").classList.toggle("error", error);
}

function restoreNote(value, error = false) {
  el("restore-note").textContent = value;
  el("restore-note").classList.toggle("error", error);
}

function historyControls() {
  const connected = Boolean(scope.org && scope.token);
  const locked = restore.busy === "publishing" || scope.installing || rollout.busy === "publishing";
  el("history-rows").setAttribute("aria-busy", String(!!historyView.busy));
  el("history-latest").disabled = !connected || !!historyView.busy || !!locked;
  el("history-older").disabled = !historyView.next || !!historyView.busy || !!locked;
  for (const button of el("history-rows").querySelectorAll("button")) button.disabled = !!locked;
  restoreFile.disabled = !historyView.source || !!locked;
  el("restore-preview").disabled = !historyView.source || !restoreFile.files.length || !!restore.busy || !!locked;
  el("restore-publish").disabled = !restore.body || !!restore.busy || !!locked;
}

function resetRestore(value = "") {
  restore = {};
  restoreNote(value);
  el("restore-source").textContent = historyView.source
    ? "Selected historical revision " + historyView.source + "."
    : "No historical revision selected.";
  historyControls();
}

function clearHistory(note, clearFile = false) {
  historyView = {};
  el("history-rows").replaceChildren();
  historyNote(note);
  if (clearFile) el("restore-form").reset();
  resetRestore();
}

restoreFile.addEventListener("change", () => resetRestore("Preview the signed restore file before installing it."));

function policyHistoryRow(row, current) {
  const item = element("li", undefined, "policy-history-row");
  const label = element("strong", "Revision " + row.revision);
  const title = element("div", undefined, "fleet-identity");
  title.append(label);
  if (row.revision === current) title.append(element("span", "Current", "fleet-state served"));
  if (row.restored_from != null) title.append(element("span", "Restored from revision " + row.restored_from, "fleet-state"));
  item.append(title);
  const facts = element("dl", undefined, "fleet-machine-facts");
  for (const [key, value] of [
    ["License revision", row.license_revision], ["Issued (UTC)", utc(row.issued_at)],
    ["Expires (UTC)", utc(row.expires_at)], ["Installed (UTC)", utc(row.installed_at)],
    ["Rules", row.rule_count], ["Restrictions", row.restriction_count],
  ]) {
    const fact = element("div");
    fact.append(element("dt", key), element("dd", text(value)));
    facts.append(fact);
  }
  item.append(facts);
  if (row.revision !== current && current != null) {
    const select = element("button", "Select revision " + row.revision, "secondary");
    select.type = "button";
    select.setAttribute("aria-pressed", "false");
    select.addEventListener("click", () => {
      historyView.source = row.revision;
      for (const button of el("history-rows").querySelectorAll("button")) {
        button.setAttribute("aria-pressed", String(button === select));
      }
      resetRestore("Choose a signed restore file and preview it for this revision.");
    });
    item.append(select);
  }
  return item;
}

async function loadHistory(before = "") {
  if (!scope.org || !scope.machine || !scope.token || historyView.busy || restore.busy === "publishing") return;
  clearHistory("Loading machine policy history...");
  const view = historyView;
  const session = scope;
  view.busy = true;
  historyControls();
  try {
    const query = new URLSearchParams({ limit: String(HISTORY_LIMIT) });
    if (before) query.set("before", before);
    const result = await request(policyPath(session) + "/history?" + query, {}, session);
    if (view !== historyView) return;
    const rows = result?.revisions;
    let ceiling = before || Infinity;
    if (result?.organization_id !== session.org || result.machine_id !== session.machine ||
        (result.current_revision !== null && !revisionNumber(result.current_revision)) ||
        !Array.isArray(rows) || rows.length > HISTORY_LIMIT ||
        !rows.every((row) => {
          if (!row || !revisionNumber(row.revision) || row.revision >= ceiling ||
              !revisionNumber(row.license_revision) ||
              ![row.rule_count, row.restriction_count].every((count) => Number.isSafeInteger(count) && count >= 0)) return false;
          ceiling = row.revision;
          return true;
        }) || (result.next_before !== null && result.next_before !== ceiling)) {
      throw new Error("Invalid policy history response");
    }
    view.current = result.current_revision;
    view.next = result.next_before;
    el("history-rows").replaceChildren(...rows.map((row) => policyHistoryRow(row, view.current)));
    historyNote(rows.length ? "Showing policy revisions for " + session.machine +
      ". Current revision: " + text(view.current) + "." : "No policy revisions on this page.");
  } catch {
    if (view === historyView) historyNote("Could not load policy history. Check your management access and try again.", true);
  } finally {
    if (view === historyView) {
      view.busy = false;
      historyControls();
    }
  }
}

action("history-latest", () => loadHistory());
action("history-older", () => { if (historyView.next) return loadHistory(historyView.next); });

function restoreReply(result, session, intent, preview) {
  if (result?.organization_id !== session.org || result.machine_id !== session.machine ||
      result.source_revision !== intent.source || !revisionNumber(result.revision) ||
      result.revision <= intent.expected || result.preview !== preview ||
      typeof result.changed !== "boolean" || (!preview && result.revision !== intent.revision)) {
    throw new Error("Invalid restore response");
  }
  return result.revision;
}

function restoreError(error, duringPublish) {
  const messages = {
    401: "Only a management administrator can restore a policy.",
    403: "Only a management administrator can restore a policy.",
    409: "The current policy changed. Reload history and preview a fresh signed restore.",
    422: "The signed restore is expired or invalid. Check the revisions and policy contents, then preview a fresh file.",
  };
  resetRestore();
  if (error.status === 409) {
    clearHistory("Policy history changed. Load the latest revisions.");
  }
  restoreNote(messages[error.status] ?? (duringPublish
    ? "Could not confirm the restore. Reload history before retrying."
    : "Could not preview this restore. Check the file and try again."), true);
}

action("restore-form", async (_, session) => {
  if (!historyView.source || restore.busy || session.installing || rollout.busy === "publishing") return;
  resetRestore("Reading signed restore file...");
  const job = restore;
  job.busy = "previewing";
  historyControls();
  try {
    const file = restoreFile.files[0];
    if (!file?.size || file.size > MAX_BATCH) {
      restoreNote("Choose a nonempty JSON restore file no larger than 2 MiB.", true);
      return;
    }
    const body = await file.text();
    if (job !== restore) return;
    let input;
    try { input = JSON.parse(body); } catch { /* Never include signed content in the error. */ }
    const { expected_revision: expected, source_revision: source, signed } = input ?? {};
    if (expected !== historyView.current || source !== historyView.source || typeof signed !== "string" || !signed ||
        Object.keys(input).length !== 3) {
      restoreNote("The file must match the selected historical revision and the current revision.", true);
      return;
    }
    const result = await request(policyPath(session) + "/rollback/preview", { method: "POST", body }, session);
    if (job !== restore) return;
    const revision = restoreReply(result, session, { expected, source }, true);
    Object.assign(job, { body, expected, source, revision, file });
    restoreNote("Preview: restore revision " + source + " as revision " + revision + ". Review and install when ready.");
  } catch (error) {
    if (job === restore) restoreError(error, false);
  } finally {
    if (job === restore) {
      job.busy = null;
      historyControls();
    }
  }
});

action("restore-publish", async (_, session) => {
  const job = restore;
  if (!job.body || job.busy || job.source !== historyView.source || job.expected !== historyView.current ||
      job.file !== restoreFile.files[0] || session.installing || rollout.busy === "publishing") return;
  const body = job.body;
  job.body = null;
  job.busy = "publishing";
  restoreNote("Installing restored policy...");
  historyControls();
  rolloutControls();
  try {
    const result = await request(policyPath(session) + "/rollback", { method: "POST", body }, session);
    if (job !== restore) return;
    restoreReply(result, session, job, false);
    clearHistory("Refreshing policy history...", true);
    void loadHistory().then(() => {
      if (session === scope && !restore.busy && !historyView.source) {
        restoreNote("Restored policy installed as revision " + job.revision + ".");
      }
    });
    resetFleet();
    void loadFleet();
  } catch (error) {
    if (job === restore) restoreError(error, true);
  } finally {
    if (job === restore) {
      job.busy = null;
      historyControls();
    }
    if (session === scope) rolloutControls();
  }
});

const HOLD_PAGE = 25;
const holdId = /^[a-zA-Z0-9_.:@-]{1,128}$/;
const sequence = (value) => typeof value === "string" && /^[1-9][0-9]{0,18}$/.test(value)
  && BigInt(value) <= 9223372036854775807n;
const holdForm = el("audit-hold-place");
const holdRows = el("audit-hold-rows");
let holdList;

function holdNote(value, error = false) {
  el("audit-hold-note").textContent = value;
  el("audit-hold-note").classList.toggle("error", error);
}

function holdControls() {
  const { access, busy, after, next, selected } = holdList;
  el("audit-hold-results").setAttribute("aria-busy", String(busy));
  el("audit-hold-refresh").disabled = busy || !scope.org || !scope.token;
  el("audit-hold-fields").disabled = busy || !access;
  el("audit-hold-pages").hidden = !after && !next;
  el("audit-hold-first").disabled = busy || !after;
  el("audit-hold-next").disabled = busy || !next;
  el("audit-hold-confirm").hidden = !selected;
  el("audit-hold-cancel").disabled = busy;
  el("audit-hold-release").disabled = busy;
  for (const button of holdRows.querySelectorAll("button")) button.disabled = busy;
}

function resetHolds() {
  holdList = { access: false, busy: false, after: "", next: "", selected: null };
  holdForm.reset();
  holdRows.replaceChildren();
  el("audit-hold-confirm-text").textContent = "";
  holdNote("Connect as an organization administrator to manage holds.");
  holdControls();
}

async function decodeHold(response) {
  // Keep 64-bit sequence numbers exact; JSON numbers otherwise round in JavaScript.
  return JSON.parse(await response.text(), (key, value, context) => {
    if ((key === "first_sequence" || key === "last_sequence") && typeof value === "number") {
      return context?.source ?? (Number.isSafeInteger(value) ? String(value) : undefined);
    }
    return value;
  });
}

function validHold(hold) {
  return typeof hold?.id === "string" && holdId.test(hold.id) && sequence(hold.first_sequence) &&
    (hold.last_sequence === null || (sequence(hold.last_sequence) &&
      BigInt(hold.last_sequence) >= BigInt(hold.first_sequence))) &&
    Number.isSafeInteger(hold.placed_at) && (hold.released_at === null || Number.isSafeInteger(hold.released_at));
}

function holdRow(hold) {
  const active = hold.released_at === null;
  const row = element("li", undefined, "fleet-machine hold-row");
  const identity = element("div", undefined, "fleet-identity");
  identity.append(element("strong", hold.id),
    element("span", active ? "Active" : "Released", "fleet-state" + (active ? " served" : "")));
  const facts = element("dl", undefined, "fleet-machine-facts");
  for (const [label, value] of [
    ["First sequence", hold.first_sequence], ["Last sequence", hold.last_sequence ?? "No upper limit"],
    ["Placed (UTC)", utc(hold.placed_at)], ["Released (UTC)", utc(hold.released_at)],
  ]) {
    const item = element("div");
    item.append(element("dt", label), element("dd", value));
    facts.append(item);
  }
  row.append(identity, facts);
  if (active) {
    const button = element("button", "Release", "secondary");
    button.type = "button";
    button.setAttribute("aria-label", `Release hold ${hold.id}`);
    button.setAttribute("aria-controls", "audit-hold-confirm");
    button.addEventListener("click", () => {
      if (holdList.busy || !holdList.access) return;
      holdList.selected = { id: hold.id, button };
      el("audit-hold-confirm-text").textContent =
        `Release ${hold.id} for ${scope.org}? Events may be pruned later under the retention policy. Overlapping holds continue to apply.`;
      holdControls();
      el("audit-hold-cancel").focus();
    });
    row.append(button);
  }
  return row;
}

async function readHolds(current, session, after = "") {
  const query = new URLSearchParams({ limit: String(HOLD_PAGE + 1) });
  if (after) query.set("after", after);
  const page = await request(`/audit-holds?${query}`, { decode: decodeHold }, session);
  let previous = after;
  if (!Array.isArray(page) || page.length > HOLD_PAGE + 1 || !page.every((hold) => {
    if (!validHold(hold) || hold.id <= previous) return false;
    previous = hold.id;
    return true;
  })) throw new Error("Invalid hold page");
  if (current !== holdList) return;
  const rows = page.slice(0, HOLD_PAGE);
  current.access = true;
  current.after = after;
  current.next = page.length > HOLD_PAGE ? rows.at(-1).id : "";
  holdRows.replaceChildren(...rows.map(holdRow));
  return rows.length
    ? `Showing ${rows.length} ${rows.length === 1 ? "hold" : "holds"} for ${session.org}.`
    : `No preservation holds for ${session.org} on this page.`;
}

function holdLoadError(error, current, session) {
  current.access = false;
  current.after = current.next = "";
  holdRows.replaceChildren();
  if (error.status === 401 || error.status === 403) return `An administrator token for ${session.org} is required to manage holds.`;
  return `Could not load holds for ${session.org}. Refresh holds to try again.`;
}

async function loadHolds(after = "") {
  const current = holdList;
  const session = scope;
  if (current.busy || !session.org || !session.token) return;
  current.busy = true;
  current.selected = null;
  holdControls();
  holdNote(`Loading holds for ${session.org}...`);
  try {
    const status = await readHolds(current, session, after);
    if (current === holdList) holdNote(status);
  } catch (error) {
    if (current === holdList && error.name !== "AbortError") holdNote(holdLoadError(error, current, session), true);
  } finally {
    if (current === holdList) {
      current.busy = false;
      holdControls();
    }
  }
}

async function writeHold(method, caseId, body, session) {
  const current = holdList;
  if (current.busy || !current.access || session !== scope) return;
  const placing = method === "PUT";
  current.busy = true;
  current.selected = null;
  holdControls();
  holdNote(`${placing ? "Placing" : "Releasing"} ${caseId} for ${session.org}...`);
  let confirmed = false;
  try {
    const hold = await request(`/audit-holds/${id(caseId)}`, { method, body, decode: decodeHold }, session);
    if (current !== holdList) return;
    if (!validHold(hold) || hold.id !== caseId || (hold.released_at === null) !== placing) {
      throw new Error("Invalid hold response");
    }
    confirmed = true;
    if (placing) holdForm.reset();
    await readHolds(current, session, placing ? "" : current.after);
    if (current === holdList) holdNote(`Hold ${caseId} ${placing ? "is active" : "released"} for ${session.org}.`);
  } catch (error) {
    if (current !== holdList || error.name === "AbortError") return;
    if (confirmed) {
      holdNote(`Hold ${caseId} ${placing ? "is active" : "was released"}, but the list could not be refreshed. ` +
        holdLoadError(error, current, session), true);
    } else if (error.status === 401 || error.status === 403) {
      holdNote(holdLoadError(error, current, session), true);
    } else if (error.code === "audit_hold_conflict") {
      holdNote("That case ID is already used with a different range or was released. Use a new case ID.", true);
    } else if (error.code === "audit_capacity_exhausted") {
      holdNote("Audit delivery is at capacity. Drain the required collector or raise the organization limit before retrying.", true);
    } else {
      holdLoadError(error, current, session);
      holdNote(`Could not confirm the change to ${caseId}. Refresh holds before retrying.`, true);
    }
  } finally {
    if (current === holdList) {
      current.busy = false;
      holdControls();
      (placing && current.access ? holdForm.elements.case_id : el("audit-hold-refresh")).focus();
    }
  }
}

resetHolds();
action("audit-hold-refresh", () => loadHolds());
action("audit-hold-first", () => loadHolds());
action("audit-hold-next", () => loadHolds(holdList.next));
action("audit-hold-place", async (values, session) => {
  const caseId = values.get("case_id").trim();
  const first = values.get("first_sequence").trim();
  const last = values.get("last_sequence").trim();
  if (!holdId.test(caseId)) {
    holdNote("Enter a case ID using letters, numbers, periods, colons, at signs, hyphens or underscores.", true);
    holdForm.elements.case_id.focus();
    return;
  }
  if (!sequence(first) || (last && (!sequence(last) || BigInt(last) < BigInt(first)))) {
    holdNote("Enter positive whole sequences. The last sequence must be at least the first.", true);
    (!sequence(first) ? holdForm.elements.first_sequence : holdForm.elements.last_sequence).focus();
    return;
  }
  await writeHold("PUT", caseId, `{"first_sequence":${first},"last_sequence":${last || "null"}}`, session);
});
action("audit-hold-cancel", () => {
  const selected = holdList.selected;
  holdList.selected = null;
  holdControls();
  selected?.button.focus();
});
action("audit-hold-release", (_values, session) => {
  if (holdList.selected) return writeHold("DELETE", holdList.selected.id, undefined, session);
});

action("scope", async (values) => {
  scope.abort.abort();
  const session = {
    org: values.get("organization").trim(),
    machine: values.get("machine").trim(),
    token: values.get("token").trim(),
    abort: new AbortController(),
  };
  scope = session;
  el("scope").elements.token.value = "";
  clearHistory("Connect to view this machine\x27s policy history.", true);
  void loadHistory();
  const chosenTarget = rolloutTarget.value;
  el("rollout-form").reset();
  rolloutTarget.value = chosenTarget;
  el("group-load").reset();
  resetGroup("Load a machine group.");
  resetRollout("Choose a policy batch to preview.");
  auditAfter = 0;
  el("audit-rows").replaceChildren();
  resetHolds();
  void loadHolds();
  el("directory-list").replaceChildren();
  el("scim-url").value = "";
  el("scim-discovery").disabled = true;
  el("scim-note").textContent = "Connect as an organization administrator to check discovery.";
  for (const field of ["edition", "reason", "expiration", "revision"]) el(field).textContent = "-";
  resetFleet();
  fleetNote("Connect to see the fleet inventory.");
  message("Connecting...");
  void loadFleet();
  await refresh(session);
  session.abort.signal.throwIfAborted();
  const https = location.protocol === "https:";
  el("scim-url").value = https ? `${location.origin}/v1/organizations/${id(session.org)}/scim/v2` : "";
  el("scim-discovery").disabled = false;
  el("scim-note").textContent = https
    ? "Check that this organization advertises Users and Groups."
    : "You can test locally. Open the HTTPS console to get the URL for your directory.";
  message(`Connected to ${session.org} / ${session.machine}.`);
});

action("install", async (values, session) => {
  const doc = values.get("document");
  if (doc.size <= 0 || doc.size > 256 * 1024) throw new Error("Choose a signed JSON document under 256 KiB.");
  if (session.installing || rollout.busy === "publishing" || restore.busy === "publishing") {
    throw new Error("Wait for the current policy operation to finish.");
  }
  const path = values.get("kind") === "policy" ? machine(session) + "/policy" : "/license";
  session.installing = true;
  clearHistory("Reload policy history after the signed document installation.");
  if (values.get("kind") === "license") resetGroup("Reload the group after installing the license.");
  resetRollout("Preview the batch again after the signed document installation.");
  try {
    await request(path, { method: "PUT", body: JSON.stringify({ signed: await doc.text() }) }, session);
    el("install").reset();
    resetFleet();
    await Promise.all([refresh(session), loadFleet(), loadHistory()]);
    session.abort.signal.throwIfAborted();
    message("Signed document installed.");
  } finally {
    session.installing = false;
    if (session === scope) { rolloutControls(); historyControls(); }
  }
});

async function directory(resource) {
  const result = await request(`/scim/v2/${resource}?count=100`);
  const list = el("directory-list");
  list.replaceChildren();
  for (const entry of result.Resources) {
    const item = document.createElement("li");
    item.textContent = `${entry.displayName || entry.userName} / ${entry.id}${entry.active === false ? " / inactive" : ""}`;
    list.append(item);
  }
  message(`Showing ${result.itemsPerPage} of ${result.totalResults} directory records.`);
}

action("users", () => directory("Users"));
action("groups", () => directory("Groups"));
action("scim-discovery", async (_values, session) => {
  const button = el("scim-discovery");
  const note = el("scim-note");
  button.disabled = true;
  note.textContent = "Checking discovery...";
  try {
    const [config, schemas, resources] = await Promise.all(
      ["ServiceProviderConfig", "Schemas", "ResourceTypes"].map(
        (resource) => request(`/scim/v2/${resource}`, {}, session),
      ),
    );
    if (session !== scope) return;
    const has = (list, key, value) => Array.isArray(list) && list.some((row) => row?.[key] === value);
    if (!has(config?.authenticationSchemes, "type", "oauthbearertoken")
        || !["User", "Group"].every((name) => has(resources?.Resources, "id", name)
          && has(schemas?.Resources, "id", `urn:ietf:params:scim:schemas:core:2.0:${name}`))) {
      throw new Error("Discovery did not report the required descriptors.");
    }
    note.textContent = "Discovery responds for Users and Groups. This does not test the directory's token or provisioning.";
  } catch (error) {
    if (session === scope && error.name !== "AbortError") {
      note.textContent = "Discovery check failed. Connect with an administrator token for this organization and try again.";
    }
  } finally {
    if (session === scope) button.disabled = false;
  }
});
action("revoke", async (values) => {
  const result = await request(`/users/${id(values.get("user"))}/sessions`, {method:"DELETE"});
  el("revoke").reset();
  message(`Revoked ${result.revoked} session(s).`);
});
action("more", async () => {
  const events = await request(`/audit?after=${auditAfter}&limit=100`);
  for (const event of events) {
    const row = document.createElement("tr");
    const detail = event.action ? [event.kind, event.action, event.decision].map(human).join(" / ") : human(event.kind);
    for (const value of [event.sequence,utc(event.at),detail,event.object_id || event.machine_id]) {
      const cell = document.createElement("td");
      cell.textContent = text(value);
      row.append(cell);
    }
    el("audit-rows").append(row);
    auditAfter = event.sequence;
  }
  message(events.length ? `Loaded ${events.length} audit event(s).` : "No further audit events.");
});

action("sso", (values) => {
  location.assign(`/v1/organizations/${id(values.get("organization"))}/sso/${id(values.get("provider"))}/start`);
});

const sessionOrg = new URLSearchParams(location.search).get("org");
if (sessionOrg) {
  const sessionUrl = `/v1/organizations/${id(sessionOrg)}/sso/session`;
  const sessionNote = el("sso-session");
  fetch(sessionUrl, { cache: "no-store" }).then(async (response) => {
    if (!response.ok) return;
    const session = await response.json();
    sessionNote.textContent = `Signed in to ${session.organization_id} as ${session.user.user_name}. Management still requires a scoped token.`;
    sessionNote.hidden = false;
    el("sso-signout").hidden = false;
  }).catch(() => {});
  action("sso-signout", async () => {
    const response = await fetch(sessionUrl, { method: "DELETE", headers: { "X-Pilsner-Request": "sign-out" } });
    if (!response.ok) throw new Error("Could not sign out. Try again.");
    sessionNote.textContent = "Signed out of Pilsner.";
    el("sso-signout").hidden = true;
    history.replaceState(null, "", "/console");
  });
}
