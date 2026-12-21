import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { cpSync, existsSync, mkdirSync, mkdtempSync, rmSync, symlinkSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

export async function withPinnedClients(depsArg, releaseArg, mainArg, runSdk) {
  const pins = [
    ["0.20.1", "ccec0727196aa4790a681349656ac01bdd51100e", resolve(releaseArg)],
    ["main", "78ce8ef31e010c3aaa8045b946b644d2a57e6db1", resolve(mainArg)],
  ];
  const deps = resolve(depsArg, "node_modules");
  const require = createRequire(resolve(depsArg, "package.json"));
  const { build } = require("esbuild");
  const { WebSocket } = require("ws");
  const scratch = mkdtempSync(join(tmpdir(), "pilsner-pinned-client-"));
  async function loadPin([label, sha, repo]) {
    const git = (...args) => execFileSync("/usr/bin/git", ["-C", repo, ...args], { encoding: "utf8", timeout: 10_000 }).trim();
    assert.equal(git("rev-parse", "HEAD"), sha);
    assert.equal(git("status", "--porcelain", "--untracked-files=all", "--",
      "packages/client", "packages/protocol", "packages/relay"), "");
    const pkg = (...parts) => join(repo, "packages", ...parts);
    const protocol = join(scratch, label + "-protocol");
    // The upstream generator patches zod-aot, so stage it with the pinned protocol.
    cpSync(pkg("protocol"), protocol, { recursive: true,
      filter: (path) => !/\/(?:dist|node_modules)(?:\/|$)/.test(path) });
    mkdirSync(join(protocol, "node_modules"));
    cpSync(join(deps, "zod-aot"), join(protocol, "node_modules/zod-aot"), { recursive: true, dereference: true });
    execFileSync(process.execPath, [join(protocol, "scripts/generate-validation-aot.mjs")], { cwd: protocol, timeout: 60_000 });
    const outfile = join(scratch, label + ".mjs");
    await build({
      stdin: {
        resolveDir: repo,
        contents: [pkg("client/src/daemon-client.ts"), join(protocol, "src/messages.ts")]
          .map((path) => "export * from " + JSON.stringify(path)).join("\n"),
      },
      outfile, bundle: true, platform: "node", format: "esm", nodePaths: [deps],
      banner: { js: "import { createRequire as bundleRequire } from 'node:module'; const require = bundleRequire(import.meta.url);" },
      plugins: [{ name: "pinned-protocol-imports", setup(builder) {
        builder.onResolve({ filter: /^@getpaseo\/(protocol|relay)(\/|$)/ }, ({ path }) => {
          const [, name, ...subpath] = path.split("/");
          const source = join(name === "protocol" ? protocol : pkg(name), "src", ...subpath);
          return { path: existsSync(source + ".ts") ? source + ".ts" : join(source, "index.ts") };
        });
      } }],
    });
    return import(pathToFileURL(outfile));
  }

  try {
    symlinkSync(deps, join(scratch, "node_modules"), "dir");
    for (const pin of pins) await runSdk(pin[0], await loadPin(pin), WebSocket);
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
}
