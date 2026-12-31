import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { PNG } from "pngjs";
import { prepareZXingModule, readBarcodes } from "zxing-wasm/reader";

export async function measureInvitation(path, rect, viewport) {
  const screenshotBytes = readFileSync(path);
  const screen = PNG.sync.read(screenshotBytes);
  // Android reports screen pixels. XCTest reports points; use the actual screenshot scale.
  const scale = viewport ? screen.width / viewport.width : 1;
  assert(Number.isFinite(scale) && scale >= 1 && scale <= 4, "Unsupported screenshot scale");
  if (viewport) {
    assert(viewport.x === 0 && viewport.y === 0 && Math.abs(screen.height - viewport.height * scale) <= 1,
      "Expected the full-screen application viewport");
  }
  const tile = Object.fromEntries(["x", "y", "width", "height"].map((key) => [key, Math.round(rect[key] * scale)]));
  const { x, y, width, height } = tile;
  assert(width >= 240 && Math.abs(width - height) <= 2, "The native QR tile must be a visible square");
  assert(x >= 0 && y >= 0 && x + width <= screen.width && y + height <= screen.height,
    "The QR tile must be entirely visible");

  // Decode the whole screen to measure the rendered code independently of layout metadata.
  prepareZXingModule({
    overrides: {
      wasmBinary: readFileSync(new URL(import.meta.resolve("zxing-wasm/reader/zxing_reader.wasm"))),
    },
  });
  const results = await readBarcodes(screenshotBytes, { formats: ["QRCode"], tryRotate: false });
  const invitations = results.filter((item) => item.isValid && item.text.startsWith("pilsner-invite-v1."));
  assert.equal(invitations.length, 1, "The screenshot must contain one readable Pilsner invitation");
  const corners = Object.values(invitations[0].position);
  const left = Math.min(...corners.map((point) => point.x)) - x;
  const right = x + width - Math.max(...corners.map((point) => point.x));
  const top = Math.min(...corners.map((point) => point.y)) - y;
  const bottom = y + height - Math.max(...corners.map((point) => point.y));
  const margins = { left, right, top, bottom };
  assert(Object.values(margins).every((value) => value >= 8), "The code must have a visible margin on every side");
  assert(Math.abs(left - right) <= 4 && Math.abs(top - bottom) <= 4, "The code must be centered in the tile");

  return { screen: { width: screen.width, height: screen.height }, tile, margins };
}
