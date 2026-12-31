use super::{
    access::{Origin, Principal},
    *,
};
use anyhow::bail;
use pilsner_storage::Workspace;
use pilsner_terminal::{CreateTerminal, TerminalCaptureOptions, TerminalError, TerminalInfo};
use std::path::{Path, PathBuf};

pub(super) fn handles(action: &str) -> bool {
    matches!(
        action.split_once(".terminal."),
        Some((
            "mcp" | "cli",
            "list" | "create" | "kill" | "capture" | "keys"
        ))
    )
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    workspace: Option<String>,
    agent: Option<String>,
    args: Value,
}

fn directory(value: &str, base: Option<&Path>) -> Result<PathBuf> {
    let value = value.trim();
    ensure!(
        !value.is_empty() && value.len() <= 4096 && !value.chars().any(char::is_control),
        "invalid terminal directory"
    );
    let path = PathBuf::from(value);
    let absolute = if path.is_absolute() {
        path
    } else {
        base.context("terminal directory must be absolute without a launch context")?
            .join(path)
    };
    let cwd = absolute
        .canonicalize()
        .context("terminal directory does not exist")?;
    ensure!(cwd.is_dir(), "terminal directory is not a directory");
    Ok(cwd)
}

fn workspace_by_cwd<'a>(workspaces: &'a [Workspace], cwd: &Path) -> Option<&'a Workspace> {
    let mut candidates = workspaces
        .iter()
        .filter(|w| cwd.starts_with(Path::new(&w.cwd)))
        .collect::<Vec<_>>();
    candidates.sort_unstable_by_key(|w| std::cmp::Reverse(Path::new(&w.cwd).components().count()));
    let first = *candidates.first()?;
    if candidates
        .get(1)
        .is_some_and(|second| second.cwd == first.cwd)
    {
        return None;
    }
    Some(first)
}

fn summary(info: &TerminalInfo, name: Option<&str>, workspace: Option<&str>) -> Value {
    let name = name
        .or(info.name.as_deref())
        .or_else(|| info.program.file_name()?.to_str())
        .unwrap_or("Terminal");
    let mut row = json!({"id": info.id, "cwd": info.cwd, "name": name});
    if let Some(workspace) = workspace {
        row["workspaceId"] = json!(workspace);
    }
    row
}

fn index(args: &Value, field: &str) -> Result<Option<i64>> {
    args.get(field)
        .map(|v| {
            let n = v.as_f64().context("invalid capture line index")?;
            ensure!(n.fract() == 0.0, "invalid capture line index");
            // Indices outside the retained buffer are clamped by the worker.
            Ok(n as i64)
        })
        .transpose()
}

fn boolean(args: &Value, field: &str, default: bool) -> Result<bool> {
    args.get(field).map_or(Ok(default), |v| {
        v.as_bool().context("invalid terminal flag")
    })
}

impl Host {
    pub(super) async fn terminal_tool(
        &self,
        principal: &Principal,
        action: &str,
        request: Value,
    ) -> Result<Value> {
        let (surface, action) = action
            .split_once(".terminal.")
            .context("invalid terminal method")?;
        let cli = surface == "cli";
        let local = matches!(
            principal.origin,
            Origin::Local | Origin::ManagedLocal | Origin::RecoveryLocal
        );
        ensure!(cli || local, "local terminal tool session required");
        let Request {
            workspace,
            agent,
            args,
        } = serde_json::from_value(request)?;
        ensure!(
            local || agent.is_none(),
            "remote terminal requests cannot supply a launch agent"
        );
        let object = args
            .as_object()
            .context("terminal arguments must be an object")?;
        let (method, allowed): (_, &[&str]) = match action {
            "list" => ("terminal.list", &["cwd", "all"]),
            "create" => ("terminal.create", &["cwd", "name"]),
            "kill" => ("terminal.close", &["terminalId"]),
            "capture" => (
                "terminal.capture",
                &["terminalId", "start", "end", "scrollback", "stripAnsi"],
            ),
            "keys" => ("terminal.input", &["terminalId", "keys", "literal"]),
            _ => bail!("unknown terminal tool"),
        };
        ensure!(
            object.keys().all(|field| allowed.contains(&field.as_str())),
            "unknown terminal argument"
        );
        let _admission = if action == "create" {
            Some(self.script_ports.lock().await)
        } else {
            None
        };
        let (launch, workspaces) = self
            .db
            .call(move |db| {
                let launch = if let Some(agent) = agent {
                    let agent = db.agent(&agent)?;
                    ensure!(!agent.archived, "launch agent is archived");
                    ensure!(
                        workspace
                            .as_ref()
                            .is_none_or(|id| id == &agent.workspace_id),
                        "launch agent is outside the launch workspace"
                    );
                    let ws = db.workspace(&agent.workspace_id)?;
                    let path = PathBuf::from(&ws.cwd);
                    Some((ws, path))
                } else if let Some(id) = workspace {
                    let ws = db.workspace(&id)?;
                    let path = PathBuf::from(&ws.cwd);
                    Some((ws, path))
                } else {
                    None
                };
                if let Some((workspace, _)) = &launch {
                    ensure!(!workspace.archived, "launch workspace is archived");
                }
                Ok((launch, db.workspaces(false)?))
            })
            .await?;
        let scope = launch.as_ref().map(|(ws, _)| ws);
        let scope_root = scope.map(|ws| Path::new(&ws.cwd));
        let base = launch.as_ref().map(|(_, cwd)| cwd.as_path());
        let all = action == "list" && boolean(&args, "all", false)?;
        ensure!(
            !cli || !all || !object.contains_key("cwd"),
            "cannot combine all with cwd"
        );
        let cwd = if !all && matches!(action, "list" | "create") {
            let specified = object
                .get("cwd")
                .map(|v| v.as_str().context("invalid cwd"))
                .transpose()?;
            let cwd = if let Some(requested) = specified.filter(|cwd| !cwd.trim().is_empty()) {
                directory(requested, base)?
            } else {
                let base = base.context("cwd is required without a launch context")?;
                directory(base.to_str().context("invalid launch cwd")?, None)?
            };
            ensure!(
                scope_root.is_none_or(|root| cwd.starts_with(root)),
                "terminal directory is outside the launch workspace"
            );
            Some(cwd)
        } else {
            None
        };
        if action == "create" {
            let cwd = cwd.context("terminal directory missing")?;
            let workspace = scope
                .or_else(|| workspace_by_cwd(&workspaces, &cwd))
                .context("terminal directory does not identify one active workspace")?;
            let name = object
                .get("name")
                .map(|v| v.as_str().context("invalid terminal name"))
                .transpose()?;
            ensure!(
                name.is_none_or(|name| name.len() <= 128 && !name.chars().any(char::is_control)),
                "invalid terminal name"
            );
            let name = name
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .map(str::to_owned);
            principal.check(
                self.policy.as_ref(),
                method,
                &json!({"workspaceId":workspace.id,"cwd":cwd}),
            )?;
            let shell = if cfg!(windows) {
                std::env::var_os("COMSPEC")
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "cmd.exe".into())
            } else {
                std::env::var_os("SHELL")
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "/bin/sh".into())
            };
            let client = self.terminal().await?;
            let info = client
                .create_bound(
                    CreateTerminal {
                        default_colors: None,
                        cwd,
                        program: shell.into(),
                        args: vec![],
                        env: [("TERM".into(), "xterm-256color".into())].into(),
                        rows: 24,
                        cols: 80,
                    },
                    &workspace.id,
                    name,
                )
                .await?;
            return Ok(summary(&info, None, cli.then_some(&workspace.id)));
        }

        if action == "list" {
            let workspace = scope.or_else(|| {
                cwd.as_deref()
                    .and_then(|cwd| workspace_by_cwd(&workspaces, cwd))
            });
            principal.check(
                self.policy.as_ref(),
                method,
                &json!({"workspaceId":workspace.map(|w| &w.id),"cwd":cwd}),
            )?;
        }
        let id = if action == "list" {
            None
        } else {
            let id = args["terminalId"]
                .as_str()
                .filter(|id| {
                    !id.trim().is_empty() && id.len() <= 128 && !id.chars().any(char::is_control)
                })
                .context("invalid terminal ID")?;
            Some(id)
        };
        if !self.home.join("runtime/worker.json").try_exists()? {
            return match id {
                None => Ok(json!({"terminals":[]})),
                Some(id) => Err(TerminalError::NotFound(id.to_owned()).into()),
            };
        }
        let client = if action == "capture" {
            self.existing_worker()
                .await?
                .context("terminal worker unavailable")?
        } else {
            self.terminal().await?
        };
        let terminals = client.list().await?;
        let mut list = Vec::new();
        for info in terminals
            .iter()
            .filter(|t| action == "capture" || t.exit_code.is_none())
        {
            if cwd.as_ref().is_some_and(|cwd| info.cwd != *cwd)
                || id.is_some_and(|id| id != info.id)
            {
                continue;
            }
            let (cached_workspace, cached_name) = self.terminals.metadata(&info.id);
            let workspace = info.workspace.as_ref().or(cached_workspace.as_ref());
            let bound = if let Some(workspace) = workspace {
                workspaces.iter().find(|ws| &ws.id == workspace)
            } else if cli {
                // A shared directory is not proof of terminal ownership.
                None
            } else {
                workspace_by_cwd(&workspaces, &info.cwd)
            };
            let Some(bound) = bound.filter(|w| {
                info.cwd.starts_with(Path::new(&w.cwd))
                    && scope.is_none_or(|scope| scope.id == w.id)
            }) else {
                continue;
            };
            let target =
                json!({"id":info.id,"terminalId":info.id,"workspaceId":bound.id,"cwd":info.cwd});
            if id.is_none() {
                if principal
                    .check(self.policy.as_ref(), method, &target)
                    .is_ok()
                {
                    list.push(summary(
                        info,
                        cached_name.as_deref(),
                        cli.then_some(&bound.id),
                    ));
                }
                continue;
            }
            if action == "capture" {
                principal.check(
                    self.policy.as_ref(),
                    "workspace.get",
                    &json!({"id":bound.id,"workspaceId":bound.id,"cwd":bound.cwd}),
                )?;
            }
            principal.check(self.policy.as_ref(), method, &target)?;
            return match action {
                "kill" => {
                    client.close(&info.id).await?;
                    Ok(json!({"success":true}))
                }
                "capture" => {
                    let start = index(&args, "start")?;
                    let capture = client
                        .capture_lines(
                            &info.id,
                            TerminalCaptureOptions {
                                start: if boolean(&args, "scrollback", false)? {
                                    Some(0)
                                } else {
                                    start
                                },
                                end: index(&args, "end")?,
                                strip_ansi: boolean(&args, "stripAnsi", true)?,
                            },
                        )
                        .await?;
                    Ok(
                        json!({"terminalId":info.id,"lines":capture.lines,"totalLines":capture.total_lines}),
                    )
                }
                "keys" => {
                    let keys = args["keys"]
                        .as_str()
                        .filter(|s| s.len() <= 16 * 1024)
                        .context("invalid terminal keys")?;
                    client
                        .send_keys(&info.id, keys.to_owned(), boolean(&args, "literal", false)?)
                        .await?;
                    Ok(json!({"success":true}))
                }
                _ => bail!("unknown terminal tool"),
            };
        }
        match id {
            None => Ok(json!({"terminals":list})),
            Some(id) => Err(TerminalError::NotFound(id.to_owned()).into()),
        }
    }
}
