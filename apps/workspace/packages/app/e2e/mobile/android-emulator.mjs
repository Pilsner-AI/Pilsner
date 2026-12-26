// Android SDK driver for the dedicated, offline Pilsner qualification emulator.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { writeFileSync } from "node:fs";
import { DOMParser } from "@xmldom/xmldom";

export function androidEmulator(serial, appId = "app.pilsner.mobile.debug") {
  if (process.env.PILSNER_ANDROID_DRIVER !== "adb") return null;
  assert.match(serial, /^emulator-\d+$/);
  assert.equal(appId, "app.pilsner.mobile.debug");
  const adb = (...args) =>
    execFileSync("adb", ["-s", serial, ...args], { timeout: 30_000, maxBuffer: 16 * 1024 * 1024 });
  const text = (...args) => adb(...args).toString();
  assert.match(text("emu", "avd", "name"), /^Pilsner[\w-]*\r?\n/);

  function focused() {
    const state = text("shell", "dumpsys", "window");
    assert(state.match(/mCurrentFocus=.*\n/)?.[0].includes(appId + "/"), "Pilsner must be focused");
  }

  function snapshot() {
    focused();
    const raw = text("exec-out", "uiautomator", "dump", "/dev/tty");
    const end = raw.indexOf("</hierarchy>");
    assert.notEqual(end, -1, "UI Automator did not return a hierarchy");
    const view = new DOMParser().parseFromString(raw.slice(0, end + 12), "application/xml");
    const nodes = [];
    for (const item of Array.from(view.getElementsByTagName("node"))) {
      if (item.getAttribute("package") !== appId) continue;
      const bounds = item.getAttribute("bounds").match(/^\[(-?\d+),(-?\d+)\]\[(-?\d+),(-?\d+)\]$/);
      if (!bounds) continue;
      const [, x, y, right, bottom] = bounds.map(Number);
      if (right <= x || bottom <= y) continue;
      nodes.push({
        identifier: item.getAttribute("resource-id"),
        label: item.getAttribute("content-desc") || item.getAttribute("text"),
        enabled: item.getAttribute("enabled") === "true",
        rect: { x, y, width: right - x, height: bottom - y },
      });
    }
    assert(nodes.length > 0, "No Pilsner controls found");
    return { nodes, appBundleId: appId };
  }

  function tap(x, y) {
    adb("shell", "input", "tap", String(Math.round(x)), String(Math.round(y)));
  }

  return {
    snapshot,
    tap,
    focused,
    press(label) {
      const { rect } = snapshot().nodes.find((node) => node.label === label && node.enabled) ?? {};
      assert(rect, "Missing Android control: " + label);
      tap(rect.x + rect.width / 2, rect.y + rect.height / 2);
    },
    appearance(mode) {
      assert(["dark", "light"].includes(mode));
      adb("shell", "cmd", "uimode", "night", mode === "dark" ? "yes" : "no");
    },
    screenshot(path) {
      focused();
      writeFileSync(path, adb("exec-out", "screencap", "-p"));
    },
  };
}
