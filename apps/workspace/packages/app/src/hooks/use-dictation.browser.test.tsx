import { act, renderHook } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { DaemonClient } from "@getpaseo/client/internal/daemon-client";
import type { DictationAudioSourceConfig } from "./use-dictation-audio-source.types";
import { useDictation } from "./use-dictation";

const audio = vi.hoisted(() => ({
  start: vi.fn(async () => {}),
  stop: vi.fn(async () => {}),
  send: (_pcm: string) => {},
}));
vi.mock("@/hooks/use-dictation-audio-source", () => ({
  useDictationAudioSource: (config: DictationAudioSourceConfig) => {
    audio.send = config.onPcmSegment;
    return { start: audio.start, stop: audio.stop, volume: 0, isPaused: false };
  },
}));
const ask = vi.hoisted(() => vi.fn<(options: { message: string }) => Promise<boolean>>());
vi.mock("@/utils/confirm-dialog", () => ({ confirmDialog: ask }));

function host(serverId: string) {
  let destination: string | null = serverId;
  let notify: ((state: { status: string }) => void) | undefined;
  return {
    get isConnected() { return destination !== null; },
    getLastServerInfoMessage: () => destination
      ? { serverId: destination, hostname: destination + ".local" }
      : null,
    changeConnection(id: string | null) {
      destination = id;
      notify?.({ status: id ? "connected" : "disconnected" });
    },
    subscribeRawMessages: () => () => {},
    subscribeConnectionStatus: (listener: (state: { status: string }) => void) => {
      notify = listener;
      return () => { notify = undefined; };
    },
    on: () => () => {},
    startDictationStream: vi.fn(async () => {}),
    sendDictationStreamChunk: vi.fn(),
    cancelDictationStream: vi.fn(),
  };
}

function mount(initialProps = host("first")) {
  return renderHook(
    (client) => useDictation({ client: client as unknown as DaemonClient, onTranscript: vi.fn() }),
    { initialProps },
  );
}

afterEach(() => vi.clearAllMocks());

describe("dictation consent", () => {
  it.each(["no frames", "empty response"])("ends a silent recording without inserting or sending (%s)", async cause => {
    ask.mockResolvedValueOnce(true);
    const target = host("first");
    let acknowledge: (message: unknown) => void = () => {};
    const client = {
      ...target,
      subscribeRawMessages: (listener: typeof acknowledge) => {
        acknowledge = listener;
        return () => { acknowledge = () => {}; };
      },
      sendDictationStreamChunk: (dictationId: string, ackSeq: number) =>
        acknowledge({ type: "dictation_stream_ack", payload: { dictationId, ackSeq } }),
      finishDictationStream: vi.fn(async (dictationId: string) => ({ dictationId, text: "  " })),
    };
    const onTranscript = vi.fn();
    const onEmptyTranscript = vi.fn();
    const hook = renderHook(() => useDictation({
      client: client as unknown as DaemonClient, onTranscript, onEmptyTranscript,
    }));
    await act(() => hook.result.current.startDictation());
    if (cause === "empty response") audio.send("AAAAAA==");
    await act(() => hook.result.current.confirmDictation());
    expect(hook.result.current.status).toBe("idle");
    expect(hook.result.current.isRecording).toBe(false);
    expect(onTranscript).not.toHaveBeenCalled();
    expect(onEmptyTranscript).toHaveBeenCalledOnce();
    expect(target.cancelDictationStream).toHaveBeenCalledTimes(cause === "no frames" ? 1 : 0);
    expect(client.finishDictationStream).toHaveBeenCalledTimes(cause === "empty response" ? 1 : 0);
    hook.unmount();
  });

  it("releases the microphone when the initial stream loses its connection", async () => {
    ask.mockResolvedValueOnce(true);
    const client = host("first");
    let reject!: (err: Error) => void;
    client.startDictationStream.mockImplementationOnce(() => new Promise<void>((_, fail) => {
      reject = fail;
    }));
    const hook = mount(client);
    let start!: Promise<void>;
    await act(async () => { start = hook.result.current.startDictation(); });
    audio.send("before disconnect");
    await act(async () => {
      reject(new Error("disconnected"));
      client.changeConnection(null);
      await start;
    });
    expect(hook.result.current.status).toBe("idle");
    expect(audio.stop).toHaveBeenCalledTimes(1);
    act(() => client.changeConnection("other"));
    await act(() => hook.result.current.confirmDictation());
    expect(client.sendDictationStreamChunk).not.toHaveBeenCalled();
    hook.unmount();
  });

  it("stops a recording when the same connection returns with a different host", async () => {
    ask.mockResolvedValueOnce(true).mockResolvedValueOnce(false);
    const client = host("first");
    const hook = mount(client);
    await act(() => hook.result.current.startDictation());
    act(() => client.changeConnection(null));
    audio.send("offline frame");
    act(() => client.changeConnection("other"));
    expect(hook.result.current.status).toBe("idle");
    expect(audio.stop).toHaveBeenCalledTimes(1);
    await act(() => hook.result.current.startDictation());
    expect(ask.mock.calls[1]?.[0].message).toContain("other.local");
    expect(client.sendDictationStreamChunk).not.toHaveBeenCalled();
    hook.unmount();
  });

  it("settles a canceled microphone request even when native startup rejects later", async () => {
    ask.mockResolvedValueOnce(true);
    let reject!: (err: Error) => void;
    audio.start.mockImplementationOnce(() => new Promise<void>((_, fail) => { reject = fail; }));
    const hook = mount();
    let start!: Promise<void>;
    await act(async () => { start = hook.result.current.startDictation(); });
    await act(() => hook.result.current.cancelDictation());
    reject(new Error("microphone unavailable"));
    await act(() => start);
    expect(hook.result.current.status).toBe("idle");
    expect(hook.result.current.startError).toBeNull();
    hook.unmount();
  });

  it("identifies the recipient, starts only after consent, and stops on a host switch", async () => {
    ask.mockResolvedValueOnce(false).mockResolvedValueOnce(true).mockResolvedValueOnce(false);
    const hook = mount();
    await act(() => hook.result.current.startDictation());
    expect(ask.mock.calls[0]?.[0].message).toContain("first.local");
    expect(ask.mock.calls[0]?.[0].message).toContain("OpenAI");
    expect(audio.start).not.toHaveBeenCalled();
    await act(() => hook.result.current.startDictation());
    expect(hook.result.current.isRecording).toBe(true);
    audio.send("old frame");
    const next = host("next");
    hook.rerender(next);
    expect(audio.stop).toHaveBeenCalled();
    expect(hook.result.current.isRecording).toBe(false);
    audio.send("late frame");
    await act(() => hook.result.current.startDictation());
    expect(ask.mock.calls[2]?.[0].message).toContain("next.local");
    expect(next.startDictationStream).not.toHaveBeenCalled();
    expect(next.sendDictationStreamChunk).not.toHaveBeenCalled();
    hook.unmount();
  });

  it("ignores confirmation from a host that was replaced while the dialog was open", async () => {
    let accept!: (value: boolean) => void;
    ask.mockImplementationOnce(() => new Promise((resolve) => { accept = resolve; }));
    const hook = mount();
    const pending = hook.result.current.startDictation();
    const next = host("next");
    hook.rerender(next);
    accept(true);
    await act(() => pending);
    expect(audio.start).not.toHaveBeenCalled();
    expect(next.startDictationStream).not.toHaveBeenCalled();
    hook.unmount();
  });
});
