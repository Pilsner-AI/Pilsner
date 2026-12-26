// The harness supplies only an already-verified test-mode hosted session on stdin.
import { createRequire } from "node:module";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";

const { chromium } = createRequire(resolve("apps/workspace/package.json"))("playwright");
const input = JSON.parse(readFileSync(0, "utf8"));
const checkout = new URL(input.checkout);
const origin = new URL(input.origin);
if (checkout.origin !== "https://checkout.stripe.com" || checkout.username || checkout.password ||
    !/^\/[a-zA-Z0-9_-]+\/pay\/cs_test_[a-zA-Z0-9]+$/.test(checkout.pathname) ||
    origin.hostname !== "127.0.0.1" || origin.protocol !== "http:") {
  throw new Error("This test requires a sandbox Checkout and local return page");
}
let browser;
let page;
let form;
let step = "browser";
try {
  browser = await chromium.launch({ headless: true });
  page = await browser.newPage({ locale: "en-US", timezoneId: "America/New_York" });
  page.setDefaultTimeout(20000);
  step = "sandbox session";
  await page.goto(checkout.href, { waitUntil: "domcontentloaded", timeout: 45000 });
  const until = Date.now() + 30000;
  while (Date.now() < until && !form) {
    for (const frame of page.frames()) {
      if (!/^https:\/\/(js|checkout)\.stripe\.com\//.test(frame.url())) continue;
      if (await frame.locator('input[autocomplete="email"], input#email').first().isVisible()) {
        form = frame;
        break;
      }
    }
    if (!form) await page.waitForTimeout(150);
  }
  if (!form || new URL(page.url()).origin !== checkout.origin) throw new Error();
  step = "checkout fields";
  await form.locator('input[autocomplete="email"], input#email').first().fill(
    "pilsner-test+" + crypto.randomUUID().slice(0, 8) + "@example.com",
  );
  const card = form.locator('#cardNumber, input[autocomplete="cc-number"]').first();
  if (!(await card.isVisible())) {
    await form.getByText("Card", { exact: true }).first().click();
  }
  step = "test card";
  await card.fill("4242424242424242");
  await form.locator('#cardExpiry, input[autocomplete="cc-exp"]').first().fill("1235");
  await form.locator('#cardCvc, input[autocomplete="cc-csc"]').first().fill("123");
  step = "billing details";
  await form.locator('#billingName, input[autocomplete="cc-name"]').first().fill("Pilsner Sandbox");
  const country = form.locator('#billingCountry, #payment-countryInput').first();
  if (await country.isVisible()) await country.selectOption("US");
  const postal = form.locator("#billingPostalCode, #payment-postalCodeInput").first();
  if (await postal.isVisible()) await postal.fill("10001");
  const save = form.locator("#enableStripePass, #payment-linkOptInInput").first();
  if (await save.isVisible() && await save.isChecked()) await save.uncheck();
  step = "submit";
  await form.locator('#payment-form-submit-button, button[type="submit"]').first().click();
  step = "return";
  await page.waitForURL(origin.origin + "/account?checkout=returned", { timeout: 75000, waitUntil: "commit" });
  console.log("PASS: hosted Stripe test checkout returned to loopback");
} catch (error) {
  if (error.message?.includes("Executable doesn't exist")) step = "missing browser";
  if (error.message?.includes("net::ERR_")) step = "network";
  if (step === "return" && form && !form.isDetached()) {
    const body = await form.locator("body").innerText({ timeout: 2000 }).catch(() => "");
    for (const [label, pattern] of [
      ["required field", /required|incomplete|invalid/i], ["test declined", /declined|could not process/i],
      ["verification", /verification|verify you are human|security challenge/i],
      ["processing", /processing/i],
    ]) {
      if (pattern.test(body)) { step = label; break; }
    }
  }
  // Playwright error objects can contain the complete Checkout URL.
  console.error("Sandbox form did not complete at: " + step);
  process.exitCode = 1;
} finally {
  await browser?.close();
}
