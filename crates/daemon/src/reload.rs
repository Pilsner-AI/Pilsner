//! Read configuration once, keeping startup-only values bound to the actual listener.
use super::{
    Host,
    config::{InvalidModeTransitions, Settings},
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

pub const INVALID_MODE_TRANSITIONS: &str = "Cannot reload: invalid agentModeTransitions";

impl Host {
    pub(super) async fn reload_config(&self) -> Result<Value> {
        // A slower read from an earlier request must not replace a newer reload.
        let mut overridden_listen = self.reload_lock.lock().await;
        let home = self.home.clone();
        let mut next = tokio::task::spawn_blocking(move || Settings::read(&home))
            .await?
            .map_err(|error| {
                // Keep provider names, configuration values and file paths off the wire.
                if error.is::<InvalidModeTransitions>() {
                    anyhow::anyhow!(INVALID_MODE_TRANSITIONS)
                } else {
                    anyhow::anyhow!("Cannot reload: check the saved Pilsner configuration")
                }
            })?;
        if let Some(url) = &next.relay_url {
            pilsner_host_links::RelayEndpoint::parse(url)
                .context("Cannot reload: invalid relay endpoint")?;
        }
        let mut current = self.config.write().await;
        let mut restart = Vec::new();
        let mut overrides = Vec::new();
        if let Some(previous) = overridden_listen.as_ref() {
            if next.listen != *previous {
                overrides.push("listen");
            }
        } else if next.listen != current.listen {
            restart.push("listen");
        }
        if next.allow_remote != current.allow_remote {
            restart.push("allowRemote");
        }
        if next.relay_url != current.relay_url {
            restart.push("relayUrl");
        }
        // Never remove the password from an already-bound remote listener.
        if self.remote_listener && next.password_file.is_none() {
            ensure!(
                current.password_file.is_some(),
                "remote authentication unavailable"
            );
            restart.push("passwordFile");
            next.config.password_file.clone_from(&current.password_file);
        }
        let saved_listen = std::mem::replace(&mut next.config.listen, current.listen.clone());
        next.config.allow_remote = current.allow_remote;
        next.config.relay_url.clone_from(&current.relay_url);
        let applied: Vec<_> = [
            (
                "agentProfiles",
                next.agent_profiles != current.agent_profiles,
            ),
            ("dictation", next.dictation != current.dictation),
            (
                "dictationPartials",
                next.dictation_partials != current.dictation_partials,
            ),
            ("forge", next.config.forge != current.config.forge),
            ("passwordFile", next.password_file != current.password_file),
            ("providers", next.providers != current.providers),
            (
                "trustedWorkspaces",
                next.trusted_workspaces != current.trusted_workspaces,
            ),
            ("voice", next.voice != current.voice),
            ("voiceInput", next.voice_input != current.voice_input),
        ]
        .into_iter()
        .filter_map(|(path, changed)| changed.then_some(path))
        .collect();
        restart.sort_unstable();
        for id in &current.trusted_workspaces {
            current.tunnels.close_workspace(id).await;
        }
        *current = next;
        if let Some(previous) = overridden_listen.as_mut() {
            *previous = saved_listen;
        }
        Ok(json!({
            "appliedPaths":applied,
            "overrideControlledPaths":overrides,
            "restartRequiredPaths":restart,
        }))
    }
}
