import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash, randomUUID } from "node:crypto";
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

assert.ok(process.argv[2], "Pass the path to the Rust pilsner executable");
const bin = resolve(process.argv[2]);
const www = resolve(
  process.env.PILSNER_WEB_DIST ??
    fileURLToPath(new URL("../packages/app/dist", import.meta.url)),
);
assert.ok(
  existsSync(join(www, "index.html")),
  "Build the production workspace web app first",
);
const require = createRequire(
  process.env.PILSNER_WORKSPACE_DEPS
    ? resolve(process.env.PILSNER_WORKSPACE_DEPS, "package.json")
    : import.meta.url,
);
const { chromium, expect } = require("@playwright/test");
const fixture = fileURLToPath(
  new URL("./test-support/attachment-provider.py", import.meta.url),
);
const root = mkdtempSync(join(tmpdir(), "pilsner-browser-image-"));
const home = join(root, "host");
const password = randomUUID();
const png =
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC";
const journal = join(root, "native.jsonl");
const thread = "attachment-fixture-thread";
const checksum = createHash("sha256")
  .update(Buffer.from(png, "base64"))
  .digest("hex");
const viewport = { width: 1680, height: 1000 };
mkdirSync(home, { mode: 0o700 });
writeFileSync(join(home, "pw"), password, { mode: 0o600 });
writeFileSync(
  join(home, "config.json"),
  JSON.stringify({
    listen: "127.0.0.1:0",
    passwordFile: join(home, "pw"),
    providers: {
      ...Object.fromEntries(
        ["claude", "copilot", "omp", "opencode", "pi"].map((id) => [
          id,
          { disabled: true },
        ]),
      ),
      codex: {
        command: process.env.PILSNER_TEST_PYTHON ?? "/usr/bin/python3",
        args: ["-B", fixture, journal, "Unused fixture hold prompt", png],
        models: [{ id: "fixture", label: "Fixture model", isDefault: true }],
        defaultModel: "fixture",
        probe: false,
      },
    },
  }),
  { mode: 0o600 },
);

const cli = (...args) =>
  JSON.parse(
    execFileSync(bin, ["--home", home, "--json", ...args], {
      env: { PATH: "/usr/bin:/bin", HOME: home, TMPDIR: tmpdir() },
      encoding: "utf8",
      timeout: 15_000,
    }),
  );
const endpoint = join(home, "runtime/endpoint.json");
const endpointInfo = () => JSON.parse(readFileSync(endpoint, "utf8"));
const nativeLog = () => {
  return existsSync(journal)
    ? readFileSync(journal, "utf8").trim().split("\n").map(JSON.parse)
    : [];
};
const errors = [];
const sent = [];
const received = [];
const composer = (page) =>
  page.getByRole("textbox", { name: "Message agent..." }).first();
let browser,
  page,
  started = false;

function start() {
  const server = cli("daemon", "start", "--web", www);
  started = true;
  return { ...server, listen: endpointInfo().listen };
}

async function stop() {
  if (!started) return;
  cli("daemon", "stop");
  await expect.poll(() => existsSync(endpoint)).toBe(false);
  started = false;
}

function createWorkspace(name) {
  const path = join(root, name);
  mkdirSync(path);
  return cli("workspace", "create", path, "--name", name);
}

async function connect(listen) {
  assert.match(listen, /^127\.0\.0\.1:\d+$/);
  const context = await browser.newContext({
    viewport,
    locale: "en-US",
    serviceWorkers: "block",
  });
  page = await context.newPage();
  page.setDefaultTimeout(12_000);
  const base = "http://" + listen;
  await page.route("**/*", (route) =>
    route
      .request()
      .url()
      .startsWith(base + "/")
      ? route.continue()
      : route.abort(),
  );
  await page.routeWebSocket("**", (route) =>
    route.url() === "ws://" + listen + "/ws"
      ? route.connectToServer()
      : route.close(),
  );
  page.on("pageerror", (error) => errors.push(error.message));
  page.on("websocket", (ws) => {
    for (const [event, capture] of [
      ["framesent", sent],
      ["framereceived", received],
    ]) {
      ws.on(event, ({ payload }) => {
        if (typeof payload === "string" && payload.startsWith("{")) {
          const { message } = JSON.parse(payload);
          if (message) capture.push(message);
        }
      });
    }
  });
  await page.goto(base);
  await page.getByText("Direct connection", { exact: true }).first().click();
  await page.locator('input[type="url"]').fill("127.0.0.1");
  await page.getByPlaceholder("7878").fill(listen.split(":").at(-1));
  await page.locator('input[type="password"]').first().fill(password);
  await page.getByText("Connect", { exact: true }).last().click();
  return context;
}

async function attach(method) {
  const transfer = await page.evaluateHandle(
    ({ png, method }) => {
      const bytes = Uint8Array.from(atob(png), (char) => char.charCodeAt(0));
      const transfer = new DataTransfer();
      transfer.items.add(
        new File([bytes], method + ".png", { type: "image/png" }),
      );
      return transfer;
    },
    { png, method },
  );
  try {
    if (method === "paste") {
      const input = composer(page);
      await input.focus();
      assert.ok(
        await input.evaluate(
          (element, clipboardData) =>
            !element.dispatchEvent(
              new ClipboardEvent("paste", {
                clipboardData,
                bubbles: true,
                cancelable: true,
              }),
            ),
          transfer,
        ),
      );
    } else {
      const target = page
        .getByTestId("message-input-root")
        .filter({ visible: true })
        .first();
      for (const type of ["dragenter", "dragover", "drop"])
        await target.dispatchEvent(type, { dataTransfer: transfer });
    }
    await expect(
      page.getByTestId("composer-image-attachment-pill"),
    ).toHaveCount(1);
  } finally {
    await transfer.dispose();
  }
}

function turns() {
  return nativeLog().filter(({ method }) => method === "turn/start");
}

function checkUpload(message, index) {
  assert.ok(message);
  if (process.platform === "win32") {
    assert.deepEqual(message.images, [{ data: png, mimeType: "image/png" }]);
    return;
  }
  const request = sent.filter((frame) => frame.type === "file.upload.request")[index];
  assert.ok(request);
  const receipt = received.find(
    ({ type, payload }) =>
      type === "file.upload.response" && payload.requestId === request.requestId,
  )?.payload;
  assert.equal(receipt?.error, null);
  assert.equal(receipt.file.mimeType, "image/png");
  assert.equal(receipt.file.size, Buffer.from(png, "base64").length);
  assert.deepEqual(message.attachments, [{ ...receipt.file, role: "image" }]);
  assert.equal(message.images?.length ?? 0, 0);
  assert.equal(JSON.stringify(message).includes(png), false);
}

async function submit(prompt, expectedTurnCount) {
  await composer(page).fill(prompt);
  await composer(page).press("Enter");
  await expect.poll(() => turns().length).toBe(expectedTurnCount);
  const [agent] = cli("agent", "list");
  assert.equal(cli("wait", agent.id).status, "idle");
  await expect(
    page.getByTestId("user-message").filter({ hasText: prompt }),
  ).toHaveCount(1);
  return agent;
}

async function checkImage(turn, prompt) {
  assert.equal(turn.params.threadId, thread);
  assert.equal(
    turn.params.input
      .filter((block) => block.type === "text")
      .map((block) => block.text)
      .join(""),
    prompt,
  );
  const images = turn.params.input.filter(
    (block) => block.type === "localImage",
  );
  assert.equal(images.length, 1, "The native turn must receive one localImage");
  const [{ path }] = images;
  assert.deepEqual(turn.images, [
    {
      path,
      size: Buffer.from(png, "base64").length,
      mode: 0o600,
      parentMode: 0o700,
      sha256: checksum,
    },
  ]);
  await expect.poll(() => existsSync(path)).toBe(false);
}

try {
  const host = start();
  const workspace = createWorkspace("Image attachment fixture");
  browser = await chromium.launch({ channel: "chrome", headless: true });
  const profile = await connect(host.listen);
  await page
    .getByTestId("sidebar-workspace-row-" + host.serverId + ":" + workspace.id)
    .filter({ visible: true })
    .click();
  await page
    .getByTestId("workspace-new-tab-button")
    .filter({ visible: true })
    .first()
    .click();
  await page
    .getByTestId("workspace-new-tab-menu-agent")
    .filter({ visible: true })
    .first()
    .click();
  await expect(composer(page)).toBeEditable();

  const model = page
    .getByRole("button", { name: /^Select model/ })
    .filter({ visible: true })
    .first();
  await model.waitFor();
  if (!(await model.getAttribute("aria-label"))?.includes("Fixture model")) {
    await model.click();
    await page
      .getByText("Fixture model", { exact: true })
      .filter({ visible: true })
      .first()
      .click();
  }
  await attach("paste");
  const pasted = "Analyze the pasted pixel";
  const agent = await submit(pasted, 1);
  const creation = sent.find(
    (frame) =>
      frame.type === "agent.create.request" ||
      frame.type === "create_agent_request",
  );
  checkUpload(creation, 0);
  await checkImage(turns()[0], pasted);
  await expect(page.getByTestId("composer-image-attachment-pill")).toHaveCount(
    0,
  );

  await attach("drop");
  const dropped = "Analyze the dropped pixel";
  assert.equal((await submit(dropped, 2)).id, agent.id);
  const follow = sent.find(
    (frame) =>
      frame.type === "send_agent_message_request" && frame.text === dropped,
  );
  checkUpload(follow, 1);
  await checkImage(turns()[1], dropped);

  const plain = "An unrelated follow-up without an image";
  assert.equal((await submit(plain, 3)).id, agent.id);
  assert.deepEqual(turns()[2].images, []);
  assert.deepEqual(
    turns()[2].params.input.map(({ type, text }) => ({ type, text })),
    [{ type: "text", text: plain }],
  );
  assert.equal(cli("agent", "inspect", agent.id).sessionId, thread);
  assert.deepEqual(
    cli("logs", agent.id)
      .filter((event) => event.kind === "user_message")
      .map(({ data }) => data.text),
    [pasted, dropped, plain],
  );
  assert.deepEqual(errors, []);
  await profile.close();
  console.log(
    "PASS: Chromium pasted and dropped a PNG, Codex read both private images, and the plain follow-up carried no image.",
  );
} catch (error) {
  const relevant = (frame) =>
    /create_agent|agent.create|send_agent_message|file.upload|error/.test(
      frame.type,
    );
  console.error(
    "Requests:",
    sent
      .filter(relevant)
      .map(({ type, images }) => ({ type, imageCount: images?.length })),
  );
  console.error(
    "Responses:",
    JSON.stringify(received.filter(relevant).slice(-12)).slice(0, 5000),
  );
  if (page && !page.isClosed()) {
    console.error(
      "Page:",
      (
        await page
          .locator("body")
          .innerText({ timeout: 2000 })
          .catch(() => "")
      ).slice(0, 2500),
    );
  }
  throw error;
} finally {
  try {
    await browser?.close();
  } finally {
    await stop();
    rmSync(root, { recursive: true, force: true });
  }
}
