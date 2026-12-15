//! Read-only projection of the local daemon and its paired destinations.
use super::*;
use pilsner_host_links::Registry;

impl Host {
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
        let registered = tokio::task::spawn_blocking(move || Registry::destination_ids(&path))
            .await
            .ok()
            .and_then(Result::ok)
            .context("host directory is unavailable")?;
        actor.check(self.policy.as_ref(), "host.directory", args)?;
        let hosts: Vec<_> = registered
            .into_iter()
            .filter(|id| id != &self.server_id)
            .map(|id| {
                // The registry is keyed by server ID and does not track labels
                // or whether a destination is currently reachable.
                json!({"registrationId":id,"serverId":id,"label":null,"status":null})
            })
            .collect();
        Ok(json!({"self":{"serverId":self.server_id,"label":"Pilsner"},"hosts":hosts}))
    }
}
