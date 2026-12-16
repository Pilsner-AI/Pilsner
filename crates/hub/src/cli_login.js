"use strict";

const parameters = new URLSearchParams(location.search);
const codes = parameters.getAll("code");
history.replaceState(null, "", location.pathname);
const compact = codes.length === 1 && /^[A-Za-z2-7\s-]+$/.test(codes[0])
  ? codes[0].replace(/[\s-]/g, "").toUpperCase() : "";
const userCode = /^[A-Z2-7]{13}$/.test(compact)
  ? [compact.slice(0, 4), compact.slice(4, 8), compact.slice(8)].join("-") : null;
const form = document.querySelector("#cli-login");
const status = document.querySelector("#login-status");
const keyInput = document.querySelector("#approval-key");
const organization = document.querySelector("#organization");
const buttons = form.querySelectorAll("button");
const messages = {
  400: "The login details were rejected. Check the organization and selected access, then try again.",
  401: "The approval key was not accepted. Check the key and try again.",
  403: "The approval key cannot make this decision for the selected organization and access.",
  404: "This login request has expired or was already used. Start a new login in your terminal.",
};

if (userCode) {
  document.querySelector("#user-code").textContent = userCode;
  form.hidden = false;
} else {
  status.textContent = "Open the login link from your terminal to approve or deny a request.";
}

// Enter in a text field must not implicitly approve access.
form.addEventListener("keydown", (event) => {
  if (event.key === "Enter" && (event.target === organization || event.target === keyInput)) {
    event.preventDefault();
  }
});
let pending = false;
form.addEventListener("submit", async (event) => {
  event.preventDefault();
  const decision = event.submitter?.value;
  if (!userCode || pending || (decision !== "approve" && decision !== "deny")) return;
  const organizationId = organization.value.trim();
  const scopes = decision === "approve"
    ? [...form.querySelectorAll("input[type=checkbox]:checked")].map(input => input.value)
    : [];
  if (decision === "approve" && scopes.length === 0) {
    status.textContent = "Select at least one permission to approve, or choose Deny.";
    return;
  }
  const key = keyInput.value.trim();
  keyInput.value = "";
  if (!key) {
    status.textContent = "Enter an organization approval key.";
    keyInput.focus();
    return;
  }
  pending = true;
  for (const button of buttons) button.disabled = true;
  status.textContent = "Submitting your decision...";
  try {
    const response = await fetch("/api/v1/cli-authorizations/decision", {
      method: "POST",
      headers: { Authorization: "Bearer " + key, "Content-Type": "application/json" },
      body: JSON.stringify({ userCode, organizationId, decision, scopes }),
      credentials: "omit",
      cache: "no-store",
      redirect: "error",
      referrerPolicy: "no-referrer",
      signal: AbortSignal.timeout(15000),
    });
    if (response.status === 200) {
      const expected = decision === "approve" ? "approved" : "denied";
      const result = await response.json();
      if (result?.status !== expected) throw new Error("Unexpected decision result");
      form.reset();
      form.hidden = true;
      status.textContent = decision === "approve"
        ? "Login approved. Return to your terminal."
        : "Login denied. You can close this page.";
    } else {
      status.textContent = messages[response.status] ?? "Hub could not save your decision. Try again.";
      if (response.status === 404) {
        form.reset();
        form.hidden = true;
      }
    }
  } catch {
    status.textContent = "Could not confirm your decision. Check your terminal or try again.";
  } finally {
    pending = false;
    for (const button of buttons) button.disabled = false;
  }
});
