// Record a sidebar toast through timeout on the 2560×1600 Android tablet.
// Pass a vertical sample line through the card's plain interior, away from text,
// icons, and Android's clipboard preview, plus the visible-to-dismissed interval:
// node .../toast-dismissal.mjs recording.mp4 sample-x start-seconds end-seconds
// Set PILSNER_VIDEO_DECODER=gstreamer when FFmpeg is unavailable.
// This checks actual native frames; a browser layout test misses this regression.
import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";

const [, , recording, sampleX, start, end] = process.argv;
assert(recording && sampleX && start && end, "Pass recording, sample x, start and end seconds");
const lineX = Number(sampleX);
const startTime = Number(start);
const endTime = Number(end);
assert(Number.isSafeInteger(lineX) && lineX >= 0, "Sample x must be a nonnegative integer");
assert(Number.isFinite(startTime) && Number.isFinite(endTime) && endTime > startTime, "Invalid frame interval");

function selectFrames(times) {
  const selected = times
    .map((time, index) => ({ time, index }))
    .filter(({ time }) => time >= startTime && time <= endTime);
  assert(selected.length > 2, "Capture at least three frames in the supplied interval");
  return selected;
}

function decodeFfmpeg() {
  const stride = 2;
  const { frames } = JSON.parse(
    execFileSync(
      "ffprobe",
      [
        "-v",
        "error",
        "-select_streams",
        "v",
        "-show_entries",
        "frame=best_effort_timestamp_time",
        "-of",
        "json",
        recording,
      ],
      { encoding: "utf8" },
    ),
  );
  const selectedFrames = selectFrames(frames.map((frame) => Number(frame.best_effort_timestamp_time)));
  const firstFrame = selectedFrames[0].index;
  const endFrame = selectedFrames.at(-1).index + 1;
  const bytesPerFrame = stride * 400;
  // Bound both output and buffer to the requested frames, even for a long recording.
  const pixels = execFileSync(
    "ffmpeg",
    [
      "-v",
      "fatal",
      "-i",
      recording,
      "-vf",
      `trim=start_frame=${firstFrame}:end_frame=${endFrame},crop=2:400:${lineX}:1100,format=gray`,
      "-fps_mode",
      "passthrough",
      "-f",
      "rawvideo",
      "-",
    ],
    { maxBuffer: selectedFrames.length * bytesPerFrame + 1024 },
  );
  return { pixels, selectedFrames, stride };
}

function decodeGstreamer() {
  const metadata = execFileSync("gst-discoverer-1.0", ["-v", recording], { encoding: "utf8" });
  const width = Number(metadata.match(/^\s*Width: (\d+)/m)?.[1]);
  const height = Number(metadata.match(/^\s*Height: (\d+)/m)?.[1]);
  const stride = 4;
  assert(width >= lineX + stride && height >= 1500, "Sample is outside the recording");
  const result = spawnSync("gst-launch-1.0", [
    "-q", "filesrc", `location=${recording}`, "!", "qtdemux", "!", "h264parse", "!",
    "avdec_h264", "!", "videoconvert", "!", "video/x-raw,format=GRAY8", "!",
    "videocrop", `left=${lineX}`, `right=${width - lineX - stride}`,
    "top=1100", `bottom=${height - 1500}`, "!", "identity", "silent=false", "!", "fdsink", "fd=1",
  ], {
    env: { ...process.env, GST_DEBUG: "identity:7", GST_DEBUG_NO_COLOR: "1" },
    maxBuffer: 32 * 1024 * 1024,
  });
  assert.equal(result.status, 0, "GStreamer could not decode the recording");
  const times = Array.from(result.stderr.toString().matchAll(/ chain .*?pts: ([0-9:.]+),/g), ([, timestamp]) => {
    const [hours, minutes, seconds] = timestamp.split(":").map(Number);
    return hours * 3600 + minutes * 60 + seconds;
  });
  const frameSize = stride * 400;
  assert.equal(result.stdout.length, times.length * frameSize, "Every decoded frame needs a timestamp");
  const selectedFrames = selectFrames(times);
  const pixels = result.stdout.subarray(selectedFrames[0].index * frameSize, (selectedFrames.at(-1).index + 1) * frameSize);
  return { pixels, selectedFrames, stride };
}

const { pixels, selectedFrames, stride } = process.env.PILSNER_VIDEO_DECODER === "gstreamer"
  ? decodeGstreamer()
  : decodeFfmpeg();
const bytesPerFrame = stride * 400;
assert.equal(pixels.length, selectedFrames.length * bytesPerFrame, "Every selected frame must be decoded");

const positions = [];
let disappeared = false;
for (const [index, { time }] of selectedFrames.entries()) {
  const column = pixels.subarray(index * bytesPerFrame, (index + 1) * bytesPerFrame);
  const runs = [];
  let run = [];
  for (let y = 0; y < 400; y++) {
    if (column[y * stride] > 250) run.push(y);
    else {
      if (run.length > 40) runs.push(run);
      run = [];
    }
  }
  if (run.length > 40) runs.push(run);
  runs.sort((a, b) => b.length - a.length);
  if (runs.length) {
    const card = runs[0];
    positions.push({ time, centre: 1100 + (card[0] + card.at(-1)) / 2 });
  } else if (positions.length) disappeared = true;
}
assert(positions.length > 2, "Capture at least three visible card frames");
assert(disappeared, "Recording must include the card disappearing");
const centres = positions.map(({ centre }) => centre);
const shift = Math.max(...centres) - Math.min(...centres);
console.log(JSON.stringify({ positions, maximumShiftPixels: shift }, null, 2));
assert(shift <= 2, `Toast moved ${shift}px during dismissal`);
