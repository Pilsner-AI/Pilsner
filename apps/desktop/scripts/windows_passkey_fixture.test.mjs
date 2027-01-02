import assert from "node:assert/strict";
import { createHash, generateKeyPairSync, randomBytes, sign } from "node:crypto";
import { spawnSync } from "node:child_process";
import { request } from "node:http";
import { test } from "node:test";
import { Script } from "node:vm";
import { fileURLToPath } from "node:url";
import { startPasskeyFixture } from "./windows_passkey_fixture.mjs";

const bytes = x => x.toString("base64url");
const sha = x => createHash("sha256").update(x).digest();

test("the Mac fixture CLI refuses unattended use before starting a server", () => {
  const fixture = fileURLToPath(new URL("./windows_passkey_fixture.mjs", import.meta.url));
  const result = spawnSync(process.execPath, [fixture, "--disposable-mac"], { encoding: "utf8", timeout: 5000 });
  assert.equal(result.status, 64);
  assert.match(result.stderr, /approved offline Mac/);
  assert.equal(result.stdout, "");
});

test("loopback fixture completes only after a valid, verified assertion for its own challenge", async t => {
  const fixture = await startPasskeyFixture();
  t.after(() => fixture.close());
  const exchange = (path, body, origin = fixture.origin, hostname = "localhost") =>
    new Promise((resolve, reject) => {
      const req = request({ hostname, family: 4, port: fixture.port, path, method: body ? "POST" : "GET",
        headers: body ? { origin, "content-type": "application/json" } : {} }, res => {
        let text = "";
        res.setEncoding("utf8");
        res.on("data", chunk => { text += chunk; });
        res.once("end", () => resolve({ status: res.statusCode, text: () => text, json: () => JSON.parse(text) }));
      });
      req.once("error", reject);
      req.end(body && JSON.stringify(body));
    });
  const get = path => exchange(path);
  const post = (path, input, origin) => exchange(path, input, origin);
  assert.equal((await exchange("/", undefined, undefined, "127.0.0.1")).status, 400);
  const script = await get("/fixture.js");
  assert.equal(script.status, 200);
  const source = await script.text();
  assert.doesNotThrow(() => new Script(source));
  const { publicKey, privateKey } = generateKeyPairSync("ec", { namedCurve: "prime256v1" });
  const id = bytes(randomBytes(32));
  const client = (type, challenge) => Buffer.from(JSON.stringify({ type, challenge, origin: fixture.origin }));
  const creation = await (await get("/create")).json();
  const registration = { id, attachment: "platform", clientData: bytes(client("webauthn.create", creation.challenge)),
    publicKey: bytes(publicKey.export({ type: "spki", format: "der" })) };
  assert.equal((await post("/create", registration, "https://example.invalid")).status, 400);
  assert.equal((await post("/create", registration)).status, 200);
  assert.equal((await post("/create", registration)).status, 400);

  async function assertion(flags) {
    const request = await (await get("/assert")).json();
    assert.equal(request.id, id);
    const data = Buffer.concat([sha("localhost"), Buffer.from([flags, 0, 0, 0, 1])]);
    const response = client("webauthn.get", request.challenge);
    return { id, attachment: "platform", clientData: bytes(response), authenticatorData: bytes(data),
      signature: bytes(sign("sha256", Buffer.concat([data, sha(response)]), privateKey)) };
  }
  const noVerification = await assertion(1);
  assert.equal((await post("/assert", noVerification)).status, 400);
  const badSignature = await assertion(5);
  assert.equal((await post("/assert", { ...badSignature, signature: bytes(randomBytes(64)) })).status, 400);
  const valid = await assertion(5);
  assert.equal((await post("/assert", valid)).status, 200);
  await fixture.wait(100);
  assert.equal((await post("/assert", valid)).status, 400);
});
