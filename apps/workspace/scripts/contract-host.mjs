import {WSInboundMessageSchema,WSOutboundMessageSchema} from "../packages/protocol/dist/messages.js";
import { randomUUID } from "node:crypto";
import {execFileSync} from "node:child_process";
import {mkdtempSync, writeFileSync, readFileSync, rmSync, mkdirSync} from "node:fs";
import {tmpdir} from "node:os";
import {join,resolve} from "node:path";
import {fileURLToPath} from "node:url";
import assert from "node:assert/strict";
import {WebSocket} from "ws";
import {once} from "node:events";

const home=mkdtempSync(join(tmpdir(),"pilsner-contract-"));
const cli=(...args)=>JSON.parse(execFileSync(resolve(process.argv[2]),["--json","--home",home,...args],{timeout:15000,env:{PATH:process.env.PATH,HOME:home}}));
const fixture=fileURLToPath(new URL("../../../crates/providers/tests/provider_fixture.py",import.meta.url));
const cwd=join(home,"Orchard");
mkdirSync(cwd);
writeFileSync(join(home,"config.json"),JSON.stringify({listen:"127.0.0.1:0",providers:{codex:{command:"python3",args:[fixture,"codex"]}}}));
const inbox=[];
let active=false,ws;
const timer=setTimeout(()=>{console.error("No reply from the daemon");ws?.terminate()},15000);
async function rpc(type,params={}){
  const requestId=randomUUID();
  const v={type:"session",message:{type,requestId,...params}};
  WSInboundMessageSchema.parse(v);
  ws.send(JSON.stringify(v));
  while(true){
    if(!inbox.length)await once(ws,"message");
    const frame=WSOutboundMessageSchema.parse(inbox.shift());
    if(frame.message?.payload?.requestId===requestId){
      assert.notEqual(frame.message.type,"error",type);
      return frame.message.payload;
    }
  }
}
try{
  cli("daemon","start");
  active=true;
  const {listen}=JSON.parse(readFileSync(join(home,"runtime/endpoint.json")));
  ws=new WebSocket("ws://"+listen+"/ws");
  ws.on("message",data=>inbox.push(JSON.parse(data)));
  await once(ws,"open");
  const hello={type:"hello",protocolVersion:1,clientId:randomUUID(),clientType:"cli",auth:{kind:"localCredential",token:readFileSync(join(home,"runtime/local-credential"),"utf8")}};
  WSInboundMessageSchema.parse(hello);
  ws.send(JSON.stringify(hello));
  await once(ws,"message");
  assert.equal(WSOutboundMessageSchema.parse(inbox.shift()).message.payload.status,"server_info");
  await rpc("get_daemon_config_request");
  const {workspace}=await rpc("workspace.create.request",{source:{kind:"directory",path:cwd}});
  assert.equal((await rpc("project.list.request")).projects[0].projectRootPath,cwd);
  assert.equal((await rpc("fetch_workspaces_request")).entries[0].id,workspace.id);
  await rpc("checkout_status_request",{cwd});
  await rpc("get_providers_snapshot_request",{cwd});
  const {agent}=await rpc("agent.create.request",{config:{cwd,provider:"codex"},workspaceId:workspace.id});
  assert.equal((await rpc("fetch_agents_request")).entries[0].agent.id,agent.id);
  await rpc("agent.timeline.set_subscription.request",{agentIds:[agent.id]});
  const sent=await rpc("send_agent_message_request",{agentId:agent.id,text:"hello",messageId:randomUUID()});
  assert.equal(sent.accepted,true);
  cli("wait",agent.id);
  const page=await rpc("fetch_agent_timeline_request",{agentId:agent.id});
  assert.deepEqual(page.entries.map(row=>row.item.type),["user_message","assistant_message"]);
  assert.equal(page.entries.at(-1).item.text,"hello");
  const matches=await rpc("agent.timeline.search.request",{agentId:agent.id,query:"HeLLo"});
  assert.deepEqual(matches.locations.map(x=>[x.role,x.count]),[["user",1],["assistant",1]]);
  const index=await rpc("agent.timeline.list_prompts.request",{agentId:agent.id});
  assert.equal(index.prompts[0].preview,"hello");
  const catchup=await rpc("fetch_agent_timeline_request",{agentId:agent.id,direction:"after",cursor:page.endCursor});
  assert.equal(catchup.entries.length,0);
  const reset=await rpc("fetch_agent_timeline_request",{agentId:agent.id,direction:"after",cursor:{epoch:"retired",seq:1}});
  assert.equal(reset.reset,true);
  console.log("PASS: pinned v0.21.3 schema accepted host hello, config, directory, provider, chat and timeline frames.");
}finally{
  clearTimeout(timer);
  ws?.terminate();
  if(active)cli("daemon","stop");
  rmSync(home,{force:true,recursive:true});
}
