// Run from the workspace root. Rust embeds the checked-in output and never needs Node or the app.
import { readFileSync, writeFileSync } from "node:fs";
import { runInNewContext } from "node:vm";

const input = "apps/workspace/packages/app/src/data/acp-provider-catalog.ts";
const source = readFileSync(input, "utf8").match(/const CATALOG_DATA = (\[[\s\S]*?\]) as const;/)?.[1];
if (!source) throw new Error("Could not find the checked-in ACP catalog");
const data = runInNewContext(source, Object.create(null), { timeout: 250 });
const installers = new Set(["npx", "npm", "pnpm", "yarn", "bun", "bunx", "uv", "uvx"]);
const id = /^[a-z0-9][a-z0-9_-]{0,127}$/;
const bundled = new Map([["fx", "acp"], ["goose", "goose"], ["hoplite", "hoplite"]]);
const entries = Object.fromEntries(data.filter(({ id: name, command, bundledProvider, env, params }) =>
    (!bundledProvider || bundled.has(name)) && !env && !params && !installers.has(command[0]) && id.test(command[0]),
).map(({ id: name, title, description, command }) => {
    if (!id.test(name) || command.length > 16 ||
        command.some((arg) => typeof arg !== "string" || arg.length > 256 || /[\u0000-\u001f\u007f]/u.test(arg))) {
        throw new Error("Invalid native ACP recipe");
    }
    return [name, { title, description, command, ...(bundled.has(name) ? { adapter: bundled.get(name) } : {}) }];
}));
const output = new URL("acp-catalog.json", import.meta.url);
const generated = JSON.stringify(entries, null, 2) + "\n";
if (process.argv.includes("--check")) {
    if (readFileSync(output, "utf8") !== generated) throw new Error("Native ACP recipes changed; regenerate");
} else {
    writeFileSync(output, generated, "utf8");
}
