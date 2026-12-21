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
  const response = await fetch(`/v1/organizations/${id(session.org)}${path}`, {
    ...options,
    cache: "no-store",
    credentials: "omit",
    signal: session.abort.signal,
    headers: { Authorization: `Bearer ${session.token}`, "Content-Type": "application/json", ...options.headers },
  });
  const payload = response.status === 204 ? null : await response.json().catch(() => null);
  session.abort.signal.throwIfAborted();
  if (!response.ok) throw Object.assign(new Error(human(payload?.detail || payload?.error || `request failed (${response.status})`)), { status: response.status });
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
  el("edition").textContent = human(detail.edition);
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

function rolloutNote(value, error = false) {
  el("rollout-note").textContent = value;
  el("rollout-note").classList.toggle("error", error);
}

function rolloutControls() {
  const connected = Boolean(scope.org && scope.token);
  rolloutFile.disabled = !connected || rollout.busy === "publishing";
  el("rollout-preview").disabled = !connected || !rolloutFile.files.length || !!rollout.busy || !!scope.installing;
  el("rollout-publish").disabled = !rollout.body || !!rollout.busy || !!scope.installing;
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
    const result = await request("/policy-rollouts/preview", { method: "POST", body }, session);
    if (current !== rollout) return;
    reviewRollout(result, { revision, ids }, true);
    Object.assign(current, { file, revision, ids, body });
    rolloutNote("Review the preview, then choose Publish batch when ready.");
  } catch (error) {
    if (current !== rollout) return;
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
  if (!current.body || rolloutFile.files[0] !== current.file || current.busy || session.installing) return;
  const body = current.body;
  current.body = null;
  current.busy = "publishing";
  rolloutNote("Publishing policy batch...");
  rolloutControls();
  try {
    const result = await request("/policy-rollouts", { method: "POST", body }, session);
    if (current !== rollout) return;
    reviewRollout(result, current, false);
    rolloutNote("Policy batch published. The fleet will show a policy as served after management returns it to a machine.");
    resetFleet();
    void loadFleet();
  } catch (error) {
    if (current !== rollout) return;
    const denied = error.status === 401 || error.status === 403;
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
  el("rollout-form").reset();
  resetRollout("Choose a policy batch to preview.");
  auditAfter = 0;
  el("audit-rows").replaceChildren();
  el("directory-list").replaceChildren();
  for (const field of ["edition", "reason", "expiration", "revision"]) el(field).textContent = "-";
  resetFleet();
  fleetNote("Connect to see the fleet inventory.");
  message("Connecting...");
  void loadFleet();
  await refresh(session);
  message(`Connected to ${session.org} / ${session.machine}.`);
});

action("install", async (values, session) => {
  const doc = values.get("document");
  if (doc.size <= 0 || doc.size > 256 * 1024) throw new Error("Choose a signed JSON document under 256 KiB.");
  if (session.installing || rollout.busy === "publishing") {
    throw new Error("Wait for the current policy operation to finish.");
  }
  const path = values.get("kind") === "policy" ? machine(session) + "/policy" : "/license";
  session.installing = true;
  resetRollout("Preview the batch again after the signed document installation.");
  try {
    await request(path, { method: "PUT", body: JSON.stringify({ signed: await doc.text() }) }, session);
    el("install").reset();
    resetFleet();
    await Promise.all([refresh(session), loadFleet()]);
    session.abort.signal.throwIfAborted();
    message("Signed document installed.");
  } finally {
    session.installing = false;
    if (session === scope) rolloutControls();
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
