const { build } = require("../../workspace/node_modules/esbuild");
const { join } = require("node:path");

async function buildEditorTargets() {
  const root = join(__dirname, "..");
  await build({
    absWorkingDir: root,
    entryPoints: {
      "editor-targets": "editor-targets.ts",
      "browser-features": "browser-features.ts",
      "browser-guest": "../workspace/packages/desktop/src/features/browser-keyboard/guest-preload.ts",
      "launch-features": "launch-features.ts",
    },
    outdir: "dist",
    outExtension: { ".js": ".cjs" },
    bundle: true,
    platform: "node",
    format: "cjs",
    target: "node24",
    external: ["electron"],
  });
}

module.exports = buildEditorTargets;
if (require.main === module) buildEditorTargets().catch(error => {
  console.error(error);
  process.exitCode = 1;
});
