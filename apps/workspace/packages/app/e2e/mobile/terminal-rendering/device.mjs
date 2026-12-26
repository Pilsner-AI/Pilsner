import { execFileSync } from "node:child_process";
import { androidEmulator } from "../android-emulator.mjs";

// Use the SDK on the standalone release-mode emulator; other targets use agent-device.
export function terminalDevice({ platform, appId, env, session }) {
  const device = platform === "android" && androidEmulator(env.ANDROID_SERIAL, appId);
  if (!device) {
    return (...args) => execFileSync("agent-device", [...args, "--session", session], {
      env, encoding: "utf8", timeout: 120_000,
    });
  }
  return (command, ...args) => {
    switch (command) {
      case "open":
        if (args.includes("--relaunch")) return device.relaunch(args.find((s) => s.startsWith("pilsner://")));
        return device.focused();
      case "snapshot":
        return JSON.stringify({ data: device.snapshot() });
      case "type":
        return device.type(args[0]);
      case "press":
        return device.tap(Number(args[0]), Number(args[1]));
      case "screenshot":
        return device.screenshot(args[0]);
      case "longpress": {
        const [x, y, ms] = args.map(Number);
        return device.swipe(x, y, x, y, ms);
      }
      case "gesture": {
        if (args[0] !== "pan") throw new Error("Unknown terminal gesture");
        const [x, y, dx, dy, ms] = args.slice(1).map(Number);
        return device.swipe(x, y, x + dx, y + dy, ms);
      }
      default:
        throw new Error("Unknown terminal action: " + command);
    }
  };
}
