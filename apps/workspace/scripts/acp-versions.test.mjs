import assert from "node:assert/strict";
import test from "node:test";
import { inspect, latest, upgrade } from "./acp-versions.mjs";

const templates = [
  { id: "npm-agent", command: ["npx", "-y", "-p", "@test/agent@2.4.9", "agent", "acp"] },
  { id: "py-agent", command: ["uvx", "--from", "agent-cli==1.4.0", "agent-cli", "-x"] },
];
const source = `const CATALOG_DATA = [
  { id: "npm-agent", version: "2.4.9", description: "Keep 2.4.9", command: ${JSON.stringify(templates[0].command)} },
  { id: "py-agent", version: "1.4.0", command: ${JSON.stringify(templates[1].command)} },
  { id: "local", version: "manual", command: ["agent", "acp"] },
] as const;`;

test("freeze both launch recipes while preserving executable, arguments and unrelated text", () => {
  const pins = inspect(source, templates);
  const result = upgrade(source, templates, pins, new Map([["npm-agent", "2.4.10"], ["py-agent", "1.5.3"]]));
  assert.deepEqual(result.templates.map(row => row.command), [
    ["npx", "-y", "-p", "@test/agent@2.4.10", "agent", "acp"],
    ["uvx", "--from", "agent-cli==1.5.3", "agent-cli", "-x"],
  ]);
  assert.match(result.source, /description: "Keep 2\.4\.9"/);
  assert.match(result.source, /version: "manual", command: \["agent", "acp"\]/);
  assert.deepEqual(inspect(result.source, result.templates).map(row => row.pin), ["2.4.10", "1.5.3"]);
  assert.throws(() => upgrade(result.source, result.templates, inspect(result.source, result.templates),
    new Map([["npm-agent", "2.4.9"]])), /older/);
});

test("reject drift between catalogs, floating versions and incomplete release data", () => {
  assert.throws(() => inspect(source, templates.slice(0, 1)), /disagree/);
  assert.throws(() => inspect(source.replace("agent@2.4.9", "agent@latest"), templates), /exact/);
  assert.throws(() => inspect(source.replace('version: "1.4.0"', 'version: "1.4.2"'), templates), /disagree/);
  assert.throws(() => inspect(source.replace("py-agent", "npm-agent"), templates), /Duplicate/);
});

test("registry metadata must identify the expected package and a stable version", async () => {
  const [npm, py] = inspect(source, templates);
  const stub = data => async () => Response.json(data);
  assert.equal(await latest(npm, stub({ name: "@test/agent", version: "2.4.10" })), "2.4.10");
  assert.equal(await latest(py, stub({ info: { name: "Agent_CLI", version: "1.5.3" } })), "1.5.3");
  await assert.rejects(latest(npm, stub({ name: "@other/agent", version: "2.4.10" })), /identity/);
  await assert.rejects(latest(npm, stub({ name: "@test/agent", version: "3.0.0-beta.5" })), /version/);
  await assert.rejects(latest(py, async () => new Response(null, { status: 503 })), /503/);
});
