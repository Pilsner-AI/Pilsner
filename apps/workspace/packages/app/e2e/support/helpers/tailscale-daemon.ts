// Test-only Tailscale status/listener adapter around an isolated Rust host.
import { createServer, type Server } from "node:http";
import { once } from "node:events";
import { WebSocket, WebSocketServer } from "ws";
import { startIsolatedHostDaemon } from "./isolated-host-daemon";
import { registerRustTestAdapter, rustHostTicket, rustTestAdapterMarker } from "./rust-host";

export async function startTailscaleTestDaemon(
  origin: string,
  options?: { initialAvailable?: boolean; supported?: boolean },
) {
  if (!/^http:\/\/localhost:\d+$/u.test(new URL(origin).origin) || process.platform !== "linux") {
    throw new Error("The Tailscale adapter is loopback-only");
  }
  const host = await startIsolatedHostDaemon("tailscale-pairing-fixture");
  const token = rustHostTicket(host.port);
  if (!token) {
    await host.close();
    throw new Error("No isolated Rust host credential");
  }
  let available = options?.initialAvailable ?? true;
  const supported = options?.supported ?? true;
  let secondary: ReturnType<typeof listener> | undefined;
  let port: number;

  const status = (overTailscale: boolean) => ({
    state: !available ? "unavailable" : secondary ? "on" : "off",
    ip: available ? "127.0.0.2" : null,
    address: secondary ? `127.0.0.2:${port}` : null,
    disconnectsCurrentConnection: overTailscale && !!secondary,
  });
  const listeners = () => (secondary ? [{ address: `127.0.0.2:${port}`, state: "listening" }] : []);

  function listener(overTailscale: boolean, listenPort: number) {
    const server: Server = createServer((request, reply) => {
      reply.writeHead(request.url === "/api/health" ? 200 : 404).end();
    });
    const sockets = new WebSocketServer({ noServer: true, maxPayload: 1024 * 1024 });
    server.on("upgrade", (request, socket, head) => {
      if (
        request.url?.split("?")[0] !== "/ws" ||
        request.headers.origin !== new URL(origin).origin
      ) {
        socket.destroy();
        return;
      }
      sockets.handleUpgrade(request, socket, head, (peer) => sockets.emit("connection", peer));
    });
    sockets.on("connection", (peer) => {
      const upstream = new WebSocket(`ws://127.0.0.1:${host.port}/ws`);
      const pending: Array<() => void> = [];
      const close = () => {
        peer.terminate();
        upstream.terminate();
      };
      peer.on("error", close).on("close", close);
      upstream.on("error", close).on("close", close);
      upstream.on("open", () => pending.splice(0).forEach((send) => send()));
      upstream.on("message", (bytes, binary) => {
        if (binary) return peer.send(bytes, { binary });
        const frame = JSON.parse(bytes.toString());
        if (frame.message?.type === "status" && frame.message.payload.features) {
          if (supported) frame.message.payload.features.tailscale = true;
          else delete frame.message.payload.features.tailscale;
          delete frame.message.payload.features.frameCodecs;
        } else if (frame.message?.type === "daemon.get_status.response") {
          if (supported) {
            frame.message.payload.tailscale = status(overTailscale);
            frame.message.payload.extraListeners = listeners();
          } else {
            delete frame.message.payload.tailscale;
            delete frame.message.payload.extraListeners;
          }
        }
        peer.send(JSON.stringify(frame));
      });
      peer.on("message", (bytes, binary) => {
        if (binary) {
          if (upstream.readyState === WebSocket.OPEN) upstream.send(bytes, { binary });
          return;
        }
        const frame = JSON.parse(bytes.toString());
        if (frame.type === "hello") {
          if (frame.auth?.token !== rustTestAdapterMarker) {
            close();
            return;
          }
          frame.auth = { kind: "localCredential", token };
          if (frame.capabilities) delete frame.capabilities.frame_codecs;
        }
        const message = frame.message;
        if (message?.type === "daemon.tailscale.set.request") {
          void (async () => {
            const old = secondary;
            const confirmationRequired =
              !!old && overTailscale && !message.enabled && !message.confirmed;
            if (!confirmationRequired) {
              if (message.enabled && available && !secondary) {
                secondary = listener(true, port);
                await secondary.ready;
              } else if (!message.enabled) {
                secondary = undefined;
              }
            }
            peer.send(
              JSON.stringify({
                type: "session",
                message: {
                  type: "daemon.tailscale.set.response",
                  payload: {
                    requestId: message.requestId,
                    confirmationRequired,
                    tailscale: status(overTailscale),
                    extraListeners: listeners(),
                  },
                },
              }),
              () => {
                if (old && !secondary) void old.close();
              },
            );
          })().catch(close);
          return;
        }
        const send = () => upstream.send(JSON.stringify(frame));
        if (upstream.readyState === WebSocket.OPEN) send();
        else if (pending.length < 8) pending.push(send);
        else close();
      });
    });
    const ready = once(
      server.listen(listenPort, overTailscale ? "127.0.0.2" : "127.0.0.1"),
      "listening",
    );
    return {
      server,
      ready,
      async close() {
        for (const socket of sockets.clients) socket.terminate();
        sockets.close();
        await new Promise<void>((resolve) => server.close(() => resolve()));
      },
    };
  }

  const primary = listener(false, 0);
  try {
    await primary.ready;
    const address = primary.server.address();
    if (!address || typeof address === "string") throw new Error("Missing loopback listener");
    port = address.port;
    const unregister = registerRustTestAdapter(port);
    return {
      port,
      serverId: host.serverId,
      tailscaleAddress: `127.0.0.2:${port}`,
      async setTailscaleAvailable(next: boolean) {
        available = next;
        if (!available && secondary) {
          const old = secondary;
          secondary = undefined;
          await old.close();
        }
      },
      async close() {
        unregister();
        await secondary?.close();
        await primary.close();
        await host.close();
      },
    };
  } catch (error) {
    await primary.close();
    await host.close();
    throw error;
  }
}
