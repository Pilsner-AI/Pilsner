import { execFileSync, spawnSync } from "node:child_process";
import process from "node:process";

const [, , videoPath, toleranceArg = "4", navBarHeightArg = "0"] = process.argv;
const useGstreamer = process.env.PILSNER_VIDEO_DECODER === "gstreamer";

if (!videoPath) {
  throw new Error(
    "Usage: node assert-sheet-footer-keyboard.mjs <screenrecord.mp4> [pixel-tolerance] [nav-bar-height-px]",
  );
}

const tolerance = Number(toleranceArg);
if (!Number.isFinite(tolerance) || tolerance < 0) {
  throw new Error(`Invalid pixel tolerance: ${toleranceArg}`);
}

const navBarHeight = Number(navBarHeightArg);
if (!Number.isFinite(navBarHeight) || navBarHeight < 0) {
  throw new Error(`Invalid navigation bar height: ${navBarHeightArg}`);
}

function probeDimensions(filePath) {
  if (useGstreamer) {
    const metadata = execFileSync("gst-discoverer-1.0", ["-v", filePath], { encoding: "utf8" });
    const width = Number(metadata.match(/^\s*Width: (\d+)/m)?.[1]);
    const height = Number(metadata.match(/^\s*Height: (\d+)/m)?.[1]);
    if (!width || !height) throw new Error("Unable to read GStreamer video dimensions");
    return { width, height };
  }
  const output = execFileSync(
    "ffprobe",
    [
      "-v",
      "error",
      "-select_streams",
      "v:0",
      "-show_entries",
      "stream=width,height",
      "-of",
      "csv=s=x:p=0",
      filePath,
    ],
    { encoding: "utf8" },
  ).trim();
  const [width, height] = output.split("x").map(Number);
  if (!width || !height) {
    throw new Error(`Unable to read video dimensions for ${filePath}: ${output}`);
  }
  return { width, height };
}

function measureButtonBottomPerFrame(filePath, width, height) {
  const centerX = Math.floor(width / 2);
  // Decode a narrow center strip to bound memory. GStreamer's RGB rows are
  // padded to four-byte alignment, so use four pixels and sample the first.
  const result = useGstreamer ? spawnSync(
    "gst-launch-1.0",
    [
      "-q", "filesrc", `location=${filePath}`, "!", "qtdemux", "!", "h264parse",
      "!", "avdec_h264", "!", "videoconvert", "!", "video/x-raw,format=RGB", "!",
      "videocrop", `left=${centerX}`, `right=${width - centerX - 4}`, "!",
      "identity", "silent=false", "!", "fdsink", "fd=1",
    ],
    {
      maxBuffer: 64 * 1024 * 1024,
      env: {
        ...process.env,
        GST_DEBUG: "identity:7",
        GST_DEBUG_NO_COLOR: "1",
      },
    },
  ) : spawnSync(
    "ffmpeg",
    [
      "-v",
      "error",
      "-i",
      filePath,
      "-vf",
      `format=rgb24,crop=1:${height}:${centerX}:0`,
      "-vsync",
      "0",
      "-f",
      "rawvideo",
      "-pix_fmt",
      "rgb24",
      "-",
    ],
    { maxBuffer: 64 * 1024 * 1024 },
  );
  if (result.status !== 0) {
    throw new Error(`video decoder failed (${result.status}): ${result.error ?? result.stderr?.toString("utf8") ?? ""}`);
  }

  const buffer = result.stdout;
  const pixelStride = useGstreamer ? 12 : 3;
  const frameSize = height * pixelStride;
  if (buffer.length % frameSize !== 0) throw new Error("Decoder returned a partial frame");
  const frameCount = Math.floor(buffer.length / frameSize);
  // Restrict vertical scan below the search field so its green focus ring is excluded.
  const scanTop = Math.floor(height * 0.42);
  const bottoms = [];

  for (let frame = 0; frame < frameCount; frame += 1) {
    const frameOffset = frame * frameSize;
    let maxY = null;
    for (let y = scanTop; y < height; y += 1) {
      const offset = frameOffset + y * pixelStride;
      const r = buffer[offset];
      const g = buffer[offset + 1];
      const b = buffer[offset + 2];
      // Matches the green primary "Open project" button (both enabled and disabled states).
      if (g > 50 && g > r + 15 && g > b + 10) {
        maxY = y;
      }
    }
    bottoms.push(maxY);
  }
  // Android screenrecord can omit repeated frames during settled periods.
  // Use each decoded buffer's duration rather than imposing a fixed frame rate.
  const durations = useGstreamer
    ? Array.from(
        result.stderr.toString("utf8").matchAll(/ chain .*?duration: (none|[0-9:.]+),/g),
        ([, duration]) => {
          if (duration === "none") return 0;
          const [hours, minutes, seconds] = duration.split(":").map(Number);
          return hours * 3600 + minutes * 60 + seconds;
        },
      )
    : null;
  if (durations && durations.length !== frameCount) {
    throw new Error("GStreamer did not report a duration for each frame");
  }
  return { bottoms, durations };
}

function findSettledValue(values, durations) {
  let runValue = null;
  let runLength = 0;
  let runDuration = 0;
  for (const [frame, value] of values.entries()) {
    if (value === null || runValue === null || Math.abs(value - runValue) > 2) {
      runValue = value;
      runLength = 0;
      runDuration = 0;
    }
    if (value !== null) {
      runLength += 1;
      runDuration += durations?.[frame] ?? 0;
      if (durations ? runDuration >= 0.5 : runLength >= 15) return runValue;
    }
  }
  return null;
}

const { width, height } = probeDimensions(videoPath);
const { bottoms, durations } = measureButtonBottomPerFrame(videoPath, width, height);
const visibleFrames = bottoms
  .map((bottom, frame) => ({ frame, bottom }))
  .filter((entry) => entry.bottom !== null);

if (visibleFrames.length < 10) {
  throw new Error(
    `Expected at least 10 frames with the Open project footer button visible, found ${visibleFrames.length}`,
  );
}

// Identify settled resting (keyboard closed, lower on screen) and open (keyboard shown, higher on
// screen) positions by finding stable runs separated by at least 200px of keyboard height.
const minBottom = Math.min(...visibleFrames.map((entry) => entry.bottom));
const maxBottom = Math.max(...visibleFrames.map((entry) => entry.bottom));
const midpoint = (minBottom + maxBottom) / 2;

const closedSettled = findSettledValue(
  bottoms.map((y) => (y !== null && y > midpoint ? y : null)),
  durations,
);
const openSettled = findSettledValue(
  bottoms.map((y) => (y !== null && y < midpoint ? y : null)),
  durations,
);

if (closedSettled === null || openSettled === null || closedSettled - openSettled < 200) {
  throw new Error(
    `Recording did not capture settled keyboard-closed (${closedSettled}) and keyboard-open (${openSettled}) states`,
  );
}

const maxAllowedBottom =
  navBarHeight > 0
    ? Math.min(closedSettled + tolerance, height - navBarHeight)
    : closedSettled + tolerance;
const belowNavViolations = visibleFrames.filter((entry) => entry.bottom > maxAllowedBottom);
const overshootViolations = visibleFrames.filter((entry) => entry.bottom < openSettled - tolerance);

if (belowNavViolations.length > 0 || overshootViolations.length > 0) {
  const summary = [
    `Sheet footer keyboard transition jank detected in ${videoPath}:`,
    `  settled closed bottom=${closedSettled}px (gap=${height - closedSettled}px), settled open bottom=${openSettled}px (gap=${height - openSettled}px), maxAllowedBottom=${maxAllowedBottom}px`,
  ];
  if (belowNavViolations.length > 0) {
    const worst = Math.max(...belowNavViolations.map((entry) => entry.bottom));
    summary.push(
      `  dropped below safe-area clearance on ${belowNavViolations.length} frames (first=f${belowNavViolations[0].frame}, last=f${belowNavViolations.at(-1).frame}, worst bottom=${worst}px, excess=+${worst - maxAllowedBottom}px)`,
    );
  }
  if (overshootViolations.length > 0) {
    const worst = Math.min(...overshootViolations.map((entry) => entry.bottom));
    summary.push(
      `  overshot above open keyboard position on ${overshootViolations.length} frames (first=f${overshootViolations[0].frame}, worst bottom=${worst}px, overshoot=-${openSettled - worst}px)`,
    );
  }
  throw new Error(summary.join("\n"));
}

process.stdout.write(
  `Sheet footer stayed within bounds across ${bottoms.length} frames (${visibleFrames.length} visible): closed=${closedSettled}px, open=${openSettled}px, maxAllowed=${maxAllowedBottom}px, 0 nav-bar overlap frames, 0 overshoot frames\n`,
);
