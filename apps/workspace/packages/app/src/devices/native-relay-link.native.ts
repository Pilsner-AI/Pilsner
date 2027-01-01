import { requireOptionalNativeModule } from "expo-modules-core";
import type { RelayLink, RelayReply } from "./native-relay-link-contract";

const native = requireOptionalNativeModule<{
  link(input: Uint8Array): Promise<Uint8Array | null>;
}>("PilsnerProjection");

export const nativeRelayLink: RelayLink | null =
  typeof native?.link === "function"
    ? async (request) => {
        const wireType = "request" in request ? (request.request as { type: string }).type : "";
        const write = request.op === "queue" || request.op === "join" || (request.op !== "memory" &&
          request.op !== "packageInventory" && request.op !== "swarmHandoffs" && wireType !== "" &&
          !wireType.endsWith(".list.request") && !wireType.endsWith(".inspect.request"));
        const fallback = { ok: false, error: write ? "uncertain" : "unavailable" } as const;
        try {
          const input = new TextEncoder().encode(JSON.stringify(request));
          const output = await native.link(input);
          if (!output) return fallback;
          const reply = JSON.parse(new TextDecoder().decode(output)) as RelayReply<unknown>;
          if (reply?.ok === true && Object.hasOwn(reply, "result")) return reply as never;
          if (
            reply?.ok === false &&
            (reply.error === "invalid" ||
              reply.error === "unavailable" ||
              reply.error === "uncertain" ||
              (reply.error === "hostError" && (request.op === "queue" ||
                (request.op === "research" && wireType === "workspace.experiment.decision.request"))))
          ) {
            return { ok: false, error: reply.error };
          }
        } catch {
          // Transport details can contain invitation data.
        }
        return fallback;
      }
    : null;
