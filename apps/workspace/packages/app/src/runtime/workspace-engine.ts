import { useSyncExternalStore } from "react";

interface Exports {
  memory: WebAssembly.Memory;
  reserve_input(length: number): number;
  process_workspace(): number;
  result_bytes(): number;
}

export type WorkspaceEngine = <Result>(request: object) => Result | undefined;

export interface WorkspaceTiming {
  encodeMs: number;
  wasmMs: number;
  decodeMs: number;
  inputBytes: number;
  outputBytes: number;
}

export function bindWorkspaceEngine(
  exports: Exports,
  profile?: (request: object, timing: WorkspaceTiming) => void
): WorkspaceEngine {
  const encode = new TextEncoder();
  const decode = new TextDecoder();
  return <Result>(request: object): Result | undefined => {
    try {
      const started = profile ? performance.now() : 0;
      const bytes = encode.encode(JSON.stringify(request));
      const input = exports.reserve_input(bytes.length);
      if (!input) return;
      new Uint8Array(exports.memory.buffer, input, bytes.length).set(bytes);
      const crossing = profile ? performance.now() : 0;
      const length = exports.process_workspace();
      const returned = profile ? performance.now() : 0;
      if (!length) return;
      const result = new Uint8Array(
        exports.memory.buffer,
        exports.result_bytes(),
        length
      );
      const value = JSON.parse(decode.decode(result)) as Result;
      profile?.(request, {
        encodeMs: crossing - started,
        wasmMs: returned - crossing,
        decodeMs: performance.now() - returned,
        inputBytes: bytes.length,
        outputBytes: length,
      });
      return value;
    } catch {
      return;
    }
  };
}

function nativeEngine(): WorkspaceEngine | undefined {
  const bridge = (
    globalThis as typeof globalThis & {
      pilsnerNativeProjection?: {
        version: number;
        workspace(input: string): string | null;
      };
    }
  ).pilsnerNativeProjection;
  if (bridge?.version !== 1 || typeof bridge.workspace !== "function") return;
  return <Result>(request: object): Result | undefined => {
    try {
      const result = bridge.workspace(JSON.stringify(request));
      return typeof result === "string"
        ? (JSON.parse(result) as Result)
        : undefined;
    } catch {
      return;
    }
  };
}

let engine: WorkspaceEngine | undefined;
let loaded = false;
let nextId = 0;
const listeners = new Set<() => void>();
const read = () => (engine ??= nativeEngine());
const unavailable = () => undefined;

export function nextWorkspaceModelId(): number {
  return ++nextId;
}

function loadWebEngine() {
  if (
    !read() &&
    !loaded &&
    typeof document !== "undefined" &&
    typeof WebAssembly !== "undefined"
  ) {
    loaded = true;
    void (async () => {
      try {
        const { instance } = await WebAssembly.instantiateStreaming(
          fetch("/pilsner-engine.wasm"),
          {}
        );
        const exports = instance.exports as unknown as Exports;
        if (typeof exports.process_workspace !== "function") return;
        engine = bindWorkspaceEngine(exports);
        for (const update of listeners) update();
      } catch {
        // Older web assets and native clients retain the TypeScript projection.
      }
    })();
  }
}

export function readWorkspaceEngine(): WorkspaceEngine | undefined {
  loadWebEngine();
  return read();
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  loadWebEngine();
  return () => {
    listeners.delete(listener);
  };
}

export function useWorkspaceEngine(): WorkspaceEngine | undefined {
  return useSyncExternalStore(subscribe, read, unavailable);
}
