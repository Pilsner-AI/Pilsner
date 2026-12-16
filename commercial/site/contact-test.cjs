const assert = require("node:assert/strict");

async function checkContacts(page, route) {
  assert.equal(await page.locator('a[href^="mailto:"]').count(), 0);
  const company = page.getByRole("navigation", { name: "Company", exact: true });
  const link = company.getByRole("link", { name: "Contact us", exact: true });
  assert(await link.isVisible());
  assert.match(await link.getAttribute("href"), /(?:^|\/)contact(?:\.html)?$/);
  assert.equal(await company.getByRole("link").count(), 5);
  if (route !== "/contact") return;
  const form = page.locator("#contact-form");
  const mode = await form.getAttribute("data-contact-mode");
  const send = form.getByRole("button", {name:"Send message"});
  assert(await form.isVisible());
  assert.equal(await form.getAttribute("method"), "post");
  assert.equal(await form.getAttribute("action"), "/api/contact");
  const select = form.getByLabel("Topic");
  assert.equal(await select.inputValue(), "sales");
  assert.deepEqual(await select.locator("option").evaluateAll((options) => options.map((o) => o.value).sort()),
    ["feedback", "general", "legal", "sales", "security", "support"]);
  if (mode === "preview") {
    assert(await send.isDisabled());
    assert.match(await page.locator("#contact-status").textContent(), /read-only/);
    return;
  }
  // Only the private loopback service may accept synthetic browser submissions.
  assert.equal(mode, "embedded");
  assert.equal(new URL(page.url()).hostname, "127.0.0.1");
  await form.getByLabel("Your name").fill("Test Visitor");
  await form.getByLabel("Email address").fill("visitor@example.invalid");
  await form.getByLabel("Message").fill("A local fixture for the Pilsner team.");
  await form.getByLabel("Topic").selectOption("feedback");
  const attempts = [];
  await page.route("**/api/contact", async (route) => {
    attempts.push(route.request().postDataJSON());
    if (attempts.length === 1) return route.abort();
    return route.continue();
  });
  await send.click();
  await page.locator("#contact-status[data-error]").waitFor();
  assert.equal(await form.getByLabel("Message").inputValue(), "A local fixture for the Pilsner team.");
  await send.click();
  await page.locator("#contact-received").waitFor();
  assert.equal(attempts.length, 2);
  assert.deepEqual(attempts[0], attempts[1]);
  assert.equal(attempts[1].topic, "feedback");
  assert.equal(new URL(page.url()).search, "");
}
module.exports = { checkContacts };
