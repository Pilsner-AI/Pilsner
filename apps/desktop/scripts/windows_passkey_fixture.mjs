import assert from "node:assert/strict";
import { createHash, createPublicKey, randomBytes, verify } from "node:crypto";
import { createServer } from "node:http";
import { setTimeout as pause } from "node:timers/promises";
import { resolve } from "node:path";
import { createInterface } from "node:readline/promises";
import { fileURLToPath } from "node:url";

const sha = data => createHash("sha256").update(data).digest();
const random = () => randomBytes(32).toString("base64url");
function decode(value, max = 2048) {
  assert.ok(typeof value === "string" && value.length > 0 && value.length <= max && /^[A-Za-z0-9_-]+$/.test(value));
  const result = Buffer.from(value, "base64url");
  assert.equal(result.toString("base64url"), value);
  return result;
}

export function verifyFixtureAssertion({ credential, assertion, challenge, origin }) {
  assert.equal(assertion.id, credential.id);
  assert.equal(assertion.attachment, "platform");
  const clientData = decode(assertion.clientData);
  const client = JSON.parse(clientData);
  assert.equal(client.type, "webauthn.get");
  assert.equal(client.challenge, challenge);
  assert.equal(client.origin, origin);
  assert.notEqual(client.crossOrigin, true);
  const data = decode(assertion.authenticatorData);
  assert.ok(data.length >= 37);
  assert.deepEqual(data.subarray(0, 32), sha("localhost"));
  assert.equal(data[32] & 0x05, 0x05, "Expected user presence and verification");
  assert.ok(verify("sha256", Buffer.concat([data, sha(clientData)]), credential.key, decode(assertion.signature)));
}

const page = `<!doctype html><html lang="en"><meta charset="utf-8">
<title>Pilsner desktop passkey fixture</title>
<h1>Pilsner desktop passkey fixture</h1>
<p>Use the platform authenticator in this disposable account. Do not use a personal credential or a virtual authenticator.</p>
<button id="register">Create fixture passkey</button>
<button id="signin" disabled>Sign in with fixture passkey</button>
<p id="status" role="status">Ready</p><script src="/fixture.js"></script></html>`;
const source = String.raw`
const register = document.querySelector("#register");
const signin = document.querySelector("#signin");
const status = document.querySelector("#status");
const bytes = s => Uint8Array.from(atob(s.replace(/-/g, "+").replace(/_/g, "/")), c => c.charCodeAt(0));
const wire = data => btoa(String.fromCharCode(...new Uint8Array(data))).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
async function request(path, data) {
  const response = await fetch(path, data === undefined ? {} : {
    method: "POST", headers: {"Content-Type": "application/json"}, body: JSON.stringify(data),
  });
  if (!response.ok) throw new Error("Fixture rejected the response");
  return response.json();
}
register.onclick = async () => {
  register.disabled = true;
  try {
    const { challenge, user } = await request("/create");
    const c = await navigator.credentials.create({publicKey:{
      challenge: bytes(challenge), rp:{id:"localhost", name:"Pilsner desktop fixture"},
      user:{ id:bytes(user), name:"fixture-" + user.slice(0, 8), displayName:"Disposable test only" },
      pubKeyCredParams:[{type:"public-key",alg:-7}], timeout:90000, attestation:"none",
      authenticatorSelection:{authenticatorAttachment:"platform",residentKey:"required",userVerification:"required"},
    }});
    await request("/create", {id:c.id, attachment:c.authenticatorAttachment,
      clientData:wire(c.response.clientDataJSON), publicKey:wire(c.response.getPublicKey())});
    status.textContent = "Registered. Now verify an assertion.";
    signin.disabled = false;
  } catch { status.textContent = "Registration failed or was cancelled. Retry or close the fixture."; register.disabled = false; }
};
signin.onclick = async () => {
  signin.disabled = true;
  try {
    const { challenge, id } = await request("/assert");
    const c = await navigator.credentials.get({publicKey:{
      challenge:bytes(challenge), rpId:"localhost", allowCredentials:[{id:bytes(id),type:"public-key"}],
      userVerification:"required", timeout:90000,
    }});
    await request("/assert", {id:c.id, attachment:c.authenticatorAttachment,
      clientData:wire(c.response.clientDataJSON), authenticatorData:wire(c.response.authenticatorData),
      signature:wire(c.response.signature)});
    status.textContent = "Verified. Close this tab when the terminal tells you to.";
  } catch { status.textContent = "Sign-in failed or was cancelled. Retry or close the fixture."; signin.disabled = false; }
};
`;

export async function startPasskeyFixture() {
  let origin, creating, asserting, credential;
  let passed = false;
  function reply(res, status, type, body) {
    res.writeHead(status, { "Content-Type": type, "Cache-Control": "no-store",
      "X-Content-Type-Options": "nosniff", "Content-Security-Policy":
        "default-src 'none'; script-src 'self'; connect-src 'self'; frame-ancestors 'none'" });
    res.end(body);
  }
  const json = (res, data) => reply(res, 200, "application/json", JSON.stringify(data));
  const server = createServer(async (req, res) => {
    try {
      assert.equal(req.headers.host, new URL(origin).host);
      if (req.method === "GET") {
        if (req.url === "/") return reply(res, 200, "text/html; charset=utf-8", page);
        if (req.url === "/fixture.js") return reply(res, 200, "text/javascript", source);
        if (req.url === "/create" && !credential) {
          creating = random();
          return json(res, { challenge: creating, user: random() });
        }
        if (req.url === "/assert" && credential && !passed) {
          asserting = random();
          return json(res, { challenge: asserting, id: credential.id });
        }
      }
      assert.equal(req.method, "POST");
      assert.equal(req.headers.origin, origin);
      assert.equal(req.headers["content-type"], "application/json");
      let body = "";
      for await (const part of req) {
        body += part;
        assert.ok(body.length <= 8192);
      }
      const input = JSON.parse(body);
      if (req.url === "/create" && creating && !credential) {
        const challenge = creating;
        creating = undefined;
        const client = JSON.parse(decode(input.clientData));
        assert.equal(client.type, "webauthn.create");
        assert.equal(client.challenge, challenge);
        assert.equal(client.origin, origin);
        assert.notEqual(client.crossOrigin, true);
        assert.equal(input.attachment, "platform");
        decode(input.id);
        const key = createPublicKey({ key: decode(input.publicKey), format: "der", type: "spki" });
        assert.equal(key.asymmetricKeyType, "ec");
        assert.equal(key.asymmetricKeyDetails.namedCurve, "prime256v1");
        credential = { id: input.id, key };
        return json(res, {});
      }
      if (req.url === "/assert" && asserting && credential && !passed) {
        const challenge = asserting;
        asserting = undefined;
        verifyFixtureAssertion({ credential, assertion: input, challenge, origin });
        passed = true;
        return json(res, {});
      }
    } catch {
      // Credential and authentication details never appear in errors or evidence.
    }
    reply(res, 400, "text/plain", "Fixture request rejected");
  });
  await new Promise((resolve, reject) => server.once("error", reject).listen(0, "127.0.0.1", resolve));
  origin = "http://localhost:" + server.address().port;
  return {
    origin,
    port: server.address().port,
    async wait(ms = 300_000) {
      const deadline = Date.now() + ms;
      while (!passed && Date.now() < deadline && server.listening) await pause(150);
      assert.ok(passed, "Timed out before a verified platform passkey assertion");
    },
    close() {
      return new Promise((resolve, reject) => {
        server.close(error => error ? reject(error) : resolve());
        server.closeAllConnections();
      });
    },
  };
}

// On Mac the operator opens this URL in the signed app's locally routed Browser.
if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  if (process.platform !== "darwin" || process.argv.length !== 3 ||
    process.argv[2] !== "--disposable-mac" || !process.stdin.isTTY || !process.stdout.isTTY) {
    console.error("Run only on the approved offline Mac: node windows_passkey_fixture.mjs --disposable-mac");
    process.exitCode = 64;
  } else {
    const fixture = await startPasskeyFixture();
    try {
      console.log(`In the signed direct app's local Browser tab, open ${fixture.origin}/`);
      await fixture.wait();
      console.log("PASS: verified fixture assertion; confirm the embedded result and record the native prompt separately.");
      const terminal = createInterface({ input: process.stdin, output: process.stdout });
      try {
        await terminal.question("After checking Verified in the embedded tab, press Enter to close the fixture. ");
      } finally {
        terminal.close();
      }
    } finally {
      await fixture.close();
    }
  }
}
