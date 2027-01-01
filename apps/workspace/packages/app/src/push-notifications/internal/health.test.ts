import { expect, it, vi } from "vitest";
import { getPushRegistrationHealth, retryPushRegistration, subscribePushRegistration, trackPushRegistration } from "./health";

it("reports aggregate registration requests and retries only current, connected hosts", () => {
  const listener = vi.fn();
  const oldRetry = vi.fn();
  const retry = vi.fn();
  const offlineRetry = vi.fn();
  const unsubscribe = subscribePushRegistration(listener);
  const obsolete = trackPushRegistration("fixture-a", "sent", oldRetry);
  const active = trackPushRegistration("fixture-a", "failed", retry);
  const offline = trackPushRegistration("fixture-b", "offline", offlineRetry);
  try {
    obsolete.set("sent");
    obsolete.close();
    expect(getPushRegistrationHealth()).toEqual({ connected: 1, sent: 0, checking: 0, failed: 1, removalFailed: 0 });
    retryPushRegistration();
    expect(oldRetry).not.toHaveBeenCalled();
    expect(offlineRetry).not.toHaveBeenCalled();
    expect(retry).toHaveBeenCalledOnce();
    active.set("checking");
    retryPushRegistration();
    expect(retry).toHaveBeenCalledOnce();
    active.set("sent");
    expect(getPushRegistrationHealth()).toEqual({ connected: 1, sent: 1, checking: 0, failed: 0, removalFailed: 0 });
    expect(listener).toHaveBeenCalled();
  } finally {
    active.close();
    offline.close();
    unsubscribe();
  }
  expect(getPushRegistrationHealth()).toEqual({ connected: 0, sent: 0, checking: 0, failed: 0, removalFailed: 0 });
});
