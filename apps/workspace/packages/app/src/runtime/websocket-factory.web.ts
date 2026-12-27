import { defaultWebSocketFactory } from "@getpaseo/client/internal/daemon-client-websocket-transport";
import type { WebSocketFactory } from "@getpaseo/client/internal/daemon-client-transport-types";

const browserWebSocketFactory: WebSocketFactory = (url, options) => {
  // Browser WebSockets abort the upgrade if a server declines a requested
  // subprotocol. Send the password in hello so a refusal reaches the UI.
  const protocols = options?.protocols?.filter((name) => !name.startsWith("paseo.bearer."));
  return defaultWebSocketFactory(url, protocols?.length ? { protocols } : undefined);
};

export function createAppWebSocketFactory(): WebSocketFactory {
  return browserWebSocketFactory;
}
