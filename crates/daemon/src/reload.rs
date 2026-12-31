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
        let password = self.config.read().await.launch_password.clone();
        let mut next = tokio::task::spawn_blocking(move || Settings::read(&home, password))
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
        if current.launch_password.is_some() {
            for (name, changed) in [
                ("passwordFile", next.password_file != current.password_file),
                (
                    "passwordVerifier",
                    next.password_verifier != current.password_verifier,
                ),
            ] {
                if changed {
                    overrides.push(name);
                }
            }
            next.config.password_file.clone_from(&current.password_file);
            next.config
                .password_verifier
                .clone_from(&current.password_verifier);
        }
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
        if next.relay_enabled != current.relay_enabled {
            if self.deployment.foreground_relay.is_some() {
                overrides.push("relayEnabled");
            } else {
                restart.push("relayEnabled");
            }
        }
        if next.log != current.log {
            restart.push("log");
            next.config.log.clone_from(&current.config.log);
        }
        let proxies_changed = next.trusted_proxies != current.trusted_proxies;
        if proxies_changed && self.deployment.trusted_proxies.is_some() {
            overrides.push("trustedProxies");
        }
        if next.web_ui.enabled != current.web_ui.enabled {
            if self.deployment.web_enabled_overridden {
                overrides.push("webUi.enabled");
            } else {
                restart.push("webUi.enabled");
                next.config.web_ui.enabled = current.web_ui.enabled;
            }
        }
        if next.web_ui.dist_dir != current.web_ui.dist_dir {
            if self.deployment.web_dir_overridden {
                overrides.push("webUi.distDir");
            } else {
                restart.push("webUi.distDir");
                next.config
                    .web_ui
                    .dist_dir
                    .clone_from(&current.web_ui.dist_dir);
            }
        }
        // Never remove the password from an already-bound remote listener.
        if self.remote_listener && !next.password_configured() {
            ensure!(
                current.password_configured(),
                "remote authentication unavailable"
            );
            restart.push(if current.password_file.is_some() {
                "passwordFile"
            } else {
                "passwordVerifier"
            });
            next.config.password_file.clone_from(&current.password_file);
            next.file_revision.clone_from(&current.file_revision);
            next.config
                .password_verifier
                .clone_from(&current.password_verifier);
        }
        let saved_listen = std::mem::replace(&mut next.config.listen, current.listen.clone());
        next.config.allow_remote = current.allow_remote;
        if self.deployment.foreground_relay.is_none() {
            next.config.relay_enabled = current.relay_enabled;
        }
        next.config.relay_url.clone_from(&current.relay_url);
        let applied: Vec<_> = [
            (
                "agentProfiles",
                next.agent_profiles != current.agent_profiles,
            ),
            (
                "metadataGeneration",
                next.metadata_generation != current.metadata_generation,
            ),
            ("usage", next.usage != current.usage),
            (
                "terminalProfiles",
                next.terminal_profiles != current.terminal_profiles,
            ),
            ("dictation", next.dictation != current.dictation),
            ("features", next.features != current.features),
            (
                "dictationPartials",
                next.dictation_partials != current.dictation_partials,
            ),
            ("forge", next.config.forge != current.config.forge),
            ("hostnames", next.hostnames != current.hostnames),
            (
                "trustedProxies",
                proxies_changed && self.deployment.trusted_proxies.is_none(),
            ),
            (
                "mobilePushDelivery",
                next.mobile_push_delivery != current.mobile_push_delivery,
            ),
            (
                "mobilePushTransport",
                next.mobile_push_transport != current.mobile_push_transport,
            ),
            (
                "idleRuntimeCleanup",
                next.idle_runtime_cleanup != current.idle_runtime_cleanup,
            ),
            (
                "passwordFile",
                next.password_file != current.password_file
                    || next.file_revision != current.file_revision,
            ),
            (
                "passwordVerifier",
                next.password_verifier != current.password_verifier,
            ),
            ("providers", next.providers != current.providers),
            (
                "speechEnabled",
                next.speech_enabled != current.speech_enabled,
            ),
            (
                "trustedWorkspaces",
                next.trusted_workspaces != current.trusted_workspaces,
            ),
            ("tools", next.tools != current.tools),
            (
                "childDelegations",
                next.child_delegations != current.child_delegations,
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
        let changed = next.password_file != current.password_file
            || self.password_sessions.changed(&next.file_revision)
            || next.password_verifier != current.password_verifier;
        if current.usage != next.usage {
            self.replace_usage_service(next.usage.enabled);
        }
        if current.tools != next.tools || current.providers != next.providers {
            self.child_launches.invalidate();
        }
        if current.mobile_push_delivery != next.mobile_push_delivery
            || current.mobile_push_transport != next.mobile_push_transport
            || changed
        {
            let transport = next.workflow_push_transport(!self.remote_listener);
            self.db
                .call(move |db| {
                    db.clear_pending_mobile_push()?;
                    db.set_workflow_push_transport(transport)
                })
                .await?;
        }
        self.child_delegations.update(&next);
        *current = next;
        self.publish_idle_runtime_cleanup(current.idle_runtime_cleanup);
        if applied.iter().any(|key| {
            matches!(
                *key,
                "idleRuntimeCleanup"
                    | "mobilePushDelivery"
                    | "mobilePushTransport"
                    | "agentProfiles"
                    | "terminalProfiles"
                    | "providers"
                    | "tools"
                    | "usage"
                    | "metadataGeneration"
                    | "features"
                    | "trustedProxies"
            )
        }) {
            let _ = self.events.send(json!({"daemonSettingsChanged":true,
                "catalogChanged":applied.contains(&"providers")}));
        }
        let disconnected = if changed {
            let count = self.password_sessions.revoke(current.file_revision.clone());
            let _ = self.events.send(json!({"passwordChanged":true}));
            count
        } else {
            0
        };
        if let Some(previous) = overridden_listen.as_mut() {
            *previous = saved_listen;
        }
        let mut report = json!({
            "appliedPaths":applied,
            "overrideControlledPaths":overrides,
            "restartRequiredPaths":restart,
        });
        if changed {
            report["disconnectedSessionCount"] = json!(disconnected);
        }
        Ok(report)
    }
}
