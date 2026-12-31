import { readFile } from "node:fs/promises";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";
import { expect, test } from "../support/fixtures";
import { getE2EDaemonPort } from "../support/helpers/daemon-port";

test("exports the selected scope and deletes only the reviewed local notes", async ({
  page,
  withWorkspace,
}) => {
  test.skip(!process.env.PILSNER_E2E_BINARY, "Requires the Rust daemon");
  const workspace = await withWorkspace({ prefix: "workspace-memory-retention-" });
  getE2EDaemonPort();
  const home = process.env.E2E_PASEO_HOME;
  if (!home) throw new Error("Missing isolated fixture home");

  // Backdate fixture records directly rather than handing timestamp control to clients.
  const db = new DatabaseSync(path.join(home, "data/pilsner.db"));
  try {
    db.exec("PRAGMA busy_timeout=5000");
    const insert = db.prepare(
      "INSERT INTO memory_records (id,workspace_id,scope,scope_id,title,body,updated_at,created_at,citations_json) VALUES (?,?,?,?,?,?,?,?,?)",
    );
    for (const [id, scope, title, timestamp] of [
      ["retention-old", "workspace", "Fixture old note", "2020-01-01T00:00:00Z"],
      ["retention-shared", "shared", "Fixture shared note", "2020-01-01T00:00:00Z"],
      ["retention-new", "workspace", "Fixture newer note", "2022-01-01T00:00:00Z"],
    ] as const) {
      insert.run(id, workspace.workspaceId, scope, workspace.workspaceId, title, "Fixture body", timestamp, timestamp, "[]");
    }
  } finally {
    db.close();
  }

  await workspace.navigateTo();
  async function openMemory() {
    await page.getByTestId("workspace-header-menu-trigger").click();
    await page.getByTestId("workspace-header-memory").click();
    await expect(page.getByRole("heading", { name: "Workspace memory" })).toBeVisible();
  }
  await openMemory();
  const cutoff = page.getByRole("textbox", { name: "Retention cutoff date (YYYY-MM-DD)" });
  const preview = page.getByRole("button", { name: "Preview retention" });
  const confirm = page.getByRole("button", { name: "Delete reviewed notes" });

  await expect(preview).toBeDisabled();
  await cutoff.fill("2021-01-01");
  await preview.click();
  await expect(page.getByText("Review 1 local note")).toBeVisible();
  await expect(page.getByText("Fixture old note · updated 2020-01-01")).toBeVisible();
  await expect(page.getByText(/Fixture (shared|newer) note · updated/)).toHaveCount(0);
  await page.getByRole("button", { name: "Cancel preview" }).click();
  await expect(confirm).toHaveCount(0);

  async function exportedScope(scope: "local" | "shared") {
    const downloadPromise = page.waitForEvent("download");
    await page.getByRole("button", { name: "Export " + scope + " notes" }).click();
    const download = await downloadPromise;
    expect(download.suggestedFilename()).toMatch(new RegExp("^pilsner-memory-" + scope));
    return JSON.parse(await readFile(await download.path(), "utf8"));
  }

  const local = await exportedScope("local");
  expect(local).toMatchObject({
    formatVersion: 1, workspaceId: workspace.workspaceId, scope: "local",
    records: [{ id: "retention-old" }, { id: "retention-new" }],
  });
  await preview.click();
  await expect(confirm).toBeEnabled();
  await confirm.click();
  await expect(page.getByText("1 local note deleted.")).toBeVisible();
  expect((await exportedScope("local")).records).toMatchObject([{ id: "retention-new" }]);
  expect(await exportedScope("shared")).toMatchObject({
    scope: "shared", records: [{ id: "retention-shared" }],
  });
  await preview.click();
  await expect(page.getByText("No local notes match this date.")).toBeVisible();
  await expect(confirm).toHaveCount(0);

  const title = page.getByRole("textbox", { name: "Memory title" });
  await title.fill("Unsubmitted draft");
  await page.getByRole("button", { name: "Close memory" }).click();
  await openMemory();
  await expect(title).toHaveValue("");
  await expect(cutoff).toHaveValue("");
});
