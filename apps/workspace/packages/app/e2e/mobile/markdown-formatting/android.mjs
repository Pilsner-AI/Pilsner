import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { setTimeout as delay } from "node:timers/promises";
import { DOMParser } from "@xmldom/xmldom";
import { androidEmulator } from "../android-emulator.mjs";

const session = process.argv[2];
const device = androidEmulator(process.env.ANDROID_SERIAL);
assert(device || session, "Open native.tsx in the guarded emulator or pass an agent-device session");
function ad(...args) {
  return execFileSync("agent-device", ["--session", session, ...args], {
    encoding: "utf8",
    timeout: 60_000,
  });
}

function readNodes() {
  if (!device) {
    const snapshot = JSON.parse(ad("snapshot", "--raw", "--json"));
    assert.equal(snapshot.success, true);
    return snapshot.data.nodes;
  }
  device.focused();
  const raw = execFileSync("adb", ["-s", process.env.ANDROID_SERIAL, "exec-out", "uiautomator", "dump", "/dev/tty"], {
    encoding: "utf8", timeout: 30_000, maxBuffer: 16 * 1024 * 1024,
  });
  const end = raw.indexOf("</hierarchy>");
  assert.notEqual(end, -1, "UI Automator did not return a hierarchy");
  const tree = new DOMParser().parseFromString(raw.slice(0, end + 12), "application/xml");
  const elements = Array.from(tree.getElementsByTagName("node"));
  const indices = new Map(elements.map((node, index) => [node, index]));
  return elements.flatMap((node, index) => {
    if (node.getAttribute("package") !== "app.pilsner.mobile.debug") return [];
    const bounds = node.getAttribute("bounds").match(/^\[(-?\d+),(-?\d+)\]\[(-?\d+),(-?\d+)\]$/);
    if (!bounds) return [];
    const [, x, y, right, bottom] = bounds.map(Number);
    return [{
      index, parentIndex: indices.get(node.parentNode),
      label: node.getAttribute("content-desc") || node.getAttribute("text"),
      type: node.getAttribute("class"),
      rect: { x, y, width: right - x, height: bottom - y },
    }];
  });
}

async function show(label, expected) {
  if (!device) {
    ad("press", `label="${label}"`);
    ad("wait", "text", expected, "10000");
    return;
  }
  // React Native's Android Button capitalizes the displayed accessibility label.
  const control = device.snapshot().nodes.find((node) =>
    node.enabled && node.label.toLowerCase() === label.toLowerCase());
  assert(control, `Missing Android control: ${label}`);
  device.tap(control.rect.x + control.rect.width / 2, control.rect.y + control.rect.height / 2);
  const deadline = Date.now() + 15_000;
  do {
    if (readNodes().some((node) => node.label.toLowerCase() === expected.toLowerCase())) return;
    await delay(200);
  } while (Date.now() < deadline);
  assert.fail(`Missing Android control: ${expected}`);
}

function assertMeasurementParity(mode) {
  const nodes = readNodes();
  let last = nodes.find((node) => node.label?.endsWith("End of measurement fixture."));
  assert(last?.rect, "The last paragraph must be visible, including its bottom");
  // EnrichedMarkdownText exposes paragraph accessibility nodes inside its TextView;
  // EnrichedMarkdown exposes the TextViews themselves. Measure the native child.
  let host = nodes.find((node) => node.index === last.parentIndex);
  if (host?.type === "android.widget.TextView") {
    last = host;
    host = nodes.find((node) => node.index === last.parentIndex);
  }
  assert.equal(host?.type, "android.widget.FrameLayout");
  const viewport = nodes.find((node) => node.type === "android.widget.ScrollView");
  const footer = nodes.find((node) => node.label === "End of Markdown host");
  assert(viewport?.rect && footer?.rect, "The fixture and footer must be visible");
  assert(
    host.rect.y >= viewport.rect.y &&
      footer.rect.y + footer.rect.height <= viewport.rect.y + viewport.rect.height,
    "The whole fixture must fit in the viewport; clipped bounds cannot prove parity",
  );
  const hostBottom = host.rect.y + host.rect.height;
  const childBottom = last.rect.y + last.rect.height;
  console.log(
    JSON.stringify({
      mode,
      host: host.rect,
      lastChild: last.rect,
      surplus: hostBottom - childBottom,
    }),
  );
  assert(
    Math.abs(hostBottom - childBottom) <= 1,
    `Markdown reserves blank space in ${mode}: host bottom ${hostBottom}, last child bottom ${childBottom}`,
  );
}

await show("Show wrapping fixture", "End of Markdown host");
assertMeasurementParity("regular");
await show("Use compact text", "Use regular text");
assertMeasurementParity("compact");
await show("Use regular text", "Use compact text");
assertMeasurementParity("regular restored");
console.log("PASS Android Markdown host measurement matches its last child");
