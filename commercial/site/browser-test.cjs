const assert = require("node:assert/strict");
const { once } = require("node:events");
const { spawn, execFileSync } = require("node:child_process");
const { mkdtempSync, rmSync } = require("node:fs");
const { tmpdir } = require("node:os");
const { join } = require("node:path");
const { chromium } = require(process.env.PILSNER_PLAYWRIGHT_MODULE || "playwright");

async function main() {
  const binary = process.argv[2];
  if (!binary) throw new Error("pass the pilsner-billing binary path");
  const dir = mkdtempSync(join(tmpdir(), "pilsner-browser-"));
  const db = join(dir, "billing.sqlite");
  const fixture = JSON.parse(execFileSync(binary, ["--db", db, "create-account", "browser-fixture"]));
  const service = spawn(binary, ["--db", db, "serve", "--listen", "127.0.0.1:0"]);
  let browser;
  try {
    const [line] = await once(service.stderr, "data");
    const [origin] = line.toString().match(/http:\/\/127\.0\.0\.1:\d+/);
    browser = await chromium.launch({ executablePath: process.env.PILSNER_BROWSER_PATH || undefined });
    for (const viewport of [{width:1440,height:960},{width:390,height:844}]) {
      const mobile = viewport.width < 400;
      const page = await browser.newPage({viewport,isMobile:mobile,hasTouch:mobile});
      const failures = [];
      page.on("pageerror", (error) => failures.push(error.message));
      for (const [path,heading] of [
        ["/","A place to put"],["/pricing","Choose your setup"],["/docs","From desk to fleet"],
        ["/download","Bring it local"],["/account","Your billing desk"],["/sales","Tell us about your fleet"]
      ]) {
        assert.equal((await page.goto(origin + path, {waitUntil:"networkidle"})).status(), 200);
        assert.match(await page.locator("h1:visible").innerText(), new RegExp(heading));
        assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), path);
        if (path === "/pricing") {
          await page.getByText("Annual", {exact:true}).click();
          assert(await page.getByRole("button", {name:"Continue to Stripe"}).isDisabled());
        } else if (path === "/download") {
          assert(await page.getByText("This preview has no published downloads.").isVisible());
        } else if (path === "/account") {
          await page.locator("#login").getByLabel("Billing access key").fill(fixture.access_key);
          await page.getByRole("button",{name:"Check account"}).click();
          await page.getByText("browser-fixture",{exact:true}).waitFor();
          assert(await page.getByRole("button",{name:"Download license"}).isDisabled());
        } else if (path === "/sales" && !mobile) {
          await page.getByLabel("Work email").fill("fixture@example.invalid");
          await page.getByLabel("What do you need?").fill("Local fixture of an Enterprise inquiry.");
          await page.getByRole("button",{name:"Submit inquiry"}).click();
          await page.getByText("Inquiry received.").waitFor();
        }
      }
      assert.deepEqual(failures, []);
      await page.close();
    }
    const inquiry = JSON.parse(execFileSync(binary,["--db",db,"sales"]));
    assert.equal(inquiry.email, "fixture@example.invalid");
    console.log("Chromium desktop and mobile: six routes, pricing, account, and durable sales flow passed.");
  } finally {
    await browser?.close();
    if (service.exitCode === null) { service.kill(); await once(service, "exit"); }
    rmSync(dir,{recursive:true,force:true});
  }
}

main().catch((error) => { console.error(error); process.exitCode = 1; });
