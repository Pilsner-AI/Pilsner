const { randomUUID } = require("node:crypto");
const { session } = require("electron");

const localEndpoint = /^(127\.0\.0\.1|\[::1\]):[1-9][0-9]{0,4}$/;
const validTicket = /^pnt1_[a-f0-9]{64}$/;

function openLocalWire(endpoint, ticket) {
  if (!localEndpoint.test(endpoint) || !validTicket.test(ticket)) {
    throw new Error("Browser tunnel identity refused");
  }
  const socket = new WebSocket("ws://" + endpoint + "/ws");
  socket.binaryType = "arraybuffer";
  const data = new Set();
  const close = new Set();
  let ready = false;
  let closed = false;
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => finish(), 5000);
    function finish() {
      if (closed) return;
      closed = true;
      clearTimeout(timer);
      socket.close();
      const error = new Error("Local browser tunnel unavailable");
      if (!ready) reject(error);
      for (const listener of close) listener(error);
      close.clear();
      data.clear();
    }
    socket.addEventListener("open", () => socket.send(JSON.stringify({ type: "tunnel_hello", ticket })));
    socket.addEventListener("error", finish);
    socket.addEventListener("close", finish);
    socket.addEventListener("message", event => {
      if (closed) return;
      if (ready) {
        if (!(event.data instanceof ArrayBuffer) || event.data.byteLength > 65552) return finish();
        for (const listener of data) listener(new Uint8Array(event.data));
        return;
      }
      try {
        if (typeof event.data !== "string" || event.data.length > 4096) return finish();
        const limits = JSON.parse(event.data);
        if (limits.type !== "tunnel_ready" ||
            ![[limits.maxFramePayloadBytes, 65536], [limits.initialStreamWindowBytes, 524288],
              [limits.initialConnectionWindowBytes, 4194304]].every(([value, max]) =>
              Number.isSafeInteger(value) && value > 0 && value <= max)) return finish();
        ready = true;
        clearTimeout(timer);
        resolve({
          ready: limits,
          async sendBinary(bytes) {
            if (closed || socket.bufferedAmount > 1048576) {
              finish();
              throw new Error("Browser tunnel closed");
            }
            socket.send(bytes);
          },
          onBinary(listener) { data.add(listener); return () => data.delete(listener); },
          onClose(listener) {
            if (closed) listener();
            else close.add(listener);
            return () => close.delete(listener);
          },
          close: finish,
        });
      } catch {
        finish();
      }
    });
  });
}

function installBrowserProxy(ipc, deps) {
  const { createBrowserProxyManager } = require("./dist/browser-features.cjs");
  const { ownsRenderer, endpoint, profileAllowed, releaseGuests } = deps;
  let owner = null;
  let pending = null;
  let disposing = Promise.resolve();
  const trusted = event => owner && event.sender === owner.contents &&
    event.senderFrame === owner.frame && ownsRenderer(event);
  const alive = candidate => owner === candidate && !candidate.contents.isDestroyed() &&
    candidate.frame === candidate.contents.mainFrame &&
    ownsRenderer({ sender: candidate.contents, senderFrame: candidate.frame });
  const manager = createBrowserProxyManager({
    getSessionForPartition: name => session.fromPartition(name),
    openTunnelWire: ({ target, ticket }) => openLocalWire(target, ticket),
    requestTicket(serverId) {
      const candidate = owner;
      if (!candidate || !alive(candidate) || candidate.serverId !== serverId || pending) {
        return Promise.reject(new Error("Browser tunnel owner unavailable"));
      }
      return new Promise((resolve, reject) => {
        const requestId = randomUUID();
        const timer = setTimeout(() => cancel(), 5000);
        pending = { requestId, timer, resolve, reject };
        candidate.frame.send("paseo:event:browser-proxy-ticket-request", { requestId, serverId });
      });
    },
    onStatusChange(status) {
      if (owner && alive(owner)) owner.frame.send("paseo:event:browser-proxy-status", status);
    },
  });
  function cancel() {
    if (!pending) return;
    const request = pending;
    pending = null;
    clearTimeout(request.timer);
    request.reject(new Error("Browser tunnel ticket unavailable"));
  }
  function invalidate() {
    const displaced = owner;
    if (!displaced) return disposing;
    owner = null;
    cancel();
    displaced.contents.removeListener("did-start-navigation", displaced.navigate);
    displaced.contents.removeListener("render-process-gone", displaced.end);
    displaced.contents.removeListener("destroyed", displaced.end);
    releaseGuests(displaced.contents);
    disposing = manager.releaseHostProxy(displaced.serverId);
    return disposing;
  }
  ipc.handle("paseo:browser-proxy:ensure-host", async (event, input) => {
    const target = endpoint();
    const slug = input?.profileSlug ?? "default";
    if (!ownsRenderer(event) || !target || !localEndpoint.test(target.listen) ||
        input?.serverId !== target.serverId || input.target !== target.listen || !profileAllowed(slug)) {
      throw new Error("Local browser proxy target refused");
    }
    await disposing;
    if (!ownsRenderer(event) || endpoint()?.listen !== target.listen || !profileAllowed(slug)) {
      throw new Error("Local browser proxy target moved");
    }
    if (owner && !trusted(event)) throw new Error("Browser proxy belongs to another window");
    if (!owner) {
      owner = { contents: event.sender, frame: event.senderFrame, serverId: target.serverId };
      const claimed = owner;
      claimed.end = () => { if (owner === claimed) void invalidate(); };
      claimed.navigate = ({ isMainFrame, isSameDocument }) => {
        if (isMainFrame && !isSameDocument) claimed.end();
      };
      event.sender.on("did-start-navigation", claimed.navigate);
      event.sender.once("render-process-gone", claimed.end);
      event.sender.once("destroyed", claimed.end);
    }
    return manager.ensureHostProxy({
      serverId: target.serverId, target: target.listen, profileSlug: slug,
      forceReconnect: input.forceReconnect === true,
    });
  });
  ipc.handle("paseo:browser-proxy:deliver-ticket", (event, input) => {
    if (!trusted(event) || !pending || input?.requestId !== pending.requestId) return;
    if (typeof input.ticket !== "string" || !validTicket.test(input.ticket)) return cancel();
    const request = pending;
    pending = null;
    clearTimeout(request.timer);
    request.resolve(input.ticket);
  });
  ipc.handle("paseo:browser-proxy:get-status", (event, serverId) =>
    trusted(event) && serverId === owner.serverId ? manager.getHostProxyStatus(serverId) : null);
  ipc.handle("paseo:browser-proxy:release-host", (event, serverId) => {
    if (trusted(event) && serverId === owner.serverId) return invalidate();
  });
  return {
    allows(contents, partition) {
      return owner?.contents === contents && alive(owner) &&
        manager.getHostProxyStatus(owner.serverId)?.status === "ready" &&
        manager.isAllowedHostPartition(partition);
    },
    invalidate,
    releaseProfile: slug => manager.releaseProfile(slug),
    async dispose() {
      await invalidate();
      await manager.disposeAll();
    },
  };
}

module.exports = { installBrowserProxy };
