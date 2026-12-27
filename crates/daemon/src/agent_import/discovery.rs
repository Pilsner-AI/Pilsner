//! Metadata-only session picker for registered local checkouts.
use super::*;
use chrono::{DateTime, SecondsFormat, Utc};
use pilsner_providers::CodexSessionSummary;

const MAX_SESSIONS: usize = 200;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Query {
    cwd: Option<String>,
    workspace_id: Option<String>,
    providers: Option<Vec<String>>,
    limit: Option<usize>,
    since: Option<String>,
    query: Option<String>,
}

fn authorize_list(
    actor: &Principal,
    policy: &dyn AccessPolicy,
    scope: &Value,
    graphical: bool,
) -> Result<()> {
    if graphical {
        actor
            .check(policy, "fetch_recent_provider_sessions_request", scope)
            .context("Session listing denied")?;
    }
    for method in ["agent.sessions", "agent.history.read"] {
        actor
            .check(policy, method, scope)
            .context("Session listing denied")?;
    }
    Ok(())
}

impl Host {
    pub(crate) async fn recent_sessions(
        &self,
        actor: &Principal,
        input: Value,
        graphical: bool,
    ) -> Result<Value> {
        let query: Query =
            serde_json::from_value(input.clone()).context("Select a workspace to list sessions")?;
        let wants = |id: &str| {
            query
                .providers
                .as_ref()
                .is_none_or(|ids| ids.iter().any(|p| p == id))
        };
        let opencode = query.cwd.is_some()
            && wants("opencode")
            && self.config.read().await.catalog.enabled_adapter("opencode")
                == Some(pilsner_catalog::Adapter::Opencode);
        if !opencode {
            return self.recent_codex_sessions(actor, input, graphical).await;
        }
        let mut open = self
            .recent_opencode_sessions(actor, &query, graphical)
            .await?;
        if wants("codex")
            && self
                .config
                .read()
                .await
                .catalog
                .enabled_adapter("codex")
                .is_some()
        {
            let codex = self.recent_codex_sessions(actor, input, graphical).await?;
            for field in ["entries", "providerErrors"] {
                if let Some(rows) = codex[field].as_array() {
                    let mut all = open[field].as_array().cloned().unwrap_or_default();
                    all.extend(rows.iter().cloned());
                    if field == "entries" {
                        all.sort_by(|left, right| {
                            right["lastActivityAt"]
                                .as_str()
                                .cmp(&left["lastActivityAt"].as_str())
                        });
                        all.truncate(query.limit.unwrap_or(20));
                    }
                    open[field] = json!(all);
                }
            }
        }
        Ok(open)
    }

    async fn recent_opencode_sessions(
        &self,
        actor: &Principal,
        query: &Query,
        graphical: bool,
    ) -> Result<Value> {
        ensure!(
            actor.origin == Origin::Local && !self.remote_listener,
            "Session listing requires a local owner on a loopback host"
        );
        let limit = query.limit.unwrap_or(20);
        ensure!((1..=MAX_SESSIONS).contains(&limit), "Invalid session limit");
        ensure!(
            query.providers.as_ref().is_none_or(
                |ids| ids.len() <= 64 && ids.iter().all(|p| !p.is_empty() && p.len() <= 128)
            ),
            "Invalid provider selection"
        );
        let since = query
            .since
            .as_deref()
            .map(DateTime::parse_from_rfc3339)
            .transpose()
            .context("Invalid session start date")?
            .map(|date| date.to_utc());
        let search = query.query.as_deref().unwrap_or("").trim();
        ensure!(
            search.len() <= 256 && !search.chars().any(char::is_control),
            "Invalid session query"
        );
        let search = search.to_lowercase();
        let _permit = self
            .agent_imports
            .try_acquire()
            .context("Session listing is busy")?;
        let cwd = self
            .import_directory(
                query
                    .cwd
                    .as_deref()
                    .context("Select an OpenCode workspace")?,
            )
            .await?;
        let selection = query.workspace_id.clone();
        let path = cwd.clone();
        let workspace = self
            .db
            .call(move |db| target(db, &path, selection.as_deref()))
            .await?;
        let (launch, revision) = self.import_launch("opencode", &cwd, None).await?;
        let scope = json!({"workspaceId":workspace.id,"cwd":cwd,"provider":"opencode","model":launch.model});
        authorize_list(actor, self.policy.as_ref(), &scope, graphical)?;
        let mut stop = self.stop.subscribe();
        let result = tokio::select! {
            biased;
            _ = stop.wait_for(|closing| *closing) => anyhow::bail!("Host is shutting down"),
            result = pilsner_providers::opencode::list_sessions(&launch) => result,
        };
        let config = self.config.read().await;
        ensure!(
            Arc::ptr_eq(&config.launch_revision, &revision),
            "Provider configuration changed"
        );
        let Ok(rows) = result else {
            return Ok(json!({"entries":[],"providerErrors":[
                {"provider":"opencode","message":"OpenCode could not list saved sessions. Check the configured provider and retry."}
            ]}));
        };
        let label = config
            .providers
            .get("opencode")
            .and_then(|p| p.label.as_deref())
            .unwrap_or("OpenCode");
        let mut rows: Vec<_> = rows
            .into_iter()
            .filter_map(|row| {
                let time = DateTime::<Utc>::from_timestamp_millis(row.updated_millis)?;
                (since.is_none_or(|start| time >= start)
                    && (row.title.to_lowercase().contains(&search)
                        || row.id.to_lowercase().contains(&search)))
                .then_some((time, row))
            })
            .collect();
        rows.sort_by_key(|(time, _)| std::cmp::Reverse(*time));
        let ids: Vec<_> = rows.iter().map(|(_, row)| row.id.clone()).collect();
        let selected = query.workspace_id.clone();
        let path = cwd.clone();
        let attached = self
            .db
            .call(move |db| {
                ensure!(
                    target(db, &path, selected.as_deref())?.id == workspace.id,
                    "Session workspace changed"
                );
                db.attached_opencode_sessions(&ids)
            })
            .await?;
        authorize_list(actor, self.policy.as_ref(), &scope, graphical)?;
        let entries: Vec<_> = rows
            .into_iter()
            .filter(|(_, row)| !attached.contains(&row.id))
            .take(limit)
            .map(|(time, row)| {
                json!({
                    "providerId":"opencode","providerLabel":label,"providerHandleId":row.id,
                    "cwd":cwd,"title":row.title,"firstPromptPreview":null,"lastPromptPreview":null,
                    "lastActivityAt":time.to_rfc3339_opts(SecondsFormat::Millis,true),
                })
            })
            .collect();
        Ok(json!({"entries":entries}))
    }

    async fn recent_codex_sessions(
        &self,
        actor: &Principal,
        input: Value,
        graphical: bool,
    ) -> Result<Value> {
        ensure!(
            actor.origin == Origin::Local && !self.remote_listener,
            "Session listing requires a local owner on a loopback host"
        );
        let query: Query =
            serde_json::from_value(input).context("Select a workspace to list sessions")?;
        let limit = query.limit.unwrap_or(20);
        ensure!((1..=MAX_SESSIONS).contains(&limit), "Invalid session limit");
        let since = query
            .since
            .as_deref()
            .map(DateTime::parse_from_rfc3339)
            .transpose()
            .context("Invalid session start date")?
            .map(|date| date.to_utc());
        let search = query.query.as_deref().unwrap_or("").trim();
        ensure!(
            search.len() <= 256 && !search.chars().any(char::is_control),
            "Invalid session query"
        );
        let search = search.to_lowercase();
        if let Some(providers) = &query.providers {
            ensure!(
                providers.len() <= 64 && providers.iter().all(|p| !p.is_empty() && p.len() <= 128),
                "Invalid provider selection"
            );
            if !providers.iter().any(|id| id == "codex") {
                return Ok(json!({"entries":[]}));
            }
        }
        let _permit = self
            .agent_imports
            .try_acquire()
            .context("Session listing is busy")?;
        let global = query.cwd.is_none();
        let candidates = if let Some(path) = &query.cwd {
            let cwd = self.import_directory(path).await?;
            let selected = query.workspace_id.clone();
            let workspace = self
                .db
                .call(move |db| target(db, &cwd, selected.as_deref()))
                .await?;
            vec![(workspace.id, workspace.cwd)]
        } else {
            ensure!(
                query.workspace_id.is_none(),
                "A workspace selector requires its directory"
            );
            self.db.call(|db| db.session_import_roots()).await?
        };
        let Some((_, first)) = candidates.first() else {
            return Ok(json!({"entries":[]}));
        };
        let (mut launch, revision) = self.import_launch("codex", first, None).await?;
        let mut allowed = Vec::new();
        for (id, cwd) in candidates {
            let scope = json!({"workspaceId":id,"cwd":cwd,"provider":"codex","model":launch.model});
            if let Err(error) = authorize_list(actor, self.policy.as_ref(), &scope, graphical) {
                if global {
                    continue;
                }
                return Err(error);
            }
            if global
                && !self
                    .import_directory(&cwd)
                    .await
                    .is_ok_and(|path| path == cwd)
            {
                continue;
            }
            allowed.push((id, cwd, scope));
        }
        let Some((_, anchor, _)) = allowed.first() else {
            return Ok(json!({"entries":[]}));
        };
        // Start a single provider in an authorized checkout. No process ever
        // runs in a rejected path or in the host's private home.
        launch.cwd = PathBuf::from(anchor);
        let read = async {
            if global {
                let roots: Vec<_> = allowed
                    .iter()
                    .map(|(_, cwd, _)| PathBuf::from(cwd))
                    .collect();
                pilsner_providers::list_codex_sessions_in_workspaces(launch, &roots, MAX_SESSIONS)
                    .await
            } else {
                pilsner_providers::list_codex_sessions(launch, MAX_SESSIONS).await
            }
        };
        let mut stop = self.stop.subscribe();
        let result = tokio::select! {
            biased;
            _ = stop.wait_for(|closing| *closing) => anyhow::bail!("Host is shutting down"),
            rows = read => rows,
        };
        let config = self.config.read().await;
        ensure!(
            Arc::ptr_eq(&config.launch_revision, &revision),
            "Provider configuration changed"
        );
        let label = config
            .providers
            .get("codex")
            .and_then(|p| p.label.as_deref())
            .unwrap_or("Codex");
        let Ok(rows) = result else {
            return Ok(json!({"entries":[],"providerErrors":[
                {"provider":"codex","message":"Codex could not list saved sessions. Check the configured provider and retry."}
            ]}));
        };
        let mut rows: Vec<_> = rows
            .into_iter()
            .filter_map(|row| {
                let time = DateTime::<Utc>::from_timestamp(row.updated_at?, 0)?;
                (since.is_none_or(|start| time >= start) && matches_search(&row, &search))
                    .then_some((time, row))
            })
            .collect();
        rows.sort_by_key(|(time, _)| std::cmp::Reverse(*time));
        let ids = rows
            .iter()
            .map(|(_, row)| row.id.clone())
            .collect::<Vec<_>>();
        // Only scopes contributing to this response need a second read.
        let mut relevant = Vec::new();
        for (id, cwd, scope) in allowed {
            if rows.iter().any(|(_, row)| row.cwd == Path::new(&cwd)) {
                relevant.push((id, cwd, scope));
            }
        }
        let (attached, relevant) = self
            .db
            .call(move |db| {
                for (id, cwd, _) in &relevant {
                    let current = target(db, cwd, query.workspace_id.as_deref())?;
                    ensure!(&current.id == id, "Session workspace changed");
                }
                Ok((db.attached_codex_sessions(&ids)?, relevant))
            })
            .await?;
        for (_, _, scope) in relevant {
            authorize_list(actor, self.policy.as_ref(), &scope, graphical)?;
        }
        let entries: Vec<_> = rows
            .into_iter()
            .filter(|(_, row)| !attached.contains(&row.id))
            .take(limit)
            .map(|(time, row)| {
                json!({
                    "providerId":"codex","providerLabel":label,"providerHandleId":row.id,
                    "cwd":row.cwd,"title":row.title,"firstPromptPreview":null,"lastPromptPreview":null,
                    "lastActivityAt":time.to_rfc3339_opts(SecondsFormat::Millis,true),
                })
            })
            .collect();
        Ok(json!({"entries":entries,"filteredAlreadyImportedCount":attached.len()}))
    }
}

fn matches_search(row: &CodexSessionSummary, query: &str) -> bool {
    query.is_empty()
        || row.id.to_lowercase().contains(query)
        || row
            .title
            .as_ref()
            .is_some_and(|title| title.to_lowercase().contains(query))
}
