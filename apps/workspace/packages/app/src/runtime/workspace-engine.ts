import { useSyncExternalStore } from "react";

interface Exports {
  memory: WebAssembly.Memory;
  reserve_input(length: number): number;
  process_workspace(): number;
  result_bytes(): number;
}

export type WorkspaceEngine = <Result>(request: object) => Result | undefined;

export function bindWorkspaceEngine(exports: Exports): WorkspaceEngine {
  const encode = new TextEncoder();
  const decode = new TextDecoder();
  return <Result>(request: object): Result | undefined => {
    try {
      const bytes = encode.encode(JSON.stringify(request));
      const input = exports.reserve_input(bytes.length);
      if (!input) return;
      new Uint8Array(exports.memory.buffer, input, bytes.length).set(bytes);
      const length = exports.process_workspace();
      if (!length) return;
      const result = new Uint8Array(
        exports.memory.buffer,
        exports.result_bytes(),
        length
      );
      return JSON.parse(decode.decode(result)) as Result;
    } catch {
      return;
    }
  };
}

let engine: WorkspaceEngine | undefined;
let loaded = false;
let nextId = 0;
const listeners = new Set<() => void>();
const read = () => engine;
const unavailable = () => undefined;

export function nextWorkspaceModelId(): number {
  return ++nextId;
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  if (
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
  return () => {
    listeners.delete(listener);
  };
}

export function useWorkspaceEngine(): WorkspaceEngine | undefined {
  return useSyncExternalStore(subscribe, read, unavailable);
}
