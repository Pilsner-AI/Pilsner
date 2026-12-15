use super::*;
use axum::extract::ws::{Message, WebSocket};
use pilsner_storage::{Agent, Project, Workspace};
use std::collections::HashSet;
use subtle::ConstantTimeEq;

fn session_frame(kind: &str, payload: Value) -> Value {
    json!({"type":"session","message":{"type":kind,"payload":payload}})
}
fn project(p: &Project) -> Value {
    json!({"projectId":p.id,"projectDisplayName":p.name,"projectRootPath":p.root,"projectKind":p.kind,"projectKey":p.id})
}
fn workspace(w: &Workspace, p: &Project) -> Value {
    let mut v = project(p);
    v.as_object_mut().unwrap().extend(json!({"id":w.id,"workspaceDirectory":w.cwd,"workspaceKind":w.kind,"name":w.name,"background":w.background,"activityAt":null,"status":"done","scripts":[],"gitRuntime":null,"githubRuntime":null,"agents":[]}).as_object().unwrap().clone());
    v
}
fn snapshot(a: &Agent, w: &Workspace) -> Value {
    json!({"id":a.id,"cwd":w.cwd,"provider":a.provider,"workspaceId":a.workspace_id,"model":a.model,
       "title":a.title,"createdAt":a.created,"updatedAt":a.updated,"lastUserMessageAt":a.updated,
       "status":a.status,"background":a.background,"capabilities":{"supportsStreaming":true,
       "supportsSessionPersistence":true,"supportsDynamicModes":false,"supportsMcpServers":false,
       "supportsReasoningStream":true,"supportsToolInvocations":true},"currentModeId":null,
       "availableModes":[],"pendingPermissions":[],"persistence":null,"labels":{}})
}
fn page(total: usize) -> Value {
    json!({"nextCursor":null,"prevCursor":null,"hasMore":false,"totalCount":total})
}
fn protocol_error(id: &Value, message: &str) -> Value {
    session_frame(
        "error",
        json!({"requestId":id,"message":message,"error":message}),
    )
}
async fn send(ws: &mut WebSocket, frame: Value) -> Result<()> {
    let bytes = serde_json::to_string(&frame)?;
    ensure!(bytes.len() <= 64 * 1024 * 1024, "response too large");
    tokio::time::timeout(
        Duration::from_secs(10),
        ws.send(Message::Text(bytes.into())),
    )
    .await??;
    Ok(())
}
async fn authenticate(ws: &mut WebSocket, host: &Host) -> Result<()> {
    let first = tokio::time::timeout(Duration::from_secs(10), ws.recv())
        .await?
        .context("socket closed")??;
    let Message::Text(text) = first else {
        anyhow::bail!("expected hello")
    };
    let hello: Value = serde_json::from_str(&text)?;
    ensure!(
        hello["type"] == "hello" && hello["clientId"].as_str().is_some_and(|v| !v.is_empty()),
        "invalid hello"
    );
    let auth = &hello["auth"];
    let local = auth["kind"] == "localCredential"
        && auth["token"]
            .as_str()
            .is_some_and(|t| bool::from(t.as_bytes().ct_eq(host.token.as_bytes())));
    let pass = host.config.read().await.password()?;
    let password = auth["kind"] == "password"
        && pass
            .as_ref()
            .zip(auth["password"].as_str())
            .is_some_and(|(a, b)| bool::from(a.as_bytes().ct_eq(b.as_bytes())));
    let reason = if hello["protocolVersion"].as_u64().unwrap_or_default() < 1 {
        Some("incompatible_protocol")
    } else if !local && !password {
        Some(if auth.is_null() {
            "password_required"
        } else {
            "incorrect_password"
        })
    } else {
        None
    };
    if let Some(reason) = reason {
        send(
            ws,
            json!({"type":"hello.rejected","reason":reason,"accepts":["password"]}),
        )
        .await?;
        anyhow::bail!("admission refused");
    }
    ensure!(
        hello.get("sessionPermissions").is_none()
            && hello["routed"] != true
            && hello["hostLink"] != true,
        "restricted sessions require scoped credentials"
    );
    send(ws,session_frame("status",json!({"status":"server_info","protocolVersion":1,"serverId":host.server_id,
       "hostname":"Pilsner","version":env!("CARGO_PKG_VERSION"),"localCredentialAuth":true,"passwordConfigured":pass.is_some(),
       "features":{"workspaceMultiplicity":true,"projectList":true}}))).await
}
async fn handle(h: &Arc<Host>, m: &Value, watch: &mut HashSet<String>) -> Result<Value> {
    let req = &m["requestId"];
    let kind = m["type"].as_str().context("missing type")?;
    let key = m["idempotencyKey"]
        .as_str()
        .or_else(|| req.as_str())
        .map(str::to_owned)
        .unwrap_or_else(|| pilsner_domain::id("op"));
    let frame = |typ: &str, mut payload: Value| {
        payload["requestId"] = req.clone();
        session_frame(typ, payload)
    };
    match kind {
        "pilsner.request" => {
            let action = m["action"].as_str().context("missing action")?;
            let result = match action {
                "daemon.stop" => json!({"stopping":true}),
                "watch" => {
                    watch.insert(super::dispatch::string(&m["args"], "id")?);
                    json!({"subscribed":true})
                }
                _ => h.dispatch(action, m["args"].clone(), key).await?,
            };
            Ok(frame("pilsner.response", json!({"result":result})))
        }
        "session.events.set_subscription.request" => Ok(frame(
            "session.events.set_subscription.response",
            json!({"subscriptionId":pilsner_domain::id("sub")}),
        )),
        "subscription.release.request" => Ok(frame(
            "subscription.release.response",
            json!({"subscriptionId":m["subscriptionId"]}),
        )),
        "project.list.request" => {
            let projects = h.db.call(|db| db.projects()).await?;
            Ok(frame(
                "project.list.response",
                json!({"projects":projects.iter().map(project).collect::<Vec<_>>()}),
            ))
        }
        "fetch_workspace_request" | "fetch_workspaces_request" => {
            let show = m["includeBackground"] == true;
            let (projects, workspaces) =
                h.db.call(|db| Ok((db.projects()?, db.workspaces(false)?)))
                    .await?;
            let parents: HashMap<_, _> = projects.iter().map(|p| (&p.id, p)).collect();
            let entries = workspaces
                .iter()
                .filter(|w| show || !w.background)
                .filter_map(|w| parents.get(&w.project_id).map(|p| workspace(w, p)))
                .collect::<Vec<_>>();
            if kind == "fetch_workspace_request" {
                let item = entries.iter().find(|v| v["id"] == m["workspaceId"]);
                return Ok(frame(
                    "fetch_workspace_response",
                    json!({"workspace":item,"error":null}),
                ));
            }
            let occupied: HashSet<_> = workspaces.iter().map(|w| &w.project_id).collect();
            let empty = projects
                .iter()
                .filter(|p| !occupied.contains(&p.id))
                .map(project)
                .collect::<Vec<_>>();
            Ok(frame(
                "fetch_workspaces_response",
                json!({"entries":entries,"emptyProjects":empty,"pageInfo":page(entries.len())}),
            ))
        }
        "fetch_agents_request" => {
            let show = m["includeBackground"] == true;
            let (agents, workspaces, projects) =
                h.db.call(|db| Ok((db.agents(false)?, db.workspaces(false)?, db.projects()?)))
                    .await?;
            let work: HashMap<_, _> = workspaces.iter().map(|w| (&w.id, w)).collect();
            let parents: HashMap<_, _> = projects.iter().map(|p| (&p.id, p)).collect();
            let entries=agents.iter().filter(|a|show||!a.background).filter_map(|a|{
             let w=work.get(&a.workspace_id)?;
             let p=parents.get(&w.project_id)?;
             Some(json!({"agent":snapshot(a,w),"project":{"projectKey":p.id,"projectName":p.name,"workspaceName":w.name,"checkout":{"cwd":w.cwd,"isGit":p.kind=="git","currentBranch":null,"remoteUrl":null,"isPaseoOwnedWorktree":false,"mainRepoRoot":null}}}))
          }).collect::<Vec<_>>();
            Ok(frame(
                "fetch_agents_response",
                json!({"entries":entries,"pageInfo":page(entries.len())}),
            ))
        }
        _ => anyhow::bail!("unsupported request {kind}"),
    }
}

pub(super) async fn session(mut ws: WebSocket, h: Arc<Host>) {
    let mut stop = h.stop.subscribe();
    if *stop.borrow() || authenticate(&mut ws, &h).await.is_err() {
        return;
    }
    let mut updates = h.events.subscribe();
    let mut watches = HashSet::new();
    loop {
        tokio::select! {
            _=stop.changed()=>break,
            next=updates.recv(),if !watches.is_empty()=>{
                let Ok(ev)=next else{break};
                if ev["agentId"].as_str().is_some_and(|id|watches.contains(id)) && send(&mut ws,session_frame("pilsner.event",ev)).await.is_err(){break}
            },
            next=ws.recv()=>{
                let Some(Ok(message))=next else{break};
                match message{
                    Message::Text(text)=>{
                        let Ok(v)=serde_json::from_str::<Value>(&text) else{break};
                        if v["type"]=="ping"{
                            if send(&mut ws,json!({"type":"pong"})).await.is_err(){break}
                            continue;
                        }
                        if v["type"]!="session"{continue;}
                        let m=&v["message"];
                        let reply=match handle(&h,m,&mut watches).await{
                            Ok(v)=>v,
                            Err(e)=>protocol_error(&m["requestId"],&e.to_string())
                        };
                        let terminate=m["type"]=="pilsner.request"&&m["action"]=="daemon.stop";
                        let ok=send(&mut ws,reply).await.is_ok();
                        if terminate{h.request_stop();break}
                        if !ok{break}
                    },
                    Message::Close(_)=>break,
                    Message::Ping(b)=>if ws.send(Message::Pong(b)).await.is_err(){break},
                    _=>{}
                }
            }
        }
    }
}
