import {
  buildDirectConnectionUri,
  defaultPortForDirectScheme,
  isPairingLink,
  parseDirectConnectionAddress,
  parseDirectConnectionPaste,
  resolveDirectHostDraft,
  resolveDirectSchemeTls,
  type DirectConnectionHostLabels,
} from "@/components/direct-connection-host";
import { parseConnectionOfferFromUrl } from "@getpaseo/protocol/connection-offer";
import {
  parseConnectionUri,
  parseRelayConnectionUri,
  serializeConnectionUri,
} from "@/utils/daemon-endpoints";

/**
 * What the Direct connection step holds. The mode is the input: a hidden mode keeps no values,
 * so Connect can only read what the user sees.
 */
export type DirectConnectionInput = DirectConnectionForm | DirectConnectionUri;

export type DirectConnectionMode = DirectConnectionInput["mode"];

export interface DirectConnectionForm {
  mode: "form";
  host: string;
  port: string;
  useTls: boolean;
  password: string;
}

export interface DirectConnectionUri {
  mode: "uri";
  uri: string;
  /** The password a host asked for after Connect. Null until a host rejects the connection. */
  prompt: { host: string; password: string } | null;
}

export type ResolvedDirectConnection =
  | { kind: "direct"; uri: string; endpoint: string; useTls: boolean; password?: string }
  | { kind: "relay"; link: string; password?: string };

const DEFAULT_PORT = "7878";

/** Only recognizable local addresses default to plain WebSocket. Never infer locality from DNS. */
function defaultTlsForHost(host: string): boolean {
  const name = host.toLowerCase().replace(/\.$/, "");
  if (!name || name === "localhost" || name.endsWith(".localhost") || name.endsWith(".local")) {
    return false;
  }
  if (name.includes(":")) {
    try {
      const ipv6 = new URL(`http://[${name}]/`).hostname.replace(/^\[|\]$/g, "");
      return ipv6 !== "::1" && !/^(?:f[cd][\da-f]{2}|fe[89ab][\da-f]):/.test(ipv6);
    } catch {
      return true;
    }
  }
  if (!/^(?:0|[1-9]\d{0,2})(?:\.(?:0|[1-9]\d{0,2})){3}$/.test(name)) return true;
  const [a, b, ...rest] = name.split(".").map(Number);
  if ([a, b, ...rest].some((part) => part > 255)) return true;
  return !(
    a === 127 || a === 10 ||
    (a === 172 && b >= 16 && b <= 31) ||
    (a === 192 && b === 168) ||
    (a === 169 && b === 254)
  );
}

function tlsForFormAddress(input: DirectConnectionForm, host: string, explicit?: boolean): boolean {
  if (explicit !== undefined) return explicit;
  const previous = parseDirectConnectionAddress(input.host);
  // A plain-WebSocket choice for one host must not carry over to another address.
  return previous.host.toLowerCase() === host.toLowerCase() ? input.useTls : defaultTlsForHost(host);
}

export function openDirectConnection(): DirectConnectionForm {
  return { mode: "form", host: "", port: DEFAULT_PORT, useTls: false, password: "" };
}

/** Converts the input to the other mode. A pairing link stays a URI; see `canSwitchToForm`. */
export function switchMode(
  input: DirectConnectionInput,
  mode: DirectConnectionMode,
): DirectConnectionInput {
  if (input.mode === mode) return input;
  if (input.mode === "form") return { mode: "uri", uri: formToUri(input), prompt: null };
  if (!canSwitchToForm(input)) return input;
  return uriToForm(input.uri);
}

export function canSwitchToForm(input: DirectConnectionInput): boolean {
  return input.mode === "form" || !isPairingLink(input.uri);
}

/**
 * Commits a manually typed `host:port`, URI, or pairing link sitting in Host into the form's
 * structured fields (or URI mode for pairing links) once the user leaves Host or submits.
 */
export function commitHost(input: DirectConnectionInput): DirectConnectionInput {
  if (input.mode !== "form") return input;
  return pasteDirectConnection(input, input.host) ?? input;
}

function commitDirectFormHost(input: DirectConnectionForm): DirectConnectionForm {
  const committed = pasteDirectConnection(input, input.host);
  return committed && committed.mode === "form" ? committed : input;
}

function updateForm(
  input: DirectConnectionForm,
  fields: Partial<Omit<DirectConnectionForm, "mode">>,
): DirectConnectionForm {
  const next = { ...input, ...fields };
  if (!input.password || fields.password !== undefined) return next;
  // A password supplied for one destination must not follow an address edit or TLS downgrade.
  const from = resolveDirectHostDraft(input);
  const to = resolveDirectHostDraft(next);
  if (from.host.toLowerCase() !== to.host.toLowerCase() || from.port !== to.port ||
      (from.useTls && !to.useTls)) {
    next.password = "";
  }
  return next;
}

export function editForm(
  input: DirectConnectionInput,
  fields: Partial<Omit<DirectConnectionForm, "mode" | "host">>,
): DirectConnectionInput {
  if (input.mode !== "form") return input;
  return updateForm(commitDirectFormHost(input), fields);
}

/**
 * Parses a pasted host:port, URI, or pairing link into the next Direct connection state.
 * Returns `null` when the text should stay a literal edit in the active field.
 */
export function pasteDirectConnection(
  input: DirectConnectionInput,
  text: string,
): DirectConnectionInput | null {
  if (input.mode !== "form") return null;
  if (isPairingLink(text)) return { mode: "uri", uri: text.trim(), prompt: null };
  const parsed = parseDirectConnectionPaste(text);
  if (!parsed) return null;
  return updateForm(input, {
    host: parsed.host,
    ...(parsed.port !== undefined ? { port: parsed.port } : {}),
    useTls: tlsForFormAddress(input, parsed.host, parsed.useTls),
    ...(parsed.password !== undefined ? { password: parsed.password } : {}),
  });
}

export interface TextSelection {
  start: number;
  end: number;
}

export interface DirectFieldEditOptions {
  allowSmartPaste?: boolean;
  /** The input's selection range immediately before this text change, when known. */
  selection?: TextSelection | null;
}

/**
 * Updates Host in Form mode. Multi-character pastes that look like a host:port, URI, or pairing
 * link populate the form (or switch to URI mode for pairing links) without fighting normal typing.
 */
export function editHost(
  input: DirectConnectionInput,
  text: string,
  options?: DirectFieldEditOptions,
): DirectConnectionInput {
  if (input.mode !== "form") return input;
  if (
    options?.allowSmartPaste !== false &&
    isWholeFieldPasteChange(input.host, text, options?.selection)
  ) {
    const pasted = pasteDirectConnection(input, text);
    if (pasted) return pasted;
  }
  const address = parseDirectConnectionAddress(text);
  const previous = parseDirectConnectionAddress(input.host);
  const explicit = resolveDirectSchemeTls(address.scheme, address.sslParam);
  const useTls = explicit ?? (previous.scheme || previous.sslParam !== null
    ? defaultTlsForHost(address.host)
    : tlsForFormAddress(input, address.host));
  return updateForm(input, { host: text, useTls });
}

/** Updates Port in Form mode, smart-filling when a full host:port or URI is pasted into Port. */
export function editPort(
  input: DirectConnectionInput,
  text: string,
  options?: DirectFieldEditOptions,
): DirectConnectionInput {
  if (input.mode !== "form") return input;
  if (
    options?.allowSmartPaste !== false &&
    isWholeFieldPasteChange(input.port, text, options?.selection)
  ) {
    const pasted = pasteDirectConnection(input, text);
    if (pasted) return pasted;
  }
  return updateForm(commitDirectFormHost(input), { port: text });
}

/** Editing the URI to point at another host drops the password typed for the previous one. */
export function editUri(input: DirectConnectionInput, text: string): DirectConnectionInput {
  if (input.mode !== "uri") return input;
  const target = uriHostLabel(text);
  const lostTls = directUriUsesTls(input.uri) === true && directUriUsesTls(text) !== true;
  const prompt = input.prompt && (lostTls || (target && target !== input.prompt.host)) ? null : input.prompt;
  return { mode: "uri", uri: text, prompt };
}

export function promptForPassword(input: DirectConnectionInput): DirectConnectionInput {
  if (input.mode !== "uri" || input.prompt) return input;
  return { ...input, prompt: { host: uriHostLabel(input.uri) ?? "host", password: "" } };
}

export function editPromptPassword(
  input: DirectConnectionInput,
  password: string,
): DirectConnectionInput {
  if (input.mode !== "uri" || !input.prompt) return input;
  return { ...input, prompt: { ...input.prompt, password } };
}

/** What Connect dials. Throws the validation error to show when the input cannot connect. */
export function resolveConnection(
  input: DirectConnectionInput,
  labels: DirectConnectionHostLabels,
): ResolvedDirectConnection {
  const effective = commitHost(input);
  if (effective.mode === "form") {
    return resolveTcpUri(buildDirectConnectionUri(effective, labels));
  }
  const uri = effective.uri.trim();
  const promptPassword = effective.prompt?.password || undefined;
  if (isPairingLink(uri)) {
    return { kind: "relay", link: uri, ...(promptPassword ? { password: promptPassword } : {}) };
  }
  return resolveTcpUri(uri, promptPassword);
}

function resolveTcpUri(uri: string, passwordOverride?: string): ResolvedDirectConnection {
  const parsed = parseConnectionUri(uri);
  const password = passwordOverride ?? parsed.password;
  return {
    kind: "direct",
    uri: serializeConnectionUri(parsed),
    endpoint: parsed.isIpv6 ? `[${parsed.host}]:${parsed.port}` : `${parsed.host}:${parsed.port}`,
    useTls: parsed.useTls,
    ...(password ? { password } : {}),
  };
}

function hasAddressDelimiter(text: string): boolean {
  return isPairingLink(text) || /[:[\]/]/.test(text);
}

function matchesSelectionEdit(previous: string, next: string, selection: TextSelection): boolean {
  const start = Math.min(selection.start, selection.end);
  const end = Math.max(selection.start, selection.end);
  const prefix = previous.slice(0, start);
  const suffix = previous.slice(end);
  return (
    next.length >= prefix.length + suffix.length && next.startsWith(prefix) && next.endsWith(suffix)
  );
}

function isWholeFieldPasteChange(
  previous: string,
  next: string,
  selection?: TextSelection | null,
): boolean {
  if (next === previous) return false;
  if (previous.length === 0) return next.length >= 2 && hasAddressDelimiter(next);

  if (selection) {
    const start = Math.min(selection.start, selection.end);
    const end = Math.max(selection.start, selection.end);
    if (start === 0 && end === previous.length) {
      return next.length >= 2 && hasAddressDelimiter(next);
    }
    if (matchesSelectionEdit(previous, next, selection)) {
      return false;
    }
  }

  let prefix = 0;
  const minLength = Math.min(previous.length, next.length);
  while (prefix < minLength && previous[prefix] === next[prefix]) {
    prefix += 1;
  }
  let suffix = 0;
  while (
    suffix < minLength - prefix &&
    previous[previous.length - 1 - suffix] === next[next.length - 1 - suffix]
  ) {
    suffix += 1;
  }
  const inserted = next.slice(prefix, next.length - suffix);
  if (inserted.length < 2) return false;
  if (prefix > 0 && suffix > 0) return false;
  return isPairingLink(next) || /[:[\]/]/.test(inserted);
}

// Built as text, not through the strict serializer, so an invalid port carries over and Connect
// reports it instead of the switch failing.
function formToUri(input: DirectConnectionForm): string {
  const committed = commitHost(input);
  if (committed.mode === "uri") return committed.uri;
  const resolved = resolveDirectHostDraft(committed);
  if (!resolved.host) return "";
  const host = resolved.isIpv6 ? `[${resolved.host}]` : resolved.host;
  const query = new URLSearchParams();
  if (resolved.useTls) query.set("ssl", "true");
  if (resolved.password) query.set("password", resolved.password);
  const search = query.toString();
  return `tcp://${host}:${resolved.port}${search ? `?${search}` : ""}`;
}

function uriToForm(uri: string): DirectConnectionForm {
  const address = parseDirectConnectionAddress(uri);
  if (!address.host) return openDirectConnection();
  const port =
    (address.port && address.port.length > 0 ? address.port : null) ??
    defaultPortForDirectScheme(address.scheme) ??
    DEFAULT_PORT;
  return {
    mode: "form",
    host: address.host,
    port,
    useTls: resolveDirectSchemeTls(address.scheme, address.sslParam) ?? defaultTlsForHost(address.host),
    password: address.password ?? "",
  };
}

export function directUriUsesTls(uri: string): boolean | null {
  try {
    return parseConnectionUri(uri).useTls;
  } catch {
    return null;
  }
}

export function uriHostLabel(uri: string): string | null {
  const trimmed = uri.trim();
  if (isPairingLink(trimmed)) {
    try {
      return trimmed.includes("#offer=")
        ? (parseConnectionOfferFromUrl(trimmed)?.serverId ?? null)
        : parseRelayConnectionUri(trimmed).offer.serverId;
    } catch {
      return null;
    }
  }
  const address = parseDirectConnectionAddress(trimmed);
  if (!address.host || !address.port) return null;
  return address.isIpv6 ? `[${address.host}]:${address.port}` : `${address.host}:${address.port}`;
}
