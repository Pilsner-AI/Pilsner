const assert = require("node:assert/strict");
const { once } = require("node:events");
const { spawn, execFileSync } = require("node:child_process");
const { mkdtempSync, rmSync } = require("node:fs");
const { tmpdir } = require("node:os");
const { join } = require("node:path");
const { createInterface } = require("node:readline");
const { checkContacts } = require("./contact-test.cjs");
const { publicRoutes, checkRoute, checkNarrowCode, checkGuideAnchors, checkPublicControls } = require("./preview-test.cjs");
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
    let origin;
    for await (const line of createInterface({ input: service.stderr })) {
      [origin] = line.match(/http:\/\/127\.0\.0\.1:\d+/) || [];
      if (origin) break;
    }
    assert(origin, "billing fixture did not announce a loopback address");
    browser = await chromium.launch({ executablePath: process.env.PILSNER_BROWSER_PATH || undefined });
    for (const viewport of [{width:1440,height:960},{width:390,height:844},{width:320,height:844}]) {
      const mobile = viewport.width < 400;
      const page = await browser.newPage({viewport,isMobile:mobile,hasTouch:mobile});
      const failures = [];
      page.on("pageerror", (error) => failures.push([page.url(), error.message]));
      const routes = viewport.width === 320 ? [publicRoutes[0]] : [
        ...publicRoutes, ["/account", "Your billing desk"], ["/sales", "Tell us about your fleet"],
      ];
      for (const [path, heading] of routes) {
        const url = origin + path + (path === "/contact" ? "#sales" : "");
        assert.equal((await page.goto(url, {waitUntil:"networkidle"})).status(), 200);
        await page.evaluate(() => document.fonts.ready);
        const section = await checkRoute(page, path, heading, viewport.width);
        await checkNarrowCode(section, path, viewport.width);
        await checkGuideAnchors(page, section, path);
        await checkContacts(page, path);
        await checkPublicControls(page, path);
        assert.equal(await page.locator("#pilsner-analytics").count(), 0);
        if (path === "/") {
          await page.evaluate(() => document.fonts.ready);
          assert(await page.evaluate(() =>
            ["Manrope", "DM Sans", "IBM Plex Mono"].every((name) =>
              [...document.fonts].some((f) => f.family.replaceAll('"', "") === name && f.status === "loaded")
            )
          ));
          if (mobile) {
            const menu = page.getByRole("button", { name: "Navigation" });
            await menu.click();
            assert(await page.getByRole("link", {name:"Product", exact:true}).isVisible());
            await page.keyboard.press("Escape");
            assert.equal(await menu.getAttribute("aria-expanded"), "false");
          }
          await page.getByRole("link", { name: "Explore the demo" }).click();
          await page.getByRole("button", { name: /Add offline mode/ }).click();
          assert.equal(await page.locator("#demo-branch").innerText(), "feat/offline");
          await page.getByRole("button", { name: "Terminal", exact: true }).click();
          assert.match(await page.locator("#demo-output").innerText(), /refresh_on_reconnect/);
          await page.getByRole("button", { name: "Review changes" }).click();
          await page.getByRole("button", { name: /src\/cache.rs/ }).click();
          assert.match(await page.locator("#demo-source").innerText(), /NotSaved/);
          await page.getByRole("button", { name: /Update API docs/ }).focus();
          await page.keyboard.press("Enter");
          assert.equal(await page.locator("#demo-provider").innerText(), "OpenCode");
          assert.match(await page.locator("#demo-source").innerText(), /GeoJSON/);
          await page.getByText("Where does my code run?", {exact:true}).click();
          assert(await page.getByText(/Your Pilsner daemon runs/).isVisible());
        } else if (path === "/pricing") {
          await page.getByText("Annual", {exact:true}).click();
          assert(await page.getByRole("button", {name:"Continue to Stripe"}).isDisabled());
        } else if (path === "/download") {
          assert(await page.getByText("The public release catalog is being refreshed.").isVisible());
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
    console.log("Chromium desktop and mobile:", publicRoutes.length + 2, "routes, demo, pricing, account and sales flow passed.");
  } finally {
    await browser?.close();
    if (service.exitCode === null) { service.kill(); await once(service, "exit"); }
    rmSync(dir,{recursive:true,force:true});
  }
}

main().catch((error) => { console.error(error); process.exitCode = 1; });
