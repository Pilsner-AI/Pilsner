//! Local adapter for a single Hub-verified job lease.
use super::*;
use axum::{
    extract::{State, ws::WebSocketUpgrade},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use pilsner_hub_connector::{Registration, status::ExecutionBinding};
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

const MAX_FRAME: usize = 160 * 1024;
const DENIED: &str = "Hub execution unavailable";
static CONNECTIONS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(16);

struct Scope {
    worker: Registration,
    run: Uuid,
    lease: String,
    binding: ExecutionBinding,
    cwd: String,
}

pub(crate) async fn upgrade(
    State(host): State<Arc<Host>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let Ok(slot) = CONNECTIONS.try_acquire() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let scope = admit(&host, &headers).await;
    let Ok(scope) = scope else {
        return StatusCode::FORBIDDEN.into_response();
    };
    ws.max_message_size(MAX_FRAME)
        .max_frame_size(MAX_FRAME)
        .on_upgrade(move |socket| async move {
            let _slot = slot;
            session(socket, host, scope).await;
        })
}

fn one<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut fields = headers.get_all(name).iter();
    let value = fields.next()?.to_str().ok()?;
    fields.next().is_none().then_some(value)
}

async fn active_worker(host: &Host) -> Result<Registration> {
    let home = host.home.clone();
    tokio::task::spawn_blocking(move || pilsner_hub_connector::load(&home))
        .await??
        .context(DENIED)
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

async fn admit(host: &Host, headers: &HeaderMap) -> Result<Scope> {
    ensure!(
        host.listen.ip().is_loopback() && !headers.contains_key(header::ORIGIN),
        DENIED
    );
    ensure!(
        one(headers, "authorization")
            .and_then(|value| value.strip_prefix("Bearer "))
            .is_some_and(|value| bool::from(value.as_bytes().ct_eq(host.token.as_bytes()))),
        DENIED
    );
    let run: Uuid = one(headers, "x-pilsner-execution-id")
        .context(DENIED)?
        .parse()?;
    let lease = one(headers, "x-pilsner-execution-lease")
        .context(DENIED)?
        .to_owned();
    let worker = active_worker(host).await?;
    let binding = pilsner_hub_connector::status::execution_binding(&worker, run, &lease).await?;
    let workspace = binding.workspace.clone();
    let cwd = host
        .db
        .call(move |db| {
            let workspace = db.workspace(&workspace)?;
            ensure!(!workspace.archived, DENIED);
            Ok(workspace.cwd)
        })
        .await?;
    let scope = Scope {
        worker,
        run,
        lease,
        binding,
        cwd,
    };
    scope.check_local(host).await?;
    ensure!(scope.binding.expires_ms > now_ms(), DENIED);
    Ok(scope)
}

impl Scope {
    async fn check_local(&self, host: &Host) -> Result<()> {
        ensure!(active_worker(host).await? == self.worker, DENIED);
        let workspace = self.binding.workspace.clone();
        let cwd = self.cwd.clone();
        host.db
            .call(move |db| {
                let workspace = db.workspace(&workspace)?;
                ensure!(!workspace.archived && workspace.cwd == cwd, DENIED);
                Ok(())
            })
            .await
    }

    async fn check(&mut self, host: &Host) -> Result<()> {
        self.check_local(host).await?;
        if self.binding.expires_ms <= now_ms() {
            // The worker may have renewed since the last socket check.
            self.confirm(host).await?;
        }
        Ok(())
    }

    async fn confirm(&mut self, host: &Host) -> Result<()> {
        self.check_local(host).await?;
        let ExecutionBinding {
            run_id,
            workspace,
            agent,
            prompt,
            expires_ms,
        } = pilsner_hub_connector::status::execution_binding(&self.worker, self.run, &self.lease)
            .await?;
        ensure!(
            run_id == self.binding.run_id
                && workspace == self.binding.workspace
                && agent == self.binding.agent
                && prompt == self.binding.prompt,
            DENIED
        );
        self.check_local(host).await?;
        ensure!(expires_ms > now_ms(), DENIED);
        self.binding.expires_ms = expires_ms;
        Ok(())
    }

    fn settings(&self) -> Value {
        let agent = &self.binding.agent;
        json!({
            "workspaceId": self.binding.workspace,
            "provider": agent.provider,
            "model": agent.model,
            "modeId": agent.mode,
            "thinkingOptionId": agent.thinking,
            "providerOptions": agent.options,
        })
    }

    fn matches_settings(&self, m: &Value) -> bool {
        let config = self.settings();
        ["provider", "model", "modeId", "thinkingOptionId"]
            .iter()
            .all(|key| m[*key] == config[*key])
            && (m["providerOptions"] == config["providerOptions"]
                || (m["providerOptions"].is_null() && self.binding.agent.options.is_empty()))
            && m.get("cwd").is_none_or(|value| value == &self.cwd)
            && m.get("workspaceId")
                .is_none_or(|value| value == &self.binding.workspace)
            && [
                "env",
                "mcpServers",
                "toolPolicy",
                "worktree",
                "featureValues",
            ]
            .iter()
            .all(|key| m.get(*key).is_none())
    }

    fn matches_run(&self, m: &Value) -> bool {
        m["executionId"]
            .as_str()
            .and_then(|value| Uuid::parse_str(value).ok())
            == Some(self.run)
    }
}

async fn validated(host: &Host, principal: &access::Principal, scope: &Scope) -> Result<()> {
    let agent = &scope.binding.agent;
    let mut launch = host.config.read().await.catalog.launch(
        &agent.provider,
        PathBuf::from(&scope.cwd),
        "",
        &pilsner_catalog::LaunchOptions {
            model: agent.model.clone(),
            mode_id: agent.mode.clone(),
            ..Default::default()
        },
    )?;
    launch.select_thinking(agent.thinking.clone())?;
    let settings = scope.settings();
    let options = crate::provider_options::from_draft(&settings)?;
    principal.check(host.policy.as_ref(), "agent.create", &settings)?;
    host.validate_options(
        principal,
        &settings,
        &agent.provider,
        agent.model.as_deref(),
        &options,
    )
    .await
}

async fn session(socket: axum::extract::ws::WebSocket, host: Arc<Host>, mut scope: Scope) {
    let mut ws = WebSocket::new(socket);
    let Ok(origin) = host.policy.bind(Origin::Local) else {
        return;
    };
    if origin != Origin::Local {
        return;
    }
    let principal = access::Principal {
        origin,
        session: None,
    };
    if principal
        .check(host.policy.as_ref(), "connect", &Value::Null)
        .is_err()
    {
        return;
    }
    let mut shutdown = host.stop.subscribe();
    if *shutdown.borrow() {
        return;
    }
    let mut events = host.events.subscribe();
    let mut verify = tokio::time::interval(Duration::from_secs(2));
    verify.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut agent_id: Option<String> = None;
    let mut previous_agent = Value::Null;
    loop {
        tokio::select! {
            biased;
            _ = shutdown.changed() => break,
            _ = verify.tick() => {
                if scope.confirm(&host).await.is_err() { break }
            }
            request = ws.recv() => {
                let Some(Ok(Message::Text(text))) = request else { break };
                let Ok(frame) = serde_json::from_str::<Value>(&text) else { break };
                if frame["type"] != "session" || text.len() > MAX_FRAME || scope.confirm(&host).await.is_err() {
                    break;
                }
                let m = &frame["message"];
                let Some(request_id) = m["requestId"].as_str().filter(|id| pilsner_hub_connector::setting_id(id)) else { break };
                let result = match m["type"].as_str() {
                    Some("hub.execution.agent.validate.request") => {
                        let valid = scope.matches_settings(m) && validated(&host, &principal, &scope).await.is_ok();
                        session_frame("hub.execution.agent.validate.response", json!({
                            "requestId":request_id, "valid":valid, "issues":[],
                            "error":(!valid).then_some("Agent settings do not match the approved execution"),
                        }))
                    }
                    Some("hub.execution.agent.create.request") => {
                        let mut result = json!({"requestId":request_id,"executionId":scope.binding.run_id,
                            "agentId":null,"agent":null,"success":false,
                            "error":{"code":"create_failed","message":"Agent launch refused"}});
                        if scope.matches_run(m) && scope.matches_settings(m) && m["cwd"] == scope.cwd
                            && m["prompt"] == scope.binding.prompt && !scope.binding.prompt.trim().is_empty()
                            && validated(&host, &principal, &scope).await.is_ok()
                            && scope.confirm(&host).await.is_ok()
                        {
                            let mut args = scope.settings();
                            args["prompt"] = json!(scope.binding.prompt);
                            let key = format!("hub-execution-wire-{}-{}", scope.worker.id, scope.run);
                            if let Ok(created) = host.dispatch(&principal, "agent.run", json!({"args":args}), key).await
                                && let Some(id) = created["agent"]["id"].as_str()
                                && let Ok(snapshot) = timeline::snapshot_for(&host, id.to_owned()).await
                            {
                                agent_id = Some(id.to_owned());
                                result["agentId"] = json!(id);
                                result["agent"] = snapshot;
                                result["success"] = json!(true);
                                result["error"] = Value::Null;
                            }
                        }
                        session_frame("hub.execution.agent.create.response", result)
                    }
                    Some("hub.execution.control.request") => {
                        let action = match m["action"].as_str() {
                            Some("interrupt") => "agent.stop",
                            Some("archive") => "agent.archive",
                            _ => break,
                        };
                        let mut success = false;
                        if let Some(id) = agent_id.as_ref().filter(|_| scope.matches_run(m)) {
                            let target = json!({"id":id, "workspaceId":scope.binding.workspace});
                            if principal.check(host.policy.as_ref(), action, &target).is_ok() {
                                success = host.dispatch(&principal, action, target, format!("hub-control-{}", Uuid::new_v4())).await.is_ok();
                            }
                        }
                        session_frame("hub.execution.control.response", json!({
                            "requestId":request_id,"executionId":m["executionId"],"action":m["action"],
                            "success":success,"error":(!success).then_some("Execution control refused"),
                        }))
                    }
                    _ => break,
                };
                if scope.check(&host).await.is_err() || send(&mut ws, result).await.is_err() { break }
            }
            update = events.recv(), if agent_id.is_some() => {
                let Ok(event) = update else { break };
                let id = agent_id.as_deref().unwrap_or_default();
                if event["agentId"] != id && event["agent_id"] != id && event["archiveChanged"] != "agents" { continue }
                if scope.check(&host).await.is_err()
                    || principal.check(host.policy.as_ref(), "agent.get", &json!({"id":id,"workspaceId":scope.binding.workspace})).is_err()
                { break }
                if let Ok(Some(frame)) = timeline::as_frame(&event, &scope.binding.agent.provider, "", timeline::ItemCapabilities::default()) {
                    let frame = session_frame("hub.execution.agent.stream", json!({
                        "executionId":scope.binding.run_id,"agentId":id,"event":frame["message"]["payload"]["event"],
                    }));
                    if send(&mut ws, frame).await.is_err() { break }
                }
                if let Ok(snapshot) = timeline::snapshot_for(&host, id.to_owned()).await
                    && previous_agent != snapshot
                {
                    previous_agent = snapshot;
                    let frame = session_frame("hub.execution.agent.update", json!({
                        "executionId":scope.binding.run_id,"agentId":id,"agent":previous_agent,
                    }));
                    if send(&mut ws, frame).await.is_err() { break }
                }
            }
        }
    }
}
