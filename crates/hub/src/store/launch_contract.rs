//! Short-lived capability reports from authenticated, workspace-bound workers.
use super::*;
use serde::Deserialize;

const FRESH_MS: i64 = 60_000;
const MAX_WORKERS: usize = 1024;
pub(crate) type Contracts = Arc<Mutex<BTreeMap<String, Contract>>>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct WorkspaceContract {
    workspace: String,
    cwd: String,
    agents: Vec<model::Agent>,
}

pub(crate) struct Contract {
    until: i64,
    workspaces: BTreeSet<String>,
    reported: Vec<WorkspaceContract>,
}

fn model_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && value
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_./:@+".contains(&b))
        && value
            .split('/')
            .all(|part| !matches!(part, "" | "." | ".."))
}

fn setting_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

impl Store {
    pub(crate) fn publish_launch_contract(
        &self,
        worker: &str,
        auth: &str,
        reported: Vec<WorkspaceContract>,
        now: i64,
    ) -> Result<()> {
        let conn = self.lock()?;
        let (_, workspaces) = worker_grant(&conn, worker, auth)?;
        let workspaces: BTreeSet<String> = serde_json::from_str(&workspaces)?;
        let mut seen = BTreeSet::new();
        if reported.len() > 32
            || reported.iter().any(|entry| {
                !seen.insert(entry.workspace.as_str())
                    || !workspaces.contains(&entry.workspace)
                    || !crate::project_grants::valid_cwd(&entry.cwd)
                    || entry.agents.len() > 32
                    || entry.agents.iter().any(|agent| {
                        !model::valid_slug(&agent.provider)
                            || !agent.options.is_empty()
                            || agent.model.as_deref().is_some_and(|id| !model_id(id))
                            || agent.mode.as_deref().is_some_and(|id| !setting_id(id))
                            || agent
                                .thinking_option_id
                                .as_deref()
                                .is_some_and(|id| !setting_id(id))
                    })
            })
        {
            return Err(Fault::Invalid(
                "Invalid or ungranted worker launch contract.".into(),
            ));
        }
        let mut all = self.launch_contracts.lock().map_err(|_| Fault::Internal)?;
        all.retain(|_, old| old.until > now);
        if all.len() >= MAX_WORKERS && !all.contains_key(worker) {
            return Err(Fault::RateLimit);
        }
        all.insert(
            worker.into(),
            Contract {
                until: now.saturating_add(FRESH_MS),
                workspaces,
                reported,
            },
        );
        Ok(())
    }

    pub(crate) fn check_launch_routes(
        &self,
        org: &str,
        routes: &[(usize, projects::routing::Routing)],
        strict: bool,
        now: i64,
    ) -> Result<Option<(usize, &'static str)>> {
        let conn = self.lock()?;
        let contracts = self.launch_contracts.lock().map_err(|_| Fault::Internal)?;
        if contracts.is_empty() && !strict {
            return Ok(None);
        }
        let mut daemon_contracts = BTreeMap::new();
        for (index, route) in routes {
            for (environment, agent) in route.pairs() {
                let target = &route.environments[environment];
                let selected = &route.agents[agent];
                let contract = match daemon_contracts.entry(target.daemon.as_str()) {
                    std::collections::btree_map::Entry::Occupied(entry) => *entry.get(),
                    std::collections::btree_map::Entry::Vacant(entry) => {
                        let worker: Option<(String, String)> = conn.query_row(
                            "SELECT id,workspaces FROM workers WHERE org=?1 AND name=?2 AND revoked_ms IS NULL",
                            params![org,target.daemon], |row| Ok((row.get(0)?, row.get(1)?)),
                        ).optional()?;
                        *entry.insert(match worker {
                            Some((id, workspaces)) => {
                                let workspaces: BTreeSet<String> = serde_json::from_str(&workspaces)?;
                                contracts.get(&id).filter(|record|
                                    record.until > now && workspaces == record.workspaces)
                            }
                            None => None,
                        })
                    }
                }.filter(|record| record.workspaces.contains(&target.workspace));
                let Some(contract) = contract else {
                    if strict {
                        return Ok(Some((
                            *index,
                            "No fresh launch contract is available for the selected environment.",
                        )));
                    }
                    continue;
                };
                let permits = contract.reported.iter().any(|entry| {
                    entry.workspace == target.workspace
                        && entry.cwd == target.cwd
                        && entry.agents.iter().any(|agent| {
                            agent.provider == selected.provider
                                && agent.model == selected.model
                                && agent.mode == selected.mode
                                && agent.thinking_option_id == selected.thinking_option_id
                        })
                });
                if !permits {
                    return Ok(Some((
                        *index,
                        "The enrolled worker does not allow a launch choice for this step.",
                    )));
                }
            }
        }
        Ok(None)
    }
}
