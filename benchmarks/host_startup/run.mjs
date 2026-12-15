import assert from "node:assert/strict";
import { spawn, execFileSync } from "node:child_process";
import { createHash, randomUUID } from "node:crypto";
import {
  appendFileSync,
  createReadStream,
  closeSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  openSync,
  readFileSync,
  readdirSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { networkInterfaces, release, tmpdir, totalmem } from "node:os";
import { join, resolve } from "node:path";
import { setTimeout as delay } from "node:timers/promises";

const [binaryArg, fixturesArg, revision, samplesArg, outputArg] =
  process.argv.slice(2);
const samples = Number(samplesArg);
assert.ok(
  binaryArg &&
    fixturesArg &&
    /^[0-9a-f]{40}$/.test(revision ?? "") &&
    Number.isInteger(samples) &&
    samples >= 1 &&
    samples <= 100 &&
    outputArg,
  "usage: node benchmarks/host_startup/run.mjs BINARY FIXTURES RUST_COMMIT SAMPLES OUTPUT_JSON",
);
assert.equal(process.platform, "linux");
assert.equal(process.env.PILSNER_OFFLINE, "1");
assert.equal(process.env.PILSNER_BUILD_SLOT?.length > 0, true);
assert.deepEqual(
  Object.keys(networkInterfaces()),
  ["lo"],
  "Needs a private loopback-only network",
);
const binary = resolve(binaryArg);
const fixtures = resolve(fixturesArg);
const output = resolve(outputArg);
const checkpoint = output + ".samples.jsonl";
const failures = output + ".failures.jsonl";
for (const path of [output, checkpoint, failures]) {
  assert.ok(!existsSync(path), "Choose a new output path: " + path);
}
const startupTimeoutMs = 60_000;
const teardownTimeoutMs = 10_000;
const pins = {
  "0.20.1": "ccec0727196aa4790a681349656ac01bdd51100e",
  "0.21.3": "78ce8ef31e010c3aaa8045b946b644d2a57e6db1",
};
const file = (path) => readFileSync(path, "utf8");
const json = (path) => JSON.parse(file(path));
async function sha256(path) {
  const hash = createHash("sha256");
  for await (const bytes of createReadStream(path)) hash.update(bytes);
  return hash.digest("hex");
}
const rust = {
  product: "pilsner",
  executable: binary,
  revision,
  executableSha256: await sha256(binary),
  version: execFileSync(binary, ["--version"], {
    encoding: "utf8",
    timeout: 5000,
  }).trim(),
};
const products = [rust];
for (const [version, commit] of Object.entries(pins)) {
  const root = join(fixtures, version);
  assert.equal(json(join(root, "package.json")).version, version);
  assert.ok(existsSync(join(root, "node_modules/tsx")));
  const entry = join(root, "packages/server/src/server/daemon-worker.ts");
  products.push({
    product: `paseo-${version}`,
    version,
    revision: commit,
    root,
    entry,
    sourceEntrySha256: await sha256(entry),
    lockSha256: await sha256(join(root, "package-lock.json")),
  });
}

function initialize(root) {
  const dirs = Object.fromEntries(
    ["home", "profile", "tmp", "bin"].map((name) => [name, join(root, name)]),
  );
  for (const dir of Object.values(dirs)) mkdirSync(dir, { mode: 0o700 });
  for (const child of ["config", "data", "state", "cache", "runtime"]) {
    mkdirSync(join(dirs.profile, child), { mode: 0o700 });
  }
  const env = {
    PATH: dirs.bin,
    HOME: dirs.profile,
    TMPDIR: dirs.tmp,
    USER: "pilsner-bench",
    LOGNAME: "pilsner-bench",
    SHELL: "/bin/sh",
    TZ: "UTC",
    LC_ALL: "C",
    XDG_CONFIG_HOME: join(dirs.profile, "config"),
    XDG_DATA_HOME: join(dirs.profile, "data"),
    XDG_STATE_HOME: join(dirs.profile, "state"),
    XDG_CACHE_HOME: join(dirs.profile, "cache"),
    XDG_RUNTIME_DIR: join(dirs.profile, "runtime"),
    GIT_CONFIG_GLOBAL: "/dev/null",
    GIT_CONFIG_NOSYSTEM: "1",
    PASEO_HOME: dirs.home,
    PILSNER_HOME: dirs.home,
    PASEO_LISTEN: "127.0.0.1:0",
    PASEO_RELAY_ENABLED: "false",
    DO_NOT_TRACK: "1",
    NO_TELEMETRY: "1",
  };
  return { ...dirs, env };
}

function sessionProcesses(pid) {
  const members = [];
  for (const entry of readdirSync("/proc")) {
    if (!/^\d+$/.test(entry)) continue;
    try {
      const stat = file(`/proc/${entry}/stat`);
      const fields = stat
        .slice(stat.lastIndexOf(")") + 2)
        .trim()
        .split(/\s+/);
      if (Number(fields[3]) === pid && fields[0] !== "Z") {
        members.push({
          pid: Number(entry),
          name: stat.slice(stat.indexOf("(") + 1, stat.lastIndexOf(")")),
          startTicks: fields[19],
        });
      }
    } catch (error) {
      if (!["ENOENT", "ESRCH"].includes(error.code)) throw error;
    }
  }
  return members.sort((a, b) => a.pid - b.pid);
}

function memory(pid) {
  const processes = sessionProcesses(pid).map((member) => {
    const stats = file(`/proc/${member.pid}/smaps_rollup`);
    const value = (label) => {
      const match = stats.match(new RegExp(`^${label}:\\s+(\\d+) kB$`, "m"));
      assert.ok(match, `Missing ${label} from smaps_rollup`);
      return Number(match[1]);
    };
    return { ...member, rssKiB: value("Rss"), pssKiB: value("Pss") };
  });
  assert.ok(
    processes.some((member) => member.pid === pid),
    "Fixture daemon missing at memory sample",
  );
  return {
    processes,
    rssKiB: processes.reduce((sum, row) => sum + row.rssKiB, 0),
    pssKiB: processes.reduce((sum, row) => sum + row.pssKiB, 0),
  };
}

function authenticate(port, token, clientId) {
  return new Promise((resolve, reject) => {
    const ws = new WebSocket(`ws://127.0.0.1:${port}/ws`);
    let done = false;
    const finish = (error, id) => {
      if (done) return;
      done = true;
      clearTimeout(timer);
      ws.close();
      if (error) reject(error);
      else resolve(id);
    };
    const timer = setTimeout(
      () => finish(new Error("Authentication timed out")),
      3000,
    );
    ws.addEventListener("error", () => finish(new Error("Could not connect")));
    ws.addEventListener("close", () =>
      finish(new Error("Socket closed before identity")),
    );
    ws.addEventListener("open", () =>
      ws.send(
        JSON.stringify({
          type: "hello",
          protocolVersion: 1,
          clientId,
          clientType: "cli",
          auth: { kind: "password", password: token },
        }),
      ),
    );
    ws.addEventListener("message", ({ data }) => {
      try {
        const { message } = JSON.parse(data);
        if (
          message?.type === "status" &&
          message.payload?.status === "server_info" &&
          typeof message.payload.serverId === "string" &&
          message.payload.serverId
        ) {
          finish(null, {
            serverId: message.payload.serverId,
            at: performance.now(),
          });
        }
      } catch (error) {
        finish(error);
      }
    });
  });
}

async function reap(child) {
  if (!child.pid) return;
  if (sessionProcesses(child.pid).length) child.kill("SIGTERM");
  const deadline = performance.now() + teardownTimeoutMs;
  while (sessionProcesses(child.pid).length && performance.now() < deadline)
    await delay(25);
  if (sessionProcesses(child.pid).length) {
    try {
      process.kill(-child.pid, "SIGKILL");
    } catch (error) {
      if (error.code !== "ESRCH") throw error;
    }
    const forcedDeadline = performance.now() + 5_000;
    while (
      sessionProcesses(child.pid).length &&
      performance.now() < forcedDeadline
    )
      await delay(25);
    throw new Error(
      "Forced teardown after " +
        teardownTimeoutMs +
        " ms; remaining processes: " +
        JSON.stringify(sessionProcesses(child.pid)),
    );
  }
}

async function run(product, state, phase, clientId) {
  const isRust = product === rust;
  const token = file(join(state.home, "password"));
  const log = join(state.tmp, phase + ".log");
  const entry = isRust ? binary : process.execPath;
  const args = isRust
    ? ["--home", state.home, "daemon", "run"]
    : [
        "--import",
        "tsx",
        product.entry,
        "--no-mcp",
        "--no-inject-mcp",
        "--no-web-ui",
      ];
  const fd = openSync(log, "wx", 0o600);
  const started = performance.now();
  let child;
  try {
    child = spawn(entry, args, {
      cwd: isRust ? state.home : product.root,
      env: state.env,
      detached: true,
      stdio: isRust ? ["ignore", fd, fd] : ["ignore", fd, fd, "ipc"],
    });
  } finally {
    closeSync(fd);
  }
  let spawnError, ready;
  child.on("message", (frame) => {
    if (frame?.type === "paseo:ready") ready = frame;
  });
  child.on("error", (error) => {
    spawnError = error;
  });
  let runError, cleanupError, result;
  let port, lastError;
  try {
    while (performance.now() - started < startupTimeoutMs) {
      if (spawnError) throw spawnError;
      assert.equal(
        child.exitCode,
        null,
        `Fixture exited: ${product.product} ${phase}`,
      );
      if (isRust) {
        const endpoint = join(state.home, "runtime/endpoint.json");
        if (existsSync(endpoint)) {
          const info = json(endpoint);
          if (info.pid === child.pid)
            port = Number(info.listen.match(/^127\.0\.0\.1:(\d+)$/)?.[1]);
        }
      } else {
        port = Number(ready?.listen?.match(/^127\.0\.0\.1:(\d+)$/)?.[1]);
      }
      if (port) {
        try {
          const { serverId, at } = await authenticate(port, token, clientId);
          if (ready?.serverId) assert.equal(serverId, ready.serverId);
          await delay(350);
          result = {
            spawnToAuthenticatedMs: at - started,
            ...memory(child.pid),
            serverId,
          };
          break;
        } catch (error) {
          lastError = error;
        }
      }
      await delay(5);
    }
    if (!result) {
      throw new Error(
        `Startup exceeded ${startupTimeoutMs} ms; last probe: ${lastError ?? "no endpoint"}`,
      );
    }
  } catch (error) {
    runError = error;
  }
  try {
    await reap(child);
  } catch (error) {
    cleanupError = error;
  }
  if (runError || cleanupError) {
    const error = new Error(
      [runError?.message, cleanupError?.message].filter(Boolean).join("; "),
    );
    error.diagnostic = {
      phase,
      pid: child.pid,
      exitCode: child.exitCode,
      signal: child.signalCode,
      elapsedMs: performance.now() - started,
      endpointAnnounced: Boolean(port),
      startupError: runError?.message ?? null,
      teardownError: cleanupError?.message ?? null,
      logTail: file(log)
        .split("\n")
        .slice(-20)
        .join("\n")
        .replace(/[a-zA-Z0-9_-]{32,}/g, "<redacted>"),
    };
    throw error;
  }
  return result;
}

async function pair(product, trial, position) {
  const root = mkdtempSync(join(tmpdir(), "pilsner-host-startup-"));
  try {
    const state = initialize(root);
    const password = randomUUID();
    const passwordFile = join(state.home, "password");
    writeFileSync(passwordFile, password, { mode: 0o600 });
    state.env.PASEO_PASSWORD = password;
    const config =
      product === rust
        ? {
            listen: "127.0.0.1:0",
            passwordFile,
            providers: Object.fromEntries(
              ["codex", "claude", "copilot", "pi", "omp", "opencode"].map(
                (name) => [name, { disabled: true }],
              ),
            ),
          }
        : {
            pluginsEnabled: false,
            features: {
              dictation: { enabled: false },
              voiceMode: { enabled: false },
              webUi: { enabled: false },
            },
            agents: {
              providers: Object.fromEntries(
                [
                  "codex",
                  "claude",
                  "copilot",
                  "pi",
                  "omp",
                  "opencode",
                  "gemini",
                  "cursor",
                  "kimi",
                  "qwen",
                ].map((name) => [name, { enabled: false }]),
              ),
            },
          };
    writeFileSync(join(state.home, "config.json"), JSON.stringify(config), {
      mode: 0o600,
    });
    // Tool lookup stays in this allowlist, so providers cannot resolve even with new defaults.
    for (const tool of [
      "git",
      "sh",
      "env",
      "stty",
      "pwd",
      "id",
      "uname",
      "cat",
    ]) {
      symlinkSync(`/usr/bin/${tool}`, join(state.bin, tool));
    }
    symlinkSync(process.execPath, join(state.bin, "node"));
    const clientId = randomUUID();
    const fresh = await run(product, state, "fresh", clientId);
    const warm = await run(product, state, "warm", clientId);
    assert.equal(
      fresh.serverId,
      warm.serverId,
      "Warm trial did not recover the same host",
    );
    delete fresh.serverId;
    delete warm.serverId;
    return { product: product.product, trial, position, fresh, warm };
  } finally {
    rmSync(root, { force: true, recursive: true });
  }
}

const data = [];
for (let trial = 0; trial < samples; trial++) {
  for (let position = 0; position < products.length; position++) {
    const product = products[(trial + position) % products.length];
    console.error(`${trial + 1}/${samples}: ${product.product} fresh and warm`);
    try {
      const sample = await pair(product, trial, position);
      appendFileSync(checkpoint, JSON.stringify(sample) + "\n", {
        mode: 0o600,
      });
      data.push(sample);
    } catch (error) {
      const evidence = {
        collectedAt: new Date().toISOString(),
        product: product.product,
        trial,
        position,
        message: error.message,
        ...error.diagnostic,
      };
      appendFileSync(failures, JSON.stringify(evidence) + "\n", {
        mode: 0o600,
      });
      console.error(JSON.stringify(evidence));
      throw error;
    }
  }
}
function describe(values) {
  const list = values.toSorted((a, b) => a - b);
  const middle = Math.floor(list.length / 2);
  return {
    n: list.length,
    min: list[0],
    median:
      list.length % 2 ? list[middle] : (list[middle - 1] + list[middle]) / 2,
    p95: list[Math.ceil(list.length * 0.95) - 1],
    p99: list[Math.ceil(list.length * 0.99) - 1],
    max: list.at(-1),
  };
}
const summary = products.map(({ product }) => ({
  product,
  ...Object.fromEntries(
    ["fresh", "warm"].map((phase) => [
      phase,
      Object.fromEntries(
        ["spawnToAuthenticatedMs", "rssKiB", "pssKiB"].map((metric) => [
          metric,
          describe(
            data
              .filter((row) => row.product === product)
              .map((row) => row[phase][metric]),
          ),
        ]),
      ),
    ]),
  ),
}));
const result = {
  schema: 1,
  collectedAt: new Date().toISOString(),
  products,
  samples,
  summary,
  data,
  hardware: {
    arch: process.arch,
    node: process.version,
    kernel: release(),
    memoryBytes: totalmem(),
    cpu: file("/proc/cpuinfo").match(/^model name\s*:\s*(.+)$/m)?.[1],
    cpuAffinity: file("/proc/self/status").match(
      /^Cpus_allowed_list:\s*(.+)$/m,
    )?.[1],
    os: file("/etc/os-release").match(/^PRETTY_NAME="?([^"\n]+)/m)?.[1],
  },
  method: {
    pollMs: 5,
    startupTimeoutMs,
    teardownTimeoutMs,
    idleSettleMs: 350,
    percentile: "nearest rank",
    order: "rotating product order; fresh then warm",
    cache:
      "OS page cache not controlled; fresh uses an empty app home, warm restarts the same home",
    memory:
      "RSS and PSS sum of live members of foreground daemon process session",
  },
};
writeFileSync(output, JSON.stringify(result, null, 2) + "\n", {
  flag: "wx",
  mode: 0o600,
});
