import {WSInboundMessageSchema,WSOutboundMessageSchema} from "../packages/protocol/dist/messages.js";
import { randomUUID } from "node:crypto";
import {execFileSync} from "node:child_process";
import {mkdtempSync, writeFileSync, readFileSync, rmSync, mkdirSync} from "node:fs";
import {tmpdir} from "node:os";
import {delimiter,join,resolve} from "node:path";
import {fileURLToPath} from "node:url";
import assert from "node:assert/strict";
import {WebSocket} from "ws";
import {once} from "node:events";
import {connection,queueContract,snapshotContract} from "./test-support/queue-contract.mjs";
import {scriptsContract} from "./test-support/scripts-contract.mjs";
import {setupContract} from "./test-support/setup-contract.mjs";
import {helloContract} from "./test-support/hello-contract.mjs";
import {archiveContract} from "./test-support/archive-contract.mjs";
import {directoryContract} from "./test-support/directory-contract.mjs";
import {checkTerminalInput, checkTerminalReplay, checkTerminalLifecycle} from "./test-support/terminal-contract.mjs";

const home=mkdtempSync(join(tmpdir(),"pilsner-contract-"));
// Do not probe a workstation's active tailnet during the isolated contract.
const tools=join(home,"fixture-tools");
mkdirSync(tools,{mode:0o700});
if(process.platform!=="win32") {
  writeFileSync(join(tools,"tailscale"),'#!/bin/sh\necho \'{"BackendState":"Stopped"}\'\n',{mode:0o700});
}
const cli=(...args)=>JSON.parse(execFileSync(resolve(process.argv[2]),["--json","--home",home,...args],{
  // Let the CLI enforce its own 30-second readiness deadline before killing it.
  timeout:args[0]==="daemon" && args[1]==="start" ? 45000 : 15000,
  env:{PATH:tools+delimiter+process.env.PATH,HOME:home},
}));
const fixture=fileURLToPath(new URL("../../../crates/providers/tests/provider_fixture.py",import.meta.url));
const cwd=mkdtempSync(join(tmpdir(),"pilsner-orchard-"));
writeFileSync(join(home,"config.json"),JSON.stringify({listen:"127.0.0.1:0",providers:{installcheck:{adapter:"codex",disabled:true,command:join(home,"installcheck")},codex:{command:"python3",args:[fixture,"codex"]},review:{adapter:"codex",command:"python3",args:[fixture.replace("provider_fixture.py","permissions_fixture.py"),"codex"],env:{PILSNER_PERMISSION_FIXTURE:"file"}}}}));
const inbox=[];
const binary=[];
let active=false,ws;
// Treat a missing correlated response as a stall, not time spent on previous tests.
const timer=setTimeout(()=>{console.error("Host contract exceeded its overall deadline");ws?.terminate()},180000);
async function nextMessage(phase, deadline=AbortSignal.timeout(30000)) {
  const closed = new AbortController();
  const onClose = () => closed.abort();
  if (ws.readyState !== WebSocket.OPEN) throw new Error("Socket closed during "+phase);
  ws.once("close", onClose);
  try {
    await once(ws,"message",{signal:AbortSignal.any([deadline,closed.signal])});
  } catch (error) {
    if (deadline.aborted) throw new Error("Timed out waiting for "+phase,{cause:error});
    if (closed.signal.aborted) throw new Error("Socket closed during "+phase,{cause:error});
    throw error;
  } finally {
    ws.off("close", onClose);
  }
}
async function rpc(type,params={},requestId=randomUUID(),expectedError=false){
  const reports=[];
  const replyDeadline=AbortSignal.timeout(30000);
  const v={type:"session",message:{type,requestId,...params}};
  WSInboundMessageSchema.parse(v);
  ws.send(JSON.stringify(v));
  while(true){
    if(!inbox.length) await nextMessage(type,replyDeadline);
    if(!inbox.length)continue;
    const frame=WSOutboundMessageSchema.parse(inbox.shift());
    if(frame.message?.payload?.requestId===requestId){
      if(expectedError){
        assert.equal(frame.message.type,"rpc_error",type);
        assert.equal(frame.message.payload.requestType,type);
        return frame.message.payload;
      }
      if(type==="usage.list_reports.request" && frame.message.type==="usage.list_reports.update"){
        reports.push(frame.message.payload.report);
        continue;
      }
      const expected=type==="create_agent_request" ? "status" : type==="subscribe_terminals_request"
        ? "terminals_changed" : type==="clear_agent_attention" ? "clear_agent_attention_response"
        : type.startsWith("schedule/") ? type+"/response" : type.replace(/request$/,"response");
      assert.equal(frame.message.type,expected,type);
      if(type==="usage.list_reports.request")return {...frame.message.payload,reports};
      return frame.message.payload;
    }
  }
}
try{
  cli("daemon","start");
  active=true;
  const {listen}=JSON.parse(readFileSync(join(home,"runtime/endpoint.json")));
  ws=new WebSocket("ws://"+listen+"/ws");
  ws.on("message",(data,isBinary)=>isBinary ? binary.push(data) : inbox.push(JSON.parse(data)));
  await once(ws,"open");
  const hello={type:"hello",protocolVersion:1,clientId:randomUUID(),clientType:"cli",auth:{kind:"localCredential",token:readFileSync(join(home,"runtime/local-credential"),"utf8")}};
  WSInboundMessageSchema.parse(hello);
  ws.send(JSON.stringify(hello));
  await nextMessage("hello");
  const serverInfo=WSOutboundMessageSchema.parse(inbox.shift()).message.payload;
  assert.equal(serverInfo.status,"server_info");
  assert.equal(serverInfo.features.workspaceScriptManagement,true);
  assert.equal(serverInfo.features.providerInstallation,true);
  assert.equal(serverInfo.features.daemonConfigReload,true);
  assert.equal(serverInfo.features.workspaceSetupRun,true);
  assert.equal(serverInfo.features.workspaceSetupObservation,true);
  assert.equal(serverInfo.features.agentTimelinePromptIndex,true);
  const reload=await rpc("daemon.config.reload.request");
  for (const key of ["appliedPaths","restartRequiredPaths","overrideControlledPaths"]) {
    assert.deepEqual(reload[key],[]);
  }
  const configFile=join(home,"config.json");
  const original=readFileSync(configFile);
  try{
    writeFileSync(configFile,JSON.stringify({"private-fixture-value":true}));
    const error=await rpc("daemon.config.reload.request",{},randomUUID(),true);
    assert.equal(error.code,"handler_error");
    assert.ok(!error.error.includes("private-fixture-value"));
  }finally{
    writeFileSync(configFile,original);
  }
  console.log("PASS: pinned daemon reload and correlated private configuration failure.");
  const statusWithoutProviders=await rpc("daemon.get_status.request",{includeProviders:false,forceRefresh:true});
  const legacyStatus=cli("daemon","status");
  assert.equal(statusWithoutProviders.serverId,serverInfo.serverId);
  assert.equal(statusWithoutProviders.pid,legacyStatus.pid);
  assert.equal(statusWithoutProviders.version,legacyStatus.version);
  assert.equal(statusWithoutProviders.listen,listen);
  assert.equal(statusWithoutProviders.nodePath,"");
  assert.ok(Number.isFinite(Date.parse(statusWithoutProviders.startedAt)));
  assert.equal(statusWithoutProviders.passwordConfigured,false);
  assert.deepEqual(statusWithoutProviders.providers,[]);
  const daemonStatus=await rpc("daemon.get_status.request");
  assert.equal(daemonStatus.startedAt,statusWithoutProviders.startedAt);
  assert.deepEqual(daemonStatus.providers.find(p=>p.provider==="installcheck"),
    {provider:"installcheck",available:false,error:"Provider is disabled."});
  assert.ok(daemonStatus.providers.some(p=>p.provider==="codex" && p.available));
  const statusEncoded=JSON.stringify(daemonStatus);
  for(const privateText of [home,fixture,hello.auth.token,"PILSNER_PERMISSION_FIXTURE"]){
    assert.ok(!statusEncoded.includes(privateText));
  }
  // A supervised Unix owner gets a definitive cleanup state even without provider discovery.
  for(const status of [statusWithoutProviders,daemonStatus]){
    if(process.platform==="win32"){
      for(const field of ["terminalCleanupUnconfirmed","tailscale","extraListeners"]) assert.ok(!(field in status),field);
    } else {
      assert.deepEqual(status.terminalCleanupUnconfirmed,[]);
      assert.equal(serverInfo.features.tailscale,true);
      assert.deepEqual(status.tailscale,{state:"unavailable",ip:null,address:null,disconnectsCurrentConnection:false});
      assert.deepEqual(status.extraListeners,[]);
    }
    for(const field of ["relay","terminalsUnavailable"]){
      assert.ok(!(field in status),field);
    }
  }
  console.log("PASS: pinned daemon status identity, actual bound listener, and redacted provider availability.");
  await rpc("get_daemon_config_request");
  const { diagnostic } = await rpc("diagnostics.request");
  const summary = JSON.parse(diagnostic);
  assert.equal(summary.process.pid, cli("daemon", "status").pid);
  assert.ok(summary.runtime.connections >= 1);
  assert.equal(summary.terminalWorker.state, "absent");
  assert.ok(!diagnostic.includes(home) && !diagnostic.includes(hello.auth.token));
  await helloContract(listen,hello);
  const suggestionDir=join(cwd,"Orchard notes");
  const suggestionFile=join(suggestionDir,"fruit.txt");
  mkdirSync(suggestionDir);
  writeFileSync(suggestionFile,"directory fixture");
  const {workspace}=await rpc("workspace.create.request",{source:{kind:"directory",path:cwd}});
  assert.equal((await rpc("project.list.request")).projects[0].projectRootPath,cwd);
  assert.equal((await rpc("fetch_workspaces_request")).entries[0].id,workspace.id);
  const directories=await rpc("directory_suggestions_request",{cwd,query:"Orchard",limit:1});
  assert.equal(directories.error,null);
  assert.deepEqual(directories.directories,["Orchard notes"]);
  assert.deepEqual(directories.entries,[{path:"Orchard notes",kind:"directory"}]);
  const files=await rpc("directory_suggestions_request",{
    cwd,query:"fruit.txt",includeFiles:true,includeDirectories:false,matchMode:"suffix",
  });
  assert.deepEqual(files.directories,[]);
  assert.deepEqual(files.entries,[{path:"Orchard notes/fruit.txt",kind:"file"}]);
  const discovery=await rpc("directory_suggestions_request",{query:suggestionFile,includeFiles:true,matchMode:"suffix"});
  assert.deepEqual(discovery.entries,[{path:suggestionFile,kind:"file"}]);
  const unrelated=await rpc("directory_suggestions_request",{cwd:home,query:"Orchard"});
  assert.deepEqual(unrelated.entries,[]);
  assert.deepEqual(unrelated.directories,[]);
  console.log("PASS: pinned directory suggestions, suffix matching and unregistered scope.");
  await queueContract({listen,hello,cwd,workspaceId:workspace.id,cli});
  await snapshotContract({listen,hello,cwd,rpc});
  const observer=await connection(listen,hello);
  try {
    await scriptsContract({rpc,cli,home,cwd,workspaceId:workspace.id,observer});
  } finally {
    observer.close();
  }
  await rpc("checkout_status_request",{cwd});
  const status=await rpc("checkout_pr_status_request",{cwd});
  assert.equal(status.status,null);
  writeFileSync(join(cwd,"notes.txt"),"First draft");
  const list=await rpc("file_explorer_request",{mode:"list",cwd});
  assert.ok(list.directory.entries.some(e=>e.name==="notes.txt"));
  const path="notes.txt";
  const {initial}=await rpc("fs.file.subscribe.request",{cwd,path,subscriptionId:"editor"});
  const edit={cwd,path,content:"Second draft",expectedModifiedAt:initial.modifiedAt,expectedRevision:initial.revision};
  assert.equal((await rpc("fs.file.write.request",edit)).result.status,"written");
  assert.equal((await rpc("fs.file.write.request",{...edit,content:"Lost update"})).result.status,"conflict");
  assert.equal(readFileSync(join(cwd,path),"utf8"),"Second draft");
  const catalog=await rpc("get_providers_snapshot_request",{cwd});
  assert.equal(catalog.cwd,cwd);
  assert.equal(catalog.entries.find(e=>e.provider==="codex").status,"ready");
  await rpc("list_provider_models_request",{cwd,provider:"codex"});
  await rpc("list_provider_modes_request",{cwd,provider:"codex"});
  const report=await rpc("provider_diagnostic_request",{provider:"codex"});
  assert.equal(report.provider,"codex");
  assert.match(report.diagnostic,/Status:/);
  assert.ok(!report.diagnostic.includes(home) && !report.diagnostic.includes(fixture));
  const checkInstall=refresh=>rpc("provider.installation.inspect.request",{provider:"installcheck",refresh});
  assert.deepEqual((await checkInstall(false)).installation,{inspection:{status:"not_installed"},canUpdate:false});
  writeFileSync(join(home,"installcheck"),"#!/bin/sh\nexit 9\n",{mode:0o700});
  assert.deepEqual((await checkInstall(true)).installation,{inspection:{status:"installed"},canUpdate:false});
  const absent=await rpc("provider.installation.inspect.request",{provider:"unknown-fixture"});
  assert.equal(absent.installation,null);
  assert.match(absent.error,/unknown provider/);
  const check=await rpc("provider.installation.check_updates.request",{provider:"codex"});
  assert.equal(check.error,null);
  assert.equal(check.updateCheck,null);
  const updates=await connection(listen,hello,{owned_subscriptions:true});
  try {
    const snapshot=await updates.rpc("provider.installation.update.subscribe.request",{provider:"codex"});
    assert.equal(snapshot.update,null);
    assert.ok(snapshot.subscriptionId);
    const unsupported=await updates.rpc("provider.installation.update.request",{provider:"codex"});
    assert.equal(unsupported.update,null);
    assert.match(unsupported.error,/does not support/);
    await updates.rpc("subscription.release.request",{subscriptionId:snapshot.subscriptionId});
  } finally { updates.close(); }
  console.log("PASS: provider diagnostic, installation refresh and unsupported updater handling.");
  const firstId=randomUUID();
  const create={config:{cwd,provider:"codex"},workspaceId:workspace.id,initialPrompt:"first",clientMessageId:firstId,idempotencyKey:randomUUID()};
  const legacy=await rpc("create_agent_request",create);
  assert.equal(legacy.status,"agent_created");
  assert.equal(legacy.agentId,legacy.agent.id);
  assert.equal((await rpc("create_agent_request",create)).agentId,legacy.agentId);
  assert.equal((await rpc("create_agent_request",{...create,initialPrompt:"conflict"})).status,"agent_create_failed");
  cli("wait",legacy.agentId);
  const firstPage=await rpc("fetch_agent_timeline_request",{agentId:legacy.agentId});
  assert.deepEqual(firstPage.entries.map(row=>row.item.type),["user_message","assistant_message"]);
  assert.equal(firstPage.entries[0].item.clientMessageId,firstId);
  const {agent}=await rpc("agent.create.request",{config:{cwd,provider:"codex"},workspaceId:workspace.id});
  assert.equal(serverInfo.features.agentDetach,true);
  const child=cli("rpc","mcp.agent.create",JSON.stringify({
    workspace:workspace.id,agent:agent.id,
    args:{title:"Detach fixture",provider:"codex/fixture-model",initialPrompt:"child",notifyOnFinish:false},
  }));
  cli("wait",child.agentId);
  const fetchChild=async()=> (await rpc("fetch_agent_request",{agentId:child.agentId})).agent;
  assert.equal((await fetchChild()).labels["paseo.parent-agent-id"],agent.id);
  const rejected=await rpc("agent.detach.request",{agentId:child.agentId.slice(0,16)});
  assert.equal(rejected.accepted,false);
  assert.equal((await fetchChild()).labels["paseo.parent-agent-id"],agent.id);
  for (let attempt=0;attempt<2;attempt++) {
    const detached=await rpc("agent.detach.request",{agentId:child.agentId});
    assert.equal(detached.agentId,child.agentId);
    assert.equal(detached.accepted,true);
    assert.equal(detached.error,null);
    assert.equal((await fetchChild()).labels?.["paseo.parent-agent-id"],undefined);
  }
  console.log("PASS: pinned agent detach request and response, exact ID, retry and refreshed labels.");
  const choice={agentId:agent.id,expectedProvider:"codex"};
  const apply=(config)=>rpc("agent.config.apply.request",{...choice,config});
  assert.equal((await apply({modelId:"fixture-model",thinkingOptionId:"high"})).accepted,true);
  assert.equal((await apply({modelId:"must-not-commit",thinkingOptionId:"invalid"})).accepted,false);
  assert.equal((await rpc("set_agent_mode_request",{...choice,modeId:"unavailable"})).accepted,false);
  assert.equal((await rpc("set_agent_model_request",{...choice,modelId:"other",expectedProvider:"claude"})).accepted,false);
  const configured=(await rpc("fetch_agent_request",choice)).agent;
  assert.equal(configured.model,"fixture-model");
  assert.equal(configured.thinkingOptionId,"high");
  assert.equal((await rpc("set_agent_thinking_request",{...choice,thinkingOptionId:null})).accepted,true);
  assert.equal((await rpc("set_agent_model_request",{...choice,modelId:null})).accepted,true);
  const cleared=(await rpc("fetch_agent_request",choice)).agent;
  assert.equal(cleared.model,null);
  assert.equal(cleared.thinkingOptionId,null);
  console.log("PASS: atomic agent settings, provider mismatch, refusal without partial mutation, and explicit clears.");
  const quota=percent=>({rate_limit:{primary_window:{used_percent:percent,limit_window_seconds:18000}}});
  writeFileSync(join(home,"data","usage-sources.json"),JSON.stringify({version:1,accounts:[
    {source:"codex",key:"primary",fixture:quota(12)},
    {source:"codex",key:"primary",agentId:agent.id,provider:"codex",fixture:quota(77)},
  ]}));
  const globalUsage=await rpc("usage.list_reports.request");
  const scopedUsage=await rpc("usage.list_reports.request",{agentId:agent.id,forceRefresh:true});
  assert.deepEqual(globalUsage.reports.map(r=>r.report.windows[0].usedPct),[12]);
  assert.deepEqual(scopedUsage.reports.map(r=>r.report.windows[0].usedPct),[77]);
  assert.deepEqual((await rpc("usage.list_reports.request",{agentId:legacy.agentId})).reports,[]);
  assert.ok((await rpc("usage.list_reports.request",{agentId:"missing"})).error);
  assert.equal((await rpc("provider.usage.list.request")).providers.length,1);
  assert.deepEqual(cli("provider","usage","--agent",agent.id).reports.map(r=>r.report.windows[0].usedPct),[77]);
  assert.ok((await rpc("fetch_agents_request")).entries.some(row=>row.agent.id===agent.id));
  await rpc("agent.timeline.set_subscription.request",{agentIds:[agent.id]});
  const messageId=randomUUID();
  const sent=await rpc("send_agent_message_request",{agentId:agent.id,text:"hello",messageId});
  assert.equal(sent.accepted,true);
  cli("wait",agent.id);
  const page=await rpc("fetch_agent_timeline_request",{agentId:agent.id});
  assert.deepEqual(page.entries.map(row=>row.item.type),["user_message","assistant_message"]);
  assert.equal(page.entries.at(-1).item.text,"hello");
  assert.equal(page.entries[0].item.clientMessageId,messageId);
  const matches=await rpc("agent.timeline.search.request",{agentId:agent.id,query:"HeLLo"});
  assert.deepEqual(matches.locations.map(x=>[x.role,x.count]),[["user",1],["assistant",1]]);
  const index=await rpc("agent.timeline.list_prompts.request",{agentId:agent.id});
  assert.equal(index.epoch,page.epoch);
  assert.equal(index.prompts[0].seq,page.entries[0].seqStart);
  assert.equal(index.prompts[0].preview,"hello");
  const catchup=await rpc("fetch_agent_timeline_request",{agentId:agent.id,direction:"after",cursor:page.endCursor});
  assert.equal(catchup.entries.length,0);
  const reset=await rpc("fetch_agent_timeline_request",{agentId:agent.id,direction:"after",cursor:{epoch:"retired",seq:1}});
  assert.equal(reset.reset,true);
  await rpc("send_agent_message_request",{agentId:agent.id,text:"usage",messageId:randomUUID()});
  const snapshots=[];
  let completed;
  while (!completed) {
    if (!inbox.length) await nextMessage("usage");
    if (!inbox.length) continue;
    const {message}=WSOutboundMessageSchema.parse(inbox.shift());
    const payload=message?.payload;
    if (message?.type==="agent_update" && payload.agent?.id===agent.id && payload.agent.lastUsage) {
      snapshots.push(payload.agent.lastUsage);
    }
    if (payload?.agentId===agent.id && payload.event?.type==="turn_completed" && payload.event.usage) {
      completed=payload.event.usage;
    }
  }
  const latest={contextWindowUsedTokens:30,contextWindowMaxTokens:200000};
  assert.deepEqual(completed,latest);
  assert.equal(snapshots.length,2);
  assert.deepEqual(snapshots[0],{inputTokens:80,cachedInputTokens:30,outputTokens:20,
    contextWindowUsedTokens:100,contextWindowMaxTokens:200000});
  assert.deepEqual(snapshots[1],latest);
  assert.deepEqual((await rpc("fetch_agent_request",{agentId:agent.id})).agent.lastUsage,latest);
  assert.deepEqual((await rpc("fetch_agent_timeline_request",{agentId:agent.id})).agent.lastUsage,latest);
  assert.deepEqual(cli("agent","inspect",agent.id).lastUsage,latest);
  console.log("PASS: live provider context, sparse replacement, turn completion and persisted agent usage.");
  const read = await rpc("workspace.clear_attention.request",{workspaceId:workspace.id});
  assert.equal(read.success,true);
  assert.ok(read.clearedAgentIds.includes(agent.id));
  const {agent:review}=await rpc("agent.create.request",{config:{cwd,provider:"review"},workspaceId:workspace.id});
  const attention=await connection(listen,hello);
  const {subscriptionId:permissionAlerts}=await attention.rpc("session.events.set_subscription.request",{
    events:["agent_attention_required"],notifications:false,
  });
  const workspaceWatch=await attention.rpc("fetch_workspaces_request",{filter:{cwd},subscribe:{}});
  const needsInput=()=>attention.take(({message})=>message?.type==="workspace_update" &&
    message.payload.subscriptionId===workspaceWatch.subscriptionId &&
    message.payload.workspace?.id===workspace.id && message.payload.workspace.status==="needs_input");
  const waitingForReview=await attention.rpc("fetch_agents_request",{
    filter:{workspaceId:workspace.id,requiresAttention:true},subscribe:{},
  });
  assert.deepEqual(waitingForReview.entries,[]);
  const attentionChange=kind=>attention.take(({message})=>message?.type==="agent_update" &&
    message.payload.subscriptionId===waitingForReview.subscriptionId && message.payload.kind===kind);
  await rpc("agent.timeline.set_subscription.request",{agentIds:[review.id]});
  await rpc("send_agent_message_request",{agentId:review.id,text:"review",messageId:randomUUID()});
  async function permissionMessage(type) {
    for (;;) {
      if (!inbox.length) await nextMessage(type);
      if (!inbox.length) continue;
      const {message}=WSOutboundMessageSchema.parse(inbox.shift());
      if (message.type===type && message.payload.agentId===review.id) return message.payload;
    }
  }
  const {request}=await permissionMessage("agent_permission_request");
  const alert=await attention.take(({message})=>message?.type==="agent_attention_required" &&
    message.payload.subscriptionId===permissionAlerts && message.payload.agentId===review.id);
  assert.equal(alert.payload.reason,"permission");
  assert.equal(alert.payload.shouldNotify,false);
  assert.ok(Number.isFinite(Date.parse(alert.payload.timestamp)));
  assert.equal((await attentionChange("upsert")).payload.agent.id,review.id);
  assert.equal((await needsInput()).payload.workspace.id,workspace.id);
  assert.equal((await rpc("fetch_workspace_request",{workspaceId:workspace.id})).workspace.status,"needs_input");
  assert.equal(request.provider,"review");
  const pending=(await rpc("fetch_agent_request",{agentId:review.id})).agent.pendingPermissions;
  assert.deepEqual(pending.map(p=>p.id),[request.id]);
  const clearedAttention=await rpc("workspace.clear_attention.request",{workspaceId:workspace.id});
  assert.equal(clearedAttention.success,true);
  assert.ok(!clearedAttention.clearedAgentIds.includes(review.id));
  await rpc("clear_agent_attention",{agentId:review.id});
  const protectedAgent=(await rpc("fetch_agent_request",{agentId:review.id})).agent;
  assert.equal(protectedAgent.attentionReason,"permission");
  assert.deepEqual(protectedAgent.pendingPermissions.map(p=>p.id),[request.id]);
  assert.equal((await rpc("fetch_workspace_request",{workspaceId:workspace.id})).workspace.status,"needs_input");
  const deny={type:"session",message:{type:"agent_permission_response",agentId:review.id,
      requestId:request.id,response:{behavior:"deny",selectedActionId:"deny"}}};
  WSInboundMessageSchema.parse(deny);
  ws.send(JSON.stringify(deny));
  const resolved=await permissionMessage("agent_permission_resolved");
  assert.equal((await attentionChange("remove")).payload.agentId,review.id);
  attention.close();
  assert.equal(resolved.requestId,request.id);
  assert.equal(resolved.resolution.behavior,"deny");
  cli("wait",review.id);
  assert.notEqual((await rpc("fetch_workspace_request",{workspaceId:workspace.id})).workspace.status,"needs_input");
  assert.deepEqual((await rpc("fetch_agent_request",{agentId:review.id})).agent.pendingPermissions,[]);
  const {terminal}=await rpc("create_terminal_request",{cwd,workspaceId:workspace.id,command:"/bin/sh"});
  const terminalId=terminal.id;
  const live=await rpc("subscribe_terminal_request",{terminalId,restore:{mode:"live"}});
  assert.equal(live.error,null);
  await checkTerminalInput(ws, live.slot, binary);
  ws.send(JSON.stringify(WSInboundMessageSchema.parse({
    type:"session",message:{type:"unsubscribe_terminal_request",terminalId},
  })));
  binary.length=0;
  const restoredTerminal=await rpc("subscribe_terminal_request",{terminalId,restore:{mode:"full-snapshot"}});
  assert.equal(restoredTerminal.error,null);
  await checkTerminalReplay(restoredTerminal.slot,binary,false);
  ws.close();
  await once(ws,"close");
  inbox.length=0;binary.length=0;
  ws=new WebSocket("ws://"+listen+"/ws");
  ws.on("message",(data,isBinary)=>isBinary ? binary.push(data) : inbox.push(JSON.parse(data)));
  await once(ws,"open");
  ws.send(JSON.stringify(WSInboundMessageSchema.parse({...hello,clientId:randomUUID(),
    capabilities:{terminal_chunked_replay:true}})));
  await nextMessage("reconnect");
  assert.equal(WSOutboundMessageSchema.parse(inbox.shift()).message.payload.status,"server_info");
  const capture=await rpc("capture_terminal_request",{terminalId,stripAnsi:true});
  assert.ok(capture.lines.some(l=>l.includes("2352")));
  const replay=await rpc("subscribe_terminal_request",{terminalId,restore:{mode:"full-snapshot"}});
  assert.equal(replay.error,null);
  await checkTerminalReplay(replay.slot,binary,true);
  await checkTerminalLifecycle({ws,rpc,terminalId,workspaceId:workspace.id,replay});
  const repo=join(cwd,"repository");
  mkdirSync(repo);
  const git=(dir,...args)=>execFileSync("git",["-C",dir,...args],{encoding:"utf8"}).trim();
  git(repo,"init","-q","-b","main");
  git(repo,"config","user.name","Pilsner fixture");
  git(repo,"config","user.email","fixture@example.invalid");
  writeFileSync(join(repo,"seed.txt"),"tracked");
  git(repo,"add","seed.txt");
  git(repo,"commit","-qm","fixture base");
  const main=(await rpc("workspace.create.request",{source:{kind:"directory",path:repo}})).workspace;
  const branch={workspaceId:"wks_9a1c27ae3890139e",idempotencyKey:randomUUID(),
    source:{kind:"worktree",projectId:main.projectId,cwd:repo,action:"branch-off",refName:"main",branchName:"orchard/fruit",worktreeSlug:"fruit"}};
  const created=await rpc("workspace.create.request",branch);
  assert.equal(created.error,null);
  const tree=created.workspace.workspaceDirectory;
  assert.equal(created.workspace.id,branch.workspaceId);
  assert.equal(created.workspace.setupStatus,"completed");
  assert.equal(created.workspace.worktreeSlug,"fruit");
  assert.equal((await rpc("workspace.create.request",branch)).workspace.workspaceDirectory,tree);
  const conflict=await rpc("workspace.create.request",{...branch,title:"changed"});
  assert.equal(conflict.workspace,null);
  assert.match(conflict.error,/different input/);
  assert.equal((await rpc("fetch_workspace_request",{workspaceId:branch.workspaceId})).workspace.branch,"orchard/fruit");
  assert.equal(git(repo,"worktree","list","--porcelain").split("worktree ").length-1,2);
  const checkout=await rpc("file_explorer_request",{cwd:tree,mode:"list"});
  assert.ok(checkout.directory.entries.some(entry=>entry.name==="seed.txt"));
  writeFileSync(join(tree,"seed.txt"),"edited in worktree");
  const commit=await rpc("checkout_commit_request",{cwd:tree,addAll:true});
  assert.equal(commit.success,true,JSON.stringify(commit.error));
  assert.equal(git(repo,"show","HEAD:seed.txt"),"tracked");
  assert.equal(git(tree,"show","HEAD:seed.txt"),"edited in worktree");
  const clean=await rpc("checkout_status_request",{cwd:tree});
  assert.equal(clean.isDirty,false);
  assert.equal(clean.isPaseoOwnedWorktree,true);
  assert.equal(clean.mainRepoRoot,repo);
  assert.equal(clean.baseRef,"main");
  git(tree,"branch","review-ready");
  const suggestions=await rpc("branch_suggestions_request",{cwd:tree,query:"review",limit:4});
  assert.equal(suggestions.error,null);
  assert.ok(suggestions.branches.includes("review-ready"));
  const validated=await rpc("validate_branch_request",{cwd:tree,branchName:"review-ready"});
  assert.equal(validated.exists,true);
  assert.equal(validated.isRemote,false);
  const trees=await rpc("checkout.worktrees.list.request",{cwd:tree});
  assert.equal(trees.error,null);
  assert.deepEqual(trees.worktrees.filter(w=>w.containsCwd).map(w=>w.path),[tree]);
  const occupied=await rpc("checkout_switch_branch_request",{cwd:tree,branch:"main"});
  assert.equal(occupied.success,false);
  assert.equal(git(tree,"branch","--show-current"),"orchard/fruit");
  const switched=await rpc("checkout_switch_branch_request",{cwd:tree,branch:"review-ready"});
  assert.equal(switched.success,true,JSON.stringify(switched.error));
  assert.equal((await rpc("checkout_status_request",{cwd:tree})).currentBranch,"review-ready");
  assert.equal((await rpc("fetch_workspace_request",{workspaceId:branch.workspaceId})).workspace.branch,"review-ready");
  const scheduled={name:"Orchard review",prompt:"scheduled prompt",maxRuns:1,
    target:{type:"new-agent",config:{cwd:tree,provider:"codex",isolation:"local",archiveOnFinish:false}},
    cadence:{type:"cron",expression:"15 9 * * MON",timezone:"America/New_York"}};
  const createKey=randomUUID();
  const scheduledJob=await rpc("schedule/create",scheduled,createKey);
  assert.equal(scheduledJob.error,null);
  const scheduleId=scheduledJob.schedule.id;
  assert.equal((await rpc("schedule/create",scheduled,createKey)).schedule.id,scheduleId);
  assert.equal((await rpc("schedule/list")).schedules.length,1);
  assert.equal((await rpc("schedule/pause",{scheduleId})).schedule.status,"paused");
  const changed=await rpc("schedule/update",{scheduleId,prompt:"revised scheduled prompt",cadence:{type:"every",everyMs:60000}});
  assert.equal(changed.schedule.prompt,"revised scheduled prompt");
  assert.equal(changed.schedule.status,"paused");
  assert.equal((await rpc("schedule/resume",{scheduleId})).schedule.status,"active");
  const invocation=randomUUID();
  const run=await rpc("schedule/run-once",{scheduleId},invocation);
  assert.equal(run.error,null);
  assert.equal(run.schedule.status,"completed");
  assert.equal((await rpc("schedule/run-once",{scheduleId},invocation)).schedule.runs.length,1);
  assert.match((await rpc("schedule/run-once",{scheduleId})).error,/completed/);
  const history=await rpc("schedule/logs",{scheduleId});
  assert.equal(history.runs.length,1);
  assert.equal(history.runs[0].status,"succeeded");
  assert.equal((await rpc("schedule/inspect",{scheduleId})).schedule.runs[0].id,history.runs[0].id);
  const {agentId:scheduledAgent,workspaceId:runWorkspace}=history.runs[0];
  assert.ok(runWorkspace && runWorkspace!==branch.workspaceId);
  assert.equal(cli("workspace","inspect",runWorkspace).cwd,tree);
  const runs=cli("agent","list").filter(a=>a.workspaceId===runWorkspace);
  assert.equal(runs.length,1);
  assert.equal(runs[0].id,"agt_"+scheduledAgent.replaceAll("-",""));
  assert.equal(cli("wait",runs[0].id).status,"idle");
  assert.equal(cli("logs",runs[0].id).filter(e=>e.kind==="user_message").length,1);
  assert.equal((await rpc("schedule/delete",{scheduleId})).error,null);
  assert.deepEqual((await rpc("schedule/list")).schedules,[]);
  console.log("PASS: schedule create/retry, edit, run limits, durable logs and one user prompt.");
  const {snapshot}=await rpc("workspace_setup_status_request",{workspaceId:branch.workspaceId});
  assert.equal(snapshot.status,"completed");
  assert.equal(snapshot.detail.worktreePath,tree);
  await setupContract({listen,hello,cli,git,repo,main,configFile});
  assert.equal((await rpc("checkout_commit_request",{cwd:home,addAll:true})).success,false);
  await archiveContract({listen,hello,cli,cwd,workspaceId:workspace.id});
  await directoryContract({listen,hello,cli,cwd,workspaceId:workspace.id});
  console.log("PASS: isolated worktree, idempotent branch creation, safe commit, checkout status and private home refusal.");
  console.log("PASS: PTY input, resize, restore, chunked replay, directory, rename, release and stream exit.");
  console.log("PASS: pinned v0.21.3 schema accepted host hello, config, directory, provider, chat and timeline frames.");
}finally{
  clearTimeout(timer);
  ws?.terminate();
  if(active)cli("daemon","stop");
  try {
    const record=join(home,"runtime/worker.json");
    const {pid}=JSON.parse(readFileSync(record));
    if(readFileSync("/proc/"+pid+"/cmdline","utf8").split("\0").includes(record))process.kill(pid,"SIGTERM");
  } catch (e) { if(e.code!=="ENOENT")throw e; }
  rmSync(home,{force:true,recursive:true});
  rmSync(cwd,{force:true,recursive:true});
}
