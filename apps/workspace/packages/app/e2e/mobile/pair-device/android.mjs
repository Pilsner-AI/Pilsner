// Start on Settings > Host > Devices. Pass --expect-owner-guidance for a password session.
// node packages/app/e2e/mobile/pair-device/android.mjs <agent-device-session>
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { setTimeout as delay } from "node:timers/promises";
import { androidEmulator } from "../android-emulator.mjs";

const args = process.argv.slice(2);
const session = args.find((arg) => !arg.startsWith("--"));
const expectOwnerGuidance = args.includes("--expect-owner-guidance");
const device = androidEmulator(process.env.ANDROID_SERIAL);
assert(device || session, "Pass an agent-device session or select the guarded Android SDK driver");

function ad(...args) {
  return execFileSync("agent-device", [...args, "--session", session], {
    encoding: "utf8",
    timeout: 60_000,
  });
}

async function waitFor(label) {
  if (!device) {
    ad("wait", "text", label, "10000");
    return;
  }
  const deadline = Date.now() + 15000;
  do {
    if (device.snapshot().nodes.some((node) => node.label === label)) return;
    await delay(200);
  } while (Date.now() < deadline);
  assert.fail("Missing Android control: " + label);
}

function press(label) {
  if (device) device.press(label);
  else ad("press", `label="${label}"`, "--settle");
}

function snapshot() {
  return device ? device.snapshot() : JSON.parse(ad("snapshot", "-i", "--json")).data;
}

press("Pair a device");
await waitFor("Relay");
press("Relay");
if (expectOwnerGuidance) {
  await waitFor("To create a relay invitation, open Devices in Pilsner Desktop on the host.");
  const labels = snapshot().nodes.map((node) => node.label);
  for (const forbidden of ["Enable relay", "Create invitation", "Pairing QR code"]) {
    assert(!labels.includes(forbidden), `Restricted pairing sheet exposed ${forbidden}`);
  }
  console.log("PASS: password session directs the user to the host without offering relay controls");
  press("Close");
} else {
  await waitFor("Pairing QR code");
  assertQr(snapshot());
  press("Close");
}

function assertQr(data) {
  const sheet = data.nodes.find((node) => node.label === "Bottom Sheet");
  const qr = data.nodes.find((node) => node.label === "Pairing QR code");
  assert(sheet?.rect, "Pairing sheet must be visible");
  assert(qr?.rect, "Pairing QR code must be visible");
  assert(qr.rect.x > sheet.rect.x, "QR must have an unclipped left margin inside the sheet");
  assert(
    qr.rect.x + qr.rect.width < sheet.rect.x + sheet.rect.width,
    "QR must have an unclipped right margin inside the sheet",
  );
  assert(Math.abs(qr.rect.width - qr.rect.height) <= 1, "Complete QR must remain square");
  assert(qr.rect.y >= sheet.rect.y, "QR top must be visible inside the sheet");
  assert(
    qr.rect.y + qr.rect.height <= sheet.rect.y + sheet.rect.height,
    "QR bottom must be visible inside the sheet",
  );
  assert(
    data.nodes.some((node) => node.label === "Copy" && node.enabled),
    "Copy must remain available",
  );
  console.log("PASS: complete square QR fits inside the pairing sheet", qr.rect);
}
