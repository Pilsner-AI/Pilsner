import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

// The runtime is installed from paseo-10's npm archive, not a Cargo registry
// package. Pin the byte-for-byte inputs to make upstream drift fail closed.
const desktop = path.dirname(fileURLToPath(import.meta.url));
const core = path.join(desktop, "../node_modules/@react-native-gpui/core");
const renderer = path.join(core, "ReactGpui/rn-gpui");
const checksums = JSON.parse(readFileSync(path.join(desktop, "react-native-gpui-menu-sha256.json"), "utf8"));
const command = process.argv[2];
if (process.argv.length > 3 || (command && command !== "--check")) {
  throw new Error("usage: node desktop/patch-react-native-gpui.mjs [--check]");
}
const version = JSON.parse(readFileSync(path.join(core, "package.json"), "utf8")).version;
if (version !== "0.87.0-alpha.5") {
  throw new Error(`Unexpected @react-native-gpui/core version: ${version}; review the native menu patch.`);
}

function fingerprints() {
  return Object.entries(checksums).map(([file, hashes]) => {
    const digest = createHash("sha256").update(readFileSync(path.join(renderer, file))).digest("hex");
    return [file, hashes.indexOf(digest)];
  });
}

const state = fingerprints();
if (state.every(([, index]) => index === 1)) process.exit(0);
if (command === "--check") {
  throw new Error("The GPUI menu patch is missing or has drifted. Run npm run patch:gpui-core in the GPUI project.");
}
if (!state.every(([, index]) => index === 0)) {
  const files = state.filter(([, index]) => index !== 0).map(([file]) => file).join(", ");
  throw new Error(`Unexpected or partially patched GPUI renderer files (${files}); reinstall the pinned npm dependencies.`);
}

const input = readFileSync(path.join(desktop, "react-native-gpui-menu.patch"), "utf8").replace(/\r\n/g, "\n");
// Stop Git finding the outer Pilsner worktree: the diff is rooted in the npm
// package, which is not a Git checkout.
const env = { ...process.env, GIT_CEILING_DIRECTORIES: path.dirname(renderer) };
delete env.GIT_DIR;
delete env.GIT_WORK_TREE;
delete env.GIT_INDEX_FILE;
const options = { cwd: renderer, env, input, stdio: ["pipe", "inherit", "inherit"] };
const args = ["apply", "--no-index", "--unidiff-zero", "--whitespace=nowarn"];
execFileSync("git", [...args, "--check", "-"], options);
execFileSync("git", [...args, "-"], options);
if (!fingerprints().every(([, index]) => index === 1)) {
  throw new Error("The GPUI menu patch produced unexpected contents.");
}
