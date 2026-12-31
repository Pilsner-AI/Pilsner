export type PushPermission = "allowed" | "ask" | "blocked" | "unsupported" | "unconfigured" | "unavailable";
export type RegistrationState = "offline" | "checking" | "not_registered" | "sent" | "failed";

const registrations = new Map<string, { state: RegistrationState; retry: () => void }>();
const listeners = new Set<() => void>();
const empty = Object.freeze({ connected: 0, sent: 0, checking: 0, failed: 0 });
let snapshot = empty;

function update() {
  const next = { ...empty };
  for (const { state } of registrations.values()) {
    if (state !== "offline") next.connected += 1;
    if (state === "sent") next.sent += 1;
    if (state === "checking") next.checking += 1;
    if (state === "failed") next.failed += 1;
  }
  if (Object.keys(next).every((key) => next[key as keyof typeof next] === snapshot[key as keyof typeof next])) return;
  snapshot = next;
  listeners.forEach((listener) => listener());
}

export function trackPushRegistration(serverId: string, initial: RegistrationState, retry: () => void) {
  const entry = { state: initial, retry };
  registrations.set(serverId, entry);
  update();
  return {
    set(state: RegistrationState) {
      if (registrations.get(serverId) !== entry || state === entry.state) return;
      entry.state = state;
      update();
    },
    close() {
      if (registrations.get(serverId) !== entry) return;
      registrations.delete(serverId);
      update();
    },
  };
}

export function subscribePushRegistration(listener: () => void) {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

export const getPushRegistrationHealth = () => snapshot;
export const getEmptyPushRegistrationHealth = () => empty;

export function retryPushRegistration() {
  for (const entry of registrations.values()) {
    if (entry.state !== "offline" && entry.state !== "checking") entry.retry();
  }
}
