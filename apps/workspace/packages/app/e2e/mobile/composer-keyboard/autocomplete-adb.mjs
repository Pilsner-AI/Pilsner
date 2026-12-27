import assert from "node:assert/strict";
import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { androidEmulator } from "../android-emulator.mjs";
import { resolveAutocompletePlacement } from "./autocomplete-placement.mjs";

const expected = process.argv[2];
const artifacts = process.env.PILSNER_MOBILE_ARTIFACTS;
assert(expected && artifacts, "Pass the expected file name and an artifact directory");
const device = androidEmulator(process.env.ANDROID_SERIAL);
assert(device, "Set PILSNER_ANDROID_DRIVER=adb on a disposable emulator");
assert(device.keyboardShown(), "Open the composer autocomplete with the keyboard visible");

const snapshot = { success: true, data: device.snapshot() };
const result = resolveAutocompletePlacement(snapshot, { expected, keyboardTop: device.keyboardTop() });
writeFileSync(join(artifacts, "autocomplete-before.json"), JSON.stringify({ snapshot, result }, null, 2));
device.screenshot(join(artifacts, "autocomplete-before.png"));
device.tap(result.x, result.y);
await delay(650);
const after = device.snapshot();
assert(!after.nodes.some((node) => node.identifier === "composer-autocomplete-popover"));
const editor = after.nodes.find((node) => node.type === "android.widget.EditText");
assert(editor?.value.includes(expected), "Selecting the row must insert its file into the composer");
assert(device.keyboardShown(), "File selection should leave the keyboard open");
writeFileSync(join(artifacts, "autocomplete-after.json"), JSON.stringify(after, null, 2));
device.screenshot(join(artifacts, "autocomplete-after.png"));
console.log(JSON.stringify(result));
console.log("PASS: the native suggestion is tappable above the keyboard and inserts the matching file");
