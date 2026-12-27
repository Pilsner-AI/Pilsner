// Inspect catalog literals without evaluating provider code or running package installers.
import { readFile, writeFile } from "node:fs/promises";
import { parseArgs } from "node:util";
import ts from "typescript";

const app = new URL("../packages/app/src/data/acp-provider-catalog.ts", import.meta.url);
const native = new URL("../../../crates/catalog/src/acp-templates.json", import.meta.url);
const version = /^(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)$/;

function packageArg(command) {
  if (command[0] === "npx") {
    const position = command.findIndex((arg, i) => i && !arg.startsWith("-"));
    const match = /^((?:@[a-z0-9_.-]+\/)?[a-z0-9_.-]+)@([^@]+)$/.exec(command[position]);
    if (match && version.test(match[2])) return { registry: "npm", name: match[1], pin: match[2], position };
  } else if (command[0] === "uvx") {
    const position = command.indexOf("--from") + 1;
    const match = /^([a-zA-Z0-9_.-]+)==(.+)$/.exec(command[position]);
    if (position && match && version.test(match[2])) return { registry: "pypi", name: match[1], pin: match[2], position };
  } else if (!["npm", "bun", "bunx", "yarn", "pnpm", "uv"].includes(command[0])) {
    return;
  }
  throw new Error("Unsupported package runner or missing exact ACP version pin");
}

export function inspect(source, templates) {
  const file = ts.createSourceFile("catalog.ts", source, ts.ScriptTarget.Latest, true);
  const list = file.statements.filter(ts.isVariableStatement)
    .flatMap(statement => [...statement.declarationList.declarations])
    .find(item => item.name.getText(file) === "CATALOG_DATA")?.initializer;
  if (file.parseDiagnostics.length || !list || !ts.isAsExpression(list) || !ts.isArrayLiteralExpression(list.expression)) {
    throw new Error("Expected a literal ACP catalog");
  }
  const nativeRows = new Map(templates.map(row => [row.id, row]));
  if (nativeRows.size !== templates.length) throw new Error("Duplicate Rust template");
  const checked = new Set();
  const pins = [];
  for (const item of list.expression.elements) {
    const field = name => item.properties.find(p => p.name?.getText(file) === name)?.initializer;
    const id = field("id")?.text;
    const command = field("command");
    const label = field("version");
    if (!id || checked.has(id) || !command || !ts.isArrayLiteralExpression(command)
        || !command.elements.every(ts.isStringLiteral) || !label || !ts.isStringLiteral(label)) {
      throw new Error("Duplicate or nonliteral ACP profile");
    }
    checked.add(id);
    const values = command.elements.map(node => node.text);
    const recipe = nativeRows.get(id);
    const arg = packageArg(values);
    if (!arg && (!recipe || !packageArg(recipe.command))) continue;
    if (!arg || JSON.stringify(values) !== JSON.stringify(recipe?.command) || label.text !== arg.pin) {
      throw new Error(`${id}: app version, launch command and Rust template disagree`);
    }
    pins.push({ ...arg, id, label, spec: command.elements[arg.position] });
  }
  for (const row of templates) {
    if (!checked.has(row.id) && packageArg(row.command)) throw new Error(`${row.id}: missing in app catalog`);
  }
  if (!pins.length) throw new Error("No package-backed ACP profiles found");
  return pins;
}

export async function latest({ registry, name }, get = fetch) {
  const escaped = encodeURIComponent(name);
  const npm = registry === "npm";
  const url = npm ? `https://registry.npmjs.org/${escaped}/latest` : `https://pypi.org/pypi/${escaped}/json`;
  const response = await get(url, { redirect: "error", signal: AbortSignal.timeout(20_000) });
  if (!response.ok) throw new Error(`${name}: registry HTTP ${response.status}`);
  const payload = await response.json();
  const info = npm ? payload : payload.info;
  const normalize = text => npm ? text : text.toLowerCase().replace(/[-_.]+/g, "-");
  if (typeof info?.name !== "string" || normalize(info.name) !== normalize(name)
      || typeof info.version !== "string" || !version.test(info.version)) {
    throw new Error(`${name}: unexpected registry identity or version`);
  }
  return info.version;
}

export function upgrade(source, templates, pins, versions) {
  const updated = structuredClone(templates);
  const edits = [];
  for (const { id, pin, name, registry, label, spec, position } of pins) {
    const next = versions.get(id);
    if (!next || next === pin) continue;
    if (!version.test(next) || next.localeCompare(pin, "en", { numeric: true }) <= 0) {
      throw new Error(`${id}: refusing an invalid or older release`);
    }
    const argument = name + (registry === "npm" ? "@" : "==") + next;
    updated.find(row => row.id === id).command[position] = argument;
    edits.push([label.getStart(), label.end, JSON.stringify(next)],
      [spec.getStart(), spec.end, JSON.stringify(argument)]);
  }
  for (const [start, end, value] of edits.sort(([a], [b]) => b - a)) {
    source = source.slice(0, start) + value + source.slice(end);
  }
  inspect(source, updated);
  return { source, templates: updated };
}

if (import.meta.main) {
  const { values } = parseArgs({ options: {
    registry: { type: "boolean" }, update: { type: "boolean" }, "fail-on-drift": { type: "boolean" },
  } });
  const [source, raw] = await Promise.all([readFile(app, "utf8"), readFile(native, "utf8")]);
  const templates = JSON.parse(raw);
  const pins = inspect(source, templates);
  const versions = new Map();
  if (values.registry || values.update) {
    const responses = await Promise.allSettled(pins.map(pin => latest(pin)));
    const failures = [];
    for (const [i, result] of responses.entries()) {
      if (result.status === "rejected") failures.push(result.reason.message);
      else if (pins[i].pin !== result.value) versions.set(pins[i].id, result.value);
    }
    if (failures.length) throw new Error(failures.join("\n"));
  }
  for (const { id, pin } of pins) {
    if (versions.has(id)) console.log(`${id}: ${pin} -> ${versions.get(id)}`);
  }
  console.log(`Checked ${pins.length} matching app/Rust package pins`);
  if (values.update && versions.size) {
    const result = upgrade(source, templates, pins, versions);
    if (source !== await readFile(app, "utf8") || raw !== await readFile(native, "utf8")) {
      throw new Error("The catalog changed during the registry lookup");
    }
    await writeFile(app, result.source);
    await writeFile(native, JSON.stringify(result.templates, null, 2) + "\n");
  } else if (values["fail-on-drift"] && versions.size) process.exitCode = 1;
}
