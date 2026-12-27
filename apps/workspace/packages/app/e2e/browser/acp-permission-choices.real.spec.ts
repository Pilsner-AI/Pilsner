import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import path from "node:path";
import { expect, metroTest as test } from "../support/fixtures";
import { submitMessageWithButton } from "../support/helpers/composer";
import { startAcpVendorHost } from "../support/helpers/isolated-acp-vendor";

const model = "fixture-plain";
const question = "Which option should I choose?";
const labels = ["Alpha", "Beta", "Gamma"];

test("real Kimi ACP renders the question choices and returns the selected option", async ({ page }) => {
  test.setTimeout(90_000);
  if (process.env.PILSNER_OFFLINE !== "1") throw new Error("Use the offline launcher");
  const command = process.env.KIMI_TEST_BINARY;
  if (!command || !path.isAbsolute(command)) throw new Error("Set KIMI_TEST_BINARY to the vendor CLI");
  const home = await mkdtemp(path.join(tmpdir(), "kimi-acp-vendor-"));
  const answers: string[] = [];
  const backend = createServer(async (request, response) => {
    if (request.method !== "POST" || request.url !== "/v1/chat/completions") {
      response.writeHead(404).end();
      return;
    }
    try {
      let body = "";
      for await (const chunk of request) {
        body += chunk;
        if (body.length > 2 * 1024 * 1024) {
          response.writeHead(413).end();
          return;
        }
      }
      const input = JSON.parse(body);
      if (input.model !== model || !input.stream) {
        response.writeHead(400).end();
        return;
      }
      const last = input.messages.at(-1);
      const reply = last?.role === "tool";
      if (!reply && !input.tools?.some((tool: { function?: { name?: string } }) => tool.function?.name === "AskUserQuestion")) {
        response.writeHead(400).end();
        return;
      }
      const result = String(last?.content ?? "");
      if (reply) answers.push(result);
      const delta = reply ? { role: "assistant", content: result.includes("Beta") ? "SELECTED_BETA" : "NO_SELECTION" } : {
        role: "assistant", tool_calls: [{
          index: 0, id: "fixture_question", type: "function",
          function: { name: "AskUserQuestion", arguments: JSON.stringify({
            questions: [{ question, header: "Choice", options: labels.map((label) => ({ label, description: label })) }],
          }) },
        }],
      };
      response.writeHead(200, { "Content-Type": "text/event-stream" });
      const send = (value: object, finish_reason: string | null) => response.write(
        `data: ${JSON.stringify({
          id: "chatcmpl-kimi-fixture", object: "chat.completion.chunk", model, created: 0,
          choices: [{ index: 0, delta: value, finish_reason }],
        })}\n\n`,
      );
      send(delta, null);
      send({}, reply ? "stop" : "tool_calls");
      response.end("data: [DONE]\n\n");
    } catch {
      response.writeHead(400).end();
    }
  });
  let fixture: Awaited<ReturnType<typeof startAcpVendorHost>> | undefined;
  try {
    await new Promise<void>((resolve, reject) => {
      backend.once("error", reject);
      backend.listen(0, "127.0.0.1", resolve);
    });
    const address = backend.address();
    if (!address || typeof address === "string") throw new Error("Missing fixture endpoint");
    await writeFile(path.join(home, "config.toml"), [
      `default_model = "${model}"`,
      "default_yolo = false",
      "[providers.fixture]",
      'type = "openai"',
      `base_url = "http://127.0.0.1:${address.port}/v1"`,
      'api_key = "fixture"',
      `[models.${model}]`,
      'provider = "fixture"',
      `model = "${model}"`,
      "max_context_size = 128000",
      "[loop_control]",
      "max_steps_per_turn = 5",
      "",
    ].join("\n"), { mode: 0o600 });
    const host = await startAcpVendorHost("kimi", {
      adapter: "acp", command, args: ["acp"], label: "Kimi Code CLI",
      defaultModel: model, models: [{ id: model, label: "Fixture model" }],
    }, { KIMI_SHARE_DIR: home, KIMI_CODE_HOME: home, NODE_ENV: "development" });
    fixture = host;
    const agent = await host.client.createAgent({
      provider: "kimi", model, workspaceId: host.workspace.id, cwd: host.cwd, title: "Kimi ACP choices",
    });
    await host.openAgent(page, agent.id);
    await submitMessageWithButton(page, "Ask me to choose a fixture option.");
    await page.getByRole("button", { name: "View questions" }).click({ timeout: 15_000 });
    const card = page.getByTestId("question-form-card");
    await expect(card.getByText(question, { exact: true })).toBeVisible({ timeout: 12_000 });
    for (const label of labels) await expect(card.getByText(label, { exact: true }).first()).toBeVisible();
    await page.screenshot({ path: test.info().outputPath("kimi-native-question-choices.png") });
    await card.getByRole("radio", { name: /Beta/ }).click();
    await card.getByTestId("question-form-primary-action").click();
    expect((await host.client.waitForFinish(agent.id, 30_000)).status).toBe("idle");
    expect(answers).toEqual([expect.stringContaining("Beta")]);
    await expect(page.getByTestId("assistant-message").last()).toContainText("SELECTED_BETA");
  } finally {
    await fixture?.close();
    backend.closeAllConnections();
    await new Promise<void>((resolve) => backend.close(() => resolve()));
    await rm(home, { recursive: true, force: true });
  }
});
