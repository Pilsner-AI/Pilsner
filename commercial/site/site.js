const $ = (id) => document.getElementById(id);
const page = document.querySelector(`[data-page="${['/', '/pricing', '/docs', '/download', '/account', '/sales'].includes(location.pathname) ? location.pathname : '/'}"]`);
for (const section of document.querySelectorAll("[data-page]")) section.hidden = section !== page;
for (const link of document.querySelectorAll(".mast nav a")) {
  if (link.pathname === location.pathname) {
    link.classList.add("active");
    link.setAttribute("aria-current", "page");
  }
}
if (location.pathname !== "/") document.title = `${page.querySelector("h1").textContent} | Pilsner`;
let key = "";
let catalog;
const renderMessage = (id, message, error = false) => {
  $(id).textContent = message;
  $(id).classList.toggle("message-error", error);
};
const data = (form) => Object.fromEntries(new FormData(form));
const interval = () => document.querySelector("[name=interval]:checked").value;
async function request(path, payload) {
  const headers = {};
  if (key) headers.Authorization = `Bearer ${key}`;
  if (payload !== undefined) headers["Content-Type"] = "application/json";
  const response = await fetch(path, {
    method: payload === undefined ? "GET" : "POST", headers,
    body: payload === undefined ? undefined : JSON.stringify(payload), cache: "no-store",
  });
  if (!response.ok) {
    const result = await response.json().catch(() => null);
    throw new Error(result?.error || "The service could not complete this request.");
  }
  return response;
}
function submit(id, output, handler) {
  $(id).addEventListener("submit", async (event) => {
    event.preventDefault();
    const button = $(id).querySelector("[type=submit]");
    button.disabled = true;
    renderMessage(output, "");
    try { await handler(event.target); }
    catch (error) { renderMessage(output, error.message, true); }
    finally { button.disabled = false; }
  });
}
function click(id, output, handler) {
  $(id).addEventListener("click", async () => {
    $(id).disabled = true;
    renderMessage(output, "");
    try { await handler(); }
    catch (error) { renderMessage(output, error.message, true); }
    finally { $(id).disabled = false; }
  });
}
function price() {
  if (!catalog) return;
  $("price").textContent = catalog[interval()].display;
  $("price-note").textContent = catalog.billing_available
    ? `Per enrolled machine, billed ${interval() === "annual" ? "yearly" : "monthly"}`
    : "Per enrolled machine";
}
async function configure() {
  catalog = await (await request("/api/catalog")).json();
  price();
  $("purchase").elements.quantity.max = catalog.max_machines;
  $("quantity").elements.quantity.max = catalog.max_machines;
  if (catalog.billing_available) {
    $("purchase").querySelector("button").disabled = false;
    $("billing-mode").textContent = "Stripe test mode. No real payments.";
  }
  if (catalog.downloads.length) {
    $("releases").replaceChildren();
    for (const release of catalog.downloads) {
      const row = document.createElement("article");
      row.className = "release";
      const title = document.createElement("h2");
      title.textContent = `${release.platform} / ${release.version}`;
      const link = document.createElement("a");
      link.href = release.url;
      link.textContent = "Download build";
      const checksum = document.createElement("code");
      checksum.className = "checksum";
      checksum.textContent = `SHA-256: ${release.sha256}`;
      row.append(title, link, checksum);
      $("releases").append(row);
    }
  }
}
configure().catch(() => {});
for (const input of document.querySelectorAll("[name=interval]")) input.addEventListener("change", price);
if (new URLSearchParams(location.search).get("checkout") === "returned") $("account-return").hidden = false;
submit("purchase", "purchase-result", async (form) => {
  key = data(form).key.trim();
  form.elements.key.value = "";
  try {
    const checkout = await (await request("/api/checkout", { interval: interval(), quantity: Number(data(form).quantity) })).json();
    location.assign(checkout.url);
  } finally { key = ""; }
});
submit("login", "account-result", async (form) => {
  key = data(form).key.trim();
  form.elements.key.value = "";
  $("account-details").hidden = true;
  try {
    const account = await (await request("/api/account")).json();
    $("account-org").textContent = account.organization;
    $("paid-until").textContent = account.paid_until
      ? new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short", timeZone: "UTC" }).format(new Date(account.paid_until * 1000)) + " UTC"
      : "No paid invoice";
    $("paid-machines").textContent = account.paid_machines ?? "-";
    $("license-status").textContent = account.license_current ? "Ready" : account.license_available ? "Prior file available; update pending" : "Waiting for fulfillment";
    $("download-license").disabled = !account.license_available;
    $("portal").disabled = !account.has_subscription;
    $("quantity").hidden = !account.has_subscription;
    $("account-details").hidden = false;
  } catch (error) { key = ""; throw error; }
});
click("portal", "account-result", async () => {
  const portal = await (await request("/api/portal", {})).json();
  location.assign(portal.url);
});
click("download-license", "account-result", async () => {
  const url = URL.createObjectURL(await (await request("/api/account/license")).blob());
  const anchor = document.createElement("a");
  anchor.download = "pilsner-license.json";
  anchor.href = url;
  anchor.click();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
});
submit("quantity", "account-result", async (form) => {
  const result = await (await request("/api/quantity", { quantity: Number(data(form).quantity) })).json();
  const messages = {
    already_set: "Stripe already has that quantity.",
    waiting_for_payment: "Stripe is waiting for payment. Use the portal to check your invoice.",
    waiting_for_invoice: "The new quantity is waiting for invoice reconciliation.",
    effective_next_renewal: "Quantity scheduled for the next paid term.",
  };
  renderMessage("account-result", messages[result.status] || "Quantity submitted.");
});
submit("sales", "sales-result", async (form) => {
  await request("/api/sales", data(form));
  form.reset();
  renderMessage("sales-result", "Inquiry received.");
});
