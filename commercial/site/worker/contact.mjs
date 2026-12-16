const CONTACT_ORIGINS = new Set(["https://pilsner.app", "https://www.pilsner.app"]);
const TOPICS = new Set(["general", "support", "sales", "security", "legal", "feedback"]);
const FIELDS = ["name", "email", "topic", "message", "website", "requestId", "turnstileToken"];
const SITEVERIFY = "https://challenges.cloudflare.com/turnstile/v0/siteverify";
const BODY_LIMIT = 48 * 1024;
const WINDOW_MS = 10 * 60 * 1000;
const LIMIT_PER_VISITOR = 6;
const LIMIT_GLOBAL = 120;
const SEND_LEASE_MS = 5 * 60 * 1000;
const MAX_SEND_ATTEMPTS = 3;
const encoder = new TextEncoder();

class InputError extends Error {
  constructor(status, message) {
    super(message);
    this.status = status;
  }
}

function json(status, payload, extra = {}) {
  return Response.json(payload, {
    status,
    headers: { "Cache-Control": "no-store", "X-Content-Type-Options": "nosniff", ...extra },
  });
}

function failure(status, error, headers) {
  return json(status, { ok: false, error }, headers);
}

async function readBody(request) {
  if (!/^application\/json(?:\s*;\s*charset\s*=\s*(?:utf-8|"utf-8"))?$/i.test(
    request.headers.get("Content-Type")?.trim() ?? "",
  )) {
    throw new InputError(415, "Expected a JSON contact submission.");
  }
  if (Number(request.headers.get("Content-Length")) > BODY_LIMIT) {
    throw new InputError(413, "The contact submission is too large.");
  }
  const reader = request.body?.getReader();
  if (!reader) throw new InputError(400, "Invalid contact submission.");
  const decoder = new TextDecoder("utf-8", { fatal: true });
  let bytes = 0;
  let text = "";
  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) return JSON.parse(text + decoder.decode());
      bytes += value.byteLength;
      if (bytes > BODY_LIMIT) {
        // Cancellation need not finish before responding to an oversized request.
        void reader.cancel().catch(() => {});
        throw new InputError(413, "The contact submission is too large.");
      }
      text += decoder.decode(value, { stream: true });
    }
  } catch (error) {
    if (error instanceof InputError) throw error;
    throw new InputError(400, "Invalid contact submission.");
  } finally {
    reader.releaseLock();
  }
}

function emailAddress(email) {
  if (typeof email !== "string" || email.length > 254) return false;
  const parts = email.split("@");
  if (parts.length !== 2) return false;
  const [local, domain] = parts;
  return local.length <= 64
    && /^[a-z0-9!#$%&'*+\/=?^_`{|}~-]+(?:\.[a-z0-9!#$%&'*+\/=?^_`{|}~-]+)*$/i.test(local)
    && domain.includes(".")
    && domain.split(".").every(label => /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/i.test(label));
}

function contactInput(value) {
  if (!value || typeof value !== "object" || Array.isArray(value)
    || Object.keys(value).length !== FIELDS.length
    || FIELDS.some(key => typeof value[key] !== "string")) {
    throw new InputError(400, "Invalid contact submission.");
  }
  if (value.website !== "") throw new InputError(400, "Invalid contact submission.");
  const name = value.name.trim();
  const email = value.email.trim();
  const message = value.message.trim().replace(/\r\n?/g, "\n");
  const length = [...message].length;
  if (!name || [...name].length > 100 || /[\x00-\x1f\x7f-\x9f]/.test(name)
    || !emailAddress(email) || !TOPICS.has(value.topic)
    || length < 10 || length > 3000 || /[\x00-\x08\x0b-\x1f\x7f-\x9f]/.test(message)
    || !/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i.test(value.requestId)
    || !/^[\x21-\x7e]{1,2048}$/.test(value.turnstileToken)) {
    throw new InputError(400, "Check the contact fields and try again.");
  }
  return { name, email, topic: value.topic, message, id: value.requestId.toLowerCase(), token: value.turnstileToken };
}

function hex(buffer) {
  return Array.from(new Uint8Array(buffer), byte => byte.toString(16).padStart(2, "0")).join("");
}

async function requestDigest(contact, hostname) {
  const payload = JSON.stringify([hostname, contact.name, contact.email, contact.topic, contact.message]);
  return hex(await crypto.subtle.digest("SHA-256", encoder.encode(payload)));
}

async function visitorDigest(request, secret) {
  const candidate = request.headers.get("CF-Connecting-IP") ?? "";
  const ip = /^[0-9a-f.:]{1,45}$/i.test(candidate) ? candidate : "unknown";
  const key = await crypto.subtle.importKey(
    "raw", encoder.encode(secret), { name: "HMAC", hash: "SHA-256" }, false, ["sign"],
  );
  return hex(await crypto.subtle.sign("HMAC", key, encoder.encode("pilsner-contact-rate/v1\0" + ip)));
}

function database(env) {
  const db = env.CONTACTS;
  if (!db) throw new Error("Contact storage unavailable");
  return typeof db.withSession === "function" ? db.withSession("first-primary") : db;
}

async function allowAttempt(db, visitor, now) {
  // A single write transaction prevents concurrent requests from bypassing either limit.
  const result = await db.prepare(
    "INSERT INTO contact_rate (seen_at, visitor) "
    + "SELECT ?1, ?2 WHERE "
    + "(SELECT count(*) FROM contact_rate WHERE seen_at > ?3) < ?4 AND "
    + "(SELECT count(*) FROM contact_rate WHERE visitor = ?2 AND seen_at > ?3) < ?5",
  ).bind(now, visitor, now - WINDOW_MS, LIMIT_GLOBAL, LIMIT_PER_VISITOR).run();
  return result.meta.changes === 1;
}

async function verifyChallenge(siteverifyFetch, secret, contact, hostname, digest) {
  // Scope Siteverify's idempotency value to this exact verification, even when
  // two different requests race to claim the same client submission UUID.
  const input = JSON.stringify([contact.id, digest, contact.token]);
  const bytes = new Uint8Array(await crypto.subtle.digest("SHA-256", encoder.encode(input)));
  bytes[6] = (bytes[6] & 0x0f) | 0x40;
  bytes[8] = (bytes[8] & 0x3f) | 0x80;
  const key = hex(bytes.subarray(0, 16)).replace(/^(........)(....)(....)(....)/, "$1-$2-$3-$4-");
  const response = await siteverifyFetch(SITEVERIFY, {
    method: "POST",
    headers: { "Content-Type": "application/x-www-form-urlencoded" },
    body: new URLSearchParams({ secret, response: contact.token, idempotency_key: key }),
    // Workers supports manual redirects without a compatibility flag.
    // The status check below rejects a redirect without forwarding the proof.
    redirect: "manual",
    signal: AbortSignal.timeout(5000),
  });
  if (!response.ok) throw new Error("Verification unavailable");
  const proof = await response.json();
  return proof?.success === true && proof.hostname === hostname && proof.action === "contact";
}

function findReceipt(db, id) {
  return db.prepare("SELECT payload_hash FROM contact_receipts WHERE request_id = ?").bind(id).first();
}

function receiptResponse(row, digest) {
  if (row.payload_hash !== digest) return failure(409, "This submission ID already belongs to another message.");
  return json(202, { ok: true });
}

async function acceptContact(request, env, ctx, url, siteverifyFetch, now) {
  if (request.method !== "POST") return failure(405, "Use POST for contact submissions.", { Allow: "POST" });
  if (!CONTACT_ORIGINS.has(url.origin) || request.headers.get("Origin") !== url.origin) {
    return failure(403, "The contact origin is not allowed.");
  }
  const contact = contactInput(await readBody(request));
  const db = database(env);
  const digest = await requestDigest(contact, url.hostname);
  const existing = await findReceipt(db, contact.id);
  if (existing) return receiptResponse(existing, digest);

  const secret = env.TURNSTILE_SECRET;
  if (typeof secret !== "string" || !secret.trim()) throw new Error("Verification unavailable");
  const visitor = await visitorDigest(request, secret);
  const acceptedAt = now();
  if (!await allowAttempt(db, visitor, acceptedAt)) {
    return failure(429, "Too many contact attempts. Try again shortly.", { "Retry-After": String(WINDOW_MS / 1000) });
  }
  if (!await verifyChallenge(siteverifyFetch, secret, contact, url.hostname, digest)) {
    // A concurrent retry may have saved the receipt while this CAPTCHA was checked.
    const saved = await findReceipt(db, contact.id);
    if (saved) return receiptResponse(saved, digest);
    return failure(403, "Verification failed. Please try again.");
  }

  await db.prepare(
    "INSERT INTO contact_receipts "
    + "(request_id, payload_hash, received_at, name, email, topic, message) VALUES (?, ?, ?, ?, ?, ?, ?) "
    + "ON CONFLICT(request_id) DO NOTHING",
  ).bind(contact.id, digest, acceptedAt, contact.name, contact.email, contact.topic, contact.message).run();
  const saved = await findReceipt(db, contact.id);
  if (!saved) throw new Error("Contact receipt unavailable");
  const response = receiptResponse(saved, digest);
  if (response.ok && typeof ctx?.waitUntil === "function") {
    ctx.waitUntil(drainSafely(env, now, 1));
  }
  return response;
}

async function expireLeases(db, timestamp) {
  // An interrupted send could already have reached the provider. Never reclaim it as queued.
  await db.prepare(
    "UPDATE contact_receipts SET delivery_state = 'uncertain', lease_until = NULL "
    + "WHERE request_id IN (SELECT request_id FROM contact_receipts "
    + "WHERE delivery_state = 'sending' AND lease_until <= ? ORDER BY lease_until LIMIT 100)",
  ).bind(timestamp).run();
}

async function claimReceipt(db, timestamp) {
  const result = await db.prepare(
    "UPDATE contact_receipts SET delivery_state = 'sending', attempts = attempts + 1, lease_until = ?1 "
    + "WHERE request_id = (SELECT request_id FROM contact_receipts "
    + "WHERE delivery_state = 'queued' AND attempts < ?2 ORDER BY received_at, request_id LIMIT 1) "
    + "RETURNING request_id, attempts, name, email, topic, message",
  ).bind(timestamp + SEND_LEASE_MS, MAX_SEND_ATTEMPTS).all();
  return result.results[0];
}

async function finishAttempt(db, row, state, timestamp) {
  await db.prepare(
    "UPDATE contact_receipts SET delivery_state = ?1, lease_until = NULL, delivered_at = ?2 "
    + "WHERE request_id = ?3 AND delivery_state = 'sending' AND attempts = ?4",
  ).bind(state, state === "sent" ? timestamp : null, row.request_id, row.attempts).run();
}

async function drain(env, now, limit) {
  const db = database(env);
  await expireLeases(db, now());
  if (limit > 1) {
    await db.prepare(
      "DELETE FROM contact_rate WHERE id IN (SELECT id FROM contact_rate WHERE seen_at <= ? "
      + "ORDER BY seen_at LIMIT 1000)",
    ).bind(now() - WINDOW_MS).run();
  }

  const { MAIL, CONTACT_FROM: from, CONTACT_TO: to } = env;
  // Missing delivery configuration leaves receipts queued for a later scheduled attempt.
  if (typeof MAIL?.send !== "function" || !emailAddress(from) || !emailAddress(to)) return;
  for (let i = 0; i < limit; i += 1) {
    const row = await claimReceipt(db, now());
    if (!row) return;
    let state = "sent";
    try {
      await MAIL.send({
        from,
        to,
        subject: "Pilsner contact: " + row.topic,
        replyTo: row.email,
        text: ["Contact receipt: " + row.request_id, "Name: " + row.name, "Topic: " + row.topic, "", row.message].join("\n"),
      });
    } catch {
      state = "uncertain";
    }
    await finishAttempt(db, row, state, now());
  }
}

async function drainSafely(env, now, limit) {
  try {
    await drain(env, now, limit);
  } catch {
    // Queued rows retry on the next schedule; stale claims remain held for review.
  }
}

export function createContactWorker({
  siteverifyFetch = (input, init) => globalThis.fetch(input, init),
  now = Date.now,
} = {}) {
  return {
    async fetch(request, env, ctx) {
      const url = new URL(request.url);
      if (url.pathname !== "/api/contact") return env.ASSETS.fetch(request);
      try {
        return await acceptContact(request, env, ctx, url, siteverifyFetch, now);
      } catch (error) {
        if (error instanceof InputError) return failure(error.status, error.message);
        return failure(503, "Contact submission is temporarily unavailable. Please try again.");
      }
    },
    scheduled(_event, env, ctx) {
      const work = drainSafely(env, now, 10);
      ctx?.waitUntil(work);
      return work;
    },
  };
}

export default createContactWorker();
