// Start on the owner invitation sheet of an isolated, disposable simulator.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdirSync, unlinkSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { setTimeout as pause } from "node:timers/promises";
import { measureInvitation } from "./owner-geometry.mjs";

const [udid, session, evidence] = process.argv.slice(2);
assert(/^[a-f\d]{8}(?:-[a-f\d]{4}){3}-[a-f\d]{12}$/i.test(udid), "Expected an explicit simulator UDID");
assert(session && evidence && process.env.AGENT_DEVICE_STATE_DIR, "Use an isolated driver and evidence directory");
const output = resolve(evidence);
mkdirSync(output, { mode: 0o700 });
const capture = resolve(output, "invitation.png");
const prefix = "pilsner-pairing-invitation-";
function ad(command, ...args) {
  return execFileSync("agent-device", [command, "--session", session, "--platform", "ios", "--udid", udid, ...args], {
    encoding: "utf8", maxBuffer: 16 * 1024 * 1024, timeout: 200_000,
  });
}

async function waitFor(description, check) {
  const end = Date.now() + 60_000;
  do {
    const { nodes } = JSON.parse(ad("snapshot", "--raw", "--json")).data;
    const app = nodes.find((node) => node.type === "Application" && node.label === "Pilsner");
    assert(app?.rect && !nodes.some((node) => node.type === "Alert"), "Expected Pilsner with no modal alert");
    const find = (name) => nodes.find((node) => node.identifier === prefix + name);
    const result = check(find, app.rect);
    if (result) return result;
    await pause(400);
  } while (Date.now() < end);
  assert.fail("iOS did not show " + description);
}

const hidden = (find) => find("qr-toggle")?.label === "Show QR code" && !find("qr");
const press = (name) => ad("press", 'id="' + prefix + name + '"');
await waitFor("the owner invitation action", (find) => find("generate")?.enabled);
press("generate");
await waitFor("the hidden QR toggle", hidden);
press("qr-toggle");
let proof;
try {
  const { rect, viewport } = await waitFor("the visible QR tile", (find, viewport) => {
    const rect = find("qr")?.rect;
    return find("qr-toggle")?.label === "Hide QR code" && rect?.height > 0 && { rect, viewport };
  });
  execFileSync("xcrun", ["simctl", "io", udid, "screenshot", capture], { timeout: 60_000 });
  try {
    proof = await measureInvitation(capture, rect, viewport);
  } finally {
    unlinkSync(capture);
  }
} finally {
  const visible = await waitFor("the QR visibility state", (find) => {
    if (hidden(find)) return "hidden";
    if (find("qr-toggle")?.label === "Hide QR code") return "visible";
  });
  if (visible === "visible") press("qr-toggle");
  await waitFor("the QR to be hidden again", hidden);
}
writeFileSync(resolve(output, "geometry.json"), JSON.stringify(proof, null, 2) + "\n");
console.log("PASS: iOS invitation decoded, centered, contained, and hidden again", JSON.stringify(proof));
