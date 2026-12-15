use super::*;
use pilsner_storage::{Agent, Workspace};
use pilsner_terminal::{CreateTerminal, TerminalClient};
use std::path::Path;

pub(crate) fn string(v: &Value, key: &str) -> Result<String> {
    v[key]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .with_context(|| format!("missing {key}"))
}
fn name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(path)
        .to_owned()
}

impl Host {
    pub(super) async fn terminal(&self) -> Result<TerminalClient> {
        let path = std::env::current_exe()?.with_file_name(format!(
            "pilsner-terminal-worker{}",
            std::env::consts::EXE_SUFFIX
        ));
        let record = self.home.join("runtime/worker.json");
        Ok(TerminalClient::ensure(&record, &path).await?)
    }

    pub(super) async fn dispatch(
        self: &Arc<Self>,
        action: &str,
        args: Value,
        key: String,
    ) -> Result<Value> {
        let opt = |key: &str| args[key].as_str().map(str::to_owned);
        let bool_opt = |key: &str| args[key].as_bool().unwrap_or_default();
        match action {
            "status" => Ok(
                json!({"status":"running","serverId":self.server_id,"version":env!("CARGO_PKG_VERSION"),"pid":std::process::id()}),
            ),
            "reload" => {
                let next = Config::read(&self.home)?;
                *self.config.write().await = next;
                Ok(json!({"reloaded":true}))
            }
            "provider.list" => {
                let cwd = opt("cwd")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| self.home.clone());
                let path = std::env::var_os("PATH").unwrap_or_default();
                let available = pilsner_providers::discover(&cwd, &path);
                Ok(
                    json!({"providers":available,"configured":self.config.read().await.providers.keys().collect::<Vec<_>>()}),
                )
            }
            "project.list" => Ok(json!(self.db.call(|db| db.projects()).await?)),
            "workspace.list" => {
                let archive = bool_opt("archived");
                Ok(json!(self.db.call(move |db| db.workspaces(archive)).await?))
            }
            "workspace.get" => {
                let id = string(&args, "id")?;
                Ok(json!(self.db.call(move |db| db.workspace(&id)).await?))
            }
            "workspace.archive" | "workspace.restore" => {
                let id = string(&args, "id")?;
                let archive = action.ends_with("archive");
                self.db
                    .call(move |db| db.set_workspace_archived(&id, archive))
                    .await?;
                Ok(json!({"archived":archive}))
            }
            "workspace.create" | "project.create" => {
                let cwd = string(&args, "cwd")?;
                let p = Path::new(&cwd);
                ensure!(
                    p.is_absolute() && p.is_dir(),
                    "directory must exist on the host"
                );
                let git = p.join(".git").exists();
                let title = opt("name").unwrap_or_else(|| name(&cwd));
                let background = bool_opt("background");
                let project = action == "project.create";
                self.db
                    .call(move |db| {
                        let parent = db.register(&cwd, &name(&cwd), git)?;
                        if project {
                            return Ok(json!(parent));
                        }
                        let ws = Workspace {
                            id: String::new(),
                            project_id: parent.id,
                            cwd,
                            name: title,
                            background,
                            archived: false,
                            kind: if git { "local_checkout" } else { "directory" }.into(),
                        };
                        Ok(json!(db.create_workspace(&key, ws)?))
                    })
                    .await
            }
            "agent.list" => {
                let archive = bool_opt("archived");
                Ok(json!(self.db.call(move |db| db.agents(archive)).await?))
            }
            "agent.get" => {
                let id = string(&args, "id")?;
                Ok(json!(self.db.call(move |db| db.agent(&id)).await?))
            }
            "agent.create" => {
                let provider = string(&args, "provider")?;
                let model = opt("model");
                let title = opt("title")
                    .or_else(|| opt("prompt").map(|s| s.chars().take(60).collect()))
                    .unwrap_or_else(|| "New conversation".into());
                let workspace = opt("workspaceId");
                let cwd = opt("cwd");
                let background = bool_opt("background");
                let parent_id = opt("parentId");
                let prompt = opt("prompt");
                let start = prompt.is_some();
                let (a, new) = self
                    .db
                    .call(move |db| {
                        let workspace_id = match workspace {
                            Some(w) => w,
                            None => {
                                let cwd = cwd.context("provide workspaceId or cwd")?;
                                let p = Path::new(&cwd);
                                ensure!(p.is_absolute() && p.is_dir(), "invalid cwd");
                                let git = p.join(".git").exists();
                                let project = db.register(&cwd, &name(&cwd), git)?;
                                let ws = Workspace {
                                    id: String::new(),
                                    project_id: project.id,
                                    name: name(&cwd),
                                    cwd,
                                    background,
                                    archived: false,
                                    kind: if git { "local_checkout" } else { "directory" }.into(),
                                };
                                db.create_workspace(&format!("auto-{key}"), ws)?.id
                            }
                        };
                        db.create_agent(
                            &key,
                            Agent {
                                id: String::new(),
                                workspace_id,
                                provider,
                                model,
                                title,
                                status: "idle".into(),
                                session_id: None,
                                parent_id,
                                background,
                                archived: false,
                                created: String::new(),
                                updated: String::new(),
                            },
                            prompt.as_deref(),
                        )
                    })
                    .await?;
                if start && new {
                    self.kick(a.clone()).await?
                }
                Ok(json!(a))
            }
            "agent.send" => {
                let id = string(&args, "id")?;
                let text = string(&args, "prompt")?;
                let (a, msg, new) = self
                    .db
                    .call(move |db| {
                        let (msg, new) = db.enqueue(&id, &key, &text)?;
                        Ok((db.agent(&id)?, msg, new))
                    })
                    .await?;
                if new {
                    self.kick(a).await?;
                }
                Ok(json!({"messageId":msg,"accepted":true}))
            }
            "agent.logs" => {
                let id = string(&args, "id")?;
                let after = args["after"].as_i64().unwrap_or_default();
                let limit = args["limit"].as_u64().unwrap_or(250) as usize;
                Ok(json!(
                    self.db
                        .call(move |db| {
                            db.agent(&id)?;
                            db.timeline(&id, after, limit)
                        })
                        .await?
                ))
            }
            "agent.stop" => {
                let id = string(&args, "id")?;
                let worker = self.workers.lock().await.get(&id).cloned();
                self.db
                    .call(move |db| {
                        db.agent(&id)?;
                        db.hold(&id)
                    })
                    .await?;
                let stopped = if let Some(w) = worker {
                    w.runtime.stop().await?
                } else {
                    false
                };
                Ok(json!({"stopped":stopped}))
            }
            "queue.list" => {
                let id = string(&args, "id")?;
                Ok(json!(self.db.call(move |db| db.pending(&id)).await?))
            }
            "queue.edit" | "queue.remove" | "queue.promote" => {
                let id = string(&args, "id")?;
                let msg = string(&args, "messageId")?;
                let change = action[6..].to_string();
                let text = opt("prompt");
                let a = self
                    .db
                    .call(move |db| {
                        db.update_pending(&id, &msg, &change, text.as_deref())?;
                        db.agent(&id)
                    })
                    .await?;
                if action == "queue.promote" {
                    self.kick(a).await?;
                }
                Ok(json!({"ok":true}))
            }
            "agent.archive" | "agent.restore" => {
                let id = string(&args, "id")?;
                let archived = action.ends_with("archive");
                self.db
                    .call(move |db| db.archive_agent(&id, archived))
                    .await?;
                Ok(json!({"archived":archived}))
            }
            "terminal.list" => Ok(json!(self.terminal().await?.list().await?)),
            "terminal.create" => {
                let cwd = PathBuf::from(string(&args, "cwd")?);
                ensure!(
                    cwd.is_absolute() && cwd.is_dir(),
                    "invalid terminal directory"
                );
                let program = opt("program").unwrap_or_else(|| {
                    if cfg!(windows) {
                        "cmd.exe".into()
                    } else {
                        std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into())
                    }
                });
                let rows = u16::try_from(args["rows"].as_u64().unwrap_or(24))?;
                let cols = u16::try_from(args["cols"].as_u64().unwrap_or(100))?;
                let argv = opt("command")
                    .map(|cmd| {
                        vec![
                            if cfg!(windows) {
                                "/C".into()
                            } else {
                                "-c".into()
                            },
                            cmd,
                        ]
                    })
                    .unwrap_or_default();
                let info = self
                    .terminal()
                    .await?
                    .create(CreateTerminal {
                        cwd,
                        program: program.into(),
                        args: argv,
                        env: Default::default(),
                        rows,
                        cols,
                    })
                    .await?;
                Ok(json!(info))
            }
            "terminal.input" | "terminal.resize" | "terminal.close" | "terminal.capture" => {
                let id = string(&args, "id")?;
                let client = self.terminal().await?;
                match action {
                    "terminal.input" => {
                        client
                            .input(&id, string(&args, "text")?.into_bytes())
                            .await?
                    }
                    "terminal.resize" => {
                        client
                            .resize(
                                &id,
                                u16::try_from(args["rows"].as_u64().context("missing rows")?)?,
                                u16::try_from(args["cols"].as_u64().context("missing cols")?)?,
                            )
                            .await?
                    }
                    "terminal.close" => client.close(&id).await?,
                    _ => {
                        let view = client.replay(&id).await?;
                        return Ok(
                            json!({"revision":view.revision,"text":String::from_utf8_lossy(&view.ansi)}),
                        );
                    }
                }
                Ok(json!({"ok":true}))
            }
            cmd if ["git.", "worktree.", "file.", "script.", "service."]
                .iter()
                .any(|s| cmd.starts_with(s)) =>
            {
                let id = string(&args, "workspaceId")?;
                let mut params = args["params"].clone();
                if params.is_null() {
                    params = json!({});
                }
                let trusted = self.config.read().await.trusted_workspaces.contains(&id);
                params
                    .as_object_mut()
                    .context("params must be an object")?
                    .insert("trusted".into(), json!(trusted));
                let ws = self.db.call(move |db| db.workspace(&id)).await?;
                ensure!(!ws.archived, "workspace is archived");
                pilsner_workspaces::execute(Path::new(&ws.cwd), cmd, params).await
            }
            _ => anyhow::bail!("unsupported action: {action}"),
        }
    }
}
