use super::*;
use std::collections::BTreeSet;

pub(super) struct Grant {
    pub(super) ids: BTreeSet<String>,
    pub(super) token: String,
}

#[cfg(unix)]
pub(super) async fn apply(
    host: Arc<Host>,
    (actor, local): (Principal, bool),
    guard: RegistrationGuard,
    saved: Snapshot,
    grant: Grant,
    expires: Instant,
    id: &Value,
) -> Value {
    let Grant { ids, token } = grant;
    let initial = {
        let (host, actor, ids) = (host.clone(), actor.clone(), ids.clone());
        tokio::task::spawn_blocking(move || resolve(&host, &actor, &ids)).await
    };
    let Ok(Ok(original)) = initial else {
        return error(
            PERMISSIONS,
            id,
            "hub_workspace_unavailable",
            "One or more selected workspaces are unavailable.",
        );
    };
    let selected = ids.clone();
    // The connector rechecks on the blocking pool before each external or local change.
    let allowed = move || {
        Instant::now() < expires
            && advertise_grant(&host, &actor, local)
            && resolve(&host, &actor, &selected).is_ok_and(|rows| rows == original)
    };
    match status::grant_execution(guard, saved, ids, token, allowed).await {
        Ok(worker) => session_frame(
            UPDATED,
            json!({"requestId":id,
            "status":project("connected",Some(worker.id),Some(&worker.origin),true,None)}),
        ),
        Err(_) => permission_uncertain(id),
    }
}

impl Grant {
    pub(super) fn parse(input: &Value) -> Option<Self> {
        let fields = input.as_object()?;
        let list = fields.get("workspaceIds")?.as_array()?;
        let token = fields.get("enrollmentToken")?.as_str()?;
        if fields.len() != 2
            || !(1..=16).contains(&list.len())
            || token.len() != 64
            || !token.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return None;
        }
        let mut ids = BTreeSet::new();
        for entry in list {
            let id = entry.as_str()?;
            if !pilsner_hub_connector::setting_id(id) || !ids.insert(id.to_owned()) {
                return None;
            }
        }
        Some(Self {
            ids,
            token: token.to_owned(),
        })
    }
}

#[cfg(unix)]
fn resolve(
    host: &Host,
    actor: &Principal,
    ids: &BTreeSet<String>,
) -> anyhow::Result<Vec<pilsner_storage::Workspace>> {
    pilsner_storage::Store::read_snapshot(&host.home.join("data/pilsner.db"), |db| {
        anyhow::ensure!(db.server_id()? == host.server_id, "different host");
        ids.iter()
            .map(|id| {
                let ws = db.workspace(id)?;
                anyhow::ensure!(
                    !ws.archived && !ws.background && ws.kind != "internal",
                    "not an active workspace"
                );
                let target =
                    json!({"id":ws.id,"workspaceId":ws.id,"projectId":ws.project_id,"cwd":ws.cwd});
                actor.check(host.policy.as_ref(), "workspace.get", &target)?;
                actor.check(host.policy.as_ref(), "hub.workspace.grant", &target)?;
                Ok(ws)
            })
            .collect()
    })
}
