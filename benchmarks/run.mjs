import { spawn, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { once } from "node:events";
import { mkdirSync, openSync, closeSync, readFileSync, readSync, readlinkSync, fstatSync, existsSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { networkInterfaces } from "node:os";
import { setTimeout as pause } from "node:timers/promises";

const assert = (ok, message) => { if (!ok) throw new Error(message); };
const now = () => performance.now();
const sha = (path) => createHash("sha256").update(readFileSync(path)).digest("hex");
const count = Number(process.argv[2]);
const readinessTimeoutMs = Number(process.env.PILSNER_BENCH_READY_MS ?? 60_000);
assert(Number.isSafeInteger(readinessTimeoutMs) && readinessTimeoutMs >= 1000 && readinessTimeoutMs <= 180_000,
    "readiness timeout must be between 1 and 180 seconds");
const flavors = [
    { id: "pilsner", exe: "/asset/pilsner/pilsner", health: "/healthz" },
    { id: "paseo-0.21.3", exe: "/tools/node", health: "/api/health", commit: "78ce8ef31e010c3aaa8045b946b644d2a57e6db1" },
    { id: "paseo-0.20.1", exe: "/tools/node", health: "/api/health", commit: "ccec0727196aa4790a681349656ac01bdd51100e" },
];
assert(Object.keys(networkInterfaces()).join(",") === "lo", "benchmark needs a private loopback-only namespace");
assert(process.env.PATH === "/tools" && process.env.HOME === "/bench/state", "unsafe fixture environment");
assert(/^pilsner-benchmark\s*$/.test(readFileSync("/proc/sys/kernel/hostname", "utf8")), "unsafe fixture hostname");

function referenceVersion({ id, commit }) {
    const root = `/asset/${id}`;
    const version = id.slice("paseo-".length);
    const installed = (name) => JSON.parse(readFileSync(`${root}/node_modules/${name}/package.json`, "utf8")).version;
    assert(installed("@getpaseo/cli") === version && installed("@getpaseo/server") === version,
        "staged Paseo version does not match the comparison");
    const sdk = createRequire(`${root}/node_modules/@opencode-ai/sdk/package.json`);
    const spawnVersion = JSON.parse(readFileSync(sdk.resolve("cross-spawn/package.json"), "utf8")).version;
    assert(spawnVersion === "7.1.2", "staged SDK dependency does not match the patched fixture");
    const server = createRequire(`${root}/node_modules/@getpaseo/server/package.json`);
    const protocol = createRequire(`${root}/node_modules/@getpaseo/protocol/package.json`);
    const mcp = createRequire(server.resolve("@modelcontextprotocol/sdk/client/index.js"));
    const resolved = (from, name) => JSON.parse(readFileSync(from.resolve(`${name}/package.json`), "utf8")).version;
    const transport = {
        serverExpress: resolved(server, "express"), mcpExpress: resolved(mcp, "express"),
        undici: resolved(server, "undici"), ws: resolved(server, "ws"),
        serverSemver: resolved(server, "semver"), protocolSemver: resolved(protocol, "semver"),
    };
    assert(transport.serverExpress === "4.22.3" && transport.mcpExpress === "5.3.0"
        && transport.undici === "7.30.5" && transport.ws === "8.23.4"
        && transport.serverSemver === "7.8.6" && transport.protocolSemver === "7.8.6",
        "staged server or MCP transport does not match the patched fixture");
    return { id, commit, cacheLockSha256:sha(`${root}/package-lock.json`),
        dependencyTrack:"patched-transport-4", openCodeSdk:installed("@opencode-ai/sdk"), crossSpawn:spawnVersion, transport };
}

const references = flavors.slice(1).map(referenceVersion);

function inspect(child, flavor, start = 0, mode = "ports", telemetry) {
    assert(child.exitCode === null && child.signalCode === null, "daemon fixture exited");
    const result = spawnSync("/asset/probe", [String(child.pid), flavor.exe, String(start), mode], {
        encoding: "utf8", timeout: 1000, env: { PATH: "/tools" }
    });
    if (result.status !== 0) {
        if (telemetry) {
            telemetry.probeFailures++;
            telemetry.lastProbeError = (result.error?.code ?? result.stderr?.trim()) || result.signal || String(result.status);
        }
        return null;
    }
    if (telemetry) {
        telemetry.probeSuccesses++;
        telemetry.lastProbeError = null;
    }
    return JSON.parse(result.stdout);
}

function processCommand(pid) {
    let args;
    try {
        args = readFileSync(`/proc/${pid}/cmdline`, "utf8").split("\0");
    } catch (error) {
        if (error.code === "ENOENT" || error.code === "ESRCH") return "exited-after-sample";
        throw error;
    }
    const entry = args.find(arg => /^\/asset\/paseo-[\d.]+\/node_modules\/[\w@./-]+\.(?:js|mjs|cjs)$/.test(arg));
    if (entry) return entry.split("/node_modules/").slice(1).join("/node_modules/");
    const exe = args[0].split("/").at(-1);
    return /^(?:pilsner(?:-terminal-worker)?|node|sh)$/.test(exe) ? exe : "other";
}

function logTail(path) {
    let fd;
    try {
        fd = openSync(path, "r");
        const size = fstatSync(fd).size;
        const buffer = Buffer.alloc(Math.min(size, 16_384));
        const count = readSync(fd, buffer, 0, buffer.length, size - buffer.length);
        return buffer.subarray(0, count).toString("utf8").trimEnd().split("\n").slice(-12)
            .map(line => line.replace(/[A-Za-z0-9_-]{32,}/g, "<fixture-redacted>"));
    } catch (error) {
        return [`unavailable: ${error.code ?? "read failed"}`];
    } finally {
        if (fd !== undefined) closeSync(fd);
    }
}

function procDetails(pids) {
    return pids.map(pid => {
        try {
            const state = readFileSync(`/proc/${pid}/status`, "utf8").match(/^State:\s*(.+)$/m)?.[1];
            const waitChannel = readFileSync(`/proc/${pid}/wchan`, "utf8").trim();
            return {pid, command:processCommand(pid), state, waitChannel};
        } catch (error) {
            return {pid, unavailable:error.code ?? "read failed"};
        }
    });
}

class Wire {
    constructor(port) {
        this.socket = new WebSocket(`ws://127.0.0.1:${port}/ws`);
        this.socket.binaryType = "arraybuffer";
        this.messages = [];
        this.socket.onmessage = ({data}) => {
            const message = typeof data === "string" ? JSON.parse(data).message : Buffer.from(data);
            if (this.pending?.test(message)) {
                this.pending.finish(null, message);
                return;
            }
            this.messages.push(message);
            if (this.messages.length > 256) this.messages.shift();
        };
        this.socket.onclose = () => this.pending?.finish(new Error("local WebSocket closed during probe"));
    }
    async wait(test, label, seconds=8) {
        assert(!this.pending, "a local WebSocket probe is already waiting");
        const index = this.messages.findIndex(test);
        if (index >= 0) return this.messages.splice(index, 1)[0];
        assert(this.socket.readyState === 1, `socket closed before ${label}`);
        return new Promise((resolve, reject) => {
            const timer = setTimeout(() => this.pending.finish(new Error(`timed out waiting for ${label}`)), seconds * 1000);
            this.pending = {
                test,
                finish: (error, message) => {
                    clearTimeout(timer);
                    this.pending = null;
                    if (error) reject(error);
                    else resolve(message);
                },
            };
        });
    }
    send(data) { this.socket.send(JSON.stringify(data)); }
    async connect(token) {
        if (this.socket.readyState !== 1) {
            await Promise.race([
                once(this.socket, "open"),
                once(this.socket, "error").then(() => { throw new Error("local WebSocket connection failed"); }),
                pause(5000, null, {ref:false}).then(() => { throw new Error("local WebSocket open timed out"); }),
            ]);
        }
        this.send({ type:"hello", protocolVersion:1, clientId:"cached-bench-device", clientType:"cli", auth:{kind:"localCredential",token} });
        const frame = await this.wait(msg => msg?.type === "status" && msg.payload?.status === "server_info", "authenticated server_info");
        assert(frame.payload.serverId, "no local server identity");
        return frame.payload.serverId;
    }
    async close() {
        if (this.socket.readyState < 2) this.socket.close();
        if (this.socket.readyState !== 3) await Promise.race([once(this.socket,"close"), pause(1000)]);
    }
    async request(type, expected, requestId, fields={}) {
        this.send({type:"session",message:{type,requestId,...fields}});
        const frame = await this.wait(msg => msg?.type === expected && msg.payload?.requestId === requestId, expected);
        assert(!frame.payload.error, `${expected}: ${frame.payload.error}`);
        return frame.payload;
    }
    input(terminalId, data) {
        this.messages = this.messages.filter(msg => !Buffer.isBuffer(msg));
        this.send({type:"session",message:{type:"terminal_input", terminalId, message:{type:"input",data}}});
    }
    async expectTerminal(marker) {
        let remaining = "";
        await this.wait(msg => {
            if (!Buffer.isBuffer(msg) || msg[0] !== 1) return false;
            remaining = (remaining + msg.subarray(2).toString("utf8")).slice(-2048);
            return remaining.includes(marker);
        }, "fresh PTY output");
    }
}

function environment(home) {
    const user = `${home}/user`;
    const vars = {
        PATH:"/tools", HOME:user, USER:"bench", LOGNAME:"bench", SHELL:"/bin/sh", TERM:"dumb",
        TMPDIR:`${home}/tmp`, LC_ALL:"C",
        XDG_CONFIG_HOME:`${user}/config`, XDG_CACHE_HOME:`${user}/cache`, XDG_DATA_HOME:`${user}/data`, XDG_STATE_HOME:`${user}/state`,
        GIT_CONFIG_GLOBAL:"/dev/null", GIT_CONFIG_NOSYSTEM:"1",
        PASEO_HOME:`${home}/paseo`, PILSNER_HOME:`${home}/pilsner`,
        PASEO_LISTEN:"127.0.0.1:0", PASEO_RELAY_ENABLED:"false",
        DO_NOT_TRACK:"1", NO_TELEMETRY:"1",
    };
    for (const entry of [vars.HOME, vars.TMPDIR, vars.PASEO_HOME, vars.PILSNER_HOME, vars.XDG_CONFIG_HOME,
                         vars.XDG_CACHE_HOME, vars.XDG_DATA_HOME, vars.XDG_STATE_HOME]) mkdirSync(entry,{mode:0o700,recursive:true});
    return vars;
}

async function trial(flavor, sequence) {
    const isPilsner = flavor.id === "pilsner";
    const cwd = `/bench/state/${sequence}-${flavor.id}`;
    const env = environment(cwd);
    if (!isPilsner) writeFileSync(`${env.PASEO_HOME}/config.json`, JSON.stringify({
        pluginsEnabled:false,
        features:{dictation:{enabled:false}, voiceMode:{enabled:false}, webUi:{enabled:false}},
    }),{mode:0o600});
    const credential = isPilsner ? `${env.PILSNER_HOME}/runtime/local-credential` : `${env.PASEO_HOME}/local-credential`;
    const args = isPilsner ? ["daemon","run","--listen","127.0.0.1:0"] :
        [`/asset/${flavor.id}/node_modules/@getpaseo/cli/dist/index.js`,"daemon","run","--home",env.PASEO_HOME];
    const log = openSync(`${cwd}/startup.log`, "wx", 0o600);
    const began = now();
    const child = spawn(flavor.exe,args,{cwd,env,stdio:["ignore",log,log]});
    closeSync(log);
    let socket;
    let stamp = 0, port, token, owned = [], healthy = false, pids = [];
    const telemetry = { probeSuccesses:0, probeFailures:0, lastProbeError:null, announcedPort:null, lastHealth:null };
    let spawnError;
    child.on("error", error => { spawnError = error.code ?? error.message; });
    try {
        while (now() - began < readinessTimeoutMs) {
            assert(!spawnError, `daemon spawn failed: ${spawnError}`);
            const info = inspect(child,flavor,stamp,"ports",telemetry);
            if (info) pids = info.pids;
            if (info?.ports.length) {
                stamp = info.start;
                owned = info.ports;
                const recorded = isPilsner ? null : readFileSync(`${cwd}/startup.log`,"utf8").match(/^Listening on 127\.0\.0\.1:(\d+) \(PID \d+\)/m);
                telemetry.announcedPort = recorded ? Number(recorded[1]) : null;
                port = isPilsner && owned.length === 1 ? owned[0] : Number(recorded?.[1]);
                if (!owned.includes(port)) { await pause(5); continue; }
                try {
                    token = readFileSync(credential,"utf8").trim();
                    if (token) {
                        const response = await fetch(`http://127.0.0.1:${port}${flavor.health}`, {signal:AbortSignal.timeout(200)});
                        telemetry.lastHealth = response.status;
                        if (response.ok) { healthy = true; break; }
                    }
                } catch (error) { telemetry.lastHealth = error.code ?? error.name; }
            }
            await pause(5);
        }
        assert(healthy, `local health readiness timed out after ${readinessTimeoutMs} ms (owned loopback listeners ${owned.length}, credential ${Boolean(token)})`);
        const spawnToHealthyMs = now() - began;
        socket = new Wire(port);
        const serverId = await socket.connect(token);
        const coldMs = now() - began;
        await socket.close();
        await pause(350);
        const memory = inspect(child,flavor,stamp,"memory");
        assert(memory?.ports.includes(port),"memory sample requires the verified daemon");
        const idleProcessCommands = memory.pids.map(processCommand).sort();
        const reconnectMs=[];
        for (let i=0;i<4;i++) {
            const started=now();
            socket=new Wire(port);
            assert(await socket.connect(token) === serverId,"cached reconnect reached another server");
            const elapsed=now()-started;
            if (i>0) reconnectMs.push(elapsed);
            await socket.close();
        }
        socket=new Wire(port);
        assert(await socket.connect(token) === serverId,"terminal connected to another server");
        const workspace = isPilsner ? null :
            (await socket.request("open_project_request","open_project_response","project",{cwd})).workspace;
        assert(isPilsner || workspace?.id,"Paseo project did not provide a workspace ID");
        const terminal = await socket.request("create_terminal_request","create_terminal_response","create",{
            cwd, workspaceId:workspace?.id, command:"/bin/sh", args:[], size:{rows:24,cols:80}
        });
        const terminalId=terminal.terminal?.id;
        assert(terminalId,"terminal did not provide an ID");
        await socket.request("subscribe_terminal_request","subscribe_terminal_response","subscribe",{
            terminalId, restore:{mode:"live"}
        });
        const ptyMs=[];
        for (let i=0;i<4;i++) {
            const marker=`BENCH_${sequence}_${i}_OK`;
            // Input itself never contains the full marker: PTY echo cannot satisfy the probe.
            const started=now();
            socket.input(terminalId,`printf 'BENCH_%s_%s_OK\\n' '${sequence}' '${i}'\r`);
            await socket.expectTerminal(marker);
            const elapsed=now()-started;
            if (i>0) ptyMs.push(elapsed);
        }
        await socket.request("kill_terminal_request","kill_terminal_response","kill",{terminalId});
        return { sequence, product:flavor.id, spawnToHealthyMs, coldMs, reconnectMs, ptyMs,
            rssKiB:memory.rss_kib, pssKiB:memory.pss_kib, idleProcesses:memory.pids.length, idleProcessCommands };
    } catch (error) {
        let observedExecutable;
        try { observedExecutable = readlinkSync(`/proc/${child.pid}/exe`); } catch {}
        const diagnostics = {
            product: flavor.id, sequence, elapsedMs: now() - began,
            error: error.message, pid: child.pid, exitCode: child.exitCode, signal: child.signalCode,
            executableExpected: flavor.exe, observedExecutable, ownedPorts: owned,
            credentialPresent: existsSync(credential),
            ...telemetry, processes: procDetails(pids.length ? pids : child.pid ? [child.pid] : []),
            startupLogTail: logTail(`${cwd}/startup.log`),
            ...(isPilsner ? {} : {
                workerLogTail: logTail(`${env.PASEO_HOME}/daemon.log`),
                terminalWorkerLogTail: logTail(`${env.PASEO_HOME}/terminal-worker.log`),
            }),
        };
        console.error("benchmark-failure", JSON.stringify(diagnostics));
        throw error;
    } finally {
        await socket?.close();
        if (child.exitCode === null && child.signalCode === null) {
            const done=once(child,"exit");
            child.kill("SIGTERM");
            await Promise.race([done,pause(1500)]);
            if (child.exitCode === null && child.signalCode === null) child.kill("SIGKILL");
        }
    }
}

const rows=[];
for (let seq=0;seq<count;seq++) {
    for (let off=0;off<flavors.length;off++) {
        const row = await trial(flavors[(seq+off)%flavors.length],seq);
        rows.push(row);
        // stderr survives the launcher's scratch cleanup if a later trial fails.
        console.error("benchmark-sample", JSON.stringify(row));
    }
}
const productVersions=[{
    id:"pilsner", executableSha256:sha("/asset/pilsner/pilsner"), workerSha256:sha("/asset/pilsner/pilsner-terminal-worker")
}, ...references];
console.log(JSON.stringify({schema:1,node:process.version,platform:process.platform,architecture:process.arch,
    kernel:readFileSync("/proc/sys/kernel/osrelease","utf8").trim(),trialsPerProduct:count,
    readinessTimeoutMs,productVersions,rows},null,2));
