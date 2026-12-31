const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { fileURLToPath, pathToFileURL } = require("node:url");
const { checkContacts } = require("./contact-test.cjs");
const playwright = require(process.env.PILSNER_PLAYWRIGHT_MODULE || "playwright");

const publicRoutes = [
  ["/", "Direct your coding agents"],
  ["/pricing", "One app, free to start"],
  ["/docs", "Documentation"],
  ["/download", "Bring it local"],
  ["/compare", "Compare coding agent tools"],
  ["/guides", "Pilsner field guides"],
  ["/use-cases", "Start with a real task"],
  ["/contact", "Get in touch"], ["/privacy", "Website privacy"],
  ["/security", "Security"], ["/integrations", "Bring the tools you already use"],
  ["/research", "Borrow the lesson"], ["/experiments", "Change one thing"],
  ["/roam", "Work with agents and people"], ["/upstream-ideas", "A map of the ideas"],
  ["/changelog", "A release trail you can follow"],
  ["/workflows"], ["/providers"], ["/self-hosting"], ["/hub"], ["/enterprise"], ["/swarms", "Direct a swarm"],
  ...["compare", "guides", "providers", "use-cases", "operations", "cli", "swarms"].flatMap((section) =>
    fs.readdirSync(path.join(__dirname, "articles", section))
      .filter((name) => name.endsWith(".html"))
      .map((name) => ["/" + section + "/" + name.slice(0, -5)])),
];
const guideRoutes = new Set(publicRoutes.slice(8).map(([route]) => route));
const compactGuides = new Set([
  ...["aider", "codex", "goose", "hermes", "oh-my-pi", "opencode", "pi", "swe-agent"].map((name) => "/compare/" + name),
  ...["builder", "direct", "evidence", "policy", "recovery"].map((name) => "/swarms/" + name),
]);

async function checkTrademark(page, route) {
  const notice = page.locator("footer .footer-trademark");
  assert.equal(await notice.count(), 1, route);
  assert(await notice.isVisible(), route);
  assert.equal(await notice.innerText(), "Pilsner is a trademark of MCP Capital LLC.", route);
  const symbol = page.locator("main .intro sup:visible");
  const promoted = ["/", "/pricing", "/download"].includes(route);
  assert.equal(await symbol.count(), Number(promoted), route);
  if (promoted) {
    assert.equal(await symbol.innerText(), "\u2122", route);
    assert.equal(await symbol.getAttribute("aria-hidden"), "true", route);
    assert.match(await symbol.locator("..").innerText(), /Pilsner\u2122/, route);
  }
}

async function checkPublicControls(page, route) {
  if (route === "/cli/structured-output") {
    const code = page.locator(".prose pre:visible").first();
    const expected = (await code.innerText()).trim();
    assert.equal(JSON.parse(expected).type, "object");
    const tools = page.locator(".example-tools:visible").first();
    const narrow = page.viewportSize().width <= 700;
    const wrap = tools.getByRole("button", {name: narrow ? "Unwrap" : "Wrap", exact: true});
    await wrap.click();
    assert.equal(await code.evaluate((el) => el.classList.contains("wrap-code")), !narrow);
    await page.evaluate(() => Object.defineProperty(navigator, "clipboard", {
      configurable:true, value:{writeText: async (text) => { window.copiedCode = text; }},
    }));
    await tools.getByRole("button", {name:"Copy code"}).click();
    assert.equal(await page.evaluate(() => window.copiedCode), expected);
  }
  if (route === "/docs" || route === "/compare/openbot") {
    const opener = page.locator(".open-search");
    await opener.click();
    const input = page.getByRole("searchbox", { name: "Search pages" });
    assert(await input.evaluate((el) => document.activeElement === el));
    const hits = page.locator("#search-results a");
    assert.equal(await hits.count(), publicRoutes.length);
    const target = (slug) => new RegExp("/" + slug + "(?:\\.html)?$");
    await input.fill("--output-schema");
    assert.equal(await hits.count(), 1);
    assert.match(await hits.first().evaluate((el) => el.href), target("cli/structured-output"));
    await input.press("ArrowDown");
    assert(await hits.first().evaluate((el) => document.activeElement === el));
    await page.keyboard.press("ArrowUp");
    assert(await input.evaluate((el) => document.activeElement === el));
    await input.fill("absent-page-qzyx");
    assert.equal(await hits.count(), 0);
    assert.match(await page.locator("#search-info").innerText(), /No matches/);
    await input.fill("OpenBot");
    assert.match(await hits.first().evaluate((el) => el.href), target("compare/openbot"));
    await input.press("Escape");
    assert(!await page.locator("#site-search").isVisible());
    await page.keyboard.press("/");
    assert(await input.isVisible());
    assert.equal(await hits.count(), publicRoutes.length);
    await page.getByRole("button", { name: "Close search" }).click();
  }
  if (route === "/compare") {
    const rows = page.locator(".matrix tbody tr:visible");
    const original = await rows.count();
    assert(original >= 13);
    await page.getByRole("button", {name:"Managed cloud"}).click();
    const inCloud = await rows.count();
    assert(inCloud > 0 && inCloud < original);
    assert.equal(await page.locator('[data-tool="pilsner"]:visible').count(), 0);
    await page.getByRole("button", {name:"Git worktrees"}).click();
    assert(await rows.count() < inCloud);
    await page.getByRole("button", {name:"Clear", exact:true}).click();
    assert.equal(await rows.count(), original);
    assert.equal(await page.locator(".matrix th[scope=row] a").count(), original);
    const pages = page.getByRole("group", {name:"Compare columns"});
    const headers = page.locator(".matrix thead th[scope=col]:visible");
    if (page.viewportSize().width <= 1010) {
      assert(await pages.isVisible());
      for (const [group, ...names] of [
        ["Workflow", "Git worktrees", "API or CLI"], ["Triggers", "Schedules", "Event triggers"],
        ["Agents", "Codex", "Claude Code"], ["Hosting", "Your host", "Managed cloud"],
      ]) {
        await pages.getByRole("button", {name:group}).click();
        assert.deepEqual(await headers.allTextContents(), ["Tool", ...names]);
        assert.equal(await rows.first().locator("td:visible").count(), 2);
        assert(await page.locator(".matrix").evaluate((el) => el.scrollWidth <= el.clientWidth), group);
      }
    } else {
      assert(!await pages.isVisible());
      assert.equal(await headers.count(), 9);
    }
  }
  if (route.startsWith("/use-cases/")) {
    await page.evaluate(() => {
      Object.defineProperty(navigator, "clipboard", {configurable:true, value:{
        writeText: async (text) => { window.copiedPrompt = text; },
      }});
    });
    const copy = page.getByRole("button", {name:"Copy prompt"});
    await copy.click();
    assert.equal(await page.evaluate(() => window.copiedPrompt),
      (await page.locator(".prose blockquote").innerText()).trim());
    if (route === "/use-cases/code-review") {
      await page.evaluate(() => Object.defineProperty(navigator, "clipboard", {value:undefined}));
      await page.getByRole("button", {name:"Copied", exact:true}).click();
      assert.equal(await page.evaluate(() => window.getSelection().toString()),
        (await page.locator(".prose blockquote").innerText()).trim());
    }
  }
  if (route === "/") {
    const next = page.locator(".tour-next");
    await next.click();
    assert(await page.locator("#tour-gap .missing").isVisible());
    await next.press("Enter");
    assert.match(await page.locator("#tour-result:visible pre").innerText(), /refresh_on_reconnect\s+ok/);
    await next.click();
    assert(await page.locator("#tour-request").isVisible());
    await page.getByRole("button", { name: /03 Verify the fix/ }).click();
    assert.equal(await page.locator(".tour-steps [aria-pressed=true]").count(), 1);
    assert(await page.locator("#tour-result").isVisible());
  }
  if (route === "/pricing") {
    assert.equal(await page.getByRole("heading", { name: "Enterprise license", exact: true }).count(), 1);
    assert.doesNotMatch(await page.locator("main").innerText(), /\bcommunity\b|compare editions|before launch/i);
    const total = page.locator("#machine-count");
    assert.equal(await total.innerText(), "3 enrolled machines");
    await page.locator("#viewer-count").fill("200");
    assert.equal(await total.innerText(), "3 enrolled machines");
    await page.locator("#local-count").fill("0");
    assert.equal(await total.innerText(), "1 enrolled machine");
    await page.locator("#server-count").fill("-1");
    assert.match(await total.innerText(), /whole numbers/);
  }
}

async function checkRoute(page, route, heading, width) {
  const routed = page.locator("main [data-page]:visible");
  const section = (await routed.count()) > 0 ? routed : page.locator("main .article-page:visible");
  assert.equal(await section.count(), 1, route);
  if (await section.getAttribute("data-page")) assert.equal(await section.getAttribute("data-page"), route);
  assert.equal(await page.locator("h1:visible").count(), 1, route);
  assert.equal(await section.locator("h1:visible").count(), 1, route);
  if (heading) assert.match(await section.locator("h1").innerText(), new RegExp(heading));
  await checkTrademark(page, route);
  assert(await page.evaluate((width) => {
    const { scrollWidth, clientWidth } = document.documentElement;
    return scrollWidth <= clientWidth && clientWidth <= width;
  }, width), route + " overflows at " + width);
  if (route === "/") {
    const mast = page.locator(".mast");
    assert(await mast.locator("a:visible, button:visible").evaluateAll((items) => {
      const { left, right } = items[0].closest(".mast").getBoundingClientRect();
      return items.every((item) => {
        const bounds = item.getBoundingClientRect();
        return bounds.left >= left - 1 && bounds.right <= right + 1;
      });
    }), "Homepage navigation exceeds the header at " + width);
  }
  return section;
}

async function checkNarrowCode(section, route, width) {
  if (width >= 720 || (!["/docs", "/download"].includes(route) && !guideRoutes.has(route))) return;
  const blocks = section.locator("pre:visible");
  if (route === "/docs" || route === "/providers") {
    assert(await blocks.count() > 0, route + " must show code examples");
  }
  const contained = await blocks.evaluateAll((blocks) => blocks.every((block) => {
    const box = block.getBoundingClientRect();
    block.scrollLeft = block.scrollWidth;
    return box.left >= 15 && box.right <= innerWidth - 15 &&
      (block.scrollWidth <= block.clientWidth || block.scrollLeft > 0);
  }));
  assert(contained, route + " examples should scroll within the mobile page margins at " + width);
  const inline = await section.locator(".prose :not(pre) > code:visible").evaluateAll((examples) =>
    examples.every((code) => Array.from(code.getClientRects()).every((rect) =>
      rect.left >= 0 && rect.right <= innerWidth
    ))
  );
  assert(inline, route + " inline examples overflow at " + width);
}

async function checkGuideAnchors(page, section, route) {
  if (!guideRoutes.has(route)) return;
  if (route.split("/").length === 3) {
    const trail = section.getByRole("navigation", {name:"Breadcrumb"});
    assert.equal(await trail.locator("a:visible").count(), 2, route);
    assert.equal(await trail.locator('[aria-current="page"] [itemprop="name"]').count(), 1, route);
  }
  if (route === "/upstream-ideas") {
    assert(await section.getByRole("table").isVisible(), route);
    return;
  }
  if (compactGuides.has(route)) {
    assert.equal(await section.locator(".prose:visible").count(), 1, route);
    assert(await section.locator(".prose h2:visible").count() > 0, route);
    return;
  }
  if (await section.evaluate((el) => el.classList.contains("article-page"))) return;
  assert(await section.evaluate((el) => el.classList.contains("guide")), route);
  if (await section.locator(".docs nav:visible").count() === 0) return;
  assert.equal(await section.locator(".docs .prose:visible").count(), 1, route);
  const links = await section.locator('.docs nav a[href^="#"]:visible').all();
  assert(links.length > 0, route + " needs visible section links");
  for (const link of links) {
    const hash = await link.getAttribute("href");
    const id = decodeURIComponent(hash.slice(1));
    await link.click();
    assert.equal(new URL(page.url()).hash, hash, route + hash);
    const target = section.locator(".prose [id]:visible");
    assert(await target.evaluateAll((elements, id) => elements.some((el) => el.id === id), id),
      route + hash + " has no visible target in the guide");
    await page.waitForFunction((id) => {
      const target = document.getElementById(id);
      const heading = (target.matches("h2") ? target : target.querySelector("h2")) || target;
      const rect = heading.getBoundingClientRect();
      return rect.width > 0 && rect.bottom > 0 && rect.top < innerHeight;
    }, id, { timeout: 4000 });
  }
}

async function collectExportLinks(page, url, seen) {
  const ids = await page.locator("[id]:visible").evaluateAll((elements) => elements.map((el) => el.id));
  const links = await page.locator("a[href]:visible").evaluateAll((elements) =>
    elements.map((link) => link.getAttribute("href"))
  );
  seen.set(fileURLToPath(url), { ids: new Set(ids), links, url });
}

function checkExportLinks(root, seen) {
  for (const { links, url } of seen.values()) {
    for (const href of links) {
      const target = new URL(href, url);
      if (["#sales", "#feedback", "#security", "#legal", "#support"].includes(target.hash)
          && /\/contact\.html$/.test(target.pathname)) {
        assert(seen.has(fileURLToPath(target)), href);
        continue;
      }
      if (target.protocol === "https:") {
        assert(!target.username && !target.password && !target.port && target.hostname !== "pilsner.app",
          "use relative links for the site and plain HTTPS for external sources");
        continue;
      }
      const description = url.pathname + " -> " + href;
      assert.equal(target.protocol, "file:", description + " should stay in the export");
      const file = fileURLToPath(target);
      const relative = path.relative(root, file);
      assert(relative && relative !== ".." && !relative.startsWith(".." + path.sep) &&
        !path.isAbsolute(relative) && fs.existsSync(file) && fs.statSync(file).isFile(), description);
      if (target.hash) {
        const id = decodeURIComponent(target.hash.slice(1));
        assert(seen.get(file)?.ids.has(id), description + " has no visible target");
      }
    }
  }
}

async function run() {
  const root = path.resolve(process.argv[2]);
  const engine = process.env.PILSNER_PREVIEW_ENGINE || "chromium";
  assert(["chromium", "firefox", "webkit"].includes(engine), "Unknown preview engine");
  const browser = await playwright[engine].launch({
    executablePath: process.env.PILSNER_BROWSER_PATH || undefined,
  });
  try {
    for (const width of [1440, 1200, 1024, 768, 390, 320]) {
      const page = await browser.newPage({
        viewport: { width, height: width < 720 ? 845 : 1050 },
        isMobile: engine !== "firefox" && width < 720,
        hasTouch: width < 720,
        reducedMotion: "reduce",
      });
      const failures = [];
      page.on("pageerror", (error) => failures.push(error.message));
      page.on("requestfailed", (request) => {
        const reason = request.failure()?.errorText;
        // Chromium can cancel an in-flight favicon on the next navigation.
        // Decode the linked icon explicitly below, including on nested routes.
        if (reason === "net::ERR_ABORTED" && request.url().endsWith("/pilsner-icon.svg")) return;
        failures.push([request.url(), reason]);
      });
      const seen = new Map();
      for (const [route, heading] of width === 1200 ? [publicRoutes[0]] : publicRoutes) {
        const slug = route === "/" ? "index" : route.slice(1);
        const url = pathToFileURL(path.join(root, slug + ".html"));
        if (route === "/contact") url.hash = "sales";
        await page.goto(url.href);
        await page.evaluate(() => document.fonts.ready);
        await page.evaluate(async () => {
          const icon = new Image();
          icon.src = document.querySelector('link[rel="icon"]').href;
          await icon.decode();
        });
        assert.equal(await page.locator("form").count(), route === "/contact" ? 1 : 0, slug);
        assert.equal(await page.locator('[data-page="/account"], [data-page="/sales"], a[href^="/api/"], a[href$="/account.html"], a[href$="/sales.html"], a[href="account.html"], a[href="sales.html"]').count(), 0, slug);
        assert.equal(await page.locator("#pilsner-analytics").count(), 0, slug);
        const section = await checkRoute(page, route, heading, width);
        await checkNarrowCode(section, route, width);
        await collectExportLinks(page, url, seen);
        await checkGuideAnchors(page, section, route);
        await checkContacts(page, route);
        await checkPublicControls(page, route);
        if (route === "/pricing") {
          const sales = page.getByRole("link", { name: "Contact sales for pricing" });
          assert.equal(await sales.count(), 1);
          assert.equal(await sales.getAttribute("href"), "contact.html#sales");
          assert.equal(await page.locator("#purchase").count(), 0);
        }
        if (route === "/") {
          await page.locator('[data-task="1"]').click();
          await page.locator('[data-pane="terminal"]').click();
          assert.match(await page.locator("#demo-output").innerText(), /refresh_on_reconnect/);
          assert(await page.evaluate(() => document.fonts.check("700 40px Manrope")));
        }
      }
      const missing = pathToFileURL(path.join(root, "404.html"));
      await page.goto(missing.href);
      await checkTrademark(page, "/404");
      const backHome = page.getByRole("link", {name: "Back to Pilsner"});
      assert.equal(await backHome.getAttribute("href"), "index.html");
      if (width !== 1200) checkExportLinks(root, seen);
      assert.deepEqual(failures, []);
      await page.close();
    }
    console.log("PASS:", engine, browser.version(), publicRoutes.length, "public pages, local assets, links and demo on five viewport widths, plus the 1200px homepage");
  } finally {
    await browser.close();
  }
}

module.exports = { publicRoutes, checkRoute, checkNarrowCode, checkGuideAnchors, checkPublicControls };

if (require.main === module) {
  run().catch((error) => { console.error(error); process.exitCode = 1; });
}
