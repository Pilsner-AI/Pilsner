#!/usr/bin/env node
// Use the same source, expanded contract and decisions asserted by the real connector journey.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createRequire, stripTypeScriptTypes } from "node:module";
import { pathToFileURL } from "node:url";

const [hub] = process.argv.slice(2);
assert.ok(hub, "usage: hub_schema_reference.mjs PINNED_HUB_CHECKOUT");
const revision = "8f090525dd0337d8de7155708d8340fd9be2c529";
const read = path => execFileSync("git", ["-C", hub, "show", revision + ":" + path],
  { encoding: "utf8", timeout: 5000 });
const require = createRequire(new URL("../apps/workspace/package.json", import.meta.url));
const version = JSON.parse(read("package-lock.json")).packages["node_modules/ajv"].version;
assert.equal(require("ajv/package.json").version, version);
const source = stripTypeScriptTypes(read("src/workflows/json-schema.ts"));
assert.ok(source.includes('from "ajv"'));
const dependency = JSON.stringify(pathToFileURL(require.resolve("ajv")).href);
const code = source.replace('from "ajv"', "from " + dependency);
const pinned = await import("data:text/javascript;base64," + Buffer.from(code).toString("base64"));
const vectors = JSON.parse(execFileSync("python3", ["-B", "-c",
  "import json, hub_sequence_journey as j\nprint(json.dumps([j.REF_SOURCE,j.REF_DIRECT,j.REF_OUTPUT]))"
], { cwd: new URL("./", import.meta.url), encoding: "utf8", timeout: 5000 }));
const [authored, expanded, cases] = vectors;
for (const schema of [authored, expanded]) {
  assert.deepEqual(pinned.finiteSchemaChoices(schema, ["selection", "agent"]), ["prepare", "review"]);
  assert.equal(pinned.finiteSchemaChoices(schema, ["selection", "repo"]), undefined);
  const result = pinned.compileJsonSchema(schema);
  const finish = pinned.compileFinishExecutionArguments(schema);
  for (const [name, output] of Object.entries(cases)) {
    assert.equal(result.validate(output), name === "valid", name);
    assert.equal(finish.validate({ output }), name === "valid", name);
  }
  assert.equal(finish.validate({}), false);
  assert.equal(finish.validate({ output: cases.valid, extra: true }), false);
}
console.log("PASS: pinned Hub " + revision.slice(0, 8) + " and Ajv " + version +
  " agree on direct and referenced route choices, worker results and finish_execution arguments.");
