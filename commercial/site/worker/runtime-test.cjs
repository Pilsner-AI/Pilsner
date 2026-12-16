// Run with the Wrangler installation's Miniflare. Nothing reaches external services.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { Miniflare, convertV4MiniflareOptions } = require(process.env.PILSNER_MINIFLARE_MODULE || "miniflare");
const file = (name) => fs.readFileSync(path.join(__dirname, name), "utf8");

async function run() {
  let calls = 0;
  const config = JSON.parse(file("wrangler.jsonc"));
  const options = {
    name: "contact-fixture", compatibilityDate: config.compatibility_date,
    modules: true, script: file("contact.mjs"),
    d1Databases: ["CONTACTS"], bindings: { TURNSTILE_SECRET: "fixture-secret" },
    outboundService: async (request) => {
      assert.equal(request.url, "https://challenges.cloudflare.com/turnstile/v0/siteverify");
      const data = new URLSearchParams(await request.text());
      assert.equal(data.get("secret"), "fixture-secret");
      calls++;
      if (data.get("response") === "redirect") return Response.redirect("https://example.invalid/");
      return Response.json({ success: data.get("response") === "accepted", action: "contact", hostname: "pilsner.app" });
    },
  };
  const runtime = new Miniflare(convertV4MiniflareOptions ? convertV4MiniflareOptions(options) : options);
  try {
    const db = await runtime.getD1Database("CONTACTS");
    const queries = file("contact.sql").replace(/^--.*$/gm, "").split(";").map(s => s.trim()).filter(Boolean);
    await db.batch(queries.map(q => db.prepare(q)));
    const contact = { name: "A Visitor", email: "visitor@example.invalid", topic: "general",
      message: "Offline runtime fixture", website: "", requestId: crypto.randomUUID() };
    const submit = (turnstileToken) => runtime.dispatchFetch("https://pilsner.app/api/contact", {
      method: "POST", headers: { Origin: "https://pilsner.app", "Content-Type": "application/json" },
      body: JSON.stringify({ ...contact, turnstileToken }),
    });
    assert.equal((await submit("invalid")).status, 403);
    assert.equal((await submit("redirect")).status, 503);
    assert.equal((await submit("accepted")).status, 202);
    assert.equal((await submit("accepted")).status, 202);
    assert.equal(calls, 3);
    assert.equal(await db.prepare("SELECT count(*) AS n FROM contact_receipts WHERE delivery_state='queued'").first("n"), 1);
    console.log("PASS: workerd challenge, redirect refusal, D1 receipt and replay");
  } finally {
    await runtime.dispose();
  }
}
run().catch((err) => { console.error(err); process.exitCode = 1; });
