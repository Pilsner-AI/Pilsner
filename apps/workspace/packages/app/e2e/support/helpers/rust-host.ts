import { readFileSync } from "node:fs";
import path from "node:path";
import type { BrowserContext, Page } from "@playwright/test";

// Only hosts started by this worker can participate. Read the current ticket at
// connection time: a restarted daemon invalidates its predecessor's credential.
const homes = new Map<number, string>();
const adapterEndpoints = new Set<string>();
const installed = new WeakSet<BrowserContext>();

export const rustTestAdapterMarker = "test-adapter-only";

export function registerRustTestAdapter(port: number): () => void {
  const endpoints = [`127.0.0.1:${port}`, `127.0.0.2:${port}`];
  for (const endpoint of endpoints) adapterEndpoints.add(endpoint);
  return () => {
    for (const endpoint of endpoints) adapterEndpoints.delete(endpoint);
  };
}

export function registerRustHost(port: number, home: string): void {
  homes.set(port, home);
}

export function unregisterRustHost(port: number): void {
  homes.delete(port);
}

export function rustHostTicket(port: number): string | undefined {
  const home = homes.get(port);
  if (!home) return undefined;
  try {
    const runtime = path.join(home, "runtime");
    const endpoint = JSON.parse(readFileSync(path.join(runtime, "endpoint.json"), "utf8"));
    if (endpoint.listen !== `127.0.0.1:${port}`) return undefined;
    return readFileSync(path.join(runtime, "local-credential"), "utf8").trim();
  } catch {
    return undefined;
  }
}

export async function installRustHostBridge(
  page: Page,
  port: number,
  baseURL?: string,
): Promise<void> {
  if (!process.env.PILSNER_E2E_BINARY) return;
  const context = page.context();
  if (installed.has(context)) return;
  const origin = new URL(baseURL ?? `http://localhost:${process.env.E2E_METRO_PORT}`).origin;
  if (!/^http:\/\/localhost:\d+$/u.test(origin)) throw new Error("Unexpected test origin");
  await context.exposeBinding("pilsnerFixtureTicket", ({ frame }, target: string) => {
    if (frame.parentFrame() || new URL(frame.url()).origin !== origin) return undefined;
    if (adapterEndpoints.has(target)) return rustTestAdapterMarker;
    const match = /^127\.0\.0\.1:(\d+)$/u.exec(target);
    return match ? rustHostTicket(Number(match[1])) : undefined;
  });
  await context.addInitScript(
    ({ origin, listen, serverId }) => {
      if (window.top !== window || location.origin !== origin) return;
      const key = "@pilsner:e2e-local-listen";
      const idKey = "@pilsner:e2e-local-server-id";
      let current = localStorage.getItem(key) ?? listen;
      let currentServerId = localStorage.getItem(idKey) ?? serverId;
      const bridge = globalThis as typeof globalThis & {
        pilsnerLocalHost?: unknown;
        pilsnerFixtureTicket: (target: string) => Promise<string | undefined>;
      };
      bridge.pilsnerLocalHost = {
        current: () => current,
        serverId: () => currentServerId,
        setCurrent: (next: string, nextServerId: string) => {
          current = next;
          currentServerId = nextServerId;
          localStorage.setItem(key, next);
          localStorage.setItem(idKey, nextServerId);
        },
        onMove: () => undefined,
        ticket: async (target: string) =>
          target === current ? bridge.pilsnerFixtureTicket(target) : undefined,
      };
    },
    { origin, listen: `127.0.0.1:${port}`, serverId: process.env.E2E_SERVER_ID },
  );
  installed.add(context);
}
