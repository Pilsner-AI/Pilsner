const assert = require("node:assert/strict");
const { EventEmitter } = require("node:events");
const { test } = require("node:test");
const { installBrowserPasskeyChooser, secureBrowserOrigin } = require("../browser-passkeys.cjs");

function fixture(showMessageBox, showPicker) {
  const session = new EventEmitter();
  const contents = new EventEmitter();
  const window = new EventEmitter();
  const frame = { url: "https://example.invalid/login" };
  installBrowserPasskeyChooser(session, {
    resolveRequest: requester => requester === frame ? { contents, window } : null,
    showMessageBox,
    showPicker,
  });
  function request({ source = frame, accounts = [
    { credentialId: "one", displayName: "Work\u202e account" },
    { credentialId: "two", displayName: "Personal account" },
  ] } = {}) {
    let blocked = false;
    const result = new Promise(resolve => {
      session.emit("select-webauthn-account", { preventDefault: () => { blocked = true; } },
        { frame: source, accounts }, (...args) => resolve(args));
    });
    assert.equal(blocked, true);
    return result;
  }
  return { request, contents, frame, window };
}

test("account picker is bound to the secure requesting page and defaults to cancel", async () => {
  const flow = fixture(async (_window, options) => {
    assert.equal(options.message, "Choose a passkey for https://example.invalid");
    assert.equal(options.defaultId, 0);
    assert.equal(options.cancelId, 0);
    assert.deepEqual(options.buttons, ["Cancel", "1. Work  account", "2. Personal account"]);
    return { response: 2 };
  });
  assert.deepEqual(await flow.request(), ["two"]);
  assert.equal(flow.contents.listenerCount("did-start-navigation"), 0);
});

test("refuses unowned, insecure, and duplicate choices without showing the dialog", async () => {
  let dialogs = 0;
  const flow = fixture(async () => { dialogs += 1; return { response: 1 }; });
  assert.equal(secureBrowserOrigin("http://localhost:4242"), "http://localhost:4242");
  assert.equal(secureBrowserOrigin("file:///tmp/example"), null);
  assert.deepEqual(await flow.request({ source: {} }), []);
  assert.deepEqual(await flow.request({ accounts: [{ credentialId: "one" }, { credentialId: "one" }] }), []);
  flow.frame.url = "http://example.invalid/login";
  assert.deepEqual(await flow.request(), []);
  assert.equal(dialogs, 0);
});

test("a canceled or replaced page cannot use a selection, and overlapping requests fail closed", async () => {
  let resolve;
  const flow = fixture((_window, { signal }) => new Promise(done => {
    resolve = done;
    signal.addEventListener("abort", () => done({ response: 2 }), { once: true });
  }));
  const result = flow.request();
  assert.deepEqual(await flow.request(), []);
  flow.contents.emit("did-start-navigation", { isMainFrame: true, isSameDocument: false });
  assert.deepEqual(await result, []);
  const next = flow.request();
  resolve({ response: 0 });
  assert.deepEqual(await next, []);
});

test("the compact picker gets only the origin and display labels, and maps a choice to the original account", async () => {
  let shown;
  const flow = fixture(undefined, async (_parent, { origin, labels }) => {
    shown = { origin, labels };
    return { response: 2 };
  });
  flow.frame.url = "https://example.invalid:444/sign-in?continue=private";
  const result = await flow.request({ accounts: [
    { credentialId: "first", name: "Work", displayName: "Work" },
    { credentialId: "second", displayName: "a".repeat(220) + "@personal.invalid" },
  ] });
  assert.deepEqual(result, ["second"]);
  assert.equal(shown.origin, "https://example.invalid:444");
  assert.equal(shown.labels[0], "1. Work");
  assert.match(shown.labels[1], /^2\. a+\.\.\.a+@personal\.invalid$/);
  assert(shown.labels[1].length <= 163);
});

test("closing the owner, leaving the page or losing the renderer cancels a late picker choice", async () => {
  for (const [source, event] of [["window", "closed"], ["contents", "destroyed"],
    ["contents", "render-process-gone"], ["contents", "did-start-navigation"]]) {
    let signal;
    let finish;
    const flow = fixture(undefined, (_parent, options) => new Promise(resolve => {
      signal = options.signal;
      finish = resolve;
    }));
    const pending = flow.request();
    flow[source].emit(event, { isMainFrame: true, isSameDocument: true });
    assert(signal.aborted, event);
    finish({ response: 1 });
    assert.deepEqual(await pending, []);
    assert.deepEqual(flow.contents.eventNames(), []);
    assert.deepEqual(flow.window.eventNames(), []);
  }
});
