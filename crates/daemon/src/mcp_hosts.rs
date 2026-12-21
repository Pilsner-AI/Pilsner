//! Paired destination discovery, scoped reads and explicit queue admission.
use super::*;
use pilsner_host_links::{Operation, Registry};
use tokio::sync::Semaphore;

static OUTBOUND: Semaphore = Semaphore::const_new(8);

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Routed {
    server_id: String,
    method: String,
    args: Value,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct QueueRequest {
    server_id: String,
    agent_id: String,
    prompt: String,
    active_turn_behavior: String,
}

impl Host {
    fn check_host_route(&self, actor: &access::Principal, server: &str) -> Result<()> {
        ensure!(
            wire::can_read_paired_hosts(self, actor),
            "local owner required"
        );
        let scope = json!({"serverId":server});
        for name in ["hosts.route.open.request", "hosts.route.frame.request"] {
            actor.check(self.policy.as_ref(), name, &scope)?;
        }
        Ok(())
    }

    async fn resolve_registration(&self, server: &str) -> Result<(Registry, String)> {
        let root = self.home.join("identities/links");
        let target = server.to_owned();
        tokio::task::spawn_blocking(move || {
            let entry = Registry::summaries(&root)?
                .into_iter()
                .find(|item| item.enabled && item.server_id == target)
                .context("unavailable host")?;
            Ok((Registry::open(&root)?, entry.registration_id))
        })
        .await?
    }

    pub(super) async fn paired_tool_read(
        &self,
        actor: &access::Principal,
        method: &str,
        args: &Value,
    ) -> Result<Value> {
        ensure!(
            actor.origin == access::Origin::Device
                && actor.session.as_deref().is_some_and(|id| !id.is_empty()),
            "paired device required"
        );
        Operation::tool_read(method, args.clone())?;
        let (canonical, wire) = match method {
            "agent.discover" => ("agent.list", "fetch_agents_request"),
            "agent.status" => ("agent.get", "fetch_agent_request"),
            "agent.activity" => ("agent.logs", "fetch_agent_timeline_request"),
            "workspace.discover" => ("workspace.list", "fetch_workspaces_request"),
            "workspace.inspect" => ("workspace.get", "fetch_workspace_request"),
            _ => anyhow::bail!("unsupported paired read"),
        };
        let check = |action, value: &Value| actor.check(self.policy.as_ref(), action, value);
        let authorize = || -> Result<()> {
            check("connect", &Value::Null)?;
            check(
                "mcp.host.read",
                &json!({"serverId":self.server_id,"method":method,"args":args}),
            )?;
            for action in [canonical, wire, method] {
                check(action, args)?;
            }
            Ok(())
        };
        authorize()?;
        let permit = self
            .archive_queries
            .clone()
            .try_acquire_owned()
            .context("host read capacity reached")?;
        let path = self.home.join("data/pilsner.db");
        let providers = self.config.read().await.catalog.enabled_ids();
        let terminals = self.terminal_activity.priorities().await;
        let query = (method.to_owned(), args.clone());
        let mut result = tokio::task::spawn_blocking(move || {
            let _slot = permit;
            Store::read_snapshot(&path, |db| {
                if query.0 == "agent.activity" {
                    return db.paired_agent_activity(
                        query.1["agentId"]
                            .as_str()
                            .context("missing exact agent ID")?,
                        query.1["limit"]
                            .as_u64()
                            .context("missing activity limit")? as usize,
                    );
                }
                db.paired_tool_read(&query.0, &query.1, &[], &providers, &terminals)
            })
        })
        .await??;
        // Discovery grants do not replace the per-resource check. Refuse a
        // whole page on denial so a total or cursor cannot leak the hidden row.
        let resources = match method {
            "agent.status" => std::slice::from_ref(&result["snapshot"]),
            "workspace.inspect" | "agent.activity" => std::slice::from_ref(&result),
            _ => result[if method == "agent.discover" {
                "agents"
            } else {
                "workspaces"
            }]
            .as_array()
            .context("invalid directory result")?
            .as_slice(),
        };
        for row in resources {
            let workspace = row["workspaceId"].as_str().context("missing workspace")?;
            let mut scope = json!({"id":workspace,"workspaceId":workspace,
                "projectId":row["projectId"],"cwd":row["cwd"]});
            check("workspace.get", &scope)?;
            check("fetch_workspace_request", &scope)?;
            if method.starts_with("agent.") {
                let agent = row[if method == "agent.status" {
                    "id"
                } else {
                    "agentId"
                }]
                .as_str()
                .context("missing agent")?;
                scope["id"] = json!(agent);
                scope["agentId"] = json!(agent);
                check("agent.get", &scope)?;
                check("fetch_agent_request", &scope)?;
                if method == "agent.activity" {
                    scope["limit"] = args["limit"].clone();
                    check(canonical, &scope)?;
                    check(wire, &scope)?;
                }
            }
            check(method, &scope)?;
        }
        authorize()?;
        if method == "agent.activity" {
            // These fields bind the resource for policy. Only the activity
            // summary belongs to the remote tool contract.
            let fields = result.as_object_mut().context("invalid activity")?;
            fields.remove("workspaceId");
            fields.remove("cwd");
        }
        result["serverId"] = json!(self.server_id);
        Ok(result)
    }

    pub(super) async fn mcp_host_read(
        self: &Arc<Self>,
        actor: &access::Principal,
        request: Value,
        key: String,
    ) -> Result<Value> {
        let Routed {
            server_id,
            method,
            args,
        } = serde_json::from_value(request.clone())?;
        ensure!(
            !server_id.is_empty()
                && server_id.len() <= 128
                && server_id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')),
            "invalid destination host"
        );
        let op = Operation::tool_read(&method, args.clone())?;
        let authorize = || -> Result<()> {
            self.check_host_route(actor, &server_id)?;
            actor.check(self.policy.as_ref(), "mcp.host.read", &request)?;
            actor.check(self.policy.as_ref(), &method, &args)
        };
        authorize()?;
        let mut reply = if server_id == self.server_id {
            Box::pin(self.dispatch(actor, &method, args.clone(), key)).await?
        } else {
            let _slot = OUTBOUND
                .try_acquire()
                .context("paired read capacity reached")?;
            let result = tokio::time::timeout(Duration::from_secs(10), async {
                let (registry, registration) = self.resolve_registration(&server_id).await?;
                authorize()?;
                let mut link = registry.connect_registration(&registration).await?;
                ensure!(link.host().id == server_id, "host changed");
                authorize()?;
                let value = link.request(op).await?;
                ensure!(value["serverId"] == server_id, "unexpected responder");
                Ok::<_, anyhow::Error>(value)
            })
            .await;
            result
                .ok()
                .and_then(Result::ok)
                .context("paired host read unavailable")?
        };
        authorize()?;
        ensure!(reply.is_object(), "expected a host response");
        reply["serverId"] = json!(server_id);
        Ok(reply)
    }

    pub(super) async fn mcp_host_queue(
        &self,
        actor: &access::Principal,
        request: Value,
        key: String,
    ) -> Result<Value> {
        let QueueRequest {
            server_id,
            agent_id,
            prompt,
            active_turn_behavior,
        } = serde_json::from_value(request.clone())?;
        ensure!(
            server_id != self.server_id
                && active_turn_behavior == "queue"
                && key
                    .strip_prefix("mcp-v1-")
                    .is_some_and(|hash| hash.len() == 64
                        && hash
                            .bytes()
                            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))),
            "explicit paired queue request required"
        );
        let lookup = Operation::tool_read("agent.status", json!({"agentId":agent_id}))?;
        let scope = json!({"serverId":server_id,"agentId":agent_id,"activeTurnBehavior":"queue"});
        let authorize = || -> Result<()> {
            self.check_host_route(actor, &server_id)?;
            actor.check(self.policy.as_ref(), "hosts.route.queue", &scope)?;
            actor.check(self.policy.as_ref(), "mcp.host.queue", &request)?;
            actor.check(self.policy.as_ref(), "agent.send", &request)
        };
        authorize()?;
        let _slot = OUTBOUND
            .try_acquire()
            .context("paired queue capacity reached")?;
        let (registry, registration) = self.resolve_registration(&server_id).await?;
        authorize()?;
        let mut link = registry.connect_registration(&registration).await?;
        ensure!(
            link.host().id == server_id && link.host().scope == pilsner_host_links::Scope::Interact,
            "paired Interact grant required"
        );
        let status = link.request(Operation::Status).await?;
        ensure!(
            status["serverId"] == server_id && status["pairedQueuePrompt"] == true,
            "queue not supported"
        );
        authorize()?;
        let target = link.request(lookup).await?;
        ensure!(
            target["serverId"] == server_id && target["snapshot"]["id"] == agent_id,
            "target unavailable"
        );
        authorize()?;
        // Pin the request to the current registration before any mutation.
        // A lost acknowledgement can only replay this ID on this grant.
        let intent = (
            key.clone(),
            server_id.clone(),
            agent_id.clone(),
            prompt.clone(),
        );
        let message = self
            .db
            .call(move |db| {
                db.reserve_paired_prompt(&intent.0, &intent.1, &registration, &intent.2, &intent.3)
            })
            .await?;
        authorize()?;
        let operation = Operation::queue_prompt(agent_id.clone(), prompt, message.clone())?;
        let expected = json!({"accepted":true, "agentId":agent_id,"messageId":message,
            "activeTurnBehavior":"queue"});
        ensure!(
            link.request(operation).await? == expected,
            "queue not confirmed"
        );
        authorize()?;
        let saved = message.clone();
        self.db
            .call(move |db| db.confirm_paired_prompt(&key, &saved))
            .await?;
        authorize()?;
        Ok(
            json!({"success":true,"serverId":server_id,"agentId":agent_id,"messageId":message,
            "activeTurnBehavior":"queue","deliveryStatus":"queued",
            "guidance":"The paired host accepted the message. Use get_agent_status to check progress."}),
        )
    }

    pub(super) async fn host_directory(
        &self,
        actor: &access::Principal,
        args: &Value,
    ) -> Result<Value> {
        ensure!(
            args.as_object().is_some_and(|args| args.is_empty()),
            "host directory does not accept arguments"
        );
        let path = self.home.join("identities/links");
        let registered = tokio::task::spawn_blocking(move || Registry::destinations(&path))
            .await
            .ok()
            .and_then(Result::ok)
            .context("host directory is unavailable")?;
        actor.check(self.policy.as_ref(), "host.directory", args)?;
        let hosts: Vec<_> = registered
            .into_iter()
            .filter(|host| host.id != self.server_id)
            .map(|host| {
                json!({"registrationId":host.id,"serverId":host.id,"label":host.label,"status":host.status})
            })
            .collect();
        Ok(json!({"self":{"serverId":self.server_id,"label":"Pilsner"},"hosts":hosts}))
    }
}
