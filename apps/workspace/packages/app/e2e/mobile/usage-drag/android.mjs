// Modified for Pilsner: target the isolated mobile app.
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { setTimeout } from "node:timers/promises";
import { androidEmulator } from "../android-emulator.mjs";

// Open Usage with a fixture whose cards fit without scrolling before running.
// A same-slot drop must release the list's recognizer so a body swipe moves the sheet.
const serial = process.env.ANDROID_SERIAL;
assert.ok(serial, "Set ANDROID_SERIAL to the device owned by this test");
const appId = process.env.PILSNER_MOBILE_APP_ID ?? "app.pilsner.mobile.debug";
const device = androidEmulator(serial, appId);
const session = process.env.PILSNER_DEVICE_SESSION ?? "usage-drag-regression";
const artifacts = resolve(process.env.PILSNER_MOBILE_ARTIFACTS ?? ".artifacts/usage-drag-regression");
mkdirSync(artifacts, { recursive: true });
function ad(...args) {
  return execFileSync(
    "agent-device",
    [...args, "--platform", "android", "--serial", serial, "--session", session],
    { encoding: "utf8", timeout: 30_000 },
  );
}
function adb(...args) {
  return execFileSync("adb", ["-s", serial, ...args], { timeout: 30_000 });
}
function snapshot() {
  return device ? device.snapshot().nodes : JSON.parse(ad("snapshot", "--json")).data.nodes;
}
function touch(kind, x, y) {
  adb("shell", "input", "motionevent", kind, String(Math.round(x)), String(Math.round(y)));
}
function screenshot(name) {
  const path = resolve(artifacts, name);
  if (device) device.screenshot(path);
  else ad("screenshot", path);
}
try {
  if (!device) ad("open", appId);
  const nodes = snapshot();
  writeFileSync(resolve(artifacts, "before.json"), JSON.stringify(nodes));
  const handle = nodes.find((node) => node.identifier === "usage-card-drag-handle");
  const list = nodes.find((node) => node.identifier === "usage-list");
  assert.ok(handle?.rect && list?.rect, "Open Usage with a visible card handle");
  const x = handle.rect.x + handle.rect.width / 2;
  const y = handle.rect.y + handle.rect.height / 2;
  if (device) {
    // Keep the drag in one Android input invocation so it has one down timestamp.
    const gesture = spawn("adb", [
      "-s", serial, "shell", "input", "draganddrop",
      String(Math.round(x)), String(Math.round(y)),
      String(Math.round(x)), String(Math.round(y + 76)), "2500",
    ], { stdio: "ignore" });
    const finished = new Promise((resolve, reject) => {
      gesture.once("error", reject);
      gesture.once("close", (code) => code === 0 ? resolve() : reject(new Error("Android drag failed")));
    });
    await setTimeout(1600);
    screenshot("dragging.png");
    await finished;
    await setTimeout(450);
  } else {
    touch("DOWN", x, y);
    await setTimeout(600);
    touch("MOVE", x, y + 60);
    await setTimeout(200);
    touch("MOVE", x, y + 90);
    touch("MOVE", x, y + 60);
    screenshot("dragging.png");
    touch("UP", x, y + 60);
    await setTimeout(2000);
  }
  screenshot("dropped.png");
  if (device) {
    const dragging = readFileSync(resolve(artifacts, "dragging.png"));
    const dropped = readFileSync(resolve(artifacts, "dropped.png"));
    assert(!dragging.equals(dropped), "The recorded drag did not visibly change the Usage sheet");
    const cards = (nodes) => nodes.filter((node) => node.identifier?.startsWith("usage-report-"))
      .map((node) => node.identifier);
    assert(cards(nodes).length >= 2, "Two fixture cards must be visible");
    assert.deepEqual(cards(snapshot()), cards(nodes), "A same-slot drop changed the card order");
  }
  const swipeX = list.rect.x + list.rect.width / 2;
  touch("DOWN", swipeX, y + 80);
  for (let offset = 90; offset <= 500; offset += 10) {
    touch("MOVE", swipeX, y + offset);
  }
  const during = snapshot();
  writeFileSync(resolve(artifacts, "during.json"), JSON.stringify(during));
  screenshot("during.png");
  touch("UP", swipeX, y + 500);
  await setTimeout(1500);
  const after = snapshot();
  writeFileSync(resolve(artifacts, "after.json"), JSON.stringify(after));
  screenshot("after.png");
  const beforeSheet = nodes.find((node) => node.label === "Bottom sheet handle");
  const afterSheet = during.find((node) => node.label === "Bottom sheet handle");
  assert.ok(beforeSheet?.rect, "Usage must start as a sheet");
  assert.ok(
    !afterSheet || afterSheet.rect.y > beforeSheet.rect.y + 50,
    "A body swipe after a same-slot drop must move the sheet",
  );
  console.log(`PASS: a body swipe moved the Usage sheet from y=${beforeSheet.rect.y} to ${afterSheet?.rect.y ?? "off screen"}`);
} finally {
  if (!device) ad("close");
}
