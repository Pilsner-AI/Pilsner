const { spawn } = require("node:child_process");
const net = require("node:net");
const { randomBytes } = require("node:crypto");

const EVENT = "paseo:event:local-daemon-transport-event";
const LIMIT = 1024 * 1024;
const validId = id => typeof id === "string" && /^[A-Za-z0-9_-]{1,128}$/.test(id);

function argsFor(target) {
  const port = (value, fallback) => {
    const result = value ?? fallback;
    if (!Number.isInteger(result) || result < 1 || result > 65535) throw new Error("Invalid SSH port.");
    return result;
  };
  if (target?.transportType !== "ssh" || typeof target.host !== "string" || target.host.length > 255 ||
      !/^(?:[A-Za-z0-9_.][A-Za-z0-9_.-]*@)?[A-Za-z0-9][A-Za-z0-9._:-]*$/.test(target.host)) {
    throw new Error("Invalid SSH transport target.");
  }
  return ["-T", "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=yes", "-o", "ConnectTimeout=10",
    "-o", "ClearAllForwardings=yes", "-o", "ForwardAgent=no", "-o", "ExitOnForwardFailure=yes",
    ...(target.sshPort == null ? [] : ["-p", String(port(target.sshPort))]),
    "-W", "127.0.0.1:" + port(target.daemonPort, 6767), "--", target.host];
}

function commands({ env, trustedFrame }) {
  const owners = new Map();

  function dispose(record, kind = "close", error) {
    if (record.closed) return;
    record.closed = true;
    clearTimeout(record.deadline);
    record.owner.sessions.delete(record.id);
    if (!record.socket?.destroyed) record.socket?.destroy();
    record.server.close();
    record.ws?.close();
    if (record.child && record.child.exitCode === null) {
      record.child.kill("SIGTERM");
      const timer = setTimeout(() => {
        if (record.child.exitCode === null && record.child.signalCode === null) record.child.kill("SIGKILL");
      }, 750);
      timer.unref();
    }
    if (trustedFrame(record.event)) record.event.sender.send(EVENT, {sessionId:record.id,kind,...(error ? {error} : {})});
  }

  function ownerFor(event) {
    const sender = event.sender;
    let owner = owners.get(sender);
    if (!owner) {
      owner = { sessions: new Map() };
      owners.set(sender, owner);
      const close = () => { for (const record of owner.sessions.values()) dispose(record); };
      sender.on("did-start-navigation", (_event, _url, inPlace, isMainFrame) => {
        if (isMainFrame && !inPlace) close();
      });
      sender.once("destroyed", () => { close(); owners.delete(sender); });
    }
    return owner;
  }

  return {
    open_local_daemon_transport(event, input) {
      if (!validId(input?.sessionId)) throw new Error("Invalid SSH session.");
      const args = argsFor(input.target);
      const owner = ownerFor(event);
      if (owner.sessions.has(input.sessionId) || owner.sessions.size >= 8) throw new Error("Too many SSH sessions.");
      const record = {event,owner,id:input.sessionId,server:net.createServer(),closed:false};
      const route = "/" + randomBytes(24).toString("hex");
      const proof = Buffer.from(`GET ${route} HTTP/1.1\r\n`);
      owner.sessions.set(record.id, record);
      record.deadline = setTimeout(() => dispose(record,"error","SSH connection timed out."), 15_000);
      record.server.on("error", () => dispose(record,"error","SSH loopback connection failed."));
      const connect = (socket, buffered) => {
        if (record.closed || record.socket || !trustedFrame(event)) { socket.destroy(); return; }
        record.socket = socket;
        record.server.close();
        const child = spawn("ssh", args, {env:env(),shell:false,stdio:["pipe","pipe","ignore"],windowsHide:true});
        record.child = child;
        child.on("error", () => dispose(record,"error","SSH could not start."));
        child.on("exit", code => dispose(record, code === 0 ? "close" : "error", code === 0 ? undefined : "SSH connection failed."));
        child.stdin.on("error", () => dispose(record,"error","SSH input failed."));
        socket.on("error", () => dispose(record,"error","SSH connection failed."));
        socket.on("close", () => dispose(record));
        child.stdin.write(Buffer.concat([Buffer.from("GET /ws HTTP/1.1\r\n"), buffered]));
        socket.pipe(child.stdin);
        child.stdout.pipe(socket);
      };
      record.server.maxConnections = 8;
      record.server.on("connection", socket => {
        // Only Electron knows the one-time path. Never start SSH for another local client.
        let buffer = Buffer.alloc(0);
        socket.setTimeout(1000, () => socket.destroy());
        socket.on("error", () => socket.destroy());
        const prove = chunk => {
          if (chunk.length + buffer.length > 8192) { socket.destroy(); return; }
          buffer = Buffer.concat([buffer, chunk]);
          const comparable = Math.min(buffer.length, proof.length);
          if (!buffer.subarray(0, comparable).equals(proof.subarray(0, comparable))) { socket.destroy(); return; }
          if (buffer.length < proof.length) return;
          socket.removeListener("data", prove);
          socket.setTimeout(0);
          connect(socket, buffer.subarray(proof.length));
        };
        socket.on("data", prove);
      });
      record.server.listen(0,"127.0.0.1", () => {
        if (record.closed) { record.server.close(); return; }
        const ws = new WebSocket("ws://127.0.0.1:" + record.server.address().port + route);
        record.ws = ws;
        ws.binaryType = "arraybuffer";
        ws.addEventListener("open", () => {
          if (record.closed || !trustedFrame(event)) return dispose(record);
          clearTimeout(record.deadline);
          event.sender.send(EVENT, {sessionId:record.id,kind:"open"});
        });
        ws.addEventListener("message", ({data}) => {
          if (record.closed || !trustedFrame(event)) return dispose(record);
          const binary = typeof data !== "string";
          if ((binary ? data.byteLength : Buffer.byteLength(data)) > LIMIT) return dispose(record,"error","SSH message exceeded the limit.");
          event.sender.send(EVENT, {sessionId:record.id,kind:"message",...(binary ? {binaryBase64:Buffer.from(data).toString("base64")} : {text:data})});
        });
        ws.addEventListener("error", () => dispose(record,"error","SSH WebSocket failed."));
        ws.addEventListener("close", () => dispose(record));
      });
    },
    send_local_daemon_transport_message(event,input) {
      const record = owners.get(event.sender)?.sessions.get(input?.sessionId);
      if (!record?.ws || record.ws.readyState !== WebSocket.OPEN) throw new Error("SSH session is not open.");
      const text = typeof input.text === "string" ? input.text : null;
      const binary = typeof input.binaryBase64 === "string" ? input.binaryBase64 : null;
      if ((text === null) === (binary === null) || (text && Buffer.byteLength(text)>LIMIT) || (binary && binary.length>Math.ceil(LIMIT/3)*4)) {
        throw new Error("Invalid SSH message.");
      }
      if (record.ws.bufferedAmount > LIMIT) return dispose(record,"error","SSH is not keeping up.");
      record.ws.send(text ?? Buffer.from(binary,"base64"));
    },
    close_local_daemon_transport(event,input) {
      const record = owners.get(event.sender)?.sessions.get(input?.sessionId);
      if (record) dispose(record);
    },
  };
}

module.exports = { commands };
