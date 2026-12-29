// Exercise pairing and explicit remote reads through a real daemon and loopback relay.
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { once } from "node:events";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";
import { chromium, expect } from "@playwright/test";
import { desktopOwner } from "./test-support/desktop-owner.mjs";

assert.ok(process.argv[2], "Pass the integrated pilsner executable and its sibling pilsner-relay");
const binary = resolve(process.argv[2]);
const web = resolve(process.env.PILSNER_WEB_DIST ??
  fileURLToPath(new URL("../packages/app/dist", import.meta.url)));
assert.ok(existsSync(join(web, "index.html")), "Build the production workspace app first");
const root = mkdtempSync(join(tmpdir(), "pilsner-paired-hosts-ui-"));
const peer = join(root, "peer");
const viewer = join(root, "viewer");
const checkout = join(root, "paired-checkout");
const agentTitle = "Remote read-only fixture";
const prompt = "fixture **paired transcript**";
const answer = "Fixture reply: " + prompt;
const historyPrompts = Array.from({ length: 14 }, (_, index) =>
  "Paired history turn " + String(index + 1).padStart(2, "0"));
const latestAnswer = "Fixture reply: " + historyPrompts.at(-1);
const followup = "Queue a paired **follow-up**";
const followupAnswer = "Fixture reply: " + followup;
const draft = "Do not submit this paired draft";
const directoryTitles = Array.from({ length: 34 }, (_, i) =>
  "Paired directory fixture " + String(i + 1).padStart(2, "0"));
const DIRECTORY_LIMIT = 30;
const LAST_PAGE_SIZE = directoryTitles.length + 1 - DIRECTORY_LIMIT;
const agentFixture = fileURLToPath(new URL("../../../tests/sdk_agents_journey.py", import.meta.url));
assert.ok(existsSync(agentFixture));
const env = { PATH: "/usr/bin:/bin", HOME: root, TMPDIR: root, LANG: "C.UTF-8",
  TOKIO_WORKER_THREADS: "2", GIT_CONFIG_NOSYSTEM: "1", GIT_CONFIG_GLOBAL: "/dev/null" };
const options = { cwd: root, encoding: "utf8", env, timeout: 45000 };
const endpointFile = home => join(home, "runtime/endpoint.json");
const snapshot = home => JSON.parse(readFileSync(endpointFile(home), "utf8"));
function invoke(home, args, input) {
  return JSON.parse(execFileSync(binary, ["--home", home, "--json", ...args], { ...options, input }));
}
const view = (...args) => invoke(viewer, args);
const remote = (...args) => invoke(peer, args);
const providers = Object.fromEntries(["codex", "claude", "copilot", "omp", "opencode", "pi"]
  .map(name => [name, { disabled: true, probe: false }]));
let browser;
let relay;
try {
  relay = spawn(join(dirname(binary), "pilsner-relay"), ["--listen", "127.0.0.1:0"], {
    cwd: root, env, stdio: ["ignore", "ignore", "pipe"],
  });
  const relayLines = createInterface({ input: relay.stderr });
  const address = await (async () => {
    try {
      const [line] = await once(relayLines, "line", { signal: AbortSignal.timeout(15000) });
      const ready = /^pilsner-relay listening on (127\.0\.0\.1:[1-9]\d*)$/.exec(line);
      assert.ok(ready, "Relay did not report a loopback listener");
      return ready[1];
    } finally {
      relayLines.close();
    }
  })();
  for (const home of [peer, viewer, checkout]) mkdirSync(home, { mode: 0o700 });
  for (const home of [peer, viewer]) {
    const config = { listen: "127.0.0.1:0", providers };
    if (home === peer) {
      config.relayUrl = "ws://" + address;
      config.providers = {
        ...providers,
        codex: { command: "/usr/bin/python3", probe: false, args: ["-B", agentFixture, "--provider"],
          models: [{ id: "fixture-model", label: "Fixture", isDefault: true }], defaultModel: "fixture-model" },
      };
    }
    writeFileSync(join(home, "config.json"), JSON.stringify(config), { mode: 0o600 });
  }
  remote("daemon", "start");
  const fixtureWorkspace = remote("workspace", "create", checkout)["id"];
  const remoteAgent = remote("run", "--workspace", fixtureWorkspace, "--provider", "codex",
    "--model", "fixture-model", "--title", agentTitle, prompt);
  assert.equal(remoteAgent.status, "idle");
  for (const historyPrompt of historyPrompts) {
    remote("send", remoteAgent.id, historyPrompt);
    assert.equal(remote("wait", remoteAgent.id, "--timeout", "20s").status, "idle");
  }
  const directoryAgents = new Map();
  for (const title of directoryTitles) {
    const agent = remote("rpc", "agent.create", JSON.stringify({
      workspaceId: fixtureWorkspace, provider: "codex", model: "fixture-model", title,
    }));
    assert.equal(agent.status, "idle");
    directoryAgents.set(title, agent.id);
  }
  assert.equal(new Set(directoryAgents.values()).size, directoryTitles.length);
  const invitation = remote("daemon", "pair", "--scope", "observe").invitation;
  assert.ok(invitation.startsWith("pilsner-invite-v1."));
  const added = invoke(viewer, ["host", "add", "-", "--name", "fixture", "--label", "Assembly fixture"],
    invitation);
  assert.ok(added.id && added.scope === "observe");
  view("daemon", "start", "--web", web);
  const endpoint = snapshot(viewer);
  const credential = readFileSync(join(viewer, "runtime/local-credential"), "utf8").trim();
  const secrets = [invitation, credential, "pilsner-invite-v1."];
  assert.match(endpoint.listen, /^127\.0\.0\.1:[1-9]\d*$/);
  browser = await chromium.launch({ channel: "chrome", headless: true });
  const context = await browser.newContext({ viewport: { width: 1380, height: 900 },
    locale: "en-US", serviceWorkers: "block" });
  const { page, ticketCount } = await desktopOwner(context, endpoint, () => snapshot(viewer), view);
  let leaked = false;
  let routeRequests = 0;
  const routeOpens = [];
  const routeCloses = [];
  const pairedSends = [];
  const timelineRequests = [];
  const directoryRequests = [];
  const probeRequests = [];
  const mutations = [];
  const joins = [];
  let observed = 0;
  let advertised;
  let registrationId;
  let joinedRegistrationId;
  let interactRegistrationId;
  let joinInvitation;
  const sockets = new Set();
  const errors = [];
  const scan = text => { leaked ||= secrets.some(secret => text.includes(secret)); };
  page.on("pageerror", error => { errors.push(error.name); scan(error.message); });
  page.on("console", message => scan(message.text()));
  page.on("request", request => scan(request.url()));
  page.on("websocket", ws => {
    sockets.add(ws.url());
    ws.on("framesent", ({ payload }) => {
      if (typeof payload !== "string" || !payload.startsWith("{")) return;
      const { message } = JSON.parse(payload);
      if (message?.type === "hosts.invitation.review.request") {
        // The pasted invitation belongs only in this explicit owner request.
        const { invitation: pasted, ...redacted } = message;
        assert.ok(pasted === joinInvitation, "Expected the explicit invitation review");
        scan(JSON.stringify(redacted));
        joins.push({ type: message.type });
      } else {
        scan(payload);
      }
      if (message?.type === "hosts.invitation.dismiss.request") {
        joins.push({ type: message.type });
      }
      if (message?.type === "hosts.add.request") {
        const { connection, ...fields } = message.input;
        assert.equal(typeof connection, "string");
        assert.ok(connection.length > 0 && connection !== joinInvitation);
        joins.push({ type: message.type, fields });
      }
      if (message?.type === "hosts.list.request" && message.observe === true) observed++;
      if (message?.type === "hosts.probe.request") probeRequests.push(message.registrationId);
      if (message?.type === "hosts.update.request" || message?.type === "hosts.remove.request") {
        mutations.push({ type: message.type, registrationId: message.registrationId,
          ...(message.patch ? { patch: message.patch } : {}) });
      }
      if (message?.type?.startsWith("hosts.route.") || message?.type?.startsWith("hosts.link.")) {
        routeRequests++;
      }
      if (message?.type === "hosts.route.open.request") routeOpens.push(message.requestId);
      if (message?.type === "hosts.route.close.request") routeCloses.push(message.routeId);
      if (message?.type === "hosts.route.frame.request" && typeof message.data === "string") {
        const { message: inner } = JSON.parse(message.data);
        if (inner?.type === "fetch_agents_request") {
          directoryRequests.push({ scope: inner.scope, limit: inner.page?.limit,
            cursor: inner.page?.cursor });
        }
        if (inner?.type === "fetch_agent_timeline_request") {
          timelineRequests.push({
            agent: inner.agentId, direction: inner.direction, projection: inner.projection,
            limit: inner.limit, cursor: inner.cursor,
          });
        }
        if (inner?.type === "send_agent_message_request") {
          pairedSends.push({
            agentId: inner.agentId,
            text: inner.text,
            messageId: inner.messageId,
            behavior: inner.activeTurnBehavior,
            source: inner.sourceAgentId ?? inner.sourceAgentServerId,
          });
        }
      }
    });
    ws.on("framereceived", ({ payload }) => {
      if (typeof payload !== "string" || !payload.startsWith("{")) return;
      scan(payload);
      const { message } = JSON.parse(payload);
      if (message?.type === "hosts.list.response" || message?.type === "hosts.changed") {
        const hosts = message.payload.directory.hosts;
        registrationId ??= hosts.find(host => host.serverId === added.id)?.registrationId;
        joinedRegistrationId ??= hosts.find(host => host.label === "Joined from Devices")?.registrationId;
        interactRegistrationId ??= hosts.find(host => host.label === "Interact fixture")?.registrationId;
      }
      if (message?.type === "status" && message.payload?.status === "server_info") {
        const features = message.payload.features;
        advertised = {
          paired: features?.pilsnerPairedHosts === true,
          probe: features?.pilsnerPairedHostProbe === true,
          join: features?.pilsnerPairedHostJoin === true,
          routes: features?.pilsnerPairedHostRoutes === true,
          full: features?.connectedHosts === true,
        };
      }
    });
  });
  const route = "http://" + endpoint.listen + "/settings/hosts/" + endpoint.serverId + "/devices";
  await page.goto(route);
  // This deliberately empty host shows first-run setup over the Devices view.
  await page.getByText("Skip setup", { exact: true }).click();
  const card = page.getByTestId("devices-connected-hosts-card");
  await expect.poll(() => registrationId, { timeout: 20000 }).toMatch(/^reg_/);
  const row = card.getByTestId("devices-outbound-host-" + registrationId);
  await expect(row).toContainText("Assembly fixture", { timeout: 20000 });
  await expect(row).toContainText("Paired host (on demand)");
  assert.deepEqual(advertised, { paired: true, probe: true, join: true, routes: true, full: false });
  assert.ok(ticketCount() > 0 && observed > 0);
  // Merely opening the Devices view or expanding the row must not contact the peer.
  assert.equal(routeRequests, 0);
  assert.deepEqual(probeRequests, []);
  await row.getByTestId("devices-outbound-host-" + registrationId + "-toggle").click();
  const check = page.getByRole("button", { name: "Check connection", exact: true });
  await expect(check).toBeVisible();
  assert.deepEqual(probeRequests, []);
  assert.deepEqual(mutations, []);
  await check.click();
  await expect(page.getByText("Reachable", { exact: true })).toBeVisible({ timeout: 25000 });
  assert.deepEqual(probeRequests, [registrationId]);
  await expect(row).toContainText("Paired host (on demand)");

  const reader = page.getByTestId("devices-paired-agent-reader");
  const transcript = page.getByTestId("devices-paired-agent-transcript");
  const agentButton = reader.getByRole("button", { name: agentTitle, exact: true });
  const directoryButtons = reader.getByRole("button", {
    name: /^(Remote read-only fixture|Paired directory fixture [0-9]{2})$/,
  });
  const nextAgents = reader.getByTestId("devices-paired-agents-next");
  const previousAgents = reader.getByTestId("devices-paired-agents-previous");
  async function moveDirectory(forward) {
    const count = directoryRequests.length;
    const reads = timelineRequests.length;
    await (forward ? nextAgents : previousAgents).click();
    await expect(directoryButtons).toHaveCount(forward ? LAST_PAGE_SIZE : DIRECTORY_LIMIT);
    await expect(transcript).toHaveCount(0);
    assert.equal(timelineRequests.length, reads, "Directory paging must not fetch a conversation");
    assert.equal(directoryRequests.length, count + 1, "One click must request exactly one page");
    const request = directoryRequests[count];
    assert.equal(request.scope, "active");
    assert.equal(request.limit, DIRECTORY_LIMIT);
    assert.equal(Boolean(request.cursor), forward);
  }
  async function locatePrimary() {
    if (await agentButton.count()) return;
    await moveDirectory(await directoryButtons.count() === DIRECTORY_LIMIT);
    await expect(agentButton).toBeVisible();
  }
  const older = reader.getByTestId("devices-paired-agent-older");
  const newer = reader.getByTestId("devices-paired-agent-newer");
  const oldestReply = transcript.getByText(answer, { exact: true });
  const latestReply = transcript.getByText(latestAnswer, { exact: true });
  function timelineSince(start, directions, expectedAgent = remoteAgent.id) {
    const requests = timelineRequests.slice(start);
    assert.deepEqual(requests.map(request => request.direction), directions);
    for (const request of requests) {
      assert.equal(request.agent, expectedAgent);
      assert.equal(request.projection, "projected");
      assert.equal(request.limit, 24);
      assert.equal(Boolean(request.cursor), request.direction !== "tail");
    }
  }
  async function walkHistory(control, direction) {
    const start = timelineRequests.length;
    const directions = [];
    let previous;
    do {
      assert.ok(directions.length < 12, "Fixture history did not reach the boundary");
      await control.click();
      directions.push(direction);
      await expect.poll(() => timelineRequests.length).toBe(start + directions.length);
      await expect(transcript).toBeVisible({ timeout: 15000 });
      const cursor = timelineRequests.at(-1).cursor;
      if (previous) {
        assert.equal(cursor.epoch, previous.epoch);
        assert.ok(direction === "before" ? cursor.seq < previous.seq : cursor.seq > previous.seq);
      }
      previous = cursor;
    } while (await control.count());
    timelineSince(start, directions);
    return directions;
  }
  async function readRemote(hostRow, canQueue = false, browseDirectory = false) {
    const openCount = routeOpens.length;
    const reads = timelineRequests.length;
    await expect(agentButton).toHaveCount(0);
    await expect(transcript).toHaveCount(0);
    await hostRow.getByRole("button", { name: "View agents", exact: true }).click();
    await expect(directoryButtons).toHaveCount(DIRECTORY_LIMIT, { timeout: 25000 });
    assert.equal(routeOpens.length, openCount + 1);
    await expect(transcript).toHaveCount(0);
    timelineSince(reads, []);
    if (browseDirectory) {
      const first = await directoryButtons.allTextContents();
      await moveDirectory(true);
      const offPage = (await directoryButtons.allTextContents()).map(text => text.trim())
        .find(title => directoryAgents.has(title));
      assert.ok(offPage && !first.some(title => title.trim() === offPage), "Expected an off-page agent");
      await reader.getByRole("button", { name: offPage, exact: true }).click();
      await expect(transcript.getByText("No recent messages.", { exact: true })).toBeVisible();
      timelineSince(reads, ["tail"], directoryAgents.get(offPage));
      await moveDirectory(false);
      assert.deepEqual(await directoryButtons.allTextContents(), first);
    }
    await locatePrimary();
    const selected = timelineRequests.length;
    await agentButton.click();
    await expect(latestReply).toBeVisible({ timeout: 20000 });
    await expect(oldestReply).toHaveCount(0);
    timelineSince(selected, ["tail"]);
    assert.equal(routeOpens.length, openCount + 1, "Selecting an agent must reuse the open route");
    if (canQueue) {
      await expect(reader.getByRole("textbox", { name: "Message to queue", exact: true })).toBeVisible();
    } else {
      await expect(reader.getByRole("textbox")).toHaveCount(0);
      await expect(reader.getByRole("button", { name: "Queue message", exact: true })).toHaveCount(0);
    }
  }

  assert.equal(routeRequests, 0, "Probing must never open a read route");
  await readRemote(row, false, true);
  const closeCount = routeCloses.length;
  await reader.getByRole("button", { name: "Close", exact: true }).click();
  await expect(reader).toHaveCount(0);
  await expect.poll(() => routeCloses.length).toBe(closeCount + 1);
  await expect(page.getByText(answer, { exact: true })).toHaveCount(0);

  remote("daemon", "stop");
  await check.click();
  await expect(page.getByText("Could not connect", { exact: true })).toBeVisible({ timeout: 25000 });
  await expect(page.getByText("Reachable", { exact: true })).toHaveCount(0);
  assert.deepEqual(probeRequests, [registrationId, registrationId]);

  view("host", "update", added.id, "--label", "Renamed fixture");
  await expect(row).toContainText("Renamed fixture", { timeout: 15000 });
  await expect(row).not.toContainText("Assembly fixture");

  const button = name => row.getByRole("button", { name, exact: true });
  await button("Rename").click();
  const label = row.getByRole("textbox", { name: "Host label" });
  await expect(label).toHaveValue("Renamed fixture");
  await label.fill("Label from Devices");
  await button("Save").click();
  await expect(row).toContainText("Label from Devices", { timeout: 15000 });
  assert.equal(view("host", "inspect", added.id).label, "Label from Devices");
  await button("Clear label").click();
  await expect(row).not.toContainText("Label from Devices");
  await expect(button("Clear label")).toHaveCount(0);
  assert.equal(view("host", "inspect", added.id).label, null);

  remote("daemon", "start");
  await page.setViewportSize({ width: 390, height: 844 });
  await readRemote(row);
  await button("Disable pairing").click();
  await expect(button("Enable pairing")).toBeVisible();
  await expect(check).toHaveCount(0);
  await expect(reader).toHaveCount(0);
  await expect(page.getByText(answer, { exact: true })).toHaveCount(0);
  assert.equal(view("host", "inspect", added.id).enabled, false);
  const opensBeforeEnabling = routeOpens.length;
  await button("Enable pairing").click();
  await expect(check).toBeVisible();
  assert.equal(view("host", "inspect", added.id).enabled, true);
  assert.deepEqual(probeRequests, [registrationId, registrationId], "Re-enabling must not probe");
  assert.equal(routeOpens.length, opensBeforeEnabling, "Enabling must not resume prior route");
  await expect(reader).toHaveCount(0);

  async function forget(accept) {
    const confirmation = page.waitForEvent("dialog").then(async dialog => {
      assert.match(dialog.message(), /only the pairing saved on this machine/i);
      assert.match(dialog.message(), /does not revoke access on the other host/i);
      await (accept ? dialog.accept() : dialog.dismiss());
    });
    await button("Forget pairing").click();
    await confirmation;
  }
  await forget(false);
  await expect(button("Forget pairing")).toBeEnabled();
  assert.ok(view("host", "list").some(host => host.id === added.id));
  assert.equal(mutations.length, 4, "Cancel must not mutate the saved pairing");
  await forget(true);
  await expect(row).toHaveCount(0, { timeout: 15000 });
  assert.ok(!view("host", "list").some(host => host.id === added.id));
  assert.deepEqual(mutations, [
    { type: "hosts.update.request", registrationId, patch: { label: "Label from Devices" } },
    { type: "hosts.update.request", registrationId, patch: { label: null } },
    { type: "hosts.update.request", registrationId, patch: { enabled: false } },
    { type: "hosts.update.request", registrationId, patch: { enabled: true } },
    { type: "hosts.remove.request", registrationId },
  ]);

  const otherServer = snapshot(peer).serverId;
  joinInvitation = remote("daemon", "pair", "--scope", "observe").invitation;
  secrets.push(joinInvitation);
  remote("daemon", "stop");
  const exactButton = name => page.getByRole("button", { name, exact: true });
  async function previewJoin() {
    await exactButton("Add paired host").click();
    const paste = page.getByLabel("Invitation", { exact: true });
    await paste.fill(joinInvitation);
    await exactButton("Review invitation").click();
    await expect(page.getByText("Server ID: " + otherServer, { exact: true })).toBeVisible();
    await expect(page.getByText("Relay: ws://" + address, { exact: true })).toBeVisible();
    await expect(paste).toHaveCount(0);
    assert.ok(!view("host", "list").some(host => host.id === otherServer));
  }
  assert.deepEqual(joins, []);
  await previewJoin();
  await exactButton("Cancel").click();
  await expect(exactButton("Add paired host")).toBeVisible();
  assert.deepEqual(joins.map(entry => entry.type), [
    "hosts.invitation.review.request", "hosts.invitation.dismiss.request",
  ]);
  remote("daemon", "start");
  await previewJoin();
  await page.getByRole("textbox", { name: "Device name", exact: true }).fill("Browser fixture");
  await page.getByRole("textbox", { name: "Local label (optional)", exact: true }).fill("Joined from Devices");
  await exactButton("Confirm pairing").click();
  await expect(card.getByText("Joined from Devices", { exact: true })).toBeVisible({ timeout: 25000 });
  assert.equal(view("host", "inspect", otherServer).label, "Joined from Devices");
  assert.deepEqual(joins.slice(2), [
    { type: "hosts.invitation.review.request" },
    { type: "hosts.add.request", fields: { deviceName: "Browser fixture", label: "Joined from Devices" } },
  ]);

  const paired = view("host", "inspect", otherServer);
  await expect.poll(() => joinedRegistrationId, { timeout: 15000 }).toMatch(/^reg_/);
  assert.notEqual(joinedRegistrationId, registrationId);
  const joinedRowId = "devices-outbound-host-" + joinedRegistrationId;
  const newRow = card.getByTestId(joinedRowId);
  await newRow.getByTestId(joinedRowId + "-toggle").click();
  const beforeReopen = routeOpens.length;
  await expect(newRow.getByRole("button", { name: "View agents", exact: true })).toBeVisible();
  assert.equal(routeOpens.length, beforeReopen, "Adding a pairing must not fetch agents");
  const revokeReads = timelineRequests.length;
  await readRemote(newRow);
  const revokePages = await walkHistory(older, "before");
  await expect(oldestReply).toBeVisible();
  await expect(latestReply).toHaveCount(0);
  timelineSince(revokeReads, ["tail", ...revokePages]);
  assert.ok(paired.device_id);
  assert.equal(remote("host", "revoke", paired.device_id).revoked, true);
  await expect(transcript).toHaveCount(0, { timeout: 25000 });
  await expect(agentButton).toHaveCount(0);
  await expect(page.getByText(answer, { exact: true })).toHaveCount(0);
  assert.equal(routeOpens.length, beforeReopen + 1, "A revoked reader must not automatically reopen");
  timelineSince(revokeReads, ["tail", ...revokePages]);

  assert.deepEqual(pairedSends, [], "Observe must not send prompts");
  view("host", "remove", otherServer);
  const interactInvitation = remote("host", "invite", "--interact").invitation;
  secrets.push(interactInvitation);
  const interaction = invoke(viewer, ["host", "pair", "--name", "queue-fixture", "--label", "Interact fixture"],
    interactInvitation);
  assert.equal(interaction.scope, "interact");
  assert.equal(interaction.id, otherServer);
  await expect.poll(() => interactRegistrationId, { timeout: 15000 }).toMatch(/^reg_/);
  assert.notEqual(interactRegistrationId, joinedRegistrationId);
  const interactRowId = "devices-outbound-host-" + interactRegistrationId;
  const interactRow = card.getByTestId(interactRowId);
  await interactRow.getByTestId(interactRowId + "-toggle").click();
  assert.equal(routeOpens.length, 3);

  await readRemote(interactRow, true);
  const composer = reader.getByTestId("devices-paired-agent-queue");
  const input = composer.getByRole("textbox", { name: "Message to queue", exact: true });
  const queue = composer.getByRole("button", { name: "Queue message", exact: true });
  await expect(queue).toBeDisabled();
  await input.fill(followup);
  assert.deepEqual(pairedSends, [], "A draft must not send");
  await queue.click();
  await expect(reader.getByText("Message queued.", { exact: true })).toBeVisible({ timeout: 15000 });
  assert.equal(pairedSends.length, 1);
  assert.match(pairedSends[0].messageId, /^[a-zA-Z0-9_-]{1,128}$/);
  assert.deepEqual(pairedSends[0], {
    agentId: remoteAgent.id, text: followup, messageId: pairedSends[0].messageId, behavior: "queue", source: undefined,
  });
  assert.equal(remote("wait", remoteAgent.id, "--timeout", "20s").status, "idle");
  await reader.getByRole("button", { name: "Refresh", exact: true }).click();
  await expect(transcript.getByText(followup, { exact: true })).toBeVisible({ timeout: 15000 });
  await expect(transcript.getByText(followupAnswer, { exact: true })).toBeVisible();
  const remotePrompts = () => remote("logs", remoteAgent.id)
    .filter(row => row.kind === "user_message").map(row => row.data.text);
  assert.deepEqual(remotePrompts(), [prompt, ...historyPrompts, followup]);

  await input.fill(draft);
  const pagination = timelineRequests.length;
  const routeCount = routeOpens.length;
  const backward = await walkHistory(older, "before");
  await expect(oldestReply).toBeVisible();
  await expect(latestReply).toHaveCount(0);
  await expect(input).toHaveValue(draft);
  const forward = await newer.boundingBox();
  assert.ok(forward && forward.x >= 0 && forward.x + forward.width <= 390,
    "Newer control must fit the phone viewport");
  const returnPages = await walkHistory(newer, "after");
  assert.equal(returnPages.length, backward.length);
  await expect(transcript.getByText(followupAnswer, { exact: true })).toBeVisible();
  await expect(oldestReply).toHaveCount(0);
  await expect(input).toHaveValue(draft);
  const refreshPages = await walkHistory(older, "before");
  await expect(oldestReply).toBeVisible();
  await reader.getByRole("button", { name: "Refresh", exact: true }).click();
  await expect(transcript.getByText(followupAnswer, { exact: true })).toBeVisible();
  await expect(oldestReply).toHaveCount(0);
  await expect(input).toHaveValue(draft);
  timelineSince(pagination, [...backward, ...returnPages, ...refreshPages, "tail"]);
  assert.equal(routeOpens.length, routeCount, "Paging must reuse the open route");
  assert.equal(pairedSends.length, 1, "Paging and refresh must not submit the draft");

  const moveForward = await directoryButtons.count() === DIRECTORY_LIMIT;
  const directoryNav = moveForward ? nextAgents : previousAgents;
  const navBounds = await directoryNav.boundingBox();
  assert.ok(navBounds && navBounds.x >= 0 && navBounds.x + navBounds.width <= 390,
    "Agent directory navigation must fit the phone viewport");
  await moveDirectory(moveForward);
  await expect(composer).toHaveCount(0);
  const alternate = (await directoryButtons.allTextContents()).map(text => text.trim())
    .find(title => directoryAgents.has(title));
  assert.ok(alternate, "Expected another agent on the other page");
  const switchReads = timelineRequests.length;
  await reader.getByRole("button", { name: alternate, exact: true }).click();
  await expect(transcript.getByText("No recent messages.", { exact: true })).toBeVisible();
  await expect(input).toHaveValue("");
  timelineSince(switchReads, ["tail"], directoryAgents.get(alternate));
  assert.equal(pairedSends.length, 1, "Switching to another page or agent must not send a prompt");
  await reader.getByRole("button", { name: "Close", exact: true }).click();
  await expect(reader).toHaveCount(0);
  await page.setViewportSize({ width: 1380, height: 900 });
  await readRemote(interactRow, true);
  await expect(input).toHaveValue("");
  await expect(transcript.getByText(followupAnswer, { exact: true })).toBeVisible();
  assert.equal(pairedSends.length, 1, "Closing and reopening must not submit a prompt");
  assert.deepEqual(remotePrompts(), [prompt, ...historyPrompts, followup]);
  await reader.getByRole("button", { name: "Close", exact: true }).click();
  await expect(reader).toHaveCount(0);

  const storage = await page.evaluate(() => JSON.stringify([localStorage, sessionStorage, history.state]));
  scan(storage);
  assert.ok([agentTitle, prompt, ...historyPrompts, followup, draft].every(text => !storage.includes(text)),
    "Remote agent data or a draft was persisted");
  scan(await page.locator("body").innerText());
  assert.equal(leaked, false, "A saved pairing credential reached browser output or storage");
  assert.equal(routeOpens.length, 5);
  assert.deepEqual([...sockets], ["ws://" + endpoint.listen + "/ws"]);
  assert.deepEqual(errors, []);
  console.log("PASS: Chromium Devices paged paired agents and history without extra reads or sends.");
} finally {
  try {
    await browser?.close();
  } finally {
    try {
      for (const home of [viewer, peer]) {
        if (existsSync(endpointFile(home))) invoke(home, ["daemon", "stop"]);
      }
    } finally {
      if (relay && relay.exitCode === null && relay.signalCode === null) {
        const exited = once(relay, "exit", { signal: AbortSignal.timeout(5000) });
        relay.kill();
        await exited;
      }
      rmSync(root, { recursive: true, force: true });
    }
  }
}
