// A native invitation never enters query, mutation, or replica state.
const LIFETIME_MS = 10 * 60 * 1000;
const TOKEN_PREFIX = "pilsner-invite-v1.";

type InvitationState =
  | { phase: "idle" | "loading" | "expired" | "unconfigured" | "error" }
  | { phase: "ready"; token: string; expiresAt: number };

export function createPilsnerPairingInvitation() {
  let state: InvitationState = { phase: "idle" };
  let generation = 0;
  let expiration: ReturnType<typeof setTimeout> | undefined;
  const listeners = new Set<() => void>();

  const publish = (next: InvitationState) => {
    state = next;
    listeners.forEach((listener) => listener());
  };
  const expire = (current: number) => {
    if (generation !== current || state.phase !== "ready") return;
    expiration = undefined;
    publish({ phase: "expired" });
  };

  return {
    getState: () => state,
    subscribe(listener: () => void) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    reset() {
      generation++;
      clearTimeout(expiration);
      expiration = undefined;
      publish({ phase: "idle" });
    },
    getValidToken() {
      if (state.phase !== "ready") return null;
      if (Date.now() >= state.expiresAt) {
        clearTimeout(expiration);
        expire(generation);
        return null;
      }
      return state.token;
    },
    async generate(request: () => Promise<{ url: string; relayEnabled: boolean; error?: unknown; expiresInMs?: number }>) {
      if (state.phase === "loading" || state.phase === "ready") return;
      const current = ++generation;
      const startedAt = Date.now();
      publish({ phase: "loading" });
      try {
        const offer = await request();
        if (generation !== current) return;
        if (offer.error != null) {
          publish({ phase: "error" });
          return;
        }
        if (!offer.relayEnabled) {
          publish({ phase: "unconfigured" });
          return;
        }
        if (!offer.url.startsWith(TOKEN_PREFIX) || offer.url.length <= TOKEN_PREFIX.length) {
          publish({ phase: "error" });
          return;
        }
        const expiresAt = startedAt + Math.min(offer.expiresInMs ?? LIFETIME_MS, LIFETIME_MS);
        const remaining = expiresAt - Date.now();
        if (remaining <= 0) {
          publish({ phase: "expired" });
          return;
        }
        expiration = setTimeout(() => expire(current), remaining);
        publish({ phase: "ready", token: offer.url, expiresAt });
      } catch {
        if (generation === current) publish({ phase: "error" });
      }
    },
  };
}
