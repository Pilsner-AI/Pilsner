import type { EvaluatedPlugin } from "./types";

// Apple Store renderers cannot run client scripts supplied by a host.
export function runPluginClientBundle(): EvaluatedPlugin {
  throw new Error("Client plugin execution is unavailable in this build.");
}
