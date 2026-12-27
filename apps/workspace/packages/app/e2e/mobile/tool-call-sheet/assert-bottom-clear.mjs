// Assert that a scrolled-to-the-end tool call sheet keeps its error box above the system
// navigation bar, from a `uiautomator dump` capture of the Android screen.
// node assert-bottom-clear.mjs <uiautomator.xml> <navigation-bar-height-px>
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { DOMParser } from "@xmldom/xmldom";

const [, , dumpPath, navigationBarHeight, errorPrefix] = process.argv;
assert(
  dumpPath && navigationBarHeight,
  "Pass a uiautomator XML path and the navigation bar height",
);

const xml = readFileSync(dumpPath, "utf8");
const end = xml.indexOf("</hierarchy>");
assert(end !== -1, "Expected a UI Automator hierarchy");
const tree = new DOMParser().parseFromString(xml.slice(0, end + 12), "application/xml");
const nodes = Array.from(tree.getElementsByTagName("node"));
function bottom(node) {
  const bounds = node.getAttribute("bounds").match(/^\[-?\d+,-?\d+\]\[-?\d+,(-?\d+)\]$/);
  assert(bounds, "Every node must carry bounds");
  return Number(bounds[1]);
}
const screenBottom = Math.max(...nodes.map(bottom));
const isErrorBox = (node) => node.getAttribute("class") === "android.widget.HorizontalScrollView";
let errorBox;
if (errorPrefix) {
  // At the end of a long error, its heading can be scrolled completely out of view.
  let node = nodes.find((candidate) =>
    candidate.getAttribute("class") === "android.widget.TextView" &&
    candidate.getAttribute("text").startsWith(errorPrefix));
  assert(node, "Expected visible fixture error text");
  for (; node?.nodeName === "node"; node = node.parentNode) {
    if (isErrorBox(node)) {
      errorBox = node;
      break;
    }
  }
} else {
  const errorTitle = nodes.findIndex((node) =>
    node.getAttribute("class") === "android.widget.TextView" && node.getAttribute("text") === "ERROR");
  assert(errorTitle >= 0, "The tool call's ERROR section must be visible");
  errorBox = nodes.slice(errorTitle).find(isErrorBox);
}
assert(errorBox, "The ERROR section must contain its scrollable error box");

const clearLimit = screenBottom - Number(navigationBarHeight);
assert(
  bottom(errorBox) <= clearLimit,
  `Error box ends at ${bottom(errorBox)}, below the navigation bar top ${clearLimit}`,
);
console.log(`PASS: the error box ends at ${bottom(errorBox)}, navigation bar starts at ${clearLimit}`);
