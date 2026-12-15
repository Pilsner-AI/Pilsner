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
