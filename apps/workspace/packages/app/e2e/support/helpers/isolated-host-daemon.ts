import { promisify } from "node:util";
import { once } from "node:events";
import {
  spawn,
  execFile,
  execFileSync,
  type ChildProcess,
  type SpawnOptions,
} from "node:child_process";
import { existsSync } from "node:fs";
import { lstat, mkdtemp, readFile, readdir, realpath, rm, writeFile } from "node:fs/promises";
import net from "node:net";
import { tmpdir } from "node:os";
import path from "node:path";
import { WebSocket } from "ws";
import { registerRustHost, unregisterRustHost } from "./rust-host";
import { withDisabledE2ESpeechEnv } from "./speech-env";
import { killProcessTree, spawnTsx } from "./spawn-node";

const execFileAsync = promisify(execFile);
export const rustMockProvider = {
  adapter: "mock",
  label: "Mock Load Test",
  description: "Deterministic provider for isolated browser fixtures",
  models: [
    { id: "e2e-fast-stream", label: "E2E fast stream", isDefault: true },
    { id: "one-minute-stream", label: "One minute stream" },
  ],
  modes: [
    {
      id: "load-test",
      label: "Load Test",
      description: "Deterministic synthetic stream",
    },
    {
      id: "approval-test",
      label: "Approval Test",
      description: "Alternate permission mode for preferences",
    },
  ],
  defaultModel: "e2e-fast-stream",
  defaultModeId: "load-test",
};

export interface IsolatedHostDaemon {
  serverId: string;
  port: number;
  paseoHome: string;
  getPid(): number | undefined;
  rustProcesses(): Promise<{
    host?: OwnedProcess;
    terminal?: OwnedProcess;
    programs: OwnedProcess[];
  }>;
  stop(): Promise<void>;
  restart(options?: { preserveTerminalWorker?: boolean }): Promise<void>;
  close(): Promise<void>;
}

export type OwnedProcess = { pid: number; start: string };

async function processIdentity(pid: number): Promise<OwnedProcess | undefined> {
  if (!Number.isSafeInteger(pid) || pid <= 1 || pid === process.pid) return;
  try {
    const root = `/proc/${pid}`;
    if ((await lstat(root)).uid !== process.getuid?.()) return;
    const stat = await readFile(path.join(root, "stat"), "utf8");
    const fields = stat.slice(stat.lastIndexOf(")") + 2).split(" ");
    if (fields[0] !== "Z" && fields[19]) return { pid, start: fields[19] };
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
  }
}

export async function signalOwnedProcess(target: OwnedProcess, signal: "STOP" | "CONT" | "KILL") {
  // A pidfd pins the process even if its numeric PID is reused after this check.
  await execFileAsync(
    "python3",
    [
      "-c",
      `
import os, signal, sys
pid, start, name = sys.argv[1:]
try:
    fd = os.pidfd_open(int(pid))
    if os.stat("/proc/" + pid).st_uid == os.getuid():
        with open("/proc/" + pid + "/stat") as stat:
            fields = stat.read().rsplit(")", 1)[1].split()
        if fields[19] == start and fields[0] != "Z":
            signal.pidfd_send_signal(fd, getattr(signal, "SIG" + name))
except (FileNotFoundError, ProcessLookupError):
    pass
`,
      String(target.pid),
      target.start,
      signal,
    ],
    { timeout: 5000 },
  );
}

export async function ownedProcessAlive(target: OwnedProcess): Promise<boolean> {
  return (await processIdentity(target.pid))?.start === target.start;
}

async function ownedBinary(
  pid: number,
  binary: string,
  args: string[],
): Promise<OwnedProcess | undefined> {
  const identity = await processIdentity(pid);
  if (!identity) return;
  try {
    const [exe, argv] = await Promise.all([
      realpath(`/proc/${pid}/exe`),
      readFile(`/proc/${pid}/cmdline`, "utf8"),
    ]);
    const words = argv.split("\0");
    if (
      exe === (await realpath(binary)) &&
      words.some((_, i) => args.every((word, j) => words[i + j] === word)) &&
      (await ownedProcessAlive(identity))
    )
      return identity;
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
  }
}

async function publishedPid(home: string, file: string): Promise<number | undefined> {
  const record = path.join(home, "runtime", file);
  try {
    const metadata = await lstat(record);
    if (
      !metadata.isFile() ||
      metadata.uid !== process.getuid?.() ||
      (metadata.mode & 0o077) !== 0 ||
      (await realpath(record)) !== path.join(await realpath(home), "runtime", file)
    )
      throw new Error(`Unsafe fixture publication: ${file}`);
    const { pid } = JSON.parse(await readFile(record, "utf8")) as {
      pid?: number;
    };
    return pid;
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
  }
}

async function terminalPrograms(parent: OwnedProcess): Promise<OwnedProcess[]> {
  const pids = new Map<number, OwnedProcess>();
  const visit = async (owner: OwnedProcess) => {
    if (pids.size > 256) throw new Error("Unexpected fixture terminal process tree");
    if (!(await ownedProcessAlive(owner))) return;
    const tasks = `/proc/${owner.pid}/task`;
    try {
      for (const tid of await readdir(tasks)) {
        const children = await readFile(path.join(tasks, tid, "children"), "utf8").catch(
          (error) => {
            if (error.code === "ENOENT") return "";
            throw error;
          },
        );
        for (const item of children.trim().split(/\s+/).filter(Boolean)) {
          const child = await processIdentity(Number(item));
          if (!child || pids.has(child.pid) || !(await ownedProcessAlive(owner))) continue;
          const stat = await readFile(`/proc/${child.pid}/stat`, "utf8").catch((error) => {
            if (error.code === "ENOENT") return "";
            throw error;
          });
          if (
            stat.slice(stat.lastIndexOf(")") + 2).split(" ")[1] !== String(owner.pid) ||
            !(await ownedProcessAlive(child))
          )
            continue;
          pids.set(child.pid, child);
          await visit(child);
        }
      }
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
    }
  };
  await visit(parent);
  return [...pids.values()];
}

export interface IsolatedHostDaemonOptions {
  /** Written to the daemon's config.json; `mutableRelay` adds `daemon.relay` to it. */
  config?: { daemon?: Record<string, unknown>; [key: string]: unknown };
  environment?: NodeJS.ProcessEnv;
  password?: string;
  mutableRelay?: {
    enabled: boolean;
    endpoint?: string;
  };
  paseoHome?: string;
  preserveHome?: boolean;
  publishedVersion?: string;
}

async function getAvailablePort(): Promise<number> {
  return new Promise((resolve, reject) => {
    const server = net.createServer();
    server.once("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const address = server.address();
      if (!address || typeof address === "string") {
        server.close(() => reject(new Error("Failed to acquire an isolated daemon port")));
        return;
      }
      server.close(() => resolve(address.port));
    });
  });
}

export async function getAvailableHostDaemonPort(): Promise<number> {
  const primaryPort = Number(process.env.E2E_DAEMON_PORT ?? 0);
  let port = await getAvailablePort();
  while (port === 6767 || port === 6768 || port === primaryPort) port = await getAvailablePort();
  return port;
}

/**
 * Resolves once this daemon answers on its port. An open TCP port is not
 * enough: the port is released before the daemon binds it, and whatever takes
 * it in between also accepts connections while the daemon exits with
 * EADDRINUSE. Only the daemon's own status reports its server id. Published
 * daemons can serve status before they accept WebSocket upgrades.
 */
async function waitForServer(
  port: number,
  child: ChildProcess,
  identity: { serverId: string; paseoHome: string },
  published: boolean,
): Promise<string> {
  const deadline = Date.now() + 90_000;
  let lastError: unknown = null;

  while (Date.now() < deadline) {
    if (child.exitCode !== null || child.signalCode !== null) {
      throw new Error(
        `Isolated host daemon exited before listening (code ${String(child.exitCode)}, signal ${String(child.signalCode)})`,
      );
    }
    try {
      const rust = Boolean(process.env.PILSNER_E2E_BINARY && !published);
      const serverId = await readServerId(port, identity.paseoHome, rust);
      if (
        serverId === identity.serverId ||
        (rust && serverId.length > 0)
      ) {
        if (published) await checkWebSocketUpgrade(port);
        return serverId;
      }
      lastError = new Error(`Port ${port} is served by ${serverId}, not ${identity.serverId}`);
    } catch (error) {
      lastError = error;
    }
    await new Promise((resolve) => setTimeout(resolve, 100));
  }

  throw new Error(
    `Isolated host daemon did not listen on ${port}: ${
      lastError instanceof Error ? lastError.message : String(lastError)
    }`,
  );
}

async function checkWebSocketUpgrade(port: number): Promise<void> {
  const socket = new WebSocket(`ws://127.0.0.1:${port}/ws`, {
    handshakeTimeout: 1_000,
  });
  await once(socket, "open");
  socket.close();
}

/**
 * Reads the server id from the daemon's status route. The route needs a bearer
 * on a password-protected daemon; the daemon accepts the local credential it
 * writes into its home before listening, as the CLI does for local status.
 */
async function readServerId(port: number, paseoHome: string, rust: boolean): Promise<string> {
  if (rust) {
    const response = await fetch(`http://127.0.0.1:${port}/healthz`, {
      signal: AbortSignal.timeout(1_000),
    });
    if (!response.ok) throw new Error(`Health request to port ${port} returned ${response.status}`);
    const endpoint = await readFile(path.join(paseoHome, "runtime", "endpoint.json"), "utf8");
    const serverId = (JSON.parse(endpoint) as { serverId?: unknown }).serverId;
    if (typeof serverId !== "string" || serverId.length === 0) {
      throw new Error("Rust daemon endpoint did not contain a server id");
    }
    return serverId;
  }

  // Paseo writes the local token at the home root; the Rust daemon keeps
  // runtime credentials with the rest of its endpoint state. Supporting both
  // locations lets the same readiness probe exercise either implementation.
  const localCredential = await readFile(path.join(paseoHome, "local-credential"), "utf8").then(
    (token) => token.trim(),
    async () =>
      readFile(path.join(paseoHome, "runtime", "local-credential"), "utf8").then(
        (token) => token.trim(),
        () => null,
      ),
  );
  const response = await fetch(`http://127.0.0.1:${port}/api/status`, {
    headers: localCredential ? { authorization: `Bearer ${localCredential}` } : {},
    signal: AbortSignal.timeout(1_000),
  });
  if (!response.ok) throw new Error(`Status request to port ${port} returned ${response.status}`);
  const status = (await response.json()) as { serverId?: unknown };
  return String(status.serverId);
}

function withMutableRelay(
  config: NonNullable<IsolatedHostDaemonOptions["config"]>,
  relay: NonNullable<IsolatedHostDaemonOptions["mutableRelay"]>,
): NonNullable<IsolatedHostDaemonOptions["config"]> {
  const endpoint =
    relay.endpoint ??
    (process.env.E2E_RELAY_PORT ? `127.0.0.1:${process.env.E2E_RELAY_PORT}` : "127.0.0.1:9");
  return {
    ...config,
    daemon: {
      ...config.daemon,
      relay: {
        enabled: relay.enabled,
        endpoint,
        publicEndpoint: endpoint,
        useTls: false,
        publicUseTls: false,
      },
    },
  };
}

export async function startIsolatedHostDaemon(
  serverId: string,
  options: IsolatedHostDaemonOptions = {},
): Promise<IsolatedHostDaemon> {
  let port = await getAvailableHostDaemonPort();

  const metroPort = process.env.E2E_METRO_PORT;
  if (!metroPort) throw new Error("E2E_METRO_PORT is required to start an isolated host daemon");

  const paseoHome =
    options.paseoHome ?? (await mkdtemp(path.join(tmpdir(), "paseo-e2e-secondary-host-")));
  let publishedPackageRoot: string | null = null;
  const version = options.publishedVersion;
  const rustBinary = version ? undefined : process.env.PILSNER_E2E_BINARY;
  const cache = process.env.PILSNER_E2E_PUBLISHED_ROOT;
  let cachedServer: string | undefined;
  if (version && cache) {
    if (!path.isAbsolute(cache) || !/^\d+\.\d+\.\d+(?:-beta\.\d+)?$/u.test(version)) {
      throw new Error("Invalid historical server fixture");
    }
    cachedServer = path.join(cache, version, "node_modules", "@getpaseo", "server");
    const pkg = JSON.parse(await readFile(path.join(cachedServer, "package.json"), "utf8"));
    if (pkg.name !== "@getpaseo/server" || pkg.version !== version) {
      throw new Error(`Expected historical server ${version}`);
    }
  } else if (version) {
    publishedPackageRoot = await mkdtemp(path.join(tmpdir(), "paseo-e2e-published-server-"));
    await writeFile(
      path.join(publishedPackageRoot, "package.json"),
      `${JSON.stringify({ private: true })}\n`,
    );
    try {
      const npmCli = process.env.npm_execpath;
      if (!npmCli || path.basename(npmCli).toLowerCase() !== "npm-cli.js") {
        throw new Error(
          "Published-version E2E requires npm_execpath from npm. Start it through `npm run test:e2e`.",
        );
      }
      execFileSync(
        process.execPath,
        [
          npmCli,
          "install",
          "--no-audit",
          "--no-fund",
          "--no-package-lock",
          `@getpaseo/server@${options.publishedVersion}`,
        ],
        { cwd: publishedPackageRoot, stdio: "ignore" },
      );
    } catch (error) {
      if (!options.preserveHome) {
        await rm(paseoHome, { recursive: true, force: true });
      }
      await rm(publishedPackageRoot, { recursive: true, force: true });
      throw error;
    }
  }
  const configPath = path.join(paseoHome, "config.json");
  if (rustBinary) {
    const saved = existsSync(configPath) ? JSON.parse(await readFile(configPath, "utf8")) : {};
    const config = { ...saved, ...options.config };
    if (config.daemon && Object.hasOwn(config.daemon, "terminalProfiles")) {
      const { terminalProfiles, ...daemon } = config.daemon;
      config.terminalProfiles ??= terminalProfiles;
      if (Object.keys(daemon).length > 0) config.daemon = daemon;
      else delete config.daemon;
      if (config.version === 1) delete config.version;
    }
    if (!config.providers) config.providers = { mock: rustMockProvider };
    // Real Claude browser fixtures need the disposable command and its native
    // permission mode in the Rust catalog; ordinary E2E runs stay mock-only.
    const claudeBinary = process.env.CLAUDE_TEST_BINARY;
    if (claudeBinary && path.isAbsolute(claudeBinary)) {
      const current = config.providers.claude ?? {};
      config.providers.claude = {
        ...current,
        adapter: current.adapter ?? "claude-code",
        command: current.command ?? claudeBinary,
        models: current.models ?? [{ id: "haiku", label: "Haiku", isDefault: true }],
        modes: current.modes ?? [
          {
            id: "bypassPermissions",
            label: "Bypass permissions",
            args: ["--permission-mode", "bypassPermissions"],
          },
          { id: "plan", label: "Plan", args: ["--permission-mode", "plan"] },
        ],
        defaultModel: current.defaultModel ?? "haiku",
        defaultModeId: current.defaultModeId ?? "bypassPermissions",
      };
    }
    if (options.password) {
      config.passwordFile = path.join(paseoHome, "fixture-password");
      await writeFile(config.passwordFile, options.password, {
        mode: 0o600,
        flag: "wx",
      });
    }
    if (options.mutableRelay) {
      const relay = options.mutableRelay;
      config.relayUrl = `ws://${relay.endpoint ?? "127.0.0.1:9"}`;
      config.relayEnabled = relay.enabled;
    }
    await writeFile(configPath, JSON.stringify(config), { mode: 0o600 });
  } else {
    // Published daemons probe every installed CLI on startup. Older Pi probes can
    // crash the host on EPIPE when a disabled test executable exits immediately.
    const base = version
      ? {
          agents: {
            providers: Object.fromEntries(
              ["claude", "codex", "copilot", "opencode", "pi", "omp"].map((id) => [
                id,
                { enabled: false },
              ]),
            ),
          },
          ...options.config,
        }
      : options.config;
    const config = options.mutableRelay ? withMutableRelay(base ?? {}, options.mutableRelay) : base;
    if (config) await writeFile(configPath, JSON.stringify({ version: 1, ...config }) + "\n");
  }
  const serverDir = cachedServer ?? (publishedPackageRoot
    ? path.join(publishedPackageRoot, "node_modules", "@getpaseo", "server")
    : path.resolve(__dirname, "../../../../server"));
  let child: ChildProcess | null = null;
  let resolvedServerId = serverId;
  const rustProcesses = async () => {
    const binary = rustBinary;
    if (!binary || process.platform !== "linux") return { programs: [] };
    const fixtureRoot = await realpath(tmpdir());
    const home = await realpath(paseoHome);
    const metadata = await lstat(paseoHome);
    if (
      path.dirname(home) !== fixtureRoot ||
      !path.basename(home).startsWith("paseo-e2e-") ||
      !metadata.isDirectory() ||
      metadata.uid !== process.getuid?.() ||
      (metadata.mode & 0o077) !== 0
    ) {
      return { programs: [] };
    }
    const capture = async (file: string, executable: string, args: string[]) => {
      const pid = await publishedPid(paseoHome, file);
      if (pid === undefined) return;
      const identity = await ownedBinary(pid, executable, args);
      if (!identity && (await processIdentity(pid)))
        throw new Error(`Unverified fixture process: ${file}`);
      return identity;
    };
    const [host, terminal] = await Promise.all([
      capture("endpoint.json", binary, ["--home", paseoHome]),
      capture("worker.json", path.join(path.dirname(binary), "pilsner-terminal-worker"), [
        "--record",
        path.join(paseoHome, "runtime", "worker.json"),
      ]),
    ]);
    return {
      host,
      terminal,
      programs: terminal ? await terminalPrograms(terminal) : [],
    };
  };
  const stopDaemon = async (preserveTerminalWorker = false): Promise<void> => {
    // Ask the real CLI to shut down before escalating fixture-owned writers.
    if (version) {
      await killProcessTree(child);
      return;
    }
    if (rustBinary) {
      unregisterRustHost(port);
      const owned = await rustProcesses();
      try {
        await execFileAsync(rustBinary, ["daemon", "stop", "--home", paseoHome, "--timeout", "3"], {
          timeout: 8_000,
        });
      } catch (error) {
        // Only the test harness may force a previously verified fixture owner
        // whose frozen worker cannot acknowledge the normal shutdown RPC.
        if (!owned.host) throw error;
        await signalOwnedProcess(owned.host, "KILL");
      }
      if (preserveTerminalWorker) {
        // A host restart leaves the independently authenticated terminal worker alive.
        await killProcessTree(child);
        return;
      }
      const programs = new Map(
        owned.programs.map((target) => [`${target.pid}:${target.start}`, target]),
      );
      if (owned.terminal) {
        await signalOwnedProcess(owned.terminal, "STOP");
        for (const target of await terminalPrograms(owned.terminal)) {
          programs.set(`${target.pid}:${target.start}`, target);
        }
        for (const program of [...programs.values()].reverse()) {
          await signalOwnedProcess(program, "KILL");
        }
        await signalOwnedProcess(owned.terminal, "KILL");
      }
      await killProcessTree(child);
      const remaining = [owned.host, owned.terminal, ...programs.values()].filter(
        (target): target is OwnedProcess => target !== undefined,
      );
      const deadline = Date.now() + 5000;
      while ((await Promise.all(remaining.map(ownedProcessAlive))).some(Boolean)) {
        if (Date.now() >= deadline) throw new Error("An owned fixture process survived cleanup");
        await new Promise((resolve) => setTimeout(resolve, 25));
      }
      return;
    }
    await execFileAsync(
      process.execPath,
      [
        path.resolve(__dirname, "../../../../cli/dist/index.js"),
        "daemon",
        "stop",
        "--home",
        paseoHome,
        "--force",
      ],
      { timeout: 30_000 },
    );
    await killProcessTree(child);
  };
  const spawnDaemon = async (): Promise<ChildProcess> => {
    const spawnOptions: SpawnOptions = {
      cwd: serverDir,
      env: withDisabledE2ESpeechEnv({
        ...process.env,
        ...options.environment,
        PILSNER_E2E_BINARY: rustBinary,
        PASEO_PASSWORD: rustBinary ? undefined : options.password,
        PASEO_HOME: paseoHome,
        PASEO_SERVER_ID: serverId,
        PASEO_LISTEN: `127.0.0.1:${port}`,
        PASEO_CORS_ORIGINS: options.environment?.PASEO_CORS_ORIGINS
          ? `http://localhost:${metroPort},${options.environment.PASEO_CORS_ORIGINS}`
          : `http://localhost:${metroPort}`,
        PASEO_RELAY_ENABLED: options.mutableRelay ? undefined : "0",
        PASEO_NODE_ENV: "development",
        NODE_ENV: "development",
      }),
      stdio: ["ignore", "ignore", "pipe"],
      detached: false,
    };
    const builtSupervisor = path.join(serverDir, "dist/scripts/supervisor-entrypoint.js");
    const useBuiltSupervisor = Boolean(
      version || (process.env.CI && existsSync(builtSupervisor)),
    );
    const spawned = rustBinary
      ? spawn(
          process.execPath,
          [path.resolve(serverDir, "scripts/supervisor-entrypoint.mjs"), "--dev"],
          spawnOptions,
        )
      : useBuiltSupervisor
        ? spawn(process.execPath, ["dist/scripts/supervisor-entrypoint.js"], spawnOptions)
        : spawnTsx("scripts/supervisor-entrypoint.ts", ["--dev"], spawnOptions);

    child = spawned;
    let stderr = "";
    spawned.stderr?.on("data", (chunk: Buffer) => {
      stderr += chunk.toString("utf8");
      stderr = stderr.split("\n").slice(-40).join("\n");
    });

    try {
      resolvedServerId = await waitForServer(
        port,
        spawned,
        { serverId, paseoHome },
        Boolean(version),
      );
      if (rustBinary) registerRustHost(port, paseoHome);
      return spawned;
    } catch (error) {
      throw new Error(
        `${error instanceof Error ? error.message : String(error)}\nDaemon stderr:\n${stderr}`,
        { cause: error },
      );
    }
  };

  // The reserved port is released before the daemon binds it, so another
  // process can take it in between. Only the first start picks a new port:
  // restart() keeps the endpoint the app already knows.
  const startOnFreePort = async (): Promise<void> => {
    for (let attempt = 1; ; attempt += 1) {
      try {
        await spawnDaemon();
        return;
      } catch (error) {
        const lostPort = error instanceof Error && error.message.includes("EADDRINUSE");
        if (!lostPort || attempt === 3) throw error;
        await stopDaemon();
        port = await getAvailableHostDaemonPort();
      }
    }
  };

  try {
    await startOnFreePort();
  } catch (error) {
    await stopDaemon();
    if (!options.preserveHome) {
      await rm(paseoHome, { recursive: true, force: true });
    }
    if (publishedPackageRoot) {
      await rm(publishedPackageRoot, { recursive: true, force: true });
    }
    throw error;
  }
  let closed = false;
  const stop = async () => {
    if (!child) return;
    await stopDaemon();
    child = null;
  };

  return {
    serverId: resolvedServerId,
    port,
    paseoHome,
    getPid: () => child?.pid,
    rustProcesses,
    stop,
    restart: async ({ preserveTerminalWorker = false } = {}) => {
      if (closed) throw new Error(`Cannot restart closed isolated daemon ${serverId}`);
      if (child) {
        await stopDaemon(preserveTerminalWorker);
        child = null;
      }
      await spawnDaemon();
    },
    close: async () => {
      if (closed) return;
      await stop();
      if (!options.preserveHome) {
        await rm(paseoHome, { recursive: true, force: true });
      }
      if (publishedPackageRoot) {
        await rm(publishedPackageRoot, { recursive: true, force: true });
      }
      closed = true;
    },
  };
}
