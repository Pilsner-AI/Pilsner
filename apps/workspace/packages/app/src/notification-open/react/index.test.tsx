// @vitest-environment jsdom
import { act, cleanup, render } from "@testing-library/react";
import { router, usePathname } from "expo-router";
import { afterEach, expect, it, vi } from "vitest";
import type { NotificationTap } from "../source";
import { NotificationOpenRouter } from "./index";

const fixture = vi.hoisted(() => ({
  visible: false,
  acknowledge: vi.fn(),
  receive: (_tap: NotificationTap) => {},
}));
vi.mock("@/constants/platform", () => ({ isNative: true, isWeb: false }));
vi.mock("@/hooks/use-app-visible", () => ({ useAppVisible: () => fixture.visible }));
vi.mock("@/runtime/host-runtime", () => ({ useHostRegistryStatus: () => "ready" }));
vi.mock("@/stores/navigation-active-workspace-store", () => ({
  useIsLastWorkspaceSelectionHydrated: () => true,
}));
vi.mock("@/plugins/notification-open", () => ({}));
vi.mock("@/plugins/registry", () => ({}));
vi.mock("@/stores/sidebar-view-store", () => ({}));
vi.mock("@/utils/navigate-to-agent", () => ({}));
vi.mock("@/navigation/settings-presentation/session", () => ({
  clearSettingsSidebarVisit: vi.fn(),
}));
vi.mock("../source", () => ({
  createNotificationOpenSource: () => ({
    takeLaunchTap: async () => null,
    acknowledge: fixture.acknowledge,
    subscribe: (receive: typeof fixture.receive) => {
      fixture.receive = receive;
      return () => {};
    },
  }),
}));

afterEach(cleanup);

it("defers a native response through inactivity and startup redirects until a leaf is active", async () => {
  vi.mocked(usePathname).mockReturnValue("/new");
  const ui = () => <NotificationOpenRouter startupBlocked={false} />;
  const view = render(ui());
  const tap = { id: "return", activity: true, data: undefined, receivedAtMs: Date.now() };
  await act(async () => { fixture.receive(tap); });
  expect(router.navigate).not.toHaveBeenCalled();
  expect(fixture.acknowledge).not.toHaveBeenCalled();
  vi.mocked(usePathname).mockReturnValue("/h/registered");
  fixture.visible = true;
  await act(async () => { view.rerender(ui()); });
  expect(router.navigate).not.toHaveBeenCalled();
  vi.mocked(usePathname).mockReturnValue("/new");
  await act(async () => { view.rerender(ui()); });
  await act(async () => { fixture.receive(tap); });
  expect(vi.mocked(router.navigate).mock.calls).toEqual([["/needs-you"]]);
  expect(fixture.acknowledge).toHaveBeenCalledOnce();
});
