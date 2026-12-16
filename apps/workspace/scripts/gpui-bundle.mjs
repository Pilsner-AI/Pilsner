import { execFileSync } from "node:child_process";
import { mkdirSync, readFileSync, statSync } from "node:fs";
import path from "node:path";

const [output, ...extra] = process.argv.slice(2);
if (!output || extra.length || !path.isAbsolute(output)) {
  throw new Error("Usage: npm run bundle:gpui -- /absolute/path/to/fresh-directory");
}
const project = path.resolve(import.meta.dirname, "../packages/app/gpui");
const bundle = path.join(output, "pilsner.bundle");
const map = path.join(output, "pilsner.map");
mkdirSync(output);
execFileSync(
  process.execPath,
  [
    "--max-old-space-size=6144",
    "node_modules/react-native/cli.js", "bundle",
    "--platform", "desktop", "--entry-file", "index.js",
    "--config", "desktop/metro.config.js",
    "--bundle-output", bundle, "--sourcemap-output", map,
    "--assets-dest", path.join(output, "assets"),
    "--dev", "false", "--max-workers", "2",
  ],
  { cwd: project, stdio: "inherit" },
);

// Metro can return either a flat map or an indexed map with nested sections.
function* sources(map) {
  for (const file of map.sources ?? []) yield file.replaceAll("\\", "/");
  for (const section of map.sections ?? []) yield* sources(section.map);
}
const files = [...sources(JSON.parse(readFileSync(map, "utf8")))];
for (const route of ["window-layout/index.tsx", "shell-layout/viewport-provider.gpui.tsx"]) {
  if (!files.some((file) => file.endsWith("/" + route))) {
    throw new Error("Missing desktop route in production bundle: " + route);
  }
}
if (files.some((file) => file.includes("/react-native-webview/"))) {
  throw new Error("WebView is unavailable in the native desktop renderer");
}
console.log("GPUI bundle verified:", files.length, "sources,", statSync(bundle).size, "bytes");
