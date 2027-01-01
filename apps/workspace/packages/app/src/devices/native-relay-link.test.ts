import { afterEach, expect, test, vi } from "vitest";

const fixture = vi.hoisted(() => ({
  module: null as null | { link?: (input: Uint8Array) => Promise<Uint8Array | null> },
}));

vi.mock("expo-modules-core", () => ({
  requireOptionalNativeModule: (name: string) =>
    name === "PilsnerProjection" ? fixture.module : null,
}));

afterEach(() => {
  fixture.module = null;
  vi.resetModules();
});

test("does not offer relay access without the native link operation", async () => {
  fixture.module = {};
  const { nativeRelayLink } = await import("./native-relay-link.native");
  expect(nativeRelayLink).toBeNull();
});

test("sends UTF-8 JSON to the native method without exposing transport exceptions", async () => {
  const link = vi.fn(async (input: Uint8Array) => {
    const decoded = JSON.parse(new TextDecoder().decode(input));
    if (decoded.op === "list") return new TextEncoder().encode('{"ok":true,"result":[]}');
    throw new Error("Fixture exception with sensitive data");
  });
  fixture.module = { link };
  const { nativeRelayLink } = await import("./native-relay-link.native");
  expect(await nativeRelayLink?.({ op: "list" })).toEqual({ ok: true, result: [] });
  expect(
    await nativeRelayLink?.({
      op: "queue",
      registrationId: "reg_1",
      agentId: "agent_1",
      prompt: "Synthetic prompt",
      messageId: "msg_1",
    }),
  ).toEqual({ ok: false, error: "uncertain" });
  expect(link).toHaveBeenCalledTimes(2);
});

test("relays only an allowlisted host decision error and keeps a missing reply uncertain", async () => {
  const encode = (reply: unknown) => new TextEncoder().encode(JSON.stringify(reply));
  fixture.module = { link: vi.fn()
    .mockResolvedValueOnce(encode({ ok: false, error: "hostError", detail: "private fixture refusal" }))
    .mockResolvedValueOnce(null)
    .mockResolvedValueOnce(encode({ ok: false, error: "hostError" })) };
  const { nativeRelayLink } = await import("./native-relay-link.native");
  const request = {
    op: "research", registrationId: "reg_1", request: {
      type: "workspace.experiment.decision.request", requestId: "review_1",
      runId: "run_1", decision: "discard", reason: "Synthetic reason", idempotencyKey: "decision_1",
    },
  } as const;
  expect(await nativeRelayLink?.(request)).toEqual({ ok: false, error: "hostError" });
  expect(await nativeRelayLink?.(request)).toEqual({ ok: false, error: "uncertain" });
  expect(await nativeRelayLink?.({ op: "list" })).toEqual({ ok: false, error: "unavailable" });
});

test("queue distinguishes a sanitized host error from a missing reply", async () => {
  const error = new TextEncoder().encode(JSON.stringify({
    ok: false, error: "hostError", detail: "private fixture error",
  }));
  fixture.module = { link: vi.fn().mockResolvedValueOnce(error).mockResolvedValueOnce(null) };
  const { nativeRelayLink } = await import("./native-relay-link.native");
  const queue = {
    op: "queue", registrationId: "reg_1", agentId: "agent_1",
    prompt: "Synthetic prompt", messageId: "msg_1",
  } as const;
  expect(await nativeRelayLink?.(queue)).toEqual({ ok: false, error: "hostError" });
  expect(await nativeRelayLink?.(queue)).toEqual({ ok: false, error: "uncertain" });
});
