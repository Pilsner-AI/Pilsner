import assert from "node:assert/strict";
import { once } from "node:events";
import { mkdtemp, mkdir, readFile, rm, writeFile } from "node:fs/promises";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";

const require = createRequire(import.meta.url);
const { _electron } = require(process.env.PILSNER_PLAYWRIGHT_MODULE ?? "playwright");
const { WebSocketServer } = require(process.env.PILSNER_WS_MODULE ?? "ws");
const [desktop] = process.argv.slice(2);
const home = await mkdtemp(join(tmpdir(),"pilsner-desktop-ssh-"));
const tools = join(home,"tools");
const proof = join(home,"ssh.json");
const daemon = new WebSocketServer({host:"127.0.0.1",port:0,path:"/ws"});
await once(daemon,"listening");
daemon.on("connection", socket => socket.on("message", (data,binary) => socket.send(data,{binary})));
let app;
try {
  await mkdir(tools);
  await writeFile(join(tools,"ssh"), `#!/usr/bin/python3
import json, os, selectors, socket, sys
args = sys.argv[1:]
assert args[-5:] == ['2222','-W','127.0.0.1:${daemon.address().port}','--','demo@fixture']
assert 'StrictHostKeyChecking=yes' in args and 'ForwardAgent=no' in args
with open(${JSON.stringify(proof)}, 'w') as f: json.dump({'pid':os.getpid()},f)
peer = socket.create_connection(('127.0.0.1',${daemon.address().port}))
ready = selectors.DefaultSelector()
ready.register(0,selectors.EVENT_READ)
ready.register(peer,selectors.EVENT_READ)
while True:
    for key,_ in ready.select():
        if key.fileobj == 0:
            body = os.read(0,8192)
            if not body: sys.exit(0)
            peer.sendall(body)
        else:
            body = peer.recv(8192)
            if not body: sys.exit(0)
            os.write(1,body)
`,{mode:0o700});
  const env = {...process.env,HOME:home,PATH:tools+":/usr/bin:/bin",PILSNER_HOME:join(home,"daemon"),
    PILSNER_DESKTOP_LOCAL:"0",XDG_CONFIG_HOME:join(home,"config"),XDG_CACHE_HOME:join(home,"cache")};
  delete env.PILSNER_DESKTOP_RENDERER;
  app = await _electron.launch({executablePath:desktop,args:["--ozone-platform=x11"],env,timeout:45000});
  const page = await app.firstWindow();
  const checked = await page.evaluate(async port => {
    const frames = [];
    const stop = window.paseoDesktop.events.on("local-daemon-transport-event", e => frames.push(e));
    const invoke = (command,args) => window.paseoDesktop.invoke(command,args);
    const sessionId = "ssh-fixture";
    const target = {host:"demo@fixture",transportType:"ssh",sshPort:2222,daemonPort:port};
    const wait = async condition => {
      for (let i=0;i<100;i++) {
        const match = frames.find(condition);
        if (match) return match;
        await new Promise(resolve => setTimeout(resolve,50));
      }
      throw new Error("SSH event was not received: " + JSON.stringify(frames));
    };
    let refused = false;
    try { await invoke("open_local_daemon_transport", {sessionId,target:{...target,host:"-oProxyCommand=fixture"}}); }
    catch { refused = true; }
    await invoke("open_local_daemon_transport", {sessionId,target});
    await wait(e => e.kind === "open");
    await invoke("send_local_daemon_transport_message",{sessionId,text:"synthetic SSH text"});
    await invoke("send_local_daemon_transport_message",{sessionId,binaryBase64:"AQID"});
    await wait(e => e.text === "synthetic SSH text");
    await wait(e => e.binaryBase64 === "AQID");
    await invoke("close_local_daemon_transport",{sessionId});
    await wait(e => e.kind === "close");
    stop();
    return {refused,sessionIds:frames.map(e => e.sessionId)};
  }, daemon.address().port);
  assert.equal(checked.refused,true);
  assert.deepEqual([...new Set(checked.sessionIds)],["ssh-fixture"]);
  const {pid} = JSON.parse(await readFile(proof,"utf8"));
  for (let i=0;i<80;i++) {
    try { process.kill(pid,0); }
    catch (error) { if (error.code === "ESRCH") break; throw error; }
    if (i===79) throw new Error("Desktop left its SSH helper alive");
    await new Promise(resolve => setTimeout(resolve,25));
  }
  console.log("PASS: packaged SSH transport carried text and binary over one owned session and reaped its helper");
} finally {
  await app?.close();
  for (const client of daemon.clients) client.terminate();
  daemon.close();
  await rm(home,{recursive:true,force:true});
}
