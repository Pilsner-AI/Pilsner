import React from "react";
import { BottomSheetModalProvider } from "@gorhom/bottom-sheet";
import { PortalHost, PortalProvider } from "@gorhom/portal";
import { cleanup, render } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { SafeAreaProvider } from "react-native-safe-area-context";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { page } from "vitest/browser";
import { CoreRegistriesProvider } from "@/core-actions/testing";
import { i18n } from "@/i18n/i18next";
import { KeyboardRoot } from "@/keyboard";
import { ViewportProvider } from "@/shell-layout/viewport-provider";
import { SoftwareNoticesRow } from "./software-notices";

beforeEach(() => vi.stubGlobal("React", React));
afterEach(cleanup);

// The compact native sheet is stubbed in Vitest. Check it in a production export.
it("opens bundled notices and returns from a font license to the list", async () => {
  const width = 1280;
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
                  <SoftwareNoticesRow />
                  <PortalHost name="modal" />
                </BottomSheetModalProvider>
              </PortalProvider>
            </KeyboardRoot>
          </CoreRegistriesProvider>
        </ViewportProvider>
      </SafeAreaProvider>
    </I18nextProvider>,
  );
  await page.getByTestId("settings-software-notices").click();
  await page.getByRole("button", { name: "KaTeX Fonts", exact: true }).click();
  const text = page.getByTestId("software-notice-text");
  await expect.element(text).toBeVisible();
  expect(text.element().textContent).toContain("Reserved Font Name KaTeX_AMS");
  expect(text.element().textContent).toContain("SIL OPEN FONT LICENSE Version 1.1");
  expect(text.element().textContent).toContain("DISCLAIMER");
  expect(text.element().scrollWidth).toBeLessThanOrEqual(width);
  await page.getByRole("button", { name: "Licenses and notices", exact: true }).last().click();
  await page.getByRole("button", { name: "Paseo", exact: true }).click();
  await expect.element(text).toBeVisible();
  expect(text.element().textContent).toContain("Mohamed Boudra");
});
