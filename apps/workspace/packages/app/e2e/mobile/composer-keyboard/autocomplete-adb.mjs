import assert from "node:assert/strict";
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { androidEmulator } from "../android-emulator.mjs";
import { resolveAutocompletePlacement } from "./autocomplete-placement.mjs";

const [expected, keyboard = "open", referencePath] = process.argv.slice(2);
const artifacts = process.env.PILSNER_MOBILE_ARTIFACTS;
assert(expected && artifacts, "Pass the expected suggestion and an artifact directory");
assert(["open", "closed"].includes(keyboard), "Pass open or closed for the keyboard state");
const device = androidEmulator(process.env.ANDROID_SERIAL);
assert(device, "Set PILSNER_ANDROID_DRIVER=adb on a disposable emulator");
const expectKeyboard = keyboard === "open";
assert.equal(device.keyboardShown(), expectKeyboard, "Autocomplete must start in the selected keyboard state");

const snapshot = { success: true, data: device.snapshot() };
const reference = referencePath ? JSON.parse(readFileSync(referencePath, "utf8")) : undefined;
const result = resolveAutocompletePlacement(snapshot, {
  expected,
  keyboardTop: expectKeyboard ? device.keyboardTop() : undefined,
  reference,
});
writeFileSync(join(artifacts, "autocomplete-before.json"), JSON.stringify({ snapshot, result }, null, 2));
device.screenshot(join(artifacts, "autocomplete-before.png"));
device.tap(result.x, result.y);
await delay(650);
const after = device.snapshot();
assert(!after.nodes.some((node) => node.identifier === "composer-autocomplete-popover"));
const editor = after.nodes.find((node) => node.type === "android.widget.EditText");
assert(editor?.value.includes(expected), "Selecting the row must insert its file into the composer");
if (expectKeyboard) {
  assert(device.keyboardShown(), "File selection should leave the keyboard open");
}
writeFileSync(join(artifacts, "autocomplete-after.json"), JSON.stringify(after, null, 2));
device.screenshot(join(artifacts, "autocomplete-after.png"));
console.log(JSON.stringify(result));
console.log("PASS: the native suggestion clears the composer and inserts the match");
