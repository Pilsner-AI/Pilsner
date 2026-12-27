//! A fresh local-owner prompt after a positively settled graceful interruption.
use super::*;
use crate::access::{Origin, Principal};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use pilsner_storage::{Agent, StartupCandidate};
use sha2::{Digest, Sha256};
use std::path::Path;

pub(super) const DEFAULT_PROMPT: &str = "Resume working.";

#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Settings {
    pub server_id: String,
    pub generation: String,
    pub resume_on_startup: bool,
    pub resume_prompt: Option<String>,
}

impl Settings {
    pub fn enabled(&self) -> bool {
        self.resume_on_startup && !self.generation.is_empty()
    }

    fn valid(&self, server: &str) -> bool {
        self.server_id == server
            && self.generation.starts_with("recovery_")
            && self.resume_prompt.as_deref().is_none_or(valid_prompt)
    }
}

fn valid_prompt(prompt: &str) -> bool {
    !prompt.trim().is_empty() && prompt.len() <= 2048 && !prompt.contains('\0')
}

#[cfg(unix)]
pub(super) fn load(home: &config_home::Home, server: &str) -> Result<Option<Settings>> {
    let Some(bytes) = home.read_restart_recovery()? else {
        return Ok(None);
    };
    let settings: Settings = serde_json::from_slice(&bytes)?;
    ensure!(
        settings.valid(server),
        "invalid restart recovery preferences"
    );
    Ok(Some(settings))
}

pub(super) fn read(home: &Path, server: &str) -> Settings {
    #[cfg(unix)]
    match config_home::Home::open(home)
        .and_then(|home| home.as_ref().map(|home| load(home, server)).transpose())
    {
        Ok(Some(Some(settings))) => return settings,
        Ok(_) => {}
        Err(_) => tracing::warn!(
            "Restart recovery disabled: private owner preferences are invalid or stale."
        ),
    }
    #[cfg(not(unix))]
    let _ = (home, server);
    Settings::default()
}

#[cfg(unix)]
pub(super) fn edit(home: &config_home::Home, server: &str, patch: &Value) -> Result<()> {
    let mut settings = load(home, server).unwrap_or_default().unwrap_or_default();
    if let Some(enabled) = patch.get("resumeOnStartup") {
        settings.resume_on_startup = enabled.as_bool().context("invalid recovery toggle")?;
    }
    if let Some(prompt) = patch.get("resumePrompt") {
        let prompt = prompt
            .as_str()
            .filter(|prompt| valid_prompt(prompt))
            .context("invalid resume prompt")?;
        settings.resume_prompt = Some(prompt.to_owned());
    }
    settings.server_id = server.into();
    settings.generation = pilsner_domain::id("recovery");
    home.replace_restart_recovery(&serde_json::to_vec(&settings)?)
}

/// Old hosts already rotate this owner-private token at boot. Bind evidence to
/// its previous value so upgrading again after an old daemon cannot resume stale work.
pub(super) fn prior_token(home: &Path) -> Option<String> {
    #[cfg(unix)]
    {
        let path = config_home::Home::open(home).ok()??;
        path.runtime().ok()??.credential().ok()
    }
    #[cfg(not(unix))]
    {
        let _ = home;
        None
    }
}

pub(super) fn generation(settings: &Settings, boot_token: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(format!(
        "{}:{boot_token}",
        settings.generation
    )))
}

pub(super) fn revoke_after_restore(home: &Path, server: &str) -> Result<()> {
    #[cfg(unix)]
    if let Some(path) = config_home::Home::open(home)? {
        let _guard = path.lock()?;
        let settings = Settings {
            server_id: server.to_owned(),
            generation: pilsner_domain::id("recovery"),
            ..Default::default()
        };
        path.replace_restart_recovery(&serde_json::to_vec(&settings)?)?;
    }
    #[cfg(not(unix))]
    let _ = (home, server);
    Ok(())
}

fn fingerprint(config: &config::Config, agent: &Agent, cwd: &str) -> Result<String> {
    let profile = config
        .providers
        .get(&agent.provider)
        .context("recovery requires an owner-configured provider")?;
    let input = serde_json::to_vec(&json!({
        "provider":agent.provider,"model":agent.model,"mode":agent.mode_id,
        "thinking":agent.thinking_option_id,"options":agent.provider_options,
        "cwd":cwd,"profile":profile,"tools":config.tools,
    }))?;
    Ok(URL_SAFE_NO_PAD.encode(Sha256::digest(input)))
}

impl Host {
    pub(super) fn supports_startup_recovery(&self) -> bool {
        cfg!(unix) && !self.remote_listener && self.policy.startup_recovery()
    }

    pub(super) async fn startup_fingerprint(&self, agent: &Agent) -> Result<String> {
        let wid = agent.workspace_id.clone();
        let id = agent.id.clone();
        let provider = agent.provider.clone();
        let workspace = self
            .db
            .call(move |db| {
                let workspace = db.workspace(&wid)?;
                ensure!(
                    !workspace.archived && !workspace.background,
                    "inactive recovery workspace"
                );
                ensure!(
                    db.agent_mcp_servers(&id, &provider)?.is_none()
                        && db.agent_environment(&id, &provider)?.is_empty()
                        && db.agent_tool_policy(&id, &provider)?.is_none(),
                    "recovery requires ordinary launch authority"
                );
                Ok(workspace)
            })
            .await?;
        let config = self.config.read().await;
        ensure!(
            config.trusted_workspaces.contains(&agent.workspace_id),
            "untrusted recovery workspace"
        );
        ensure!(
            matches!(
                config.catalog.enabled_adapter(&agent.provider),
                Some(pilsner_catalog::Adapter::Codex)
            ),
            "provider does not support startup recovery"
        );
        let cwd = std::fs::canonicalize(&workspace.cwd)?;
        ensure!(
            cwd.is_dir() && cwd == Path::new(&workspace.cwd),
            "recovery workspace moved"
        );
        fingerprint(&config.config, agent, &workspace.cwd)
    }

    pub(super) async fn recovery_stamp(&self, id: &str) -> Option<(String, String)> {
        let prefs = read(&self.home, &self.server_id);
        if !prefs.enabled() {
            return None;
        }
        let target = id.to_owned();
        let agent = self.db.call(move |db| db.agent(&target)).await.ok()?;
        let fingerprint = self.startup_fingerprint(&agent).await.ok()?;
        Some((generation(&prefs, &self.token), fingerprint))
    }

    pub(super) async fn resume_at_startup(self: &Arc<Self>, candidates: Vec<StartupCandidate>) {
        if candidates.is_empty() || !self.supports_startup_recovery() {
            return;
        }
        let prefs = read(&self.home, &self.server_id);
        if !prefs.enabled() {
            return;
        }
        let actor = Principal {
            origin: Origin::Local,
            session: None,
        };
        let prompt = prefs.resume_prompt.unwrap_or_else(|| DEFAULT_PROMPT.into());
        for candidate in candidates {
            if self
                .resume_candidate(candidate, &actor, &prompt)
                .await
                .is_err()
            {
                tracing::warn!(
                    "Skipped a restart recovery candidate; inspect its retained conversation."
                );
            }
        }
    }

    async fn resume_candidate(
        self: &Arc<Self>,
        candidate: StartupCandidate,
        actor: &Principal,
        prompt: &str,
    ) -> Result<()> {
        let agent = candidate.agent.clone();
        ensure!(
            self.startup_fingerprint(&agent).await? == candidate.fingerprint,
            "recovery launch changed"
        );
        let scope = agent_switch::scope(&agent, &self.launch_spec(&agent).await?);
        for action in ["connect", "agent.get", "agent.send", "agent.turn"] {
            actor.check(self.policy.as_ref(), action, &scope)?;
        }
        let grants = self.grants.clone();
        let issued = actor.clone();
        let prompt = prompt.to_owned();
        let admitted = self
            .db
            .call(move |db| {
                let Some(msg) = db.consume_startup_candidate(&candidate, &prompt)? else {
                    return Ok(false);
                };
                grants.assign(&candidate.agent.id, &msg, issued);
                Ok(true)
            })
            .await?;
        if admitted {
            self.kick(agent).await?;
        }
        Ok(())
    }
}
