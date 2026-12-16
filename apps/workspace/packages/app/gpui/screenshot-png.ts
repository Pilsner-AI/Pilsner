import { createRequire } from "node:module";

export type ScreenshotPixels = {
  data: Buffer;
  width: number;
  height: number;
  channels: 4;
};

const require = createRequire(import.meta.url);

export function loadScreenshotPng(): {
  sync: { read(bytes: Buffer): Omit<ScreenshotPixels, "channels"> };
} {
  try {
    return require("pngjs").PNG;
  } catch (cause) {
    throw new Error(
      "GPUI screenshot tests require pngjs. Install the workspace dependencies before running them.",
      { cause },
    );
  }
}

export function decodeScreenshotPng(bytes: Buffer): ScreenshotPixels {
  const { data, width, height } = loadScreenshotPng().sync.read(bytes);
  return { data, width, height, channels: 4 };
}
