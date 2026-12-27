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
        type: item.getAttribute("class"),
        focused: item.getAttribute("focused") === "true",
        label: item.getAttribute("content-desc") || item.getAttribute("text"),
        value: item.getAttribute("text"),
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
    keyboardShown() {
      const state = text("shell", "dumpsys", "input_method");
      const shown = state.match(/^[ \t]*mInputShown=(true|false)$/m);
      assert(shown, "The emulator must report keyboard visibility");
      return shown[1] === "true";
    },
    keyboardTop() {
      const state = text("shell", "dumpsys", "window");
      const frame = state.match(/type=ime frame=\[0,(\d+)\].*visible=true/);
      assert(frame, "A visible docked keyboard is required");
      return Number(frame[1]);
    },
    back() {
      focused();
      adb("shell", "input", "keyevent", "KEYCODE_BACK");
    },
    swipe(x1, y1, x2, y2, milliseconds) {
      focused();
      const values = [x1, y1, x2, y2, milliseconds];
      assert(values.every(Number.isSafeInteger));
      adb("shell", "input", "swipe", ...values.map(String));
    },
    type(value) {
      focused();
      // The fixture only types ASCII commands. Keep metacharacters out of adb's shell.
      assert.match(value, /^(?:clear; stty size|[a-zA-Z0-9_ ./:-]+)$/);
      adb("shell", "input", "text", "'" + value.replaceAll(" ", "%s") + "'");
    },
    relaunch(url) {
      assert(!url || /^pilsner:\/\/[a-zA-Z0-9_./:?%=-]+$/.test(url));
      adb("shell", "am", "force-stop", appId);
      if (url) {
        adb("shell", "am", "start", "-W", "-a", "android.intent.action.VIEW", "-d", url, appId);
      } else {
        adb("shell", "am", "start", "-W", "-n", appId + "/.MainActivity");
      }
    },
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
      const displays = text("shell", "dumpsys", "SurfaceFlinger", "--display-id");
      const display = displays.match(/^Display (\d+) \(HWC display 0\):/m)?.[1];
      assert(display, "No primary emulator display found");
      const png = adb("exec-out", "screencap", "-d", display, "-p");
      assert.equal(png.subarray(0, 8).toString("hex"), "89504e470d0a1a0a", "Expected a PNG screenshot");
      writeFileSync(path, png);
    },
  };
}
