const assert = require("node:assert/strict");

async function assertEmail(link, mailbox) {
  assert(await link.isVisible(), mailbox);
  assert.equal(await link.getAttribute("href"), "mailto:" + mailbox + "@pilsner.app");
  await link.focus();
  assert(await link.evaluate((element) => document.activeElement === element), mailbox);
}

async function checkContacts(page, route) {
  const contact = page.getByRole("navigation", { name: "Contact", exact: true });
  const links = {
    "General questions": "info",
    "Enterprise sales": "sales",
    "Product support": "support",
    "Report a vulnerability": "security",
    "Legal inquiries": "legal",
  };
  assert.equal(await contact.getByRole("link").count(), Object.keys(links).length);
  for (const [name, mailbox] of Object.entries(links)) {
    await assertEmail(contact.getByRole("link", { name, exact: true }), mailbox);
  }
  if (route === "/docs") {
    const help = page.locator("#help");
    await assertEmail(help.getByRole("link", { name: "support@pilsner.app" }), "support");
    await assertEmail(help.getByRole("link", { name: "security@pilsner.app" }), "security");
  }
  if (route === "/pricing") {
    await assertEmail(page.getByRole("link", { name: "Email Enterprise sales" }), "sales");
  }
  if (route === "/account") {
    await assertEmail(page.getByRole("link", { name: "Email support" }), "support");
  }
}

module.exports = { checkContacts };
