const { execFileSync } = require("node:child_process");

const directBundleId = "app.pilsner.desktop";
const keychainGroups = "keychain-access-groups";
const teamIdPattern = /^[A-Z0-9]{10}$/;
const groupFor = team => teamIdPattern.test(team ?? "") ? `${team}.${directBundleId}.webauthn` : null;

function systemTool(file, args, input) {
  return execFileSync(file, args, { encoding: "utf8", input, timeout: 5000, maxBuffer: 1024 * 1024,
    env: { PATH: "/usr/bin:/bin", LANG: "C" }, stdio: ["pipe", "pipe", "pipe"] });
}

function readEntitlements(file, run = systemTool) {
  const xml = run("/usr/bin/codesign", ["--display", "--entitlements", ":-", file]).trim();
  return xml ? JSON.parse(run("/usr/bin/plutil", ["-convert", "json", "-o", "-", "--", "-"], xml)) : {};
}

function verifiedGroup(executable, run = systemTool) {
  const groups = readEntitlements(executable, run)[keychainGroups];
  if (!Array.isArray(groups) || groups.length !== 1 || typeof groups[0] !== "string") return null;
  const team = groups[0].split(".")[0];
  const group = groupFor(team);
  if (!group || groups[0] !== group) return null;
  const requirement = [
    `identifier "${directBundleId}"`,
    "anchor apple generic",
    "certificate 1[field.1.2.840.113635.100.6.2.6] exists",
    "certificate leaf[field.1.2.840.113635.100.6.1.13] exists",
    `certificate leaf[subject.OU] = "${team}"`,
  ].join(" and ");
  run("/usr/bin/codesign", ["--verify", "--strict", "-R=" + requirement, executable]);
  return group;
}

function configureMacTouchId(app, { platform = process.platform, mas = process.mas,
  executable = process.execPath, run = systemTool } = {}) {
  if (platform !== "darwin" || mas || !app.isPackaged || !app.isReady() ||
      typeof app.configureWebAuthn !== "function") return false;
  try {
    const keychainAccessGroup = verifiedGroup(executable, run);
    if (!keychainAccessGroup) return false;
    app.configureWebAuthn({ touchID: { keychainAccessGroup } });
    return true;
  } catch {
    return false;
  }
}

module.exports = { configureMacTouchId, directBundleId, groupFor, keychainGroups,
  readEntitlements, systemTool, verifiedGroup };
