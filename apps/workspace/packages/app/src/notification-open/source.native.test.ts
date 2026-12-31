import { beforeEach, expect, it, vi } from "vitest";
import { createNotificationOpenRouter } from "./model";
import { createNotificationOpenSource } from "./source.native";

const native = vi.hoisted(() => ({
  setNotificationHandler: vi.fn(),
  getLastNotificationResponse: vi.fn(),
  clearLastNotificationResponse: vi.fn(),
  addNotificationResponseReceivedListener: vi.fn((_onTap: (value: unknown) => void) => ({
    remove: vi.fn(),
  })),
}));
vi.mock("expo-notifications", () => native);

beforeEach(() => {
  vi.clearAllMocks();
  native.getLastNotificationResponse.mockReturnValue(null);
});

function response(date: number, content: object, trigger: object | null = { type: "push" }) {
  return { notification: { date, request: { identifier: "tap", content, trigger } } };
}

it.each([
  ["APNs", response(Date.now() / 1000, {}, { type: "push", payload: { pilsnerActivity: "1" } })],
  ["FCM", response(Date.now(), { data: { pilsnerActivity: "1", serverId: "extra" } })],
  ["legacy push", response(Date.now(), { title: "Pilsner", body: "Open Pilsner to view activity." })],
])("opens the private inbox once for a %s launch and listener replay", async (_, alert) => {
  const source = createNotificationOpenSource();
  native.getLastNotificationResponse.mockReturnValue(alert);
  const openRoute = vi.fn();
  const isHostRegistered = vi.fn();
  let ready = () => {};
  const pending = new Promise<void>((resolve) => { ready = resolve; });
  const stop = createNotificationOpenRouter({
    source, openRoute, isHostRegistered, openAgent: vi.fn(), openTerminal: vi.fn(),
    whenReadyToNavigate: () => pending,
  }).start();
  const [onTap] = native.addNotificationResponseReceivedListener.mock.calls[0]!;
  onTap(alert);
  await Promise.resolve();
  expect(openRoute).not.toHaveBeenCalled();
  ready();
  await pending;
  await Promise.resolve();
  expect(openRoute.mock.calls).toEqual([["/needs-you"]]);
  expect(isHostRegistered).not.toHaveBeenCalled();
  expect(native.clearLastNotificationResponse).toHaveBeenCalledOnce();
  stop();
});

it("does not clear a newer tap when the native identifier is reused", async () => {
  const source = createNotificationOpenSource();
  const now = Date.now();
  native.getLastNotificationResponse.mockReturnValue(response(now, { data: { serverId: "one" } }));
  const first = await source.takeLaunchTap();
  native.getLastNotificationResponse.mockReturnValue(response(now + 1, { data: { serverId: "two" } }));
  source.acknowledge(first!);
  expect(native.clearLastNotificationResponse).not.toHaveBeenCalled();
  source.acknowledge((await source.takeLaunchTap())!);
  expect(native.clearLastNotificationResponse).toHaveBeenCalledOnce();
});

it("never treats unrelated local alerts or unknown payload versions as activity", async () => {
  const source = createNotificationOpenSource();
  native.getLastNotificationResponse.mockReturnValue(
    response(Date.now(), { title: "Pilsner", body: "Open Pilsner to view activity." }, null),
  );
  expect((await source.takeLaunchTap())?.activity).toBe(false);
  native.getLastNotificationResponse.mockReturnValue(
    response(Date.now(), { data: { pilsnerActivity: "2", serverId: "extra" } }),
  );
  expect(await source.takeLaunchTap()).toMatchObject({ activity: false, data: undefined });
});
