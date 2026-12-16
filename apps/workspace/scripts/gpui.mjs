// Pilsner's experimental desktop packaging assets. No build or launch on import.
import { mkdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";

const appId = "app.pilsner.gpui";
const desktopEntry = [
  "[Desktop Entry]",
  "Type=Application",
  "Name=Pilsner GPUI",
  "Exec=pilsner-gpui",
  "Icon=" + appId,
  "StartupWMClass=" + appId,
  "Terminal=false",
  "Categories=Development;",
  "",
].join("\n");

export async function resolveConfiguredAppIcon(project, platform) {
  const loader = path.resolve(project, "node_modules/@react-native-gpui/cli/src/desktop-config.js");
  const { loadDesktopConfig } = await import(pathToFileURL(loader).href);
  const { icon } = loadDesktopConfig(project, platform);
  if (!icon) throw new Error("No desktop icon configured for " + platform);
  const file = path.resolve(project, "desktop", icon);
  if (!statSync(file, { throwIfNoEntry: false })?.isFile()) {
    throw new Error("Configured desktop icon does not exist: " + file);
  }
  return file;
}

function checkBinary(name) {
  if (!/^[a-zA-Z0-9][a-zA-Z0-9_.-]*$/.test(name)) throw new Error("Invalid binary name");
}

export function renderLinuxLauncher(binaryName) {
  checkBinary(binaryName);
  return [
    "#!/bin/sh",
    "set -eu",
    'entry=$(readlink -f -- "$0")',
    'exec "${entry%/*}/' + binaryName + '" "$@"',
    "",
  ].join("\n");
}

function* assets(pkg, resources, root) {
  const source = (name) => readFileSync(path.join(root, "packages/desktop/assets", name));
  yield [path.join(resources, "icon.png"), source("icon.png")];
  yield [path.join(pkg, "share/applications", appId + ".desktop"), Buffer.from(desktopEntry)];
  for (const [size, image] of [
    [32, "32x32.png"], [64, "64x64.png"], [128, "128x128.png"],
    [256, "128x128@2x.png"], [512, "icon.png"],
  ]) {
    const directory = path.join(pkg, "share/icons/hicolor", size + "x" + size, "apps");
    yield [path.join(directory, appId + ".png"), source(image)];
  }
}

export function stageLinuxDesktopAssets(pkg, resources, root) {
  for (const [file, bytes] of assets(pkg, resources, root)) {
    mkdirSync(path.dirname(file), { recursive: true });
    writeFileSync(file, bytes, { flag: "wx" });
  }
}

export function verifyLinuxDesktopAssets(pkg, binaryName, root) {
  checkBinary(binaryName);
  for (const [file, expected] of assets(pkg, path.join(pkg, "lib", binaryName), root)) {
    if (!readFileSync(file).equals(expected)) {
      throw new Error(file + " does not match the Pilsner package assets");
    }
  }
}
