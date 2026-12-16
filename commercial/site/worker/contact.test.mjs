import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { DatabaseSync } from "node:sqlite";
import { test } from "node:test";
import worker, { createContactWorker } from "./contact.mjs";

const schema = readFileSync(new URL("./contact.sql", import.meta.url), "utf8");
const origin = "https://pilsner.app";
const ip = "2001:db8::2";

function fixture(t, options = {}) {
  const sqlite = new DatabaseSync(":memory:");
  t.after(() => sqlite.close());
  sqlite.exec(schema);
  const calls = { verify: [], email: [], assets: [] };
  const wait = [];
  const ctx = { waitUntil(promise) { wait.push(promise); } };
  const env = {
    TURNSTILE_SECRET: "fake-secret",
    CONTACT_FROM: "contact@example.test",
    CONTACT_TO: "fixed-inbox@example.test",
    CONTACTS: {
      withSession(policy) {
        assert.equal(policy, "first-primary");
        return this;
      },
      prepare(sql) {
        options.beforeSql?.(sql);
        const stmt = sqlite.prepare(sql);
        return {
          bind(...params) {
            // D1 permits numbered binding parameters; SQLite's Node API expects them by name.
            const bindings = sql.includes("?1") ? [Object.fromEntries(params.map((value, i) => [String(i + 1), value]))] : params;
            return {
              first: async () => stmt.get(...bindings),
              all: async () => ({ results: stmt.all(...bindings) }),
              run: async () => ({ meta: stmt.run(...bindings) }),
            };
          },
        };
      },
    },
    MAIL: options.mail === false ? undefined : {
      async send(message) {
        calls.email.push(message);
        return options.send?.(message);
      },
    },
    ASSETS: {
      fetch(request) {
        calls.assets.push(request.url);
        return new Response("asset");
      },
    },
  };
  let now = 1_800_000_000_000;
  const app = createContactWorker({
    now: () => now,
    async siteverifyFetch(url, init) {
      calls.verify.push({ url, init });
      return options.verify?.(url, init) ?? Response.json({ success: true, hostname: "pilsner.app", action: "contact" });
    },
  });

  function valid(input = {}) {
    return {
      name: "  Test Person ",
      email: " person+contact@example.test ",
      topic: "support",
      message: "  A synthetic contact message.  ",
      website: "",
      requestId: crypto.randomUUID(),
      turnstileToken: "fake-token",
      ...input,
    };
  }

  function post(body = valid(), { host = origin, from = host, incomingIp = ip, contentType = "application/json", ...init } = {}) {
    return app.fetch(new Request(host + "/api/contact", {
      method: "POST",
      headers: { Origin: from, "Content-Type": contentType, "CF-Connecting-IP": incomingIp, ...init.headers },
      body: typeof body === "string" || body instanceof ReadableStream ? body : JSON.stringify(body),
      ...(init.duplex ? { duplex: init.duplex } : {}),
    }), env, ctx);
  }

  async function flushed() {
    await Promise.all(wait.splice(0));
  }

  async function tick(ms = 0) {
    now += ms;
    await app.scheduled({}, env, ctx);
    await flushed();
  }

  function receipt(id) {
    return sqlite.prepare("SELECT * FROM contact_receipts WHERE request_id = ?").get(id);
  }

  return { app, sqlite, calls, env, ctx, receipt, post, tick, valid, flushed, now: () => now };
}

async function expectResult(response, status) {
  assert.equal(response.status, status);
  assert.equal(response.headers.get("Cache-Control"), "no-store");
  const body = await response.json();
  assert.equal(body.ok, status >= 200 && status < 300);
  if (body.ok) assert.deepEqual(body, { ok: true });
  else assert.equal(typeof body.error, "string");
  return body;
}

test("routes only contact requests and requires the exact HTTPS origin", async t => {
  const f = fixture(t);
  assert.equal(typeof worker.fetch, "function");
  assert.equal(typeof worker.scheduled, "function");
  const asset = await f.app.fetch(new Request(origin + "/guides"), f.env, f.ctx);
  assert.equal(await asset.text(), "asset");
  assert.deepEqual(f.calls.assets, [origin + "/guides"]);
  const method = await f.app.fetch(new Request(origin + "/api/contact"), f.env, f.ctx);
  await expectResult(method, 405);
  assert.equal(method.headers.get("Allow"), "POST");

  for (const [host, from] of [
    [origin, "https://www.pilsner.app"],
    [origin, "null"],
    [origin, "https://pilsner.app.evil.test"],
    ["http://pilsner.app", "http://pilsner.app"],
    ["https://pilsner.app:444", "https://pilsner.app:444"],
  ]) {
    await expectResult(await f.post(f.valid(), { host, from }), 403);
  }
  assert.equal(f.calls.verify.length, 0);
});

test("rejects invalid contact fields, content types, and streaming bodies before verification", async t => {
  const f = fixture(t);
  for (const invalid of [
    { website: "filled" },
    { name: " " },
    { name: "x".repeat(101) },
    { email: "header@example.test\r\nBcc: hidden@example.test" },
    { email: "bad..local@example.test" },
    { topic: "billing" },
    { message: "Too short " },
    { message: "x".repeat(3001) },
    { requestId: "00000000-0000-0000-0000-000000000000" },
    { turnstileToken: "" },
    { extra: "unexpected" },
  ]) {
    await expectResult(await f.post(f.valid(invalid)), 400);
  }
  await expectResult(await f.post("not-json"), 400);
  await expectResult(await f.post(f.valid(), { contentType: "text/plain" }), 415);
  await expectResult(await f.post(f.valid(), { headers: { "Content-Length": "50000" } }), 413);
  let cancelled = false;
  const oversized = new ReadableStream({
    pull(controller) { controller.enqueue(new Uint8Array(16384)); },
    cancel() { cancelled = true; },
  });
  await expectResult(await f.post(oversized, { duplex: "half" }), 413);
  assert.equal(cancelled, true);
  assert.equal(f.calls.verify.length, 0);
});

test("requires Turnstile success, the exact hostname and the contact action", async t => {
  const proof = { success: false, hostname: "www.pilsner.app", action: "contact" };
  const f = fixture(t, { verify: () => Response.json(proof) });
  const host = "https://www.pilsner.app";
  await expectResult(await f.post(f.valid(), { host }), 403);
  proof.success = true;
  proof.hostname = "pilsner.app";
  await expectResult(await f.post(f.valid(), { host }), 403);
  proof.hostname = "www.pilsner.app";
  proof.action = "signup";
  await expectResult(await f.post(f.valid(), { host }), 403);
  proof.action = "contact";
  const input = f.valid();
  const result = await f.post(input, { host, contentType: 'application/json; charset="UTF-8"' });
  await expectResult(result, 202);
  assert.equal(f.receipt(input.requestId).email, "person+contact@example.test");
  const { url, init } = f.calls.verify.at(-1);
  assert.equal(url, "https://challenges.cloudflare.com/turnstile/v0/siteverify");
  assert.equal(init.method, "POST");
  assert.equal(init.redirect, "manual");
  assert.equal(init.body.get("response"), "fake-token");
  assert.equal(init.body.get("secret"), "fake-secret");
  assert.equal(init.body.get("remoteip"), null);
  await f.flushed();
});

test("durably deduplicates a submission before any optional delivery and offers offline recovery", async t => {
  const f = fixture(t, { mail: false });
  const input = f.valid();
  await expectResult(await f.post(input), 202);
  await f.flushed();
  let row = f.receipt(input.requestId);
  assert.equal(row.delivery_state, "queued");
  assert.equal(row.attempts, 0);
  assert.equal(row.name, "Test Person");
  assert.equal(row.message, "A synthetic contact message.");
  assert.doesNotMatch(JSON.stringify(row), /fake-token|fake-secret|2001:db8/);
  await expectResult(await f.post({ ...input, turnstileToken: "fresh-fake-token" }), 202);
  await expectResult(await f.post({ ...input, message: "This is a conflicting payload." }), 409);
  assert.equal(f.calls.verify.length, 1);
  assert.equal(f.sqlite.prepare("SELECT count(*) AS n FROM contact_receipts").get().n, 1);

  f.env.MAIL = { async send(mail) { f.calls.email.push(mail); } };
  await f.tick();
  await f.tick();
  row = f.receipt(input.requestId);
  assert.equal(row.delivery_state, "sent");
  assert.equal(row.attempts, 1);
  assert.equal(row.delivered_at, f.now());
  assert.deepEqual(f.calls.email, [{
    from: "contact@example.test",
    to: "fixed-inbox@example.test",
    subject: "Pilsner contact: support",
    replyTo: "person+contact@example.test",
    text: "Contact receipt: " + input.requestId + "\nName: Test Person\nTopic: support\n\nA synthetic contact message.",
  }]);
});

test("concurrent duplicate receipts and overlapping drains do not duplicate dispatch", async t => {
  const f = fixture(t);
  const input = f.valid();
  const results = await Promise.all([f.post(input), f.post(input)]);
  for (const result of results) await expectResult(result, 202);
  await Promise.all([f.tick(), f.tick()]);
  assert.equal(f.calls.email.length, 1);
  assert.equal(f.receipt(input.requestId).delivery_state, "sent");
});

test("concurrent conflicting payloads have independent challenge validation", async t => {
  const inputByToken = {
    "valid-token": { success: true, hostname: "pilsner.app", action: "contact" },
    "reused-token": { success: false },
  };
  const proofs = new Map();
  const f = fixture(t, {
    mail: false,
    verify(_url, init) {
      const key = init.body.get("idempotency_key");
      assert.match(key, /^[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$/);
      if (!proofs.has(key)) proofs.set(key, inputByToken[init.body.get("response")]);
      return Response.json(proofs.get(key));
    },
  });
  const input = f.valid({ turnstileToken: "valid-token" });
  const conflict = { ...input, message: "This message must not be accepted.", turnstileToken: "reused-token" };
  const [valid, invalid] = await Promise.all([f.post(input), f.post(conflict)]);
  await expectResult(valid, 202);
  assert.ok([403, 409].includes(invalid.status));
  assert.equal(f.receipt(input.requestId).message, "A synthetic contact message.");
  await f.flushed();
});

test("email exceptions and stale claims are uncertain and never sent again automatically", async t => {
  const f = fixture(t, { send() { throw new Error("private failure"); } });
  const input = f.valid();
  await expectResult(await f.post(input), 202);
  await f.flushed();
  assert.equal(f.receipt(input.requestId).delivery_state, "uncertain");
  assert.equal(f.receipt(input.requestId).attempts, 1);
  await f.tick(600000);
  assert.equal(f.calls.email.length, 1);
  assert.doesNotMatch(JSON.stringify(f.receipt(input.requestId)), /private failure/);

  const stale = f.valid();
  f.env.MAIL = undefined;
  await expectResult(await f.post(stale), 202);
  await f.flushed();
  f.sqlite.prepare(
    "UPDATE contact_receipts SET delivery_state = 'sending', lease_until = ?, attempts = 1 WHERE request_id = ?",
  ).run(f.now(), stale.requestId);
  f.env.MAIL = { async send(mail) { f.calls.email.push(mail); } };
  await f.tick();
  assert.equal(f.receipt(stale.requestId).delivery_state, "uncertain");
  assert.equal(f.calls.email.length, 1);

  // This is an explicit operator decision after confirming that the attempt did not send.
  f.sqlite.prepare("UPDATE contact_receipts SET delivery_state = 'queued' WHERE request_id = ?").run(stale.requestId);
  await f.tick();
  assert.equal(f.receipt(stale.requestId).delivery_state, "sent");
  assert.equal(f.receipt(stale.requestId).attempts, 2);
  assert.equal(f.calls.email.length, 2);
});

test("bounds verification attempts per visitor and globally without storing plaintext IP", async t => {
  const f = fixture(t, { verify: () => Response.json({ success: false }) });
  const sameVisitor = await Promise.all(Array.from({ length: 7 }, () => f.post()));
  assert.deepEqual(sameVisitor.map(response => response.status).sort(), [403, 403, 403, 403, 403, 403, 429]);
  assert.equal(sameVisitor.find(response => response.status === 429).headers.get("Retry-After"), "600");
  const allVisitors = await Promise.all(Array.from({ length: 115 }, (_, i) =>
    f.post(f.valid(), { incomingIp: "2001:db8:1::" + (i + 1).toString(16) })));
  assert.equal(allVisitors.filter(response => response.status === 429).length, 1);
  assert.equal(f.calls.verify.length, 120);
  const stored = f.sqlite.prepare("SELECT visitor FROM contact_rate").all();
  assert.equal(stored.length, 120);
  assert.ok(stored.every(({ visitor }) => /^[a-f0-9]{64}$/.test(visitor)));
  await f.tick(600001);
  assert.equal(f.sqlite.prepare("SELECT count(*) AS n FROM contact_rate").get().n, 0);
  await expectResult(await f.post(), 403);
});

test("never returns success when D1 writes or Siteverify fail", async t => {
  const rejected = fixture(t, {
    beforeSql(sql) {
      if (sql.startsWith("INSERT INTO contact_receipts")) throw new Error("private SQL");
    },
  });
  const input = rejected.valid();
  const failure = await expectResult(await rejected.post(input), 503);
  assert.doesNotMatch(failure.error, /private/);
  assert.equal(rejected.receipt(input.requestId), undefined);
  assert.equal(rejected.calls.email.length, 0);

  const broken = fixture(t, { verify() { throw new Error("private turnstile"); } });
  assert.doesNotMatch((await expectResult(await broken.post(), 503)).error, /private/);
  assert.equal(broken.calls.email.length, 0);
});
