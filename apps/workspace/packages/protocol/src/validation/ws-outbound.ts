import { ZodRealError } from "zod";
import type { z } from "zod";
import {
  SessionOutboundMessageValidators,
  WSOutboundEnvelope,
} from "../generated/validation/ws-outbound.aot.js";
import { SessionOutboundMessageSchema, type SessionOutboundMessage, type WSOutboundMessage } from "../messages.js";
import { safeParseSkippingUnknownVariants, type WireReadResult } from "./unknown-variants.js";

type ValidationResult<T> = { success: true; data: T } | { success: false; error: z.ZodError };

interface GeneratedValidator<T> {
  safeParse(input: unknown): ValidationResult<T>;
}

// zod-aot emits runtime JavaScript from the envelope and message schemas but not its TypeScript surface.
// Protocol regression tests cover the patched compiler cases behind this boundary.
const envelopeValidator = WSOutboundEnvelope as GeneratedValidator<WSOutboundMessage>;
const sessionMessageValidators = SessionOutboundMessageValidators as Record<
  SessionOutboundMessage["type"],
  GeneratedValidator<SessionOutboundMessage>
>;

// The message validator reports paths relative to the message, nested issues included.
function underMessage(issue: z.core.$ZodIssue): z.core.$ZodIssue {
  const path = ["message", ...issue.path];
  switch (issue.code) {
    case "invalid_union":
      return issue.inclusive === false
        ? { ...issue, path }
        : { ...issue, path, errors: issue.errors.map((branch) => branch.map(underMessage)) };
    case "invalid_key":
    case "invalid_element":
      return { ...issue, path, issues: issue.issues.map(underMessage) };
    default:
      return { ...issue, path };
  }
}

/**
 * Validates one daemon message. List elements with a variant this client does not know are
 * skipped and reported in `skipped`; see `unknown-variants.ts`.
 */
export function validateWSOutboundMessage(input: unknown): WireReadResult<WSOutboundMessage> {
  // A Hub pin may never vanish through the forward-compatibility list pruning.
  if (field(input, "type") === "session" && hasHubMeasurement(field(input, "message"))) {
    const exact = validateExactly(input);
    return exact.success ? { ...exact, skipped: [] } : { ...exact, unknownVariant: false };
  }
  return safeParseSkippingUnknownVariants({ safeParse: validateExactly }, input);
}

function field(value: unknown, key: string): unknown {
  return typeof value === "object" && value !== null ? (value as Record<string, unknown>)[key] : undefined;
}

function hasHubMeasurement(message: unknown): boolean {
  function pinned(definition: unknown) {
    const nodes = field(definition, "nodes");
    return Array.isArray(nodes) && nodes.some(node =>
      field(node, "hubMeasurement") !== undefined || field(node, "topology") === "hub");
  }
  const payload = field(message, "payload");
  switch (field(message, "type")) {
    case "workspace.swarm.list.response": {
      const swarms = field(payload, "swarms");
      return Array.isArray(swarms) && swarms.some(pinned);
    }
    case "workspace.swarm.inspect.response":
      return pinned(field(payload, "pairedRunDefinition")) || pinned(field(payload, "swarm"));
    case "workspace.swarm.create.response":
    case "workspace.swarm.draft.response":
      return pinned(field(payload, "swarm"));
    default:
      return false;
  }
}

function validateExactly(input: unknown): ValidationResult<WSOutboundMessage> {
  const envelope = envelopeValidator.safeParse(input);
  if (!envelope.success || envelope.data.type !== "session") {
    return envelope;
  }
  const message = envelope.data.message;
  // Only pinned graphs need the cross-field and whole-graph refinements.
  const result = hasHubMeasurement(message) ? SessionOutboundMessageSchema.safeParse(message) :
    sessionMessageValidators[message.type].safeParse(message);
  if (!result.success) {
    return { success: false, error: new ZodRealError(result.error.issues.map(underMessage)) };
  }
  // Message validators return a new object when they apply defaults.
  if (result.data === message) {
    return envelope;
  }
  return { success: true, data: { ...envelope.data, message: result.data } };
}
