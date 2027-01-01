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
  return {
    isConnected: true,
    getLastServerInfoMessage: () => ({ serverId, hostname: serverId + ".local" }),
    subscribeRawMessages: () => () => {},
    subscribeConnectionStatus: () => () => {},
    on: () => () => {},
    startDictationStream: vi.fn(async () => {}),
    sendDictationStreamChunk: vi.fn(),
    cancelDictationStream: vi.fn(),
  };
}

function mount() {
  return renderHook(
    (client) => useDictation({ client: client as unknown as DaemonClient, onTranscript: vi.fn() }),
    { initialProps: host("first") },
  );
}

afterEach(() => vi.clearAllMocks());

describe("dictation consent", () => {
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
