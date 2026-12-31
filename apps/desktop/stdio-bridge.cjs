const { spawn } = require("node:child_process");
const { isAbsolute } = require("node:path");
const { TextDecoder } = require("node:util");

const MAX_LINE = 2048;
const MAX_PENDING = 16;
const START_TIMEOUT = 30_000;
const REPLY_TIMEOUT = 2_000;
const CLOSE_GRACE = 750;

function absolutePath(value) {
  return typeof value === "string" && !value.includes("\0") && isAbsolute(value);
}

function localAddress(value, allowZero) {
  if (typeof value !== "string") return false;
  const match = /^(?:127\.0\.0\.1|\[::1\]):(0|[1-9][0-9]{0,4})$/.exec(value);
  return !!match && match[0] === value && (allowZero || match[1] !== "0") &&
    Number(match[1]) <= 65535;
}

function fields(message, ...names) {
  return message !== null && typeof message === "object" &&
    !Array.isArray(message) && Object.keys(message).length === names.length &&
    names.every((name) => Object.hasOwn(message, name));
}

async function startDesktopBridge({ binary, home, listen, onEndpoint, env, managedDeployment }) {
  if (!absolutePath(binary) || (home !== undefined && !absolutePath(home)) ||
      (managedDeployment !== undefined && (!absolutePath(managedDeployment) || !absolutePath(home)))) {
    throw new Error("Desktop bridge requires absolute executable and home paths.");
  }
  if (listen !== undefined && !localAddress(listen, true)) {
    throw new Error("Desktop bridge requires a numeric loopback address.");
  }
  const args = [
    ...(home === undefined ? [] : ["--home", home]),
    "daemon", "desktop-bridge",
    ...(managedDeployment === undefined ? [] : ["--managed-deployment", managedDeployment]),
    ...(listen === undefined ? [] : ["--listen", listen]),
  ];
  let child;
  try {
    child = spawn(binary, args, {
      shell: false, stdio: ["pipe", "pipe", "ignore"], windowsHide: true, env,
    });
  } catch {
    throw new Error("Desktop bridge could not start.");
  }

  const pending = new Map();
  const buffer = Buffer.alloc(MAX_LINE);
  const decoder = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });
  const ready = Promise.withResolvers();
  const reaped = Promise.withResolvers();
  let failure;
  let endpoint;
  let exited = false;
  let length = 0;
  let sequence = 0;
  let terminateTimer;
  let killTimer;
  const startTimer = setTimeout(() => stop("Desktop bridge start timed out."), START_TIMEOUT);

  function stop(reason) {
    if (failure) return;
    failure = new Error(reason);
    clearTimeout(startTimer);
    ready.reject(failure);
    for (const { reject, timer } of pending.values()) {
      clearTimeout(timer);
      reject(failure);
    }
    pending.clear();
    child.stdin.end();
    if (!exited) {
      // Only signal the directly owned helper. The reported PID is the daemon.
      terminateTimer = setTimeout(() => {
        if (exited) return;
        child.kill("SIGTERM");
        killTimer = setTimeout(() => {
          if (!exited) child.kill("SIGKILL");
        }, CLOSE_GRACE);
      }, CLOSE_GRACE);
    }
  }

  child.once("error", () => stop("Desktop bridge could not start."));
  child.once("exit", () => {
    exited = true;
    stop("Desktop bridge exited.");
    child.stdout.destroy();
  });
  child.once("close", () => {
    exited = true;
    clearTimeout(terminateTimer);
    clearTimeout(killTimer);
    stop("Desktop bridge exited.");
    reaped.resolve();
  });
  child.stdin.on("error", () => stop("Desktop bridge input failed."));
  child.stdout.on("error", () => stop("Desktop bridge output failed."));
  child.stdout.on("end", () => stop("Desktop bridge output closed."));

  function receive(message) {
    if (!endpoint) {
      if (!fields(message, "type", "serverId", "listen", "pid", "started") ||
          message.type !== "ready" ||
          typeof message.serverId !== "string" ||
          message.serverId.length < 1 || message.serverId.length > 128 ||
          /[^A-Za-z0-9_-]/.test(message.serverId) ||
          !localAddress(message.listen, false) ||
          !Number.isSafeInteger(message.pid) || message.pid < 1 ||
          typeof message.started !== "boolean" || (managedDeployment !== undefined && !message.started)) return false;
      clearTimeout(startTimer);
      endpoint = {
        serverId: message.serverId, listen: message.listen,
        pid: message.pid, started: message.started,
      };
      ready.resolve(endpoint);
      return true;
    }

    if (message === null || typeof message !== "object" ||
        !Number.isSafeInteger(message.id)) return false;
    const job = pending.get(message.id);
    if (!job) return false;
    if (message.type === "endpoint" && fields(message, "type", "id", "serverId", "listen", "pid")) {
      if (managedDeployment !== undefined || message.serverId !== endpoint.serverId || !localAddress(message.listen, false) ||
          message.listen === endpoint.listen || !Number.isSafeInteger(message.pid) || message.pid < 1) {
        return false;
      }
      const previous = endpoint.listen;
      endpoint = { serverId: message.serverId, listen: message.listen, pid: message.pid, started: false };
      job.reject(new Error("Desktop host moved."));
      onEndpoint?.({ serverId: endpoint.serverId, listen: endpoint.listen, previous });
    } else if (message.type === "error" && fields(message, "type", "id")) {
      job.reject(new Error("Desktop bridge could not issue a ticket."));
    } else if (message.type === "ticket" && fields(message, "type", "id", "ticket") &&
        typeof message.ticket === "string" && message.ticket.length === 69 &&
        /^pdt1_[a-f0-9]{64}$/.test(message.ticket)) {
      // A concurrent request may have been issued for a previous listener.
      if (job.target !== endpoint) job.reject(new Error("Desktop host moved."));
      else job.resolve(message.ticket);
    } else {
      return false;
    }
    clearTimeout(job.timer);
    pending.delete(message.id);
    return true;
  }

  child.stdout.on("data", (chunk) => {
    for (let start = 0; start < chunk.length && !failure;) {
      const newline = chunk.indexOf(10, start);
      const end = newline === -1 ? chunk.length : newline;
      if (length + end - start > MAX_LINE) {
        stop("Desktop bridge frame is too large.");
        return;
      }
      chunk.copy(buffer, length, start, end);
      length += end - start;
      if (newline === -1) return;
      try {
        if (!receive(JSON.parse(decoder.decode(buffer.subarray(0, length))))) {
          throw new Error();
        }
      } catch {
        stop("Desktop bridge sent an invalid frame.");
        return;
      }
      length = 0;
      start = end + 1;
    }
  });

  async function ticket() {
    if (failure) throw failure;
    if (pending.size >= MAX_PENDING) throw new Error("Desktop bridge is busy.");
    if (sequence === Number.MAX_SAFE_INTEGER) {
      stop("Desktop bridge request limit reached.");
      throw failure;
    }
    const id = ++sequence;
    const result = Promise.withResolvers();
    const timer = setTimeout(() => stop("Desktop bridge reply timed out."), REPLY_TIMEOUT);
    const target = endpoint;
    pending.set(id, { ...result, timer, target });
    child.stdin.write(JSON.stringify({ type: "ticket", id }) + "\n", (error) => {
      if (error) stop("Desktop bridge input failed.");
    });
    const value = await result.promise;
    if (failure) throw failure;
    if (target !== endpoint) throw new Error("Desktop host moved.");
    return value;
  }

  try {
    await ready.promise;
    if (failure) throw failure;
    return {
      get serverId() { return endpoint.serverId; },
      get listen() { return endpoint.listen; },
      get pid() { return endpoint.pid; },
      get started() { return endpoint.started; },
      ticket,
      async close() {
        stop("Desktop bridge is closed.");
        await reaped.promise;
      },
    };
  } catch (error) {
    await reaped.promise;
    throw error;
  }
}

module.exports = { startDesktopBridge };
