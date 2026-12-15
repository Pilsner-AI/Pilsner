const el = (id) => document.getElementById(id);
const scope = { org: "", machine: "", token: "" };
let auditAfter = 0;
const id = (value) => encodeURIComponent(value.trim());
const root = () => `/v1/organizations/${id(scope.org)}`;
const machine = () => `/machines/${id(scope.machine)}`;
const text = (value) => String(value ?? "-");
const human = (text) => String(text).replaceAll("_", " ");
const utc = (seconds) => seconds == null ? "-" : new Date(seconds * 1000).toISOString().replace(".000Z", "Z");

function message(value, error = false) {
  el("notice").textContent = value;
  el("notice").classList.toggle("error", error);
}

async function request(path, options = {}) {
  if (!scope.org || !scope.token) throw new Error("Connect with a management token first.");
  const response = await fetch(root() + path, {
    ...options,
    credentials: "omit",
    headers: { Authorization: `Bearer ${scope.token}`, "Content-Type": "application/json", ...options.headers },
  });
  if (response.status === 204) return null;
  const payload = await response.json().catch(() => null);
  if (!response.ok) throw new Error(human(payload?.detail || payload?.error || `request failed (${response.status})`));
  return payload;
}

function action(target, handler) {
  const element = el(target);
  element.addEventListener(element.tagName === "FORM" ? "submit" : "click", async (event) => {
    event.preventDefault();
    try { await handler(new FormData(element.tagName === "FORM" ? element : undefined)); }
    catch (error) { message(error.message, true); }
  });
}

async function refresh() {
  const detail = await request(machine() + "/license");
  el("edition").textContent = human(detail.edition);
  el("reason").textContent = human(detail.reason);
  el("expiration").textContent = utc(detail.expires_at);
  el("revision").textContent = text(detail.revision);
}

action("scope", async (values) => {
  scope.org = values.get("organization").trim();
  scope.machine = values.get("machine").trim();
  scope.token = values.get("token").trim();
  el("scope").elements.token.value = "";
  auditAfter = 0;
  el("audit-rows").replaceChildren();
  el("directory-list").replaceChildren();
  for (const field of ["edition","reason","expiration","revision"]) el(field).textContent = "-";
  await refresh();
  message(`Connected to ${scope.org} / ${scope.machine}.`);
});

action("install", async (values) => {
  const doc = values.get("document");
  if (doc.size <= 0 || doc.size > 256 * 1024) throw new Error("Choose a signed JSON document under 256 KiB.");
  const path = values.get("kind") === "policy" ? machine() + "/policy" : "/license";
  await request(path, { method: "PUT", body: JSON.stringify({ signed: await doc.text() }) });
  el("install").reset();
  await refresh();
  message("Signed document installed.");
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
