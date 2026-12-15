import { requireOptionalNativeModule } from "expo-modules-core";

type ProjectionModule = {
  abiVersion(): number;
  workspace(input: Uint8Array): Uint8Array | null;
  timeline(input: Uint8Array): Promise<Uint8Array | null>;
};

const maxBytes = 16 * 1024 * 1024;

export function installNativeProjection(): void {
  const native =
    requireOptionalNativeModule<ProjectionModule>("PilsnerProjection");
  if (native?.abiVersion?.() !== 1) return;
  const encode = new TextEncoder();
  const decode = new TextDecoder();
  function inputBytes(input: string) {
    if (input.length > maxBytes) return;
    const bytes = encode.encode(input);
    if (bytes.byteLength <= maxBytes) return bytes;
  }
  const bridge = {
    version: 1,
    workspace(input: string) {
      const bytes = inputBytes(input);
      const result = bytes && native.workspace(bytes);
      return result ? decode.decode(result) : null;
    },
    async timeline(input: string) {
      const bytes = inputBytes(input);
      const result = bytes && (await native.timeline(bytes));
      return result ? decode.decode(result) : null;
    },
  };
  Object.assign(globalThis, { pilsnerNativeProjection: bridge });
}
