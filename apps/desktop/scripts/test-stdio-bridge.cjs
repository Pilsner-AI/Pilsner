const assert = require("node:assert/strict");
const { spawn } = require("node:child_process");
const { mkdtemp, rm, writeFile } = require("node:fs/promises");
const { tmpdir } = require("node:os");
const { join } = require("node:path");
const { test } = require("node:test");
const { startDesktopBridge } = require("../stdio-bridge.cjs");

const childCode = String.raw`
const assert = require("node:assert/strict");
const { basename } = require("node:path");
const { createInterface } = require("node:readline");
const mode = basename(__filename);
const [, , ...args] = process.argv;
const home = args[0] === "--home" ? args[1] : undefined;
const launchArgs = home === undefined ? args : args.slice(2);
assert.deepEqual(launchArgs, mode === "ipv6" ?
  ["daemon", "desktop-bridge", "--listen", "[::1]:0"] :
  ["daemon", "desktop-bridge"]);
const write = (frame) => process.stdout.write(JSON.stringify(frame) + "\n");
const target = mode === "ipv6" ? "[::1]:42" : "127.0.0.1:42";
const ready = {
  type:"ready",serverId:"fixture-server",
  listen:mode === "remote" ? "0.0.0.0:42" : mode === "zero" ? "127.0.0.1:0" : target,
  pid: mode === "ignored-eof" ? Number(basename(home)) : process.pid,
  started:false,
};
if (mode === "normal") {
  const line = JSON.stringify(ready);
  process.stdout.write(line.slice(0, 12));
  setTimeout(() => process.stdout.write(line.slice(12) + "\n"), 15);
} else {
  if (mode !== "start-timeout") write(ready);
}
process.stderr.write("fixture output that must never reach Electron\n");
const input = createInterface({ input: process.stdin });
const makeTicket = (id) => "pdt1_" + id.toString(16).padStart(64, "0");
if (mode === "ignored-eof") {
  process.on("SIGTERM", () => {});
  setInterval(() => {}, 1000);
}
input.on("line", (line) => {
  const message = JSON.parse(line);
  const id = message.id;
  assert.deepEqual(message,{type:"ticket",id});
  if (mode === "exit") process.exit(3);
  if (["moved", "remote-move", "identity-move"].includes(mode) && id === 1) {
    return write({ type: "endpoint", id, pid: 11,
      serverId: mode === "identity-move" ? "different" : ready.serverId,
      listen: mode === "remote-move" ? "192.0.2.1:43" : "127.0.0.1:43" });
  }
  if (mode === "timeout") return;
  if (mode === "big") return process.stdout.write("x".repeat(3000));
  if (mode === "malformed") return process.stdout.write("{}\n");
  if (mode === "wrong-id") return write({type:"ticket",id:id+1000,ticket:makeTicket(id)});
  if (mode === "extra-reply") {
    const frame = JSON.stringify({type:"ticket",id,ticket:makeTicket(id)});
    return process.stdout.write(frame+"\n"+frame+"\n");
  }
  if (mode === "wrong-token") return write({type:"ticket",id,ticket:"pdt1_"+"F".repeat(64)});
  if (mode === "error" && id === 1) return write({type:"error",id});
  const delay = mode === "normal" ? 16 - id : 0;
  setTimeout(() => write({type:"ticket",id,ticket:makeTicket(id)}), delay);
});
`;

test("stdio ticket bridge", { skip: process.platform === "win32" }, async (t) => {
  const profile = await mkdtemp(join(tmpdir(), "pilsner-desktop-bridge-"));
  try {
    async function fixture(mode) {
      const binary = join(profile, mode);
      await writeFile(binary, "#!/usr/bin/env node\n" + childCode, { mode: 0o700 });
      return binary;
    }

    await t.test("absolute argv, split ready frame, correlation, concurrency limit and clean close", async () => {
      const binary = await fixture("normal");
      const bridge = await startDesktopBridge({binary, home:join(profile, "home with spaces; literal")});
      try {
        assert.equal(bridge.serverId, "fixture-server");
        assert.equal(bridge.listen, "127.0.0.1:42");
        assert.equal(bridge.started, false);
        const jobs = Array.from({length:16}, () => bridge.ticket());
        await assert.rejects(bridge.ticket(), /busy/);
        assert.deepEqual(await Promise.all(jobs),
          jobs.map((_, i) => "pdt1_" + (i + 1).toString(16).padStart(64, "0")));
      } finally {
        await Promise.all([bridge.close(), bridge.close()]);
      }
      assert.throws(() => process.kill(bridge.pid, 0), {code:"ESRCH"});
      await assert.rejects(bridge.ticket(), /closed/);
    });

    await t.test("numeric loopback only, launch errors remain generic", async () => {
      const binary = await fixture("ipv6");
      const bridge = await startDesktopBridge({binary, listen:"[::1]:0"});
      try {
        assert.equal(bridge.listen, "[::1]:42");
      } finally {
        await bridge.close();
      }
      const invalid = ["localhost:80", "127.0.0.2:80", "0.0.0.0:80", "[::]:80", "127.0.0.1:65536", "127.0.0.1:80\n"];
      for (const listen of invalid) {
        await assert.rejects(startDesktopBridge({binary, listen}), /numeric loopback/);
      }
      await assert.rejects(startDesktopBridge({binary:"./relative"}), /absolute/);
      await assert.rejects(startDesktopBridge({binary,home:"./relative"}), /absolute/);
      await assert.rejects(startDesktopBridge({binary:join(profile,"missing")}), /could not start/);
      for (const mode of ["remote", "zero"]) {
        await assert.rejects(startDesktopBridge({binary:await fixture(mode)}), /invalid frame/);
      }
    });

    await t.test("startup deadline closes a silent child", async (t) => {
      const binary = await fixture("start-timeout");
      t.mock.timers.enable({ apis: ["setTimeout"] });
      const stopped = assert.rejects(startDesktopBridge({binary}), /start timed out/);
      t.mock.timers.tick(30_000);
      await stopped;
    });

    await t.test("a verified move invalidates all jobs targeting the old port", async () => {
      const changes = [];
      const bridge = await startDesktopBridge({
        binary: await fixture("moved"), onEndpoint: change => changes.push(change),
      });
      try {
        await Promise.all([assert.rejects(bridge.ticket(), /moved/), assert.rejects(bridge.ticket(), /moved/)]);
        assert.deepEqual(changes, [{
          previous: "127.0.0.1:42", listen: "127.0.0.1:43", serverId: "fixture-server",
        }]);
        assert.equal(bridge.listen, "127.0.0.1:43");
        assert.equal(bridge.pid, 11);
        assert.match(await bridge.ticket(), /^pdt1_[a-f0-9]{64}$/);
      } finally {
        await bridge.close();
      }
    });

    await t.test("a correlated error leaves the bridge available", async () => {
      const bridge = await startDesktopBridge({binary:await fixture("error")});
      try {
        await assert.rejects(bridge.ticket(), /could not issue/);
        assert.match(await bridge.ticket(), /^pdt1_[a-f0-9]{64}$/);
      } finally {
        await bridge.close();
      }
    });

    await t.test("malformed or unsolicited replies, exhaustion, exit and timeout close all pending tickets", async () => {
      const cases = [
        ["malformed",/invalid frame/],["wrong-id",/invalid frame/],
        ["remote-move",/invalid frame/],["identity-move",/invalid frame/],
        ["wrong-token",/invalid frame/],["extra-reply",/invalid frame/],["big",/too large/],
        ["exit",/closed|exited|input failed/],["timeout",/reply timed out/],
      ];
      for (const [mode,expected] of cases) {
        const bridge = await startDesktopBridge({binary:await fixture(mode)});
        try {
          await Promise.all([assert.rejects(bridge.ticket(),expected),assert.rejects(bridge.ticket(),expected)]);
          await assert.rejects(bridge.ticket(),expected);
        } finally {
          await bridge.close();
        }
      }
    });

    await t.test("close reaps a wedged helper and leaves the advertised daemon alone", async () => {
      const advertised = spawn(process.execPath, ["-e", "setInterval(()=>{},1000)"], {stdio:"ignore"});
      const done = new Promise((resolve) => advertised.once("close", resolve));
      try {
        const bridge = await startDesktopBridge({
          binary:await fixture("ignored-eof"),home:join(profile,String(advertised.pid)),
        });
        assert.equal(bridge.pid, advertised.pid);
        await bridge.close();
        assert.doesNotThrow(() => process.kill(advertised.pid, 0));
      } finally {
        advertised.kill("SIGKILL");
        await done;
      }
    });
  } finally {
    await rm(profile, {recursive:true,force:true});
  }
});
