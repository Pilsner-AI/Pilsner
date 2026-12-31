import { afterEach, describe, expect, it, vi } from "vitest";
import { createPilsnerPairingInvitation } from "./pilsner-pairing-invitation";
import { createPilsnerPairingQrImage } from "./pilsner-pairing-qr";

const token = "pilsner-invite-v1.fixture";
const offer = { url: token, relayEnabled: true };

describe("native pairing invitations", () => {
  afterEach(() => vi.useRealTimers());

  it("requests only on demand and prevents a second request while loading or ready", async () => {
    vi.useFakeTimers();
    const invitation = createPilsnerPairingInvitation();
    const request = vi.fn(async () => offer);
    expect(invitation.getState()).toEqual({ phase: "idle" });
    expect(invitation.getValidToken()).toBeNull();
    expect(request).not.toHaveBeenCalled();
    await Promise.all([invitation.generate(request), invitation.generate(request)]);
    await invitation.generate(request);
    expect(request).toHaveBeenCalledTimes(1);
    expect(invitation.getValidToken()).toBe(token);
  });

  it("discards a response from a closed sheet", async () => {
    const invitation = createPilsnerPairingInvitation();
    const start = Promise.withResolvers<typeof offer>();
    const previous = invitation.generate(() => start.promise);
    invitation.reset();
    const replacement = "pilsner-invite-v1.reopened";
    await invitation.generate(async () => ({ ...offer, url: replacement }));
    start.resolve(offer);
    await previous;
    expect(invitation.getValidToken()).toBe(replacement);
    invitation.reset();
    expect(invitation.getState()).toEqual({ phase: "idle" });
    expect(invitation.getValidToken()).toBeNull();
  });

  it("expires ten minutes from request start, including request latency", async () => {
    vi.useFakeTimers();
    const invitation = createPilsnerPairingInvitation();
    const start = Promise.withResolvers<typeof offer>();
    const awaiting = invitation.generate(() => start.promise);
    await vi.advanceTimersByTimeAsync(1000);
    start.resolve(offer);
    await awaiting;
    expect(invitation.getValidToken()).toBe(token);
    await vi.advanceTimersByTimeAsync(599_000);
    expect(invitation.getState()).toEqual({ phase: "expired" });
    expect(invitation.getValidToken()).toBeNull();
  });

  it("does not retain tokens when relay is disabled or expose details from invalid or failed offers", async () => {
    const invitation = createPilsnerPairingInvitation();
    await invitation.generate(async () => ({ ...offer, relayEnabled: false }));
    expect(invitation.getState()).toEqual({ phase: "unconfigured" });
    await invitation.generate(async () => ({ url: "", relayEnabled: false, error: "access denied" }));
    expect(invitation.getState()).toEqual({ phase: "error" });
    await invitation.generate(async () => ({ ...offer, url: "https://invalid.example/" }));
    expect(invitation.getState()).toEqual({ phase: "error" });
    await invitation.generate(async () => { throw new Error(token); });
    expect(invitation.getState()).toEqual({ phase: "error" });
    expect(invitation.getValidToken()).toBeNull();
  });

  it("uses a shorter advertised lifetime without extending the ten-minute limit", async () => {
    vi.useFakeTimers();
    const invitation = createPilsnerPairingInvitation();
    await invitation.generate(async () => ({ ...offer, expiresInMs: 1000 }));
    await vi.advanceTimersByTimeAsync(1000);
    expect(invitation.getValidToken()).toBeNull();
    await invitation.generate(async () => ({ ...offer, expiresInMs: 900_000 }));
    await vi.advanceTimersByTimeAsync(600_000);
    expect(invitation.getValidToken()).toBeNull();
  });

  it("keeps every dark QR run inside a four-module quiet zone", () => {
    const image = createPilsnerPairingQrImage(`${token}${"x".repeat(120)}`);
    const runs = [...image.path.matchAll(/M(\d+) (\d+)h(\d+)v1h-\3z/g)].map((match) => ({
      x: Number(match[1]),
      y: Number(match[2]),
      width: Number(match[3]),
    }));
    expect(runs.length).toBeGreaterThan(0);
    expect(Math.min(...runs.map((run) => run.x))).toBeGreaterThanOrEqual(4);
    expect(Math.min(...runs.map((run) => run.y))).toBeGreaterThanOrEqual(4);
    expect(Math.max(...runs.map((run) => run.x + run.width))).toBeLessThanOrEqual(image.size - 4);
    expect(Math.max(...runs.map((run) => run.y))).toBeLessThan(image.size - 4);
  });
});
