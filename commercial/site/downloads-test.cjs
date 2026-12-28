const assert = require("node:assert/strict");
const { pathToFileURL } = require("node:url");
const { resolve } = require("node:path");
const { chromium } = require(process.env.PILSNER_PLAYWRIGHT_MODULE || "playwright");

async function run() {
  const browser = await chromium.launch({
    headless: true, executablePath: process.env.PILSNER_BROWSER_PATH || undefined,
  });
  try {
    for (const width of [390, 1440]) {
      const page = await browser.newPage({ viewport: { width, height: 880 } });
      const errors = [];
      page.on("pageerror", error => errors.push(error.message));
      const url = pathToFileURL(resolve(process.argv[2], "download.html"));
      await page.goto(url.href);
      const releases = page.locator("#releases");
      const check = async (name, version) => {
        await releases.getByRole("heading", { name: name + " " + version }).waitFor();
        assert.equal(await releases.locator(".release:visible").count(), 1);
        assert.equal(await releases.locator(".channels [aria-current]").innerText(), name);
        const prefix = "https://github.com/Pilsner-AI/Pilsner-Open-Open/releases/";
        const file = "pilsner-linux-x86_64-" + version + "-beefcafe.tar.gz";
        assert.equal(await releases.getByRole("link", { name: /Download pilsner-/ }).getAttribute("href"),
          prefix + "download/v" + version + "/" + file);
        assert.equal(await releases.getByRole("link", { name: /GitHub release/ }).getAttribute("href"),
          prefix + "tag/v" + version);
        assert.equal(await releases.getByRole("link", { name: /What's new/ }).getAttribute("href"),
          "changelog.html");
        assert.equal(await releases.locator(".checksum:visible").innerText(), "SHA-256: " + "a".repeat(64));
        assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
      };
      await check("Stable", "1.2.3");
      await releases.getByRole("link", { name: "Beta", exact: true }).click();
      await check("Beta", "1.3.0-beta.11");
      await page.reload();
      await check("Beta", "1.3.0-beta.11");
      await releases.getByRole("link", { name: "Stable", exact: true }).click();
      await check("Stable", "1.2.3");
      const first = pathToFileURL(resolve(process.argv[2], "..") + "-beta-only/public/download.html");
      await page.goto(first.href);
      await releases.getByText("The first stable release is still in development.").waitFor();
      assert.equal(await releases.locator(".release:visible").count(), 0);
      await releases.getByRole("link", { name: "Beta", exact: true }).click();
      await check("Beta", "1.3.0-beta.11");
      await page.reload();
      await check("Beta", "1.3.0-beta.11");
      assert.deepEqual(errors, []);
      await page.close();
      console.log("PASS: public channels, checksums, reload and return to stable at " + width + "px");
    }
  } finally {
    await browser.close();
  }
}

run().catch(error => { console.error(error); process.exitCode = 1; });
