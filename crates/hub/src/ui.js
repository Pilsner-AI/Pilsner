"use strict";
const field = (id) => document.getElementById(id);
const text = (id, message) => { field(id).textContent = message; };
const initialYaml = field("yaml").value;
let editingRevision = 0;
let entries = [];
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
  }
}

function fillTable(id, rows, columns) {
  const elements = rows.map((row) => {
    const tr = document.createElement("tr");
    for (const column of columns) {
      const td = document.createElement("td");
      const value = row[column];
      td.textContent = column.endsWith("_ms") ? new Date(value).toLocaleString() : value ?? "";
      tr.append(td);
    }
    return tr;
  });
  field(id).replaceChildren(...elements);
}
async function refreshActivity() {
  const status = encodeURIComponent(field("filter").value);
  const activity = await request(withinOrg("/activity?status=" + status).replace(/=$/, ""));
  fillTable("runs", activity.runs, ["trigger", "source", "workspace", "status", "created_ms"]);
  fillTable("unmatched", activity.unmatched, ["source", "reason", "received_ms"]);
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
  text("editor-status","");
},"editor-status");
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
