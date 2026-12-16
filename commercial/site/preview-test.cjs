const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { pathToFileURL } = require("node:url");
const { checkContacts } = require("./contact-test.cjs");
const playwright = require(process.env.PILSNER_PLAYWRIGHT_MODULE || "playwright");

async function run() {
  const root = path.resolve(process.argv[2]);
  const engine = process.env.PILSNER_PREVIEW_ENGINE || "chromium";
  assert(["chromium", "firefox", "webkit"].includes(engine), "Unknown preview engine");
  const browser = await playwright[engine].launch({
    executablePath: process.env.PILSNER_BROWSER_PATH || undefined,
  });
  try {
    for (const width of [1440, 1024, 768, 390, 320]) {
      const page = await browser.newPage({
        viewport: { width, height: width < 720 ? 845 : 1050 },
        isMobile: engine !== "firefox" && width < 720,
        hasTouch: width < 720,
        reducedMotion: "reduce",
      });
      const failures = [];
      page.on("pageerror", (error) => failures.push(error.message));
      page.on("requestfailed", (request) => failures.push(request.url()));
      for (const slug of ["index", "docs", "pricing", "download"]) {
        const url = pathToFileURL(path.join(root, slug + ".html"));
        await page.goto(url.href);
        await page.evaluate(() => document.fonts.ready);
        assert.equal(await page.locator("form").count(), 0, slug);
        assert.equal(await page.locator("h1:visible").count(), 1, slug);
        assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), slug + " overflows at " + width);
        if (slug === "docs" && width < 720) {
          const contained = await page.locator("pre").evaluateAll((blocks) =>
            blocks.length > 0 && blocks.every((block) => {
              const box = block.getBoundingClientRect();
              block.scrollLeft = block.scrollWidth;
              return box.left >= 15 && box.right <= innerWidth - 15 &&
                (block.scrollWidth <= block.clientWidth || block.scrollLeft > 0);
            })
          );
          assert(contained, "Docs examples should scroll within the mobile page margins at " + width);
        }
        const files = await page.locator("a[href]").evaluateAll((links) =>
          links.map((a) => a.getAttribute("href").split("#")[0])
        );
        for (const file of files) {
          if (file && !file.startsWith("mailto:")) assert(fs.existsSync(path.join(root, file)), file);
        }
        await checkContacts(page, slug === "index" ? "/" : "/" + slug);
        if (slug === "index") {
          await page.locator('[data-task="1"]').click();
          await page.locator('[data-pane="terminal"]').click();
          assert.match(await page.locator("#demo-output").innerText(), /refresh_on_reconnect/);
          assert(await page.evaluate(() => document.fonts.check("700 40px Manrope")));
        }
      }
      assert.deepEqual(failures, []);
      await page.close();
    }
    console.log("PASS:", engine, browser.version(), "public preview pages, local assets, links and demo on five viewport widths");
  } finally {
    await browser.close();
  }
}

run().catch((error) => { console.error(error); process.exitCode = 1; });
