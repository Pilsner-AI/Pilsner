const assert = require("node:assert/strict");
const http = require("node:http");
const { once } = require("node:events");
const { test } = require("node:test");
const { guideForWindow } = require("./browser-guide.cjs");
const { chromium } = require("../workspace/node_modules/playwright");
const marker = "body > div[data-pilsner-guide]";

test("visibility handoff never replays a mark after Stop or a change of tab", async () => {
  for (const end of ["ready", "stopped", "switched"]) {
    const guide = guideForWindow();
    let calls = 0;
    let active = true;
    const guest = {
      isDestroyed: () => false,
      async executeJavaScriptInIsolatedWorld(_world, [{ code }]) {
        if (!code.startsWith("(function mark")) return;
        return ++calls === 1 ? -1 : 2;
      },
    };
    const pending = guide.show("first", guest, "buttons", () => active);
    if (end === "stopped") guide.stop("first");
    if (end === "switched") active = false;
    assert.equal(await pending, end === "ready" ? 2 : null);
    assert.equal(calls, end === "ready" ? 2 : 1);
  }
});

test("real Chromium isolated world marks only active visible controls without exposing page text", async () => {
  const fixture = http.createServer((req, res) => {
    if (req.url === "/frame") return res.end("<button>Private nested button</button>");
    if (req.url === "/fixture.css") {
      res.setHeader("content-type", "text/css");
      return res.end("#below{height:1500px}");
    }
    res.setHeader("content-type", "text/html");
    res.setHeader("content-security-policy", "default-src 'self'");
    res.end("<!doctype html><title>Guide fixture</title><link rel=stylesheet href=/fixture.css>" +
      "<button id='visible'>Fixture private label</button>" +
      "<button disabled>Disabled</button><button hidden>Hidden</button>" +
      "<div aria-hidden='true'><button>Hidden from accessibility</button></div>" +
      "<a id='link' href='/next'>Link</a><input id='text' value='Fixture private value'>" +
      "<input type=password role=textbox value='Fixture private password'>" +
      "<input type=file role=button>" +
      "<iframe src='/frame' title='excluded subframe'></iframe>" +
      "<div id='below'></div><button>Below the viewport</button>");
  });
  fixture.listen(0, "127.0.0.1");
  await once(fixture, "listening");
  let browser;
  try {
    browser = await chromium.launch({
      executablePath: process.env.PILSNER_BROWSER_PATH || undefined,
      args: ["--disable-background-networking"],
    });
    const page = await browser.newPage({ viewport: { width: 770, height: 640 } });
    await page.goto("http://127.0.0.1:" + fixture.address().port, { waitUntil: "load" });
    const session = await page.context().newCDPSession(page);
    const { frameTree } = await session.send("Page.getFrameTree");
    const { executionContextId } = await session.send("Page.createIsolatedWorld", {
      frameId: frameTree.frame.id, worldName: "pilsner-guide-qualification",
    });
    const guide = guideForWindow();
    let delayNext;
    const guest = {
      isDestroyed: () => false,
      async executeJavaScriptInIsolatedWorld(world, scripts) {
        assert.equal(world, 1042);
        assert.equal(scripts.length, 1);
        const delayed = scripts[0].code.startsWith("(function mark") ? delayNext : undefined;
        if (delayed) delayNext = undefined;
        const answer = await session.send("Runtime.evaluate", {
          expression: scripts[0].code, contextId: executionContextId, returnByValue: true,
        });
        if (answer.exceptionDetails) throw Error(answer.exceptionDetails.text);
        if (delayed) await delayed;
        return answer.result.value;
      },
    };
    let selected = false;
    assert.equal(await guide.show("tab-a", guest, "buttons", () => selected), null);
    const marks = page.locator(marker);
    assert.equal(await marks.count(), 0);
    selected = true;
    assert.equal(await guide.show("tab-a", guest, "buttons", () => selected), 1);
    assert.equal(await marks.count(), 1);
    assert.equal(await marks.evaluate(el => el.shadowRoot), null);
    assert.equal(await page.evaluate(() => typeof window.__pilsnerGuide), "undefined");
    assert.equal(await page.evaluate(() => document.elementFromPoint(20, 19)?.id), "visible");
    assert.equal(await page.locator("#text").inputValue(), "Fixture private value");
    const foreground = () => true;
    let token = "focus-a";
    const find = (category) => guide.show("tab-a", guest, category, () => selected, token);
    const choose = (index, action, check = foreground) => guide.target("tab-a", token, index, action, check);
    await page.evaluate(() => {
      // The only explicit effect should be focus, never a synthetic click.
      globalThis.fixtureClicks = 0;
      document.querySelector("#visible").addEventListener("click", () => globalThis.fixtureClicks++);
    });
    assert.equal(await find("buttons"), 1);
    assert.equal(await choose(1, "focus"), false);
    assert.equal(await choose(1, "preview", () => false), false);
    assert.equal(await guide.target("tab-b", token, 1, "preview", foreground), false);
    assert.equal(await guide.target("tab-a", "stale", 1, "preview", foreground), false);
    assert.equal(await choose(2, "preview"), false);
    assert.equal(await choose(1, "preview"), true);
    assert.notEqual(await page.evaluate(() => document.activeElement.id), "visible");
    const moved = await Promise.all([choose(1, "focus"), choose(1, "focus")]);
    assert.deepEqual(moved, [true, false]);
    assert.equal(await page.evaluate(() => document.activeElement.id), "visible");
    assert.equal(await page.evaluate(() => globalThis.fixtureClicks), 0);
    assert.equal(await marks.count(), 0);

    assert.equal(await find("fields"), 1);
    assert.equal(await choose(1, "preview"), false);
    await page.evaluate(() => document.querySelector("#visible").setAttribute("data-private", ""));
    assert.equal(await find("buttons"), 1);
    assert.equal(await choose(1, "preview"), false);
    await page.evaluate(() => {
      document.querySelector("#visible").removeAttribute("data-private");
      document.querySelector("#visible").blur();
    });
    assert.equal(await find("buttons"), 1);
    assert.equal(await choose(1, "preview"), true);
    await page.locator("#visible").evaluate(el => el.replaceWith(el.cloneNode(true)));
    assert.equal(await choose(1, "focus"), false);
    assert.notEqual(await page.evaluate(() => document.activeElement.id), "visible");

    assert.equal(await find("buttons"), 1);
    assert.equal(await choose(1, "preview"), true);
    guide.stop("tab-a");
    assert.equal(await choose(1, "focus"), false);
    assert.equal(await find("buttons"), 1);
    assert.equal(await choose(1, "preview"), true);
    token = "focus-b";
    assert.equal(await find("buttons"), 1);
    assert.equal(await choose(1, "focus"), false);
    assert.equal(await guide.show("tab-a", guest, "links", () => selected), 1);
    assert.equal(await marks.count(), 1);
    assert.equal(await guide.show("tab-a", guest, "fields", () => selected), 1);
    guide.stop("tab-b");
    assert.equal(await marks.count(), 1);
    guide.stop("tab-a");
    await marks.waitFor({ state: "detached" });
    assert.equal(await guide.show("tab-a", guest, "not-a-category", () => selected), null);
    assert.equal(await guide.show("tab-a", guest, "buttons", () => selected), 1);
    await page.keyboard.press("Escape");
    await marks.waitFor({ state: "detached" });
    assert.equal(await guide.show("tab-a", guest, "buttons", () => selected), 1);
    await page.locator("#visible").evaluate(el => { el.textContent = "New action"; });
    await marks.waitFor({ state: "detached" });

    await page.evaluate(() => {
      for (let i = 0; i < 20; i++) document.body.prepend(document.createElement("button"));
      for (const button of document.querySelectorAll("button")) {
        if (!button.textContent) button.textContent = "Extra fixture option";
      }
    });
    assert.equal(await guide.show("tab-a", guest, "buttons", () => selected), 12);
    await page.evaluate(() => scrollTo(0, 500));
    await marks.waitFor({ state: "detached" });
    await page.evaluate(() => scrollTo(0, 0));

    let release;
    delayNext = new Promise(resolve => { release = resolve; });
    const obsolete = guide.show("tab-a", guest, "links", () => selected);
    await marks.waitFor({ state: "attached" });
    selected = false;
    guide.guestClosed(guest);
    release();
    assert.equal(await obsolete, null);
    await marks.waitFor({ state: "detached" });
  } finally {
    await browser?.close();
    fixture.closeAllConnections();
    fixture.close();
  }
});
