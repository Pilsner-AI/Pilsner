import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { setTimeout as sleep } from "node:timers/promises";
import { fileURLToPath } from "node:url";

function fixture(name) {
  const value = process.env["PILSNER_COMPOSER_KEYBOARD_" + name];
  if (!value) throw new Error("Missing disposable fixture " + name);
  return value;
}

const udid = fixture("UDID");
const session = fixture("SESSION");
const state = process.env.AGENT_DEVICE_STATE_DIR;
const port = fixture("FIXTURE_PORT");
if (!state || !/^[a-f\d-]{36}$/i.test(udid) || !/^\d{1,5}$/.test(port) || Number(port) === 6767) {
  throw new Error("Expected the isolated simulator and loopback host");
}
const password = readFileSync(fixture("PASSWORD_FILE"), "utf8").trim();
if (!/^[a-f\d]{40}$/.test(password)) throw new Error("Invalid disposable fixture password");

function ad(command, ...args) {
  try {
    return execFileSync("agent-device", [command, "--session", session, ...args], {
      encoding: "utf8", timeout: 210_000, stdio: ["ignore", "pipe", "pipe"],
    });
  } catch {
    // Do not propagate execFileSync's argv or stderr: the fill call has the
    // disposable password, and the private registration trace is not evidence.
    throw new Error("Simulator registration failed at agent-device " + command);
  }
}

ad("open", "app.pilsner.mobile.debug", "--platform", "ios", "--udid", udid, "--timeout", "180000");
ad("wait", 'id="welcome-direct-connection"', "90000");
ad("press", 'id="welcome-direct-connection"');
ad("wait", 'id="direct-host-input"', "30000");
ad("fill", 'id="direct-host-input"', "127.0.0.1");
ad("fill", 'id="direct-port-input"', port);
ad("fill", 'id="direct-password-input"', password);
ad("press", 'id="direct-host-submit"');
const deadline = Date.now() + 60_000;
for (;;) {
  const snap = JSON.parse(ad("snapshot", "--raw", "--json"));
  const atRegistration = snap.data.nodes.some((node) =>
    ["welcome-direct-connection", "direct-host-input", "direct-host-refusal"].includes(node.identifier),
  );
  if (!atRegistration && snap.data.nodes.some((node) => node.type === "Application")) break;
  if (Date.now() >= deadline) throw new Error("The app did not finish loopback registration");
  await sleep(500);
}
process.stdout.write("PASS: registered the disposable password-authenticated loopback host\n");

const journey = fileURLToPath(new URL(
  "../../apps/workspace/packages/app/e2e/mobile/composer-keyboard/ios.mjs", import.meta.url,
));
execFileSync(process.execPath, [journey], {
  stdio: ["ignore", "inherit", "inherit"], env: {
    ...process.env, PILSNER_COMPOSER_KEYBOARD_SCENARIO: "all",
  },
});
