import { spawn, execFileSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import { once } from "node:events";
import { readFile } from "node:fs/promises";
import { dirname, join } from "node:path";
import { createInterface } from "node:readline";
import type { Page } from "@playwright/test";

// One disposable Hub with only the reviewed workspace enabled.
export async function startResearchHub(binary: string, home: string, workspace: string) {
  if (process.env.PILSNER_OFFLINE !== "1") throw new Error("Loopback fixture required");
  const token = randomBytes(32).toString("hex");
  const hub = spawn(join(dirname(binary), "pilsner-hub"),
    ["--database", join(home, "fixture-hub.db"), "--bind", "127.0.0.1:0"],
    { env: { ...process.env, PILSNER_HUB_BOOTSTRAP_TOKEN: token }, stdio: ["ignore", "ignore", "pipe"] });
  const exited = once(hub, "exit");
  const lines = createInterface({ input: hub.stderr });
  const close = async () => {
    lines.close();
    if (hub.exitCode === null && hub.signalCode === null) hub.kill();
    await exited;
  };
  try {
    const [line] = await Promise.race([
      once(lines, "line", { signal: AbortSignal.timeout(20_000) }),
      exited.then(() => { throw new Error("Hub exited during startup"); }),
    ]);
    const address = /^Pilsner Hub listening on (127\.0\.0\.1:\d+)$/.exec(line)?.[1];
    if (!address) throw new Error("Expected a local Hub");
    const origin = "http://" + address;
    const post = async (path: string, data: object) => {
      const result = await fetch(origin + path, {
        method: "POST", redirect: "error", signal: AbortSignal.timeout(10_000),
        headers: { Authorization: "Bearer " + token, "Content-Type": "application/json" },
        body: JSON.stringify(data),
      });
      if (!result.ok) throw new Error("Fixture Hub returned " + result.status);
      const body = await result.text();
      return body ? JSON.parse(body) as unknown : null;
    };
    await post("/v1/organizations", { id: "demo", title: "Browser fixture" });
    const org = "/v1/organizations/demo";
    const enrollment = await post(org + "/keys", { scopes: ["daemons:enroll"] }) as { token: string };
    execFileSync(binary, ["--home", home, "--json", "hub", "connect", origin,
      "--name", "research", "--permission", "hub.execute", "--allow-workspace", workspace],
      { env: { ...process.env, PILSNER_HUB_API_KEY: enrollment.token }, timeout: 20_000, stdio: "ignore" });
    const { id: worker } = JSON.parse(await readFile(join(home, "hub-worker.json"), "utf8")) as { id: string };
    return { origin, worker, close, async open(page: Page) {
      await page.goto(origin);
      await page.getByLabel("Organization ID").fill("demo");
      await page.getByLabel("Access key").fill(token);
      await page.getByRole("button", { name: "Open organization" }).click();
      await page.getByText("Organization open.", { exact: true }).waitFor();
    } };
  } catch (error) {
    await close();
    throw error;
  }
}
