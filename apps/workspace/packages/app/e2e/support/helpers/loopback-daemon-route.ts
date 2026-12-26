import { once } from "node:events";
import { WebSocket, WebSocketServer } from "ws";
import { rustHostTicket } from "./rust-host";

/** A second TCP route to one registered worker daemon. The credential stays in Node. */
export async function startLoopbackDaemonRoute(port: number, browserOrigin: string) {
  if (!rustHostTicket(port) || new URL(browserOrigin).hostname !== "localhost") {
    throw new Error("Expected a registered Rust fixture and its local web origin");
  }
  const proxy = new WebSocketServer({ host: "127.0.0.1", port: 0, maxPayload: 2 ** 24 });
  await once(proxy, "listening");
  const address = proxy.address();
  if (!address || typeof address === "string") throw new Error("Missing fixture listener");
  proxy.on("connection", (browser, request) => {
    if (request.headers.origin !== browserOrigin || request.url !== "/ws") {
      browser.close(1008, "Unexpected fixture route");
      return;
    }
    const daemon = new WebSocket(`ws://127.0.0.1:${port}/ws`);
    const pending: Array<() => void> = [];
    let authenticated = false;
    const close = () => {
      browser.terminate();
      daemon.terminate();
    };
    for (const socket of [browser, daemon]) {
      socket.on("error", close);
      socket.on("close", close);
    }
    daemon.on("open", () => {
      for (const send of pending.splice(0)) send();
    });
    daemon.on("message", (data, binary) => browser.send(data, { binary }));
    browser.on("message", (data, binary) => {
      if (!authenticated) {
        const credential = rustHostTicket(port);
        try {
          if (binary || !credential) throw new Error("Invalid fixture hello");
          const parsed = JSON.parse(data.toString());
          if (parsed.type !== "hello") throw new Error("Expected fixture hello");
          data = Buffer.from(JSON.stringify({
            ...parsed,
            auth: { kind: "localCredential", token: credential },
          }));
          authenticated = true;
        } catch {
          close();
          return;
        }
      }
      const send = () => daemon.send(data, { binary });
      if (daemon.readyState === WebSocket.OPEN) send();
      else if (pending.length < 32) pending.push(send);
      else close();
    });
  });
  return {
    endpoint: `localhost:${address.port}`,
    async close() {
      for (const socket of proxy.clients) socket.terminate();
      await new Promise<void>((resolve) => proxy.close(() => resolve()));
    },
  };
}
