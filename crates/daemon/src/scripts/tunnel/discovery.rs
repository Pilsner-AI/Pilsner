//! The pinned picker has no workspace parameter. Project only eligible live
//! services; opening always validates the selected workspace again.
use super::*;
use pilsner_tunnels::Provider;

pub(crate) const LIST: &str = "tunnel.providers.list.request";

fn may_list(h: &Host, actor: &Principal, w: &Workspace, scope: &Value) -> bool {
    let policy = h.policy.as_ref();
    workspace_access(actor, policy, w).is_ok()
        && [LIST, "tunnel.list", "tunnel.status"]
            .iter()
            .all(|method| actor.check(policy, method, scope).is_ok())
}

impl Host {
    async fn eligible_profiles(&self, actor: &Principal) -> Result<Vec<Value>> {
        let Some(worker) = self.existing_worker().await? else {
            return Ok(vec![]);
        };
        let inventory = worker.script_inventory().await?;
        let mut by_port = HashMap::<u16, usize>::new();
        for run in inventory.values().flatten().filter(|run| run.running) {
            if let Some(port) = run.port {
                *by_port.entry(port).or_default() += 1;
            }
        }
        let (revision, candidates) = {
            let settings = self.config.read().await;
            if !settings.tunnels.scripts_supported() {
                return Ok(vec![]);
            }
            let mut candidates = Vec::new();
            for (workspace, runs) in &inventory {
                if !settings.trusted_workspaces.contains(workspace) {
                    continue;
                }
                let profiles = settings.tunnels.list(workspace, true);
                for run in runs.iter().filter(|run| run.running) {
                    let Some(target) = target(workspace, run) else {
                        continue;
                    };
                    if by_port.get(&target.port) != Some(&1) {
                        continue;
                    }
                    for profile in &profiles {
                        if settings.tunnels.approves_script(&target, true, &profile.id) {
                            candidates.push((target.clone(), profile.clone()));
                        }
                    }
                }
            }
            (settings.launch_revision.clone(), candidates)
        };
        // Each of the 16 configured profiles names one port. Reject shared
        // ports before consulting the filesystem or resolving a workspace.
        let mut rows = BTreeMap::new();
        for (target, profile) in candidates {
            let id = target.workspace.clone();
            let Ok(workspace) = self.db.call(move |db| db.workspace(&id)).await else {
                continue;
            };
            let scope = tunnel_scope(&workspace, &target, &profile.id);
            if workspace.archived || !may_list(self, actor, &workspace, &scope) {
                continue;
            }
            let Ok(entry) = service_definition(&workspace, &target.name).await else {
                continue;
            };
            if !verified_service(&worker, &workspace, &target.name, &entry)
                .await
                .is_ok_and(|current| current == target)
            {
                continue;
            }
            let provider = match profile.provider {
                Provider::Cloudflared => "Cloudflare Tunnel",
                Provider::TailscaleFunnel => "Tailscale Funnel",
            };
            let row = json!({
                "id":profile.id, "pluginId":"pilsner.tunnels",
                "label":profile.id, "description":provider,
                "availability":{"status":"available"}
            });
            rows.insert(profile.id, (workspace, scope, row));
        }
        let settings = self.config.read().await;
        ensure!(
            Arc::ptr_eq(&revision, &settings.launch_revision),
            "configuration changed"
        );
        Ok(rows
            .into_values()
            .filter_map(|(workspace, scope, row)| {
                may_list(self, actor, &workspace, &scope).then_some(row)
            })
            .collect())
    }

    pub(crate) async fn tunnel_providers(
        self: Arc<Self>,
        actor: Principal,
        lease: Option<crate::password::Lease>,
        id: Value,
    ) -> Value {
        let lookup = async {
            current_lease(lease.as_ref())?;
            actor.check(self.policy.as_ref(), "connect", &Value::Null)?;
            let profiles = self.eligible_profiles(&actor).await?;
            current_lease(lease.as_ref())?;
            Ok::<_, anyhow::Error>(profiles)
        };
        match tokio::time::timeout(Duration::from_secs(10), lookup).await {
            Ok(Ok(providers)) => crate::wire::session_frame(
                "tunnel.providers.list.response",
                json!({"requestId":id,"providers":providers}),
            ),
            _ => crate::wire::session_frame(
                "rpc_error",
                json!({
                    "requestId":id,"requestType":LIST,"code":"handler_error",
                    "error":"Could not read available tunnel profiles"
                }),
            ),
        }
    }
}
