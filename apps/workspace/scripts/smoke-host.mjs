import assert from "node:assert/strict";
import { chromium } from "playwright";
import { execFileSync } from "node:child_process";
import { mkdtempSync, mkdirSync, readFileSync, writeFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { randomUUID } from "node:crypto";

const bin = resolve(process.argv[2]);
const dir = mkdtempSync(join(tmpdir(), "pilsner-browser-"));
const password = randomUUID();
const www = fileURLToPath(new URL("../packages/app/dist", import.meta.url));
const cli = (...args) => JSON.parse(execFileSync(bin, ["--home",dir,"--json",...args], {
  timeout: 15000, env: { PATH: process.env.PATH, HOME: dir }, encoding: "utf8"
}));
const project = join(dir, "Orchard");
mkdirSync(project);
writeFileSync(join(dir, "pw"),password,{mode:0o600});
writeFileSync(join(dir, "config.json"), JSON.stringify({listen:"127.0.0.1:0",passwordFile:join(dir,"pw")}));
let browser, page, started = false;
const messages = new Set();
const errors = [];
try {
  cli("daemon","start","--web",www);
  started = true;
  cli("workspace","create", project, "--name","Citrus");
  const {listen}=JSON.parse(readFileSync(join(dir,"runtime/endpoint.json")));
  const base = "http://" + listen;
  browser = await chromium.launch({channel:"chrome",headless:true});
  page = await browser.newPage({ viewport:{width:1440,height:900} });
  page.setDefaultTimeout(7500);
  await page.route("**/*", route => route.request().url().startsWith(base+"/") ? route.continue() : route.abort());
  await page.routeWebSocket("**", route => route.url()==="ws://"+listen+"/ws" ? route.connectToServer() : route.close());
  page.on("pageerror",e=>errors.push(e.message));
  page.on("websocket",ws=>ws.on("framesent",({payload})=>{
    if(typeof payload==="string" && payload.startsWith("{")){
      const f=JSON.parse(payload); messages.add(f.message?.type ?? f.type);
    }
  }));

  await page.goto(base);
  await page.getByText("Direct connection",{exact:true}).first().click();
  await page.locator("input").first().waitFor();
  await page.locator('input[type="url"]').fill("127.0.0.1");
  await page.getByPlaceholder("7878").fill(listen.split(":").at(-1));
  await page.locator('input[type="password"]').first().fill(password);
  await page.getByText("Connect",{exact:true}).last().click();
  await page.getByText("Orchard",{exact:true}).first().waitFor();
  const projection=await page.evaluate(async()=>{
    const worker=new Worker("/pilsner-worker.js");
    const reply=new Promise((resolve,reject)=>{
      worker.onmessage=({data})=>resolve(data);
      worker.onerror=reject;
      setTimeout(()=>reject(new Error("Rust projection did not answer")),5000);
    });
    worker.postMessage({id:1,rows:["pea","ch"].map((text,i)=>({
      seqStart:i+1,seqEnd:i+1,item:{type:"assistant_message",text},
      sourceSeqRanges:[{startSeq:i+1,endSeq:i+1}],collapsed:[],provider:"codex"
    }))});
    try { return await reply; } finally { worker.terminate(); }
  });
  assert.equal(projection.rows.length,1);
  assert.equal(projection.rows[0].item.text,"peach");
  assert.deepEqual(projection.rows[0].sourceSeqRanges,[{startSeq:1,endSeq:2}]);
  assert.deepEqual(errors,[]);
  console.log("PASS: production app authenticated to Rust host and rendered a registered project.",[...messages]);
} catch (e) {
  console.error("Observed:", [...messages],errors);
  if(page) console.error((await page.locator("body").innerText()).slice(0,1300));
  throw e;
} finally {
  if (process.env.PILSNER_SCREENSHOT && page) await page.screenshot({path:process.env.PILSNER_SCREENSHOT});
  await browser?.close();
  if(started) cli("daemon","stop");
  rmSync(dir,{recursive:true,force:true});
}
