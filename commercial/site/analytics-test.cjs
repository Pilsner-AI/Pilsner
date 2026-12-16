// Run against a generated production public directory; the Google script is never fetched.
const assert = require("node:assert/strict");
const { createHash } = require("node:crypto");
const { readdirSync, readFileSync } = require("node:fs");
const { join } = require("node:path");
const vm = require("node:vm");

const publicDir = process.argv[2];
assert.ok(publicDir, "Usage: node analytics-test.cjs PRODUCTION_PUBLIC_DIRECTORY");
const policy = readFileSync(join(publicDir, "_headers"), "utf8")
  .match(/^\s*Content-Security-Policy: (.+)$/m)[1];
assert.doesNotMatch(policy, /'unsafe-inline'|'unsafe-eval'/);
const files = readdirSync(publicDir, { recursive: true, withFileTypes: true }).filter((file) => file.isFile());
for (const file of files) {
  if (/\.(?:png|woff2)$/.test(file.name)) continue;
  const content = readFileSync(join(file.parentPath, file.name), "utf8");
  assert.doesNotMatch(content, /mailto:|[a-z0-9_.+-]+@[a-z0-9-]+(?:\.[a-z0-9-]+)+/i, file.name);
  assert.doesNotMatch(content, /TURNSTILE_SECRET|CONTACT_TO|contact_receipts/, file.name);
}
const entries = readdirSync(publicDir, { recursive: true }).filter((name) => name.endsWith(".html"));
assert.ok(entries.includes("404.html"));
assert.ok(entries.includes("index.html"));
let bootstrap;
for (const entry of entries) {
  const html = readFileSync(join(publicDir, entry), "utf8");
  assert.equal((html.match(/<form\b/g) || []).length, entry === "contact.html" ? 1 : 0, entry);
  const script = html.match(/<head>\s*<script id="pilsner-analytics">([\s\S]*?)<\/script>/);
  assert.ok(script, entry);
  assert.equal((html.match(/GTM-K257HMPM/g) || []).length, 1, entry);
  assert.doesNotMatch(html, /G-H38C23M24D/);
  const hash = createHash("sha256").update(script[1]).digest("base64");
  assert.ok(policy.includes(`'sha256-${hash}'`), entry);
  bootstrap ??= script[1];
  assert.equal(script[1], bootstrap, entry);
}

function run(href, referrer = "", before = []) {
  let tag;
  let replacements = 0;
  const window = {
    location: { href },
    history: {
      state: { preserve: true },
      replaceState(state, title, url) {
        assert.equal(state, this.state);
        assert.equal(title, "");
        window.location.href = url;
        replacements++;
      }
    },
    dataLayer: before
  };
  const document = {
    referrer,
    createElement(name) {
      assert.equal(name, "script");
      return {};
    },
    head: {
      appendChild(element) {
        assert.equal(tag, undefined);
        tag = element;
        assert.equal(window.dataLayer.at(-1).event, "gtm.js");
      }
    }
  };
  vm.runInNewContext(bootstrap, { window, document, URL, URLSearchParams });
  assert.deepEqual(JSON.parse(JSON.stringify(tag)), {
    async: true,
    src: "https://www.googletagmanager.com/gtm.js?id=GTM-K257HMPM",
    referrerPolicy: "no-referrer"
  });
  assert.equal(typeof before.at(-1)["gtm.start"], "number");
  const [method, fields] = Array.from(before.at(-2));
  assert.equal(method, "set");
  return { fields: JSON.parse(JSON.stringify(fields)), location: window.location.href, replacements };
}

const original = { existing: true };
const layer = [original];
const sent = run(
  "https://www.pilsner.app/contact?email=private%40example.invalid&token=secret"
    + "&utm_source=docs&utm_medium=site&utm_campaign=atlas-01&utm_term=private%40example.invalid"
    + "&utm_content=duplicate&utm_content=ignored#sales",
  "https://example.invalid/refer?token=referrer-secret#secret",
  layer
);
const expected = "https://www.pilsner.app/contact?utm_source=docs&utm_medium=site&utm_campaign=atlas-01";
assert.deepEqual(sent, {
  fields: { page_location: expected, page_referrer: "https://example.invalid" },
  location: expected + "#sales",
  replacements: 1
});
assert.equal(layer[0], original);
assert.deepEqual(run("https://pilsner.app/guides#cli"), {
  fields: { page_location: "https://pilsner.app/guides", page_referrer: "" },
  location: "https://pilsner.app/guides#cli",
  replacements: 0
});
console.log(`PASS: analytics markup and policy on ${entries.length} pages; query privacy and safe campaign attribution`);
