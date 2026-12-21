//! Resolve the terminal worker's frozen roster before allowing a drain.
use crate::{Host, access::Principal};
use pilsner_storage::Workspace;
use pilsner_terminal::{PreparedDrain, ScriptInfo, TerminalInfo};
use pilsner_tunnels::ScriptTarget;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    time::Duration,
};

const MAX_TERMINALS: usize = 64;
const MAX_PATH: usize = 4096;
const VERIFY_BUDGET: Duration = Duration::from_secs(4);

fn valid(value: &str, max: usize) -> bool {
    !value.trim().is_empty() && value.len() <= max && !value.chars().any(char::is_control)
}

fn binding(info: Option<&str>, cached: Option<&str>) -> Option<String> {
    match (info, cached) {
        (Some(info), Some(cached)) if info != cached => None,
        (info, cached) => info
            .or(cached)
            .filter(|value| valid(value, 256))
            .map(str::to_owned),
    }
}

struct Roster<'a> {
    terminals: BTreeMap<&'a str, (&'a TerminalInfo, String)>,
    scripts: Vec<(&'a str, &'a ScriptInfo)>,
}

fn roster<'a>(
    terminals: &'a [TerminalInfo],
    scripts: &'a BTreeMap<String, Vec<ScriptInfo>>,
    cached_workspace: impl Fn(&str) -> Option<String>,
) -> Option<Roster<'a>> {
    if terminals.len() > MAX_TERMINALS || scripts.len() > MAX_TERMINALS {
        return None;
    }
    let mut bound = BTreeMap::new();
    for info in terminals {
        if !valid(&info.id, 128)
            || !info.cwd.is_absolute()
            || info.cwd.as_os_str().as_encoded_bytes().len() > MAX_PATH
        {
            return None;
        }
        let cached = cached_workspace(&info.id);
        let workspace = binding(info.workspace.as_deref(), cached.as_deref())?;
        if bound.insert(info.id.as_str(), (info, workspace)).is_some() {
            return None;
        }
    }

    let mut runs = Vec::new();
    let mut owned = BTreeSet::new();
    for (workspace, rows) in scripts {
        if !valid(workspace, 256) || rows.len() > MAX_TERMINALS - runs.len() {
            return None;
        }
        let mut names = BTreeSet::new();
        for run in rows {
            let (info, matched_workspace) = bound.get(run.terminal_id.as_str())?;
            if matched_workspace != workspace
                || info.workspace.as_deref() != Some(workspace)
                || !valid(&run.name, 128)
                || run.port == Some(0)
                || !names.insert(run.name.as_str())
                || !owned.insert(run.terminal_id.as_str())
                || run.running != info.exit_code.is_none()
                || run.exit_code != info.exit_code.map(|code| code as i32)
            {
                return None;
            }
            runs.push((workspace.as_str(), run));
        }
    }
    Some(Roster {
        terminals: bound,
        scripts: runs,
    })
}

fn resolved_root(workspace: &Workspace, cwd: &Path) -> bool {
    let root = Path::new(&workspace.cwd);
    !workspace.archived
        && root.is_absolute()
        && workspace.cwd.len() <= MAX_PATH
        && cwd.starts_with(root)
        && root.canonicalize().is_ok_and(|actual| actual == root)
        && cwd.canonicalize().is_ok_and(|actual| actual == cwd)
}

fn check(host: &Host, actor: &Principal, scope: &Value, methods: &[&str]) -> bool {
    methods
        .iter()
        .all(|method| actor.check(host.policy.as_ref(), method, scope).is_ok())
}

pub(super) async fn allowed(host: &Host, actor: &Principal, drain: &PreparedDrain) -> bool {
    tokio::time::timeout(VERIFY_BUDGET, verify(host, actor, drain))
        .await
        .unwrap_or(false)
}

async fn verify(host: &Host, actor: &Principal, drain: &PreparedDrain) -> bool {
    let Some(roster) = roster(&drain.terminals, &drain.scripts, |id| {
        host.terminals.metadata(id).0
    }) else {
        return false;
    };
    let ids = roster
        .terminals
        .values()
        .map(|(_, id)| id.clone())
        .collect::<BTreeSet<_>>();
    let Ok(workspaces) = host
        .db
        .call(move |db| {
            ids.into_iter()
                .map(|id| Ok((id.clone(), db.workspace(&id)?)))
                .collect::<anyhow::Result<BTreeMap<_, _>>>()
        })
        .await
    else {
        return false;
    };

    let paths = roster
        .terminals
        .values()
        .map(|(info, workspace)| (workspaces[workspace].clone(), info.cwd.clone()))
        .collect::<Vec<_>>();
    if !tokio::task::spawn_blocking(move || {
        paths
            .iter()
            .all(|(workspace, cwd)| resolved_root(workspace, cwd))
    })
    .await
    .unwrap_or(false)
    {
        return false;
    }
    for (info, workspace) in roster.terminals.values() {
        let scope =
            json!({"id":info.id,"terminalId":info.id,"workspaceId":workspace,"cwd":info.cwd});
        if !check(
            host,
            actor,
            &scope,
            &["kill_terminal_request", "terminal.close"],
        ) {
            return false;
        }
    }
    let settings = host.config.read().await;
    for (workspace, run) in roster.scripts {
        let w = &workspaces[workspace];
        let scope = json!({"workspaceId":w.id,"scriptName":run.name,"cwd":w.cwd});
        if !check(
            host,
            actor,
            &scope,
            &[
                "workspace.script.stop.request",
                "script.stop",
                "terminal.close",
            ],
        ) || (run.port.is_some() && !check(host, actor, &scope, &["service.stop"]))
        {
            return false;
        }
        let Some(port) = run.port else { continue };
        let target = ScriptTarget {
            workspace: w.id.clone(),
            name: run.name.clone(),
            terminal: run.terminal_id.clone(),
            port,
        };
        if let Some((profile, _)) = settings.tunnels.script_binding(&target).await {
            // A service can be stopped after untrusting its workspace; an
            // attached tunnel still requires the tunnel's own policy checks.
            let root = json!({"id":w.id,"workspaceId":w.id,"cwd":w.cwd});
            let scope = json!({"workspaceId":w.id,"cwd":w.cwd,"scriptName":target.name,
                "terminalId":target.terminal,"port":target.port,"providerId":profile,
                "profile":profile,"params":{"profile":profile}});
            if !settings.trusted_workspaces.contains(&w.id)
                || !check(host, actor, &root, &["workspace.get"])
                || !check(
                    host,
                    actor,
                    &scope,
                    &[crate::scripts::TUNNEL_CLOSE, "tunnel.close"],
                )
            {
                return false;
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_missing_disputed_and_duplicate_worker_bindings() {
        let info = TerminalInfo {
            id: "fixture".into(),
            cwd: "/fixture".into(),
            program: "/bin/sh".into(),
            rows: 24,
            cols: 80,
            pid: None,
            exit_code: None,
            workspace: None,
            name: None,
            activity: None,
        };
        let scripts = BTreeMap::new();
        assert!(roster(std::slice::from_ref(&info), &scripts, |_| None).is_none());
        assert!(
            roster(std::slice::from_ref(&info), &scripts, |_| Some(
                "owner".into()
            ))
            .is_some()
        );
        let info = TerminalInfo {
            workspace: Some("owner".into()),
            ..info
        };
        assert!(
            roster(std::slice::from_ref(&info), &scripts, |_| Some(
                "other".into()
            ))
            .is_none()
        );
        assert!(roster(&[info.clone(), info.clone()], &scripts, |_| None).is_none());
        let run = ScriptInfo {
            name: "fixture-script".into(),
            terminal_id: "fixture".into(),
            port: None,
            running: true,
            exit_code: None,
        };
        let terminals = [info];
        let valid = BTreeMap::from([("owner".into(), vec![run.clone()])]);
        assert!(roster(&terminals, &valid, |_| None).is_some());
        let foreign = BTreeMap::from([("other".into(), vec![run])]);
        assert!(roster(&terminals, &foreign, |_| None).is_none());
    }
}
