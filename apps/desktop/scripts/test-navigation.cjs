const assert = require("node:assert/strict");
const { EventEmitter } = require("node:events");
const { test } = require("node:test");
const { installNavigation, linkFromArgv, parseInternalLink } = require("../navigation.cjs");

test("the desktop only accepts typed app routes", () => {
  assert.deepEqual(linkFromArgv([
    "/opt/Pilsner/pilsner-desktop", "pilsner://app/settings", "--flag",
    "pilsner://h/srv_1/agent/agent%2D1", "pilsner://settings/about",
  ]), { kind: "agent", serverId: "srv_1", agentId: "agent-1" });
  assert.deepEqual(parseInternalLink("Paseo://Settings/%41bout/"), {
    kind: "route", route: "/settings/about",
  });
  assert.deepEqual(parseInternalLink("pilsner://h/srv_1/workspace/ws_1"), {
    kind: "workspace", serverId: "srv_1", workspaceId: "ws_1",
  });
  for (const url of [
    "https://settings/about", "pilsner-app://workspace/settings/about",
    "pilsner://user:secret@settings/about", "pilsner://settings:123/about",
    "pilsner://app/settings", "pilsner://pair#offer=secret", "pilsner://new?x=1",
    "pilsner://settings/about#", "pilsner://settings/not-a-section",
    "pilsner://settings/general/../about", "pilsner://settings/%2e%2e/about",
    "pilsner://h//agent/a", "pilsner://h/srv/agent/a%2fb", "pilsner://h/srv/agent/%0aa",
    "pilsner://h/srv/agent/%", "pilsner://h/srv/agent/" + "a".repeat(300),
  ]) assert.equal(parseInternalLink(url), null, url);
});

test("only a committed trusted renderer consumes its own latest queued open", () => {
  let ready;
  const navigation = installNavigation({ handle: (_channel, handler) => { ready = handler; } },
    ({ sender, senderFrame }) => senderFrame === sender.mainFrame);
  const origin = "pilsner-app://workspace/";
  const makeWindow = () => {
    const window = new EventEmitter();
    const seen = [];
    window.mainFrame = { send: (_channel, target) => seen.push(target) };
    navigation.attach(window, url => url.startsWith(origin));
    return { window, seen };
  };
  const { window: first, seen: firstSeen } = makeWindow();
  const { window: second, seen: secondSeen } = makeWindow();
  const enqueue = (window, section) => navigation.open(window,
    parseInternalLink("pilsner://settings/" + section));
  const report = (window, frame = window.mainFrame) => ready({ sender: window, senderFrame: frame });
  const commit = window => window.emit("did-navigate", {}, origin);
  enqueue(first, "chat");
  enqueue(first, "about");
  enqueue(second, "general");
  report(first);
  commit(second);
  report(second, {});
  assert.deepEqual(firstSeen, []);
  assert.deepEqual(secondSeen, []);
  commit(first);
  report(first);
  report(first);
  assert.deepEqual(firstSeen.map(target => target.route), ["/settings/about"]);
  assert.deepEqual(secondSeen, []);
  report(second);
  second.emit("did-start-navigation", { isMainFrame: true, isSameDocument: true, url: origin });
  enqueue(second, "sidebar");
  assert.deepEqual(secondSeen.map(target => target.route), ["/settings/general", "/settings/sidebar"]);
  second.emit("render-process-gone");
  enqueue(second, "notifications");
  report(second);
  assert.equal(secondSeen.length, 2);
  commit(second);
  report(second);
  assert.equal(secondSeen.at(-1).route, "/settings/notifications");
  assert.equal(firstSeen.length, 1);
});
