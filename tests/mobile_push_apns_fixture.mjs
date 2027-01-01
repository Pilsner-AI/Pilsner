// Test-only APNs substitute. The Rust test client connects over loopback h2c.
import assert from "node:assert/strict";
import { createPublicKey, verify } from "node:crypto";
import { readFileSync } from "node:fs";
import { createServer } from "node:http2";

const target = process.argv[2];
const key = createPublicKey(readFileSync(process.argv[3]));
const responses = [
  [403, { reason: "ExpiredProviderToken" }],
  [503, { reason: "ServiceUnavailable" }],
  [200, null],
  [410, { reason: "Unregistered" }],
];
const expected = {
  aps: { alert: { title: "Pilsner", body: "Open Pilsner to view activity." } },
  pilsnerActivity: "1",
};
let count = 0;
let firstIssued;
let refreshed;
const report = (value) => console.log(JSON.stringify(value));
const server = createServer();

server.on("stream", async (stream, headers) => {
  const number = ++count;
  let status = 400;
  let result = { reason: "UnexpectedFixtureRequest" };
  try {
    assert(number <= responses.length);
    assert.equal(headers[":method"], "POST");
    assert.equal(headers[":path"], "/3/device/" + target);
    assert.equal(headers["content-type"], "application/json");
    assert.equal(headers["apns-topic"], "example.invalid.fixture");
    assert.equal(headers["apns-push-type"], "alert");
    assert.equal(headers["apns-priority"], "10");
    assert.equal(headers["apns-expiration"], "0");
    const jwt = /^Bearer ([\w-]+\.[\w-]+\.[\w-]+)$/.exec(headers.authorization)[1];
    const [header, claims, signature] = jwt.split(".");
    const decode = (part) => JSON.parse(Buffer.from(part, "base64url"));
    const now = Math.floor(Date.now() / 1000);
    assert.deepEqual(decode(header), { alg: "ES256", kid: "KEYID00000", typ: "JWT" });
    const { iat } = decode(claims);
    assert.deepEqual(decode(claims), { iss: "TEAMID0000", iat });
    assert(Number.isInteger(iat) && iat <= now && now - iat < 30);
    assert(verify("sha256", Buffer.from(header + "." + claims),
      { key, dsaEncoding: "ieee-p1363" }, Buffer.from(signature, "base64url")));
    let raw = "";
    for await (const chunk of stream) {
      raw += chunk;
      assert(raw.length < 4096);
    }
    assert.deepEqual(JSON.parse(raw), expected);
    if (number === 1) {
      firstIssued = iat;
      // Let even deterministic signing produce a distinguishable refreshed JWT.
      await new Promise((resolve) => setTimeout(resolve, 1050 - Date.now() % 1000));
    } else if (number === 2) {
      assert(iat > firstIssued);
      refreshed = jwt;
    } else {
      assert.equal(jwt, refreshed);
    }
    [status, result] = responses[number - 1];
  } catch {
    // Report only the outcome, never the token, authorization or request body.
  }
  const valid = status !== 400;
  stream.respond({ ":status": status, "content-type": "application/json" });
  stream.end(result === null ? undefined : JSON.stringify(result));
  report([number, valid, status]);
});

server.listen(0, "127.0.0.1", () => report("127.0.0.1:" + server.address().port));
