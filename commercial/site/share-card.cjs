// Re-render the static preview card with the site's local wordmark, illustration and fonts.
const { chromium } = require(process.env.PILSNER_PLAYWRIGHT_MODULE || "playwright");
const path = require("node:path");
const { pathToFileURL } = require("node:url");

async function main() {
  const browser = await chromium.launch({ executablePath: process.env.PILSNER_BROWSER_PATH || undefined });
  try {
    const page = await browser.newPage({ viewport: { width: 1200, height: 630 } });
    await page.goto(pathToFileURL(path.join(__dirname, "guides.html")).href);
    await page.setContent(`<!doctype html><html lang="en"><head>
      <style>
      @font-face{font-family:Manrope;src:url("fonts/manrope.woff2");font-weight:200 800}
      body{margin:0;text-align:center;color:#142e26;height:630px;
        background:url("meadow.svg") center bottom/1200px 440px no-repeat,
          linear-gradient(#fbfbf4 8%,#faf4db 51%,#f6e2a5)}
      img{width:202px;margin-top:65px}
      h1{font:780 76px/1.07 Manrope;letter-spacing:-.06em;margin:38px 0}
      em{font-style:normal;color:#326b4f}
      </style></head>
      <body><img src="pilsner-logo.svg" alt="Pilsner">
        <h1>All your coding agents.<br><em>One workspace.</em></h1>
      </body></html>`);
    await page.evaluate(async () => {
      await document.fonts.ready;
      if (!document.fonts.check("780 76px Manrope")) throw new Error("Missing local display font");
      await document.images[0].decode();
      const meadow = new Image();
      meadow.src = "meadow.svg";
      await meadow.decode();
    });
    await page.screenshot({ path: path.join(__dirname, "share-card.png") });
  } finally {
    await browser.close();
  }
}
main().catch((error) => { console.error(error); process.exitCode = 1; });
