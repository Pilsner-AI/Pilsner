// Exercise ACP decisions and public Codex questions through the actual browser controls.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { chromium, expect } from "@playwright/test";
import { desktopOwner } from "./test-support/desktop-owner.mjs";

assert.ok(process.argv[2], "Pass the integrated pilsner binary");
const binary = resolve(process.argv[2]);
const web = fileURLToPath(new URL("../packages/app/dist", import.meta.url));
const peer = fileURLToPath(new URL("../../../tests/sdk_acp_policy_journey.py", import.meta.url));
const questionPeer = fileURLToPath(new URL("../../../tests/permit_cli_journey.py", import.meta.url));
assert.ok(existsSync(peer) && existsSync(questionPeer) && existsSync(join(web, "index.html")));
const root = mkdtempSync(join(tmpdir(), "pilsner-permission-ui-"));
const home = join(root, "home");
const checkout = join(root, "checkout");
const record = join(root, "decisions.jsonl");
const endpointFile = join(home, "runtime/endpoint.json");
const env = { HOME: root, TMPDIR: root, PATH: "/usr/bin:/bin", LANG: "C.UTF-8",
  TOKIO_WORKER_THREADS: "2", GIT_CONFIG_NOSYSTEM: "1", GIT_CONFIG_GLOBAL: "/dev/null" };
const cli = (...args) => JSON.parse(execFileSync(binary, ["--home", home, "--json", ...args], {
  cwd: checkout, env, encoding: "utf8", timeout: 45_000,
}));
const rpc = (method, args) => cli("rpc", method, JSON.stringify(args));
const snapshot = () => JSON.parse(readFileSync(endpointFile, "utf8"));
const rows = file => existsSync(file) ? readFileSync(file, "utf8").trim().split("\n").filter(Boolean)
  .map(line => JSON.parse(line)) : [];
const outcomes = () => rows(record).map(line => line.outcome);
const topic = "Which topic?";
const choices = "Pick some colors.";
const nativePrivate = ["/fixture/private/permission-payload", "private-native-permit", "native-one", "native-two"];
const submitted = ["Fixture desktop topic", "Fixture phone topic"];
const privateOutsideInspection = [topic, choices, ...nativePrivate, ...submitted];
const redacted = (value, forbidden = privateOutsideInspection) => {
  const text = JSON.stringify(value);
  for (const marker of forbidden) assert.ok(!text.includes(marker), "Unexpected permission data outside its view");
};

let browser;
try {
  mkdirSync(home, { mode: 0o700 });
  mkdirSync(checkout, { mode: 0o700 });
  writeFileSync(record, "", { mode: 0o600 });
  writeFileSync(join(home, "config.json"), JSON.stringify({
    listen: "127.0.0.1:0",
    providers: {
      ...Object.fromEntries(["claude", "copilot", "omp", "opencode", "pi"].map(
        name => [name, { disabled: true, probe: false }])),
      codex: { command: "/usr/bin/python3", probe: false, args: ["-B", questionPeer, "--provider", root],
        models: [{ id: "fixture", label: "Question fixture", isDefault: true }] },
      "fixture-acp": { adapter: "acp", command: "/usr/bin/python3", probe: false,
        args: ["-I", "-B", peer, "--provider", record],
        models: [{ id: "fixture-model", label: "Fixture", isDefault: true }], defaultModel: "fixture-model" },
    },
  }), { mode: 0o600 });
  cli("daemon", "start", "--web", web);
  const endpoint = snapshot();
  const { id: workspaceId } = cli("workspace", "create", checkout, "--name", "Approval fixture");
  const { id } = rpc("agent.create", { workspaceId, provider: "fixture-acp", title: "Approval decisions" });
  browser = await chromium.launch({ channel: "chrome", headless: true });
  const context = await browser.newContext({ viewport: { width: 1380, height: 900 },
    locale: "en-US", serviceWorkers: "block" });
  const { page, ticketCount } = await desktopOwner(context, endpoint, snapshot, cli);
  const base = "http://" + endpoint.listen;
  const routeFor = agent => base + "/h/" + endpoint.serverId + "/workspace/" + workspaceId +
    "?open=" + encodeURIComponent("agent:" + agent);
  const inspectionRequests = [];
  const inspectionReplies = [];
  const privateFrames = [];
  page.on("websocket", socket => {
    const message = ({ payload }) => {
      if (typeof payload !== "string") return null;
      try {
        const frame = JSON.parse(payload);
        return frame.type === "session" ? frame.message : null;
      } catch {
        return null;
      }
    };
    socket.on("framesent", payload => {
      const frame = message(payload);
      if (frame?.type === "permission.question.inspect.request") {
        inspectionRequests.push(frame.requestId);
      }
    });
    socket.on("framereceived", payload => {
      const frame = message(payload);
      if (!frame) return;
      if (frame.type === "permission.question.inspect.response") {
        inspectionReplies.push(frame.payload?.requestId);
      } else if (privateOutsideInspection.some(marker => JSON.stringify(frame).includes(marker))) {
        privateFrames.push(frame.type);
      }
    });
  });
  const errors = [];
  page.on("pageerror", error => errors.push(error.name));
  await page.goto(base);
  await page.locator('[data-testid^="sidebar-workspace-row-"]').filter({
    hasText: "Approval fixture", visible: true,
  }).click({ timeout: 20_000 });
  await page.goto(routeFor(id));
  const expected = [];
  for (const [action, result, width] of [
    ["Deny", { outcome: "selected", optionId: "never" }, 1380],
    ["Allow once", { outcome: "selected", optionId: "yes-once" }, 390],
    ["Cancel", { outcome: "cancelled" }, 390],
  ]) {
    await page.setViewportSize({ width, height: 900 });
    rpc("agent.send", { id, prompt: "ask native" });
    const button = page.getByRole("button", { name: action, exact: true });
    await expect(button).toBeVisible({ timeout: 15_000 });
    assert.deepEqual(outcomes(), expected);
    await button.click();
    expected.push(result);
    await expect.poll(outcomes, { timeout: 8000 }).toEqual(expected);
    await expect(button).toHaveCount(0);
    await expect.poll(() => rpc("agent.get", { id }).status).toBe("idle");
  }
  console.log("PASS: Chromium sent ACP deny, allow once and cancellation at desktop and phone widths.");

  const { id: questionAgent } = rpc("agent.create", {
    workspaceId, provider: "codex", title: "Public question fixture",
  });
  const nativeAnswers = () => rows(join(root, questionAgent + ".jsonl"));
  const browserStores = () => page.evaluate(() => ({
    local: Object.entries(localStorage),
    session: Object.entries(sessionStorage),
    history: history.state,
  }));
  const expectedAnswers = [];
  await page.goto(routeFor(questionAgent));
  const form = page.getByTestId("question-form-card");
  const viewQuestions = page.getByRole("button", { name: "View questions", exact: true });
  for (const [index, width] of [1380, 390].entries()) {
    await page.setViewportSize({ width, height: 900 });
    rpc("agent.send", { id: questionAgent, prompt: "question" });
    await expect(viewQuestions).toBeVisible({ timeout: 15_000 });
    await expect(page.getByText(topic, { exact: true })).toHaveCount(0);
    await expect(page.getByText(choices, { exact: true })).toHaveCount(0);
    assert.equal(inspectionRequests.length, index);
    assert.equal(inspectionReplies.length, index);
    assert.deepEqual(nativeAnswers(), expectedAnswers);
    redacted(await browserStores());
    redacted(cli("logs", questionAgent));

    await viewQuestions.click();
    await expect(form.getByTestId("question-form-current-question")).toContainText(topic);
    assert.equal(inspectionRequests.length, index + 1);
    assert.deepEqual(inspectionReplies, inspectionRequests);
    await form.getByRole("textbox").fill(submitted[index]);
    await form.getByRole("button", { name: "Next", exact: true }).click();
    await expect(form.getByTestId("question-form-current-question")).toContainText(choices);
    await form.getByRole("checkbox", { name: "One", exact: true }).click();
    await form.getByRole("checkbox", { name: "Two", exact: true }).click();
    redacted(await browserStores());

    await form.getByRole("button", { name: "Submit", exact: true }).click();
    expectedAnswers.push({
      callback: "private-native-permit-0",
      answers: { "native-one": { answers: [submitted[index]] }, "native-two": { answers: ["One", "Two"] } },
    });
    await expect.poll(nativeAnswers, { timeout: 8000 }).toEqual(expectedAnswers);
    await expect(form).toHaveCount(0);
    await expect(viewQuestions).toHaveCount(0);
    await expect.poll(() => rpc("agent.get", { id: questionAgent }).status).toBe("idle");
    redacted(await browserStores());
    redacted(cli("logs", questionAgent));
  }
  await page.reload();
  await expect(page.getByTestId("question-form-card")).toHaveCount(0);
  assert.deepEqual(nativeAnswers(), expectedAnswers);
  assert.deepEqual(privateFrames, []);
  assert.ok(ticketCount() > 0);
  assert.deepEqual(errors, []);
  console.log("PASS: Chromium revealed public questions only after explicit inspection and sent one native answer per turn at desktop and phone widths.");
} finally {
  try {
    await browser?.close();
  } finally {
    if (existsSync(endpointFile)) cli("daemon", "stop");
    rmSync(root, { recursive: true, force: true });
  }
}
