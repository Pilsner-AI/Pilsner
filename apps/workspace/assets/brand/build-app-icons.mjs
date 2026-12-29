// Modified for Pilsner. Retains Paseo's platform masks and desktop icon encoders.
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright";

const brandDir = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(brandDir, "../..");
const master = (name) => readFileSync(path.join(brandDir, "pilsner", name), "utf8");
const icon = master("pilsner-icon.svg").trim();
const lockup = master("pilsner-logo-horizontal-duo.svg");
const darkLockup = master("pilsner-logo-horizontal-duo-dark.svg");
const mark = master("pilsner-mark-brown.svg");
const [, gold] = icon.match(/<rect[^>]*fill="([^"]+)"/);
const [, x, y, width, height] = icon.match(/<svg x="([^"]+)" y="([^"]+)" width="([^"]+)" height="([^"]+)"/);
const [, markViewBox] = mark.match(/viewBox="([^"]+)"/);
const [, brown, glass] = mark.match(/<path fill="([^"]+)" d="([^"]+)"/);
const [, markTransform] = lockup.match(/<path[^>]*transform="([^"]+)"/);
const [, wordmarkColor, wordmarkTransform, wordmark] = [...lockup.matchAll(/<path fill="([^"]+)" transform="([^"]+)" d="([^"]+)"/g)][1];
const [, darkWordmarkColor] = [...darkLockup.matchAll(/<path fill="([^"]+)"/g)][1];
const [, lockupViewBox] = lockup.match(/viewBox="([^"]+)"/);

const TILE = 100;
const TILE_RADIUS = (185 / 700) * TILE;
const CANVAS = 1024;
const MACOS_TILE = 824 / CANVAS;
const WINDOWS_LINUX_TILE = 928 / CANVAS;

// Apple's continuous corner. Each pair is a distance back along the incoming edge and a distance
// along the outgoing edge, in units of the corner radius.
const CORNER_SEGMENTS = [
  ["C", [1.08849296, 0], [0.86840694, 0], [0.66993427, 0.065496]],
  ["L", [0.63149399, 0.074911]],
  ["C", [0.37282392, 0.16905899], [0.16905899, 0.37282392], [0.074911, 0.63149399]],
  ["L", [0.065496, 0.66993427]],
  ["C", [0, 0.86840694], [0, 1.08849296], [0, 1.52866483]],
];
const CORNER_START = [1.52866483, 0];

function continuousSquarePath(inset) {
  const near = inset;
  const far = TILE - inset;
  const radius = TILE_RADIUS - inset;
  const corners = [
    { at: [far, near], incoming: [1, 0], outgoing: [0, 1] },
    { at: [far, far], incoming: [0, 1], outgoing: [-1, 0] },
    { at: [near, far], incoming: [-1, 0], outgoing: [0, -1] },
    { at: [near, near], incoming: [0, -1], outgoing: [1, 0] },
  ];
  const commands = corners.map(({ at, incoming, outgoing }, cornerIndex) => {
    const point = ([back, along]) =>
      [0, 1]
        .map((axis) => at[axis] - incoming[axis] * back * radius + outgoing[axis] * along * radius)
        .map((value) => Number(value.toFixed(2)))
        .join(" ");
    const segments = CORNER_SEGMENTS.map(
      ([command, ...points]) => `${command}${points.map(point).join(" ")}`,
    );
    return `${cornerIndex === 0 ? "M" : "L"}${point(CORNER_START)}${segments.join("")}`;
  });
  return `${commands.join("")}Z`;
}

const svg = (viewBox, content) =>
  `<svg xmlns="http://www.w3.org/2000/svg" viewBox="${viewBox}">${content}</svg>`;
const ink = (fill) => `<path fill="${fill}" d="${glass}"/>`;
const nestedMark = (left, top, w, h, fill) =>
  `<svg x="${left}" y="${top}" width="${w}" height="${h}" viewBox="${markViewBox}">${ink(fill)}</svg>`;
const markOnly = (size, fill) =>
  svg("0 0 100 100", nestedMark((100 - size) / 2, (100 - size) / 2, size, size, fill));

function roundedIcon({ tile = 1, blueprint = false, badge } = {}) {
  const size = TILE / tile;
  const origin = (TILE - size) / 2;
  const clip = `<path d="${continuousSquarePath(0)}"/>`;
  const grid = Array.from({ length: 7 }, (_, i) => {
    const at = (i + 1) * 12.5;
    return `M${at} 0V100M0 ${at}H100`;
  }).join("");
  const overlay = blueprint
    ? `<path d="${grid}" stroke="#FFFFFF" stroke-opacity=".3" stroke-width=".35" fill="none"/>`
    : "";
  const dot = badge
    ? `<circle cx="79" cy="79" r="11" fill="${badge}" stroke="${brown}" stroke-width="3"/>`
    : "";
  return svg(
    `${origin} ${origin} ${size} ${size}`,
    `<clipPath id="tile">${clip}</clipPath><g clip-path="url(#tile)"><rect width="100" height="100" fill="${blueprint ? "#027CFD" : gold}"/>${overlay}${nestedMark(x, y, width, height, blueprint ? "#FFFFFF" : brown)}${dot}</g>`,
  );
}

function rasterizer(page, source) {
  const cache = new Map();
  const draw = (size, mode) => {
    const key = `${size}:${mode}`;
    if (!cache.has(key)) {
      cache.set(key, page.evaluate(async ({ source, size, mode }) => {
        const image = new Image();
        image.src = `data:image/svg+xml,${encodeURIComponent(source.replace("<svg ", `<svg width="${size}" height="${size}" `))}`;
        await image.decode();
        const canvas = document.createElement("canvas");
        canvas.width = canvas.height = size;
        const ctx = canvas.getContext("2d", { alpha: mode !== "opaque" });
        ctx.drawImage(image, 0, 0, size, size);
        return mode === "rgba"
          ? Array.from(ctx.getImageData(0, 0, size, size).data)
          : canvas.toDataURL("image/png").split(",")[1];
      }, { source, size, mode }).then((data) =>
        typeof data === "string" ? Buffer.from(data, "base64") : Buffer.from(data),
      ));
    }
    return cache.get(key);
  };
  return { png: (size) => draw(size, "png"), opaquePng: (size) => draw(size, "opaque"), rgba: (size) => draw(size, "rgba") };
}

// ICO: a directory of PNG-encoded entries. A size byte of 0 means 256.
function encodeIco(entries) {
  const header = Buffer.alloc(6);
  header.writeUInt16LE(1, 2);
  header.writeUInt16LE(entries.length, 4);

  let offset = header.length + entries.length * 16;
  const directory = entries.map(({ size, png }) => {
    const entry = Buffer.alloc(16);
    entry.writeUInt8(size % 256, 0);
    entry.writeUInt8(size % 256, 1);
    entry.writeUInt16LE(1, 4);
    entry.writeUInt16LE(32, 6);
    entry.writeUInt32LE(png.length, 8);
    entry.writeUInt32LE(offset, 12);
    offset += png.length;
    return entry;
  });

  return Buffer.concat([header, ...directory, ...entries.map((entry) => entry.png)]);
}

function icnsElement(type, data) {
  const header = Buffer.alloc(8);
  header.write(type, 0, "latin1");
  header.writeUInt32BE(header.length + data.length, 4);
  return Buffer.concat([header, data]);
}

// The 16 and 32 pixel ICNS slots predate PNG: three run-length-encoded colour planes plus a
// separate 8-bit alpha mask. A control byte below 128 copies the next (byte + 1) values, so
// literal-only chunks are a valid encoding.
function icnsLegacyElements(colorType, maskType, rgba) {
  const pixels = rgba.length / 4;
  const chunks = [];
  for (let channel = 0; channel < 3; channel += 1) {
    for (let start = 0; start < pixels; start += 128) {
      const length = Math.min(128, pixels - start);
      const chunk = Buffer.alloc(length + 1);
      chunk[0] = length - 1;
      for (let index = 0; index < length; index += 1) {
        chunk[index + 1] = rgba[(start + index) * 4 + channel];
      }
      chunks.push(chunk);
    }
  }
  const mask = Buffer.alloc(pixels);
  for (let index = 0; index < pixels; index += 1) {
    mask[index] = rgba[index * 4 + 3];
  }
  return [icnsElement(colorType, Buffer.concat(chunks)), icnsElement(maskType, mask)];
}

async function encodeIcns(icon) {
  const pngSlots = [
    ["ic07", 128],
    ["ic08", 256],
    ["ic09", 512],
    ["ic10", 1024],
    ["ic11", 32],
    ["ic12", 64],
    ["ic13", 256],
    ["ic14", 512],
  ];
  const elements = [
    ...icnsLegacyElements("is32", "s8mk", await icon.rgba(16)),
    ...icnsLegacyElements("il32", "l8mk", await icon.rgba(32)),
  ];
  for (const [type, size] of pngSlots) {
    elements.push(icnsElement(type, await icon.png(size)));
  }
  const body = Buffer.concat(elements);
  const header = Buffer.alloc(8);
  header.write("icns", 0, "latin1");
  header.writeUInt32BE(header.length + body.length, 4);
  return Buffer.concat([header, body]);
}

function write(file, data) {
  const target = path.join(repoRoot, file);
  mkdirSync(path.dirname(target), { recursive: true });
  writeFileSync(target, data);
}

function writeComposer(target, squares) {
  const srgb = (hex) => {
    const rgb = hex.slice(1).match(/../g).map((channel) => (parseInt(channel, 16) / 255).toFixed(5));
    return `srgb:${rgb.join(",")},1.00000`;
  };
  // Keep the glass and its bubble cutouts on the same mask in every appearance.
  const appearance = (light, dark, tinted) => [
    { value: { solid: srgb(light) } },
    { appearance: "dark", value: { "linear-gradient": dark.map(srgb) } },
    { appearance: "tinted", value: { solid: tinted } },
  ];
  const layer = "pilsner-glass.svg";
  const document = {
    "fill-specializations": appearance(gold, ["#412A19", "#20140D"], "gray:0.08000,1.00000"),
    groups: [{
      layers: [{
        "image-name": layer,
        name: "Pilsner glass",
        glass: false,
        "fill-specializations": appearance(brown, ["#FFDA75", gold], "gray:1.00000,1.00000"),
      }],
      shadow: { kind: "neutral", opacity: 0.16 },
      translucency: { enabled: false, value: 0.5 },
    }],
    "supported-platforms": { squares },
  };
  write(`${target}/icon.json`, `${JSON.stringify(document, null, 2)}
`);
  // Flatten the nested SVG viewport for Icon Composer.
  const [vx, vy, vw, vh] = markViewBox.split(" ").map(Number);
  const scale = Number(height) / vh;
  const tx = Number(x) + (Number(width) - vw * scale) / 2 - vx * scale;
  const ty = Number(y) - vy * scale;
  const composerMark = `<path fill="${brown}" transform="translate(${tx} ${ty}) scale(${scale})" d="${glass}"/>`;
  write(
    `${target}/Assets/${layer}`,
    `${svg("0 0 100 100", composerMark).replace("<svg ", `<svg width="${CANVAS}" height="${CANVAS}" `)}\n`,
  );
}

function writeAppLogoData() {
  const [minX, , width, height] = lockupViewBox.split(" ").map(Number);
  const [translateX, , scale] = markTransform.match(/-?[\d.]+/g).map(Number);
  const markMinX = Number(markViewBox.split(" ")[0]);
  const data = {
    GLASS_PATH: glass,
    GLASS_VIEW_BOX: markViewBox,
    GLASS_TRANSFORM: markTransform,
    WORDMARK_PATH: wordmark,
    WORDMARK_TRANSFORM: wordmarkTransform,
    BRAND_GOLD: gold,
    BRAND_BROWN: wordmarkColor,
    BRAND_DARK_WORDMARK: darkWordmarkColor,
    LOCKUP_VIEW_BOX: lockupViewBox,
    LOCKUP_WIDTH: width,
    LOCKUP_HEIGHT: height,
    LOCKUP_INK_LEFT_INSET: Number((translateX + markMinX * scale - minX).toFixed(3)),
  };
  write(
    "packages/app/src/components/icons/pilsner-brand.generated.ts",
    "// Generated by assets/brand/build-app-icons.mjs from the approved Pilsner SVG masters.\n" +
      Object.entries(data).map(([name, value]) => `export const ${name} = ${JSON.stringify(value)};`).join("\n") +
      "\n",
  );
}

async function buildDesktopIcons(render) {
  const assets = "packages/desktop/assets";
  const production = render(roundedIcon({ tile: WINDOWS_LINUX_TILE }));
  for (const [file, size] of [["icon.png", 512], ["32x32.png", 32], ["64x64.png", 64], ["128x128.png", 128], ["128x128@2x.png", 256]]) {
    write(`${assets}/${file}`, await production.png(size));
  }
  const entries = [];
  for (const size of [32, 16, 24, 48, 64, 256]) {
    entries.push({ size, png: await production.png(size) });
  }
  write(`${assets}/icon.ico`, encodeIco(entries));
  write(`${assets}/icon.icns`, await encodeIcns(render(roundedIcon({ tile: MACOS_TILE }))));
  write(`${assets}/icon-dev.png`, await render(roundedIcon({ tile: MACOS_TILE, blueprint: true })).png(CANVAS));
  writeComposer(`${assets}/icon.icon`, ["macOS"]);
}

async function buildAppIcons(render) {
  const assets = "packages/app/assets/images";
  const pub = "packages/app/public";
  const square = render(icon);
  const rounded = render(roundedIcon());
  // The 52% mark fits inside the 66dp core of a 108dp Android adaptive icon.
  const foreground = render(markOnly(52, brown));
  const monochrome = render(markOnly(52, "#FFFFFF"));
  const notification = render(markOnly(75, "#FFFFFF"));
  writeComposer(`${assets}/Pilsner.icon`, "shared");
  write(`${assets}/icon.png`, await square.opaquePng(CANVAS));
  write(`${assets}/android-icon-foreground.png`, await foreground.png(CANVAS));
  write(`${assets}/android-icon-monochrome.png`, await monochrome.png(CANVAS));
  write(`${assets}/notification-icon.png`, await notification.png(512));
  write(`${assets}/splash-icon.png`, await rounded.png(512));
  write(`${pub}/apple-touch-icon.png`, await square.opaquePng(180));
  for (const size of [192, 512]) {
    write(`${pub}/pwa-icon-${size}.png`, await rounded.png(size));
    write(`${pub}/pwa-icon-maskable-${size}.png`, await square.opaquePng(size));
  }
  write(`${assets}/favicon.png`, await rounded.png(64));
  for (const [status, badge] of [["", undefined], ["-running", "#69DF9A"], ["-attention", "#FC785E"]]) {
    const source = roundedIcon({ badge });
    const png = await render(source).png(64);
    for (const scheme of ["light", "dark"]) {
      write(`${assets}/favicon-${scheme}${status}.svg`, `${source}
`);
      write(`${assets}/favicon-${scheme}${status}.png`, png);
    }
  }
}

if (process.argv.includes("--apple-only")) {
  writeComposer("packages/app/assets/images/Pilsner.icon", "shared");
  writeComposer("packages/desktop/assets/icon.icon", ["macOS"]);
  process.exit(0);
}

const browser = await chromium.launch({
  executablePath: process.env.PILSNER_BRAND_CHROMIUM || undefined,
  args: ["--force-color-profile=srgb"],
});
try {
  const page = await browser.newPage();
  await page.context().setOffline(true);
  const render = (source) => rasterizer(page, source);
  await buildDesktopIcons(render);
  await buildAppIcons(render);
  writeAppLogoData();
} finally {
  await browser.close();
}
