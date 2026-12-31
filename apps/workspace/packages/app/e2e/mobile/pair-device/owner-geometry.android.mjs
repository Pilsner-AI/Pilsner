// Run on a guarded Android development emulator already open to the owner invitation sheet.
import assert from "node:assert/strict";
import { mkdirSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { setTimeout as pause } from "node:timers/promises";
import { measureInvitation } from "./owner-geometry.mjs";
import { androidEmulator } from "../android-emulator.mjs";

const [serial, evidence] = process.argv.slice(2);
assert(serial && evidence, "Usage: owner-geometry.android.mjs SERIAL EVIDENCE_DIR");
const android = androidEmulator(serial);
assert(android, "Set PILSNER_ANDROID_DRIVER=adb in the guarded emulator session");
const output = resolve(evidence);
mkdirSync(output, { recursive: true, mode: 0o700 });

const id = (part) => "pilsner-pairing-invitation-" + part;
const tileId = id("qr");

async function waitFor(description, condition) {
  const expires = Date.now() + 25_000;
  do {
    const result = condition(android.snapshot().nodes);
    if (result) return result;
    await pause(200);
  } while (Date.now() < expires);
  assert.fail("Android did not show " + description);
}

function tap({ rect: { x, y, width, height } }) {
  android.tap(x + width / 2, y + height / 2);
}

tap(await waitFor("the owner invitation action",
  (nodes) => nodes.find((node) => node.identifier === id("generate") && node.enabled)));
const show = await waitFor("the hidden QR toggle",
  (nodes) => nodes.find((node) => node.identifier === id("qr-toggle") && node.label === "Show QR code"));
assert(!android.snapshot().nodes.some((node) => node.identifier === tileId), "QR visible before consent");
tap(show);

const tile = await waitFor("the invitation QR tile", (nodes) => {
  const toggle = nodes.find((node) => node.identifier === id("qr-toggle"));
  return toggle?.label === "Hide QR code" && nodes.find((node) => node.identifier === tileId);
});
const path = resolve(output, "invitation.png");
android.screenshot(path);
let proof;
try {
  proof = await measureInvitation(path, tile.rect);
} finally {
  tap(await waitFor("the visible QR toggle",
    (nodes) => nodes.find((node) => node.identifier === id("qr-toggle") && node.label === "Hide QR code")));
  await waitFor("the QR to be hidden again",
    (nodes) => !nodes.some((node) => node.identifier === tileId) &&
      nodes.some((node) => node.identifier === id("qr-toggle") && node.label === "Show QR code"));
}

writeFileSync(resolve(output, "geometry.json"), JSON.stringify(proof, null, 2) + "\n");
console.log("PASS: native QR decoded, centered, contained, and hidden again", JSON.stringify(proof));
