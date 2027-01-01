import React from "react";
import { BottomSheetModalProvider } from "@gorhom/bottom-sheet";
import { PortalHost, PortalProvider } from "@gorhom/portal";
import { cleanup, render } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { SafeAreaProvider } from "react-native-safe-area-context";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { page, userEvent } from "vitest/browser";
import { CoreRegistriesProvider } from "@/core-actions/testing";
import { i18n } from "@/i18n/i18next";
import { KeyboardRoot } from "@/keyboard";
import { ViewportProvider } from "@/shell-layout/viewport-provider";
import { copyToClipboard } from "@/utils/copy-to-clipboard";
import { EnterpriseSetupRow } from "./enterprise-setup";

vi.mock("@/utils/copy-to-clipboard", () => ({
  copyToClipboard: vi.fn(async () => {}),
}));
beforeEach(() => vi.stubGlobal("React", React));
afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

it("guides Linux setup without forwarding workspace details or opening a console before a deliberate click", async () => {
  const open = vi.spyOn(window, "open").mockReturnValue(null);
  const width = 1120;
  await page.viewport(width, 844);
  const metrics = {
    frame: { x: 0, y: 0, width, height: 844 },
    insets: { top: 0, bottom: 0, left: 0, right: 0 },
  };
  render(
    <I18nextProvider i18n={i18n}>
      <SafeAreaProvider initialMetrics={metrics}>
        <ViewportProvider>
          <CoreRegistriesProvider>
            <KeyboardRoot>
              <PortalProvider>
                <BottomSheetModalProvider>
                  <EnterpriseSetupRow />
                  <PortalHost name="modal" />
                </BottomSheetModalProvider>
              </PortalProvider>
            </KeyboardRoot>
          </CoreRegistriesProvider>
        </ViewportProvider>
      </SafeAreaProvider>
    </I18nextProvider>
  );
  const button = (name: string) =>
    page.getByRole("button", { name, exact: true });
  const row = button("Enterprise setup");
  (row.element() as HTMLElement).focus();
  await userEvent.keyboard("{Enter}");
  await button("Manage an organization").click();
  await expect
    .element(page.getByText(/not your workspace password/))
    .toBeVisible();
  const template = page.getByTestId("enterprise-command-template");
  await expect
    .element(template)
    .toHaveTextContent(
      "./pilsner-enterprise --db /path/to/private/management.sqlite --trust-file /path/to/trusted/trust.json serve --credentials-file /path/to/private/credentials.json"
    );
  await button("Copy command template").click();
  expect(copyToClipboard).toHaveBeenCalledExactlyOnceWith(
    template.element().textContent
  );
  expect(open).not.toHaveBeenCalled();
  await page
    .getByRole("link", { name: "Open local management console" })
    .click();
  expect(open).toHaveBeenCalledExactlyOnceWith(
    "http://127.0.0.1:8890/console",
    "_blank",
    "noopener,noreferrer"
  );
  await button("Enterprise setup").last().click();
  await button("Enroll this computer").click();
  await expect.element(page.getByText(/File > Enterprise Setup/)).toBeVisible();
  await expect
    .element(template)
    .toHaveTextContent(
      "./pilsner-enterprise --db /path/to/private/host-policy.sqlite --trust-file /path/to/trusted/trust.json setup ORG MACHINE --management-origin https://management.example --key-file /path/to/private/machine.key"
    );
  expect(template.element().textContent).not.toContain("credentials");
  await expect
    .element(page.getByRole("link", { name: "Open local management console" }))
    .not.toBeInTheDocument();
  expect(open).toHaveBeenCalledOnce();
}, 15_000);
