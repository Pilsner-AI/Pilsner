import { expect, metroTest as test } from "../support/fixtures";
import { plainModel, replyText, startOpenCodeLoopback } from "../support/helpers/opencode-loopback";

test("imports a saved OpenCode session from the workspace import sheet", async ({ page }) => {
  test.setTimeout(120_000);
  const fixture = await startOpenCodeLoopback({ warmCatalog: false });
  try {
    const prompt = "Keep this message in the isolated OpenCode history.";
    const seeded = await fixture.run(
      "run", "--dir", fixture.cwd, "--agent", "build", "--format", "json", "--model", plainModel, "--", prompt,
    );
    expect(seeded.stdout).toContain(replyText("plain"));
    const id = JSON.parse(seeded.stdout.trim().split("\n")[0]!).sessionID as string;
    expect(id).toMatch(/^ses_/);
    const exported = JSON.parse((await fixture.run("--pure", "export", id)).stdout);
    expect(exported.info).toMatchObject({ id, directory: fixture.cwd });
    const list = () => fixture.client.fetchRecentProviderSessions({
      cwd: fixture.cwd, providers: ["opencode"], limit: 5,
    });
    expect(await list()).toMatchObject({ entries: expect.arrayContaining([expect.objectContaining({
      providerId: "opencode", providerHandleId: id, cwd: fixture.cwd,
    })]) });

    const requestCount = fixture.requests.length;
    await fixture.openWorkspace(page);
    await page.getByRole("button", { name: "Workspace actions" }).click();
    await page.getByTestId("workspace-header-import-agent").click();
    const sheet = page.getByTestId("import-session-sheet");
    await sheet.getByTestId(`import-session-session-opencode-${id}`).click({ timeout: 30_000 });
    await expect(sheet).toHaveCount(0, { timeout: 30_000 });
    await expect(page.getByTestId("user-message")).toContainText(prompt);
    await expect(page.getByTestId("assistant-message")).toContainText(replyText("plain"));
    expect((await list()).entries).not.toContainEqual(expect.objectContaining({ providerHandleId: id }));
    expect(fixture.requests).toHaveLength(requestCount);
  } finally {
    await fixture.close();
  }
});
