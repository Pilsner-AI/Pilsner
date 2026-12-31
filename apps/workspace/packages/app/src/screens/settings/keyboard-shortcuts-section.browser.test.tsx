import { cleanup, render, screen } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { afterEach, expect, it, vi } from "vitest";
import { page, userEvent } from "vitest/browser";
import { CoreActionsProvider, useCoreKeyboardShortcuts } from "@/core-actions";
import { i18n } from "@/i18n/i18next";
import { KeyboardShortcutsSection } from "./keyboard-shortcuts-section";

vi.mock("expo-router/react-navigation", () => ({ useIsFocused: () => true }));

const overrideKey = ["keyboard-shortcut-overrides"];
const newWorkspaceBinding = "workspace-new-ctrl-n-non-mac";
const projectOpenBinding = "agent-new-ctrl-shift-o-non-mac";

function ShortcutsHarness() {
  useCoreKeyboardShortcuts({
    enabled: true,
    isMobile: false,
    isWorkspaceFocusModeEnabled: false,
    exitFocusMode: () => {},
  });
  return <KeyboardShortcutsSection />;
}

function mountShortcuts(overrides: Record<string, string | null> = {}) {
  const client = new QueryClient();
  client.setQueryData(overrideKey, overrides);
  render(
    <QueryClientProvider client={client}>
      <CoreActionsProvider><ShortcutsHarness /></CoreActionsProvider>
    </QueryClientProvider>,
  );
  return client;
}

afterEach(async () => {
  cleanup();
  vi.restoreAllMocks();
  await i18n.changeLanguage("en");
});

it("matches localized labels and Mac key spellings and clears the empty state by keyboard", async () => {
  vi.spyOn(navigator, "platform", "get").mockReturnValue("MacIntel");
  await i18n.changeLanguage("fr");
  await page.viewport(1100, 800);
  mountShortcuts();
  const search = page.getByRole("textbox", { name: "Rechercher des raccourcis" });
  const row = page.getByTestId("shortcut-row-paseo/workspace.new");
  await search.fill("nouvel espace");
  await expect.element(row).toBeVisible();
  await expect.element(page.getByTestId("shortcut-row-paseo/agent.interrupt")).not.toBeInTheDocument();
  await search.fill("command+n");
  await expect.element(row).toBeVisible();
  await search.fill("\u2318n");
  await expect.element(row).toBeVisible();
  await search.fill("no-match-264");
  await expect.element(page.getByRole("status")).toHaveTextContent("Aucun résultat");
  await userEvent.keyboard("{Tab}{Enter}");
  await expect.element(search).toHaveValue("");
  await expect.element(search).toHaveFocus();
  await expect.element(row).toBeVisible();
});

it("keeps conflict notices, rebinding, row reset and reset all available while filtered", async () => {
  vi.spyOn(navigator, "platform", "get").mockReturnValue("Linux x86_64");
  await page.viewport(1100, 800);
  const client = mountShortcuts({ [newWorkspaceBinding]: "Ctrl+O", [projectOpenBinding]: "Ctrl+O" });
  const search = page.getByRole("textbox", { name: "Search shortcuts" });
  await search.fill("New workspace");
  const row = page.getByTestId("shortcut-row-paseo/workspace.new");
  await expect.element(row.getByText("Ctrl+O", { exact: true })).toBeVisible();
  await expect.element(row.getByText(/Also used by/)).toBeVisible();
  await expect.element(page.getByTestId("shortcut-row-paseo/project.open")).not.toBeInTheDocument();
  const edit = page.getByTestId("shortcut-actions-paseo/workspace.new");
  await edit.click();
  await page.getByTestId("shortcut-bind-paseo/workspace.new").click();
  await expect.element(search).toHaveAttribute("readonly");
  await userEvent.keyboard("{Control>}u{/Control}");
  await page.getByRole("button", { name: "Done", exact: true }).click();
  await expect.element(row.getByText("Ctrl+U", { exact: true })).toBeVisible();
  await expect.element(search).toHaveValue("New workspace");
  await edit.click();
  await page.getByTestId("shortcut-reset-paseo/workspace.new").click();
  await expect.element(row.getByText("Ctrl+N", { exact: true })).toBeVisible();
  await search.fill("nothing-matches-264");
  await expect.element(page.getByRole("status")).toHaveTextContent("No results found");
  await page.getByRole("button", { name: "Reset all" }).click();
  expect(client.getQueryData(overrideKey)).toEqual({});
  expect(screen.getByRole("status")).toHaveTextContent("No results found");
});
