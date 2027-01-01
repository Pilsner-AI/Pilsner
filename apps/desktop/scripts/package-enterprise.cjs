const { execFileSync } = require("node:child_process");
const { existsSync, lstatSync } = require("node:fs");
const { join, resolve } = require("node:path");
const { releaseEnvironment } = require("./cargo-target.cjs");

// Only the distribution checkout includes the release builder. Old source
// snapshots can contain earlier management manifests without that builder.
function packageEnterprise({ appOutDir, electronPlatformName, arch, packager }, run = execFileSync) {
  const root = resolve(packager.projectDir, "../..");
  const builder = join(root, "scripts", "desktop_licensed_runtime.py");
  const inputs = [builder, ...["enterprise", "enterprise-host"].map(dir => join(root, dir, "Cargo.toml"))];
  if (!existsSync(builder) && process.env.PILSNER_OFFICIAL_DISTRIBUTION !== "1") return;
  if (!inputs.every(path => existsSync(path) && lstatSync(path).isFile())) {
    throw new Error("Incomplete Enterprise release inputs. Use a complete source checkout.");
  }
  const cpu = { 1: "x86_64", 3: "aarch64" }[arch];
  const platform = { linux: "unknown-linux-gnu", darwin: "apple-darwin", win32: "pc-windows-msvc" }[electronPlatformName];
  if (!cpu || !platform) throw new Error("Unsupported Pilsner desktop target");
  const resources = packager.getResourcesDir(appOutDir);
  run(process.platform === "win32" ? "python" : "python3", [
    "-B", builder, "--target", cpu + "-" + platform, "--resources", resources,
    "--version", packager.appInfo.version,
  ], { cwd: root, env: releaseEnvironment(root), stdio: "inherit" });
}

module.exports = { packageEnterprise };
