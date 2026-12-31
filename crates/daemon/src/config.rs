use anyhow::{Context, Result, ensure};
use pilsner_catalog::{Adapter, Catalog, CatalogConfig, ModeConfig, ModelConfig, Profile};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
};
use uuid::Uuid;

#[derive(Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct TerminalProfile {
    id: String,
    name: String,
    command: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    args: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    icon: Option<String>,
}

pub(crate) fn validate_terminal_profiles(profiles: &[TerminalProfile]) -> Result<()> {
    let mut ids = BTreeSet::new();
    let label = |value: &str, limit| {
        !value.trim().is_empty() && value.len() <= limit && !value.chars().any(char::is_control)
    };
    ensure!(profiles.len() <= 64, "too many terminal profiles");
    for profile in profiles {
        ensure!(
            label(&profile.id, 96)
                && ids.insert(&profile.id)
                && label(&profile.name, 256)
                && label(&profile.command, 4096)
                && profile.icon.as_deref().is_none_or(|icon| label(icon, 96))
                && profile.args.as_ref().is_none_or(|args| {
                    args.len() <= 64
                        && args
                            .iter()
                            .all(|arg| arg.len() <= 8192 && !arg.contains('\0'))
                }),
            "invalid terminal profile"
        );
    }
    Ok(())
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct UsageSetting {
    pub enabled: bool,
}

impl Default for UsageSetting {
    fn default() -> Self {
        Self { enabled: true }
    }
}

#[derive(Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct MetadataGeneration {
    providers: Vec<MetadataProvider>,
    #[serde(skip_serializing_if = "Option::is_none")]
    instructions: Option<String>,
}

#[derive(Clone, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct MetadataProvider {
    provider: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    thinking_option_id: Option<String>,
}

impl MetadataGeneration {
    pub(crate) fn has_preferred_provider(&self) -> bool {
        !self.providers.is_empty()
    }

    pub(crate) fn validate(&self) -> Result<()> {
        let identifier =
            |s: &str| !s.trim().is_empty() && s.len() <= 256 && !s.chars().any(char::is_control);
        ensure!(
            self.providers.len() <= 32
                && self.providers.iter().all(|entry| {
                    identifier(&entry.provider)
                        && entry.model.as_deref().is_none_or(identifier)
                        && entry.thinking_option_id.as_deref().is_none_or(identifier)
                })
                && self
                    .instructions
                    .as_deref()
                    .is_none_or(|text| { text.len() <= 32 * 1024 && !text.contains('\0') }),
            "invalid metadata generation preferences"
        );
        Ok(())
    }

    #[cfg(unix)]
    pub(crate) fn patched(&self, patch: &serde_json::Value) -> Result<Self> {
        let fields = patch.as_object().context("expected metadata preferences")?;
        ensure!(!fields.is_empty(), "empty metadata preferences");
        let mut next = self.clone();
        for (name, value) in fields {
            match name.as_str() {
                "providers" => next.providers = serde_json::from_value(value.clone())?,
                "instructions" => {
                    let text = value
                        .as_str()
                        .context("expected metadata instructions")?
                        .trim();
                    next.instructions = (!text.is_empty()).then(|| text.to_owned());
                }
                _ => anyhow::bail!("unknown metadata preference"),
            }
        }
        next.validate()?;
        Ok(next)
    }
}

#[derive(Debug)]
pub(super) struct InvalidModeTransitions(String);

impl std::fmt::Display for InvalidModeTransitions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "invalid agentModeTransitions for provider {}", self.0)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct AdditionalModel {
    id: String,
    label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    is_default: Option<bool>,
}

#[derive(Default, Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) catalog_entry: Option<String>,
    pub command: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) update_command: Option<super::provider_installation::Command>,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub acp_boolean_options: Option<BTreeMap<String, bool>>,
    #[serde(rename = "paseoTools", skip_serializing_if = "Option::is_none")]
    pub(crate) tools: Option<super::orchestration_tools::ProviderTools>,
    pub adapter: Option<String>,
    pub timeout_seconds: Option<u64>,
    pub disabled: bool,
    pub label: Option<String>,
    pub description: Option<String>,
    pub models: Vec<ModelConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) shown_models: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) additional_models: Vec<AdditionalModel>,
    pub modes: Vec<ModeConfig>,
    /// The owner attests that each target has no more permissions than its source.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub agent_mode_transitions: BTreeMap<String, Vec<String>>,
    pub default_model: Option<String>,
    pub default_mode_id: Option<String>,
    pub probe: bool,
    pub probe_args: Vec<String>,
}

impl ProviderConfig {
    pub(crate) fn validate_model_preferences(&self) -> Result<()> {
        let model_id = |id: &str| {
            !id.is_empty()
                && id.len() <= 512
                && id.trim() == id
                && !id.chars().any(char::is_control)
        };
        ensure!(
            self.additional_models.len() <= 256
                && self
                    .models
                    .len()
                    .saturating_add(self.additional_models.len())
                    <= 256,
            "too many provider models"
        );
        let mut ids: BTreeSet<_> = self
            .models
            .iter()
            .flat_map(|model| {
                std::iter::once(model.id.as_str()).chain(model.aliases.iter().map(String::as_str))
            })
            .collect();
        let default = self.default_model.as_deref();
        let canonical_default = default.map(|id| {
            self.models
                .iter()
                .find(|model| model.aliases.iter().any(|alias| alias == id))
                .map_or(id, |model| model.id.as_str())
        });
        let mut additional_default = None;
        for model in &self.additional_models {
            ensure!(
                model_id(&model.id) && ids.insert(&model.id),
                "invalid or conflicting additional model ID"
            );
            ensure!(
                !model.label.trim().is_empty()
                    && model.label.len() <= 512
                    && !model.label.chars().any(char::is_control),
                "invalid additional model label"
            );
            ensure!(
                model
                    .description
                    .as_ref()
                    .is_none_or(|text| text.len() <= 2048 && !text.contains('\0')),
                "invalid additional model description"
            );
            if model.is_default == Some(true) {
                ensure!(
                    additional_default.replace(model.id.as_str()).is_none()
                        && match canonical_default {
                            Some(id) => id == model.id,
                            None => self.models.iter().all(|owner| !owner.is_default),
                        },
                    "conflicting default model"
                );
            }
        }
        if let Some(shown) = &self.shown_models {
            ensure!(shown.len() <= 256, "too many shown models");
            let unique: BTreeSet<_> = shown.iter().map(String::as_str).collect();
            ensure!(
                unique.len() == shown.len() && unique.iter().all(|id| model_id(id)),
                "invalid or duplicate shown model ID"
            );
            if !unique.is_empty() {
                if let Some(id) = canonical_default.or(additional_default) {
                    ensure!(
                        unique.contains(id),
                        "shown models omit the configured default"
                    );
                } else {
                    ensure!(
                        self.models
                            .iter()
                            .filter(|model| model.is_default)
                            .all(|model| unique.contains(model.id.as_str())),
                        "shown models omit a configured default"
                    );
                }
            }
        }
        Ok(())
    }

    fn catalog_models(&self) -> Vec<ModelConfig> {
        self.models
            .iter()
            .cloned()
            .chain(self.additional_models.iter().map(|model| ModelConfig {
                id: model.id.clone(),
                label: Some(model.label.clone()),
                description: model.description.clone(),
                aliases: Vec::new(),
                is_default: model.is_default.unwrap_or(false),
            }))
            .collect()
    }

    fn validate_agent_mode_transitions(&self) -> Result<()> {
        let transitions = &self.agent_mode_transitions;
        if transitions.is_empty() {
            return Ok(());
        }
        // Match the catalog's configured mode limit, even when read without a catalog.
        ensure!(
            self.modes.len() <= 64 && transitions.len() <= self.modes.len(),
            "too many agent mode transitions"
        );
        let modes: BTreeSet<_> = self.modes.iter().map(|m| m.id.as_str()).collect();
        let mut edges = BTreeMap::new();
        for (source, targets) in transitions {
            ensure!(modes.contains(source.as_str()), "unknown source mode");
            ensure!(
                !targets.is_empty() && targets.len() <= modes.len(),
                "invalid number of target modes"
            );
            let targets_set: BTreeSet<_> = targets.iter().map(String::as_str).collect();
            ensure!(targets_set.len() == targets.len(), "duplicate target mode");
            ensure!(targets_set.is_subset(&modes), "unknown target mode");
            ensure!(
                !targets_set.contains(source.as_str()),
                "cyclic mode transitions"
            );
            edges.insert(source.as_str(), targets_set);
        }
        for targets in edges.values() {
            for target in targets {
                if let Some(further) = edges.get(target) {
                    // Explicit closure prevents repeated calls from reaching
                    // a mode that the owner did not list for the first source.
                    ensure!(
                        further.is_subset(targets),
                        "mode transitions must be acyclic and include every reachable target"
                    );
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Config {
    pub listen: String,
    #[serde(skip_serializing_if = "super::log_settings::LogSettings::is_default")]
    pub(super) log: super::log_settings::LogSettings,
    pub allow_remote: bool,
    pub relay_enabled: bool,
    pub relay_url: Option<String>,
    pub(crate) hostnames: Option<super::hostnames::Hostnames>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) trusted_proxies: Option<super::web_index::Proxies>,
    #[serde(skip_serializing_if = "super::deployment::WebUi::is_default")]
    pub(super) web_ui: super::deployment::WebUi,
    pub trusted_workspaces: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) child_delegations: Vec<super::child_delegation::Scope>,
    #[serde(skip_serializing)]
    pub forge: pilsner_forge::ForgeConfig,
    #[serde(skip_serializing)]
    pub(crate) voice: Option<super::voice::Command>,
    #[serde(skip_serializing)]
    pub(crate) dictation: Option<super::voice::Command>,
    pub dictation_partials: bool,
    pub idle_runtime_cleanup: bool,
    pub auto_archive_after_merge: bool,
    pub(crate) usage: UsageSetting,
    pub voice_input: bool,
    pub speech_enabled: bool,
    #[serde(skip_serializing)]
    pub(crate) features: super::speech_settings::Settings,
    #[serde(skip)]
    pub(crate) default_speech_models_dir: Option<PathBuf>,
    pub mobile_push_delivery: bool,
    pub mobile_push_transport: pilsner_storage::MobilePushTransport,
    pub(crate) tools: super::orchestration_tools::Tools,
    pub providers: BTreeMap<String, ProviderConfig>,
    #[serde(default, skip_serializing)]
    pub(crate) agent_profiles: Vec<super::profiles::AgentProfile>,
    #[serde(skip_serializing)]
    pub(crate) metadata_generation: MetadataGeneration,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) terminal_profiles: Option<Vec<TerminalProfile>>,
    pub password_file: Option<PathBuf>,
    #[serde(default, skip_serializing)]
    pub(crate) password_verifier: Option<super::password::Verifier>,
    #[serde(skip)]
    pub(crate) launch_password: Option<super::password::Verifier>,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            listen: super::DEFAULT_LISTEN.into(),
            log: Default::default(),
            allow_remote: false,
            relay_enabled: true,
            relay_url: None,
            hostnames: None,
            trusted_proxies: None,
            web_ui: Default::default(),
            trusted_workspaces: Vec::new(),
            child_delegations: Vec::new(),
            forge: Default::default(),
            voice: None,
            dictation: None,
            dictation_partials: false,
            idle_runtime_cleanup: true,
            auto_archive_after_merge: false,
            usage: UsageSetting::default(),
            voice_input: false,
            speech_enabled: true,
            features: Default::default(),
            default_speech_models_dir: None,
            mobile_push_delivery: false,
            mobile_push_transport: Default::default(),
            tools: Default::default(),
            providers: BTreeMap::new(),
            agent_profiles: Vec::new(),
            metadata_generation: MetadataGeneration::default(),
            terminal_profiles: None,
            password_file: None,
            password_verifier: None,
            launch_password: None,
        }
    }
}
impl Config {
    pub(crate) fn workflow_push_transport(
        &self,
        local: bool,
    ) -> Option<pilsner_storage::MobilePushTransport> {
        (cfg!(unix) && local && self.mobile_push_delivery).then_some(self.mobile_push_transport)
    }

    /// Both configured speech commands are required for live voice conversations.
    pub fn speech_commands_configured(&self) -> bool {
        self.voice.is_some() && self.dictation.is_some()
    }

    /// The relay URL the daemon will use when starting with this configuration.
    pub fn active_relay_url(&self) -> Option<&str> {
        self.relay_url.as_deref().filter(|_| self.relay_enabled)
    }

    /// Preflight all operator configuration before stopping a working daemon.
    pub fn for_launch(home: &Path, web: Option<&Path>) -> Result<Self> {
        let (config, address) = Self::preflight_launch(home, None, web, &Default::default())?;
        let mut config = config;
        config.listen = address.to_string();
        Ok(config)
    }

    /// Preflight using the same listener and web resolution as the standalone worker.
    pub fn preflight_launch(
        home: &Path,
        listen: Option<&str>,
        web: Option<&Path>,
        options: &super::Standalone,
    ) -> Result<(Self, std::net::SocketAddr)> {
        let config = Settings::for_launch(home, options.password.clone())?.config;
        let address =
            super::deployment::Deployment::resolve(home, &config, listen, web, true, false)?
                .address;
        let log = config.log.resolve(home)?;
        #[cfg(unix)]
        super::operational_log::preflight(home, &log)?;
        Ok((config, address))
    }

    /// Local reporting before there is a running worker's endpoint.
    pub fn configured_log_path(home: &Path, saved_log: Option<Value>) -> Result<Option<PathBuf>> {
        let log: super::log_settings::LogSettings = saved_log
            .map(serde_json::from_value)
            .transpose()?
            .unwrap_or_default();
        let log = log.resolve(home)?;
        Ok(
            (cfg!(unix) && log.file_level != super::log_settings::Level::Silent)
                .then(|| home.join(log.file_path)),
        )
    }

    pub fn read(home: &Path) -> Result<Self> {
        Self::read_with_revision(home, None).map(|(config, _)| config)
    }

    fn read_with_revision(
        home: &Path,
        password: Option<super::password::Verifier>,
    ) -> Result<(Self, super::password::FileRevision)> {
        let file = home.join("config.json");
        if !file.try_exists()? {
            return Ok((
                Self {
                    launch_password: password,
                    ..Self::default()
                },
                None,
            ));
        }
        let config = Self::parse(&fs::read(&file)?, password)?;
        if config.launch_password.is_some() {
            return Ok((config, None));
        }
        let revision = config
            .password()?
            .as_deref()
            .map(|s| super::password::revision(s));
        Ok((config, revision))
    }

    fn parse(bytes: &[u8], password: Option<super::password::Verifier>) -> Result<Self> {
        let mut config: Self =
            serde_json::from_slice(bytes).context("invalid Pilsner config.json")?;
        config.launch_password = password;
        let _: std::net::SocketAddr = config.listen.parse()?;
        config.log.validate()?;
        super::child_delegation::validate(&config.child_delegations)?;
        config.web_ui.validate()?;
        if let Some(proxies) = &config.trusted_proxies {
            proxies.validate()?;
        }
        ensure!(
            !config.mobile_push_delivery || cfg!(unix),
            "mobilePushDelivery requires a Unix host"
        );
        if let Some(hostnames) = &config.hostnames {
            hostnames.validate()?;
        }
        super::profiles::validate(&config.agent_profiles)?;
        config.metadata_generation.validate()?;
        validate_terminal_profiles(config.terminal_profiles.as_deref().unwrap_or_default())?;
        if let Some(command) = &config.voice {
            command.validate()?;
        }
        config.features.validate()?;
        if let Some(command) = &config.dictation {
            command.validate().context("invalid dictation command")?;
        }
        ensure!(
            !config.dictation_partials || config.dictation.is_some(),
            "dictationPartials requires a dictation command"
        );
        ensure!(
            !config.voice_input || config.speech_commands_configured(),
            "voiceInput requires both voice and dictation commands"
        );
        for (id, provider) in &config.providers {
            if let Some(tools) = &provider.tools {
                tools
                    .validate()
                    .with_context(|| format!("invalid tools for provider {id}"))?;
            }
            if let Some(command) = &provider.update_command {
                command.validate()?;
            }
            provider
                .validate_agent_mode_transitions()
                .with_context(|| InvalidModeTransitions(id.clone()))?;
        }
        ensure!(
            config.password_file.is_none() || config.password_verifier.is_none(),
            "configure only one password source"
        );
        if config.allow_remote {
            ensure!(
                config.password_configured(),
                "configure a password for remote access"
            );
        }
        Ok(config)
    }
    pub(crate) fn password_configured(&self) -> bool {
        self.password_file.is_some() || self.effective_verifier().is_some()
    }
    pub(crate) fn effective_verifier(&self) -> Option<&super::password::Verifier> {
        self.launch_password
            .as_ref()
            .or(self.password_verifier.as_ref())
    }
    pub(crate) fn password(&self) -> Result<Option<zeroize::Zeroizing<String>>> {
        if let Some(path) = &self.password_file {
            ensure!(path.is_absolute(), "passwordFile must be absolute");
            let mut s = zeroize::Zeroizing::new(fs::read_to_string(path)?);
            let len = s.trim_end().len();
            s.truncate(len);
            ensure!(
                s.len() >= 12 && s.len() <= 256,
                "passwordFile must contain 12 to 256 bytes"
            );
            return Ok(Some(s));
        }
        Ok(None)
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Endpoint {
    pub listen: String,
    pub pid: u32,
    pub server_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log_path: Option<PathBuf>,
}
pub fn read_endpoint(home: &Path) -> Result<Endpoint> {
    Ok(serde_json::from_slice(
        &fs::read(home.join("runtime/endpoint.json"))
            .context("daemon is not running; use pilsner daemon start")?,
    )?)
}

pub fn init_home(home: &Path) -> Result<()> {
    ensure!(
        home.is_absolute() && home.parent().is_some(),
        "choose a dedicated, absolute Pilsner home"
    );
    ensure!(
        !home.ends_with(".paseo"),
        "Paseo's data directory cannot be a Pilsner home"
    );
    for child in [
        "",
        "data",
        "runtime",
        "identities",
        "worktrees",
        "logs",
        "backups",
        "cache",
        "models",
    ] {
        let dir = home.join(child);
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&dir)?;
        let meta = dir.symlink_metadata()?;
        ensure!(meta.is_dir(), "home components must be directories");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            ensure!(
                meta.permissions().mode() & 0o077 == 0,
                "{} must be private (0700)",
                dir.display()
            );
        }
    }
    Ok(())
}
// Only for the current process's endpoint and rotating token. Neither can
// be used after a reboot. Durable credentials need a separate synced writer.
fn publish_runtime_file(path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = path.with_extension(Uuid::new_v4().simple().to_string());
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(&tmp)?;
    let result = (|| {
        f.write_all(bytes)?;
        drop(f);
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    Ok(result?)
}
pub(crate) fn local_token(runtime: &Path) -> Result<String> {
    let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    publish_runtime_file(&runtime.join("local-credential"), token.as_bytes())?;
    Ok(token)
}
pub(crate) fn publish(runtime: &Path, ep: &Endpoint) -> Result<()> {
    publish_runtime_file(
        &runtime.join("endpoint.json"),
        &serde_json::to_vec_pretty(ep)?,
    )
}

// Replace configuration and its derived catalog together on reload.
pub(crate) struct Settings {
    pub(super) config: Config,
    pub(super) file_revision: super::password::FileRevision,
    pub(super) launch_revision: Arc<()>,
    pub tunnels: pilsner_tunnels::TunnelManager,
    pub catalog: Catalog,
    pub forge: pilsner_forge::ForgeBridge,
    pub(super) forge_revision: String,
}
impl std::ops::Deref for Settings {
    type Target = Config;
    fn deref(&self) -> &Config {
        &self.config
    }
}
impl Settings {
    pub(super) fn for_launch(
        home: &Path,
        password: Option<super::password::Verifier>,
    ) -> Result<Self> {
        let settings = Self::read(home, password)?;
        if let Some(url) = &settings.relay_url {
            pilsner_host_links::RelayEndpoint::parse(url)?;
        }
        Ok(settings)
    }

    pub fn read(home: &Path, password: Option<super::password::Verifier>) -> Result<Self> {
        let (mut config, file_revision) = Config::read_with_revision(home, password)?;
        config.default_speech_models_dir = Some(home.join("models/local-speech"));
        if !config.speech_enabled {
            config.voice = None;
            config.dictation = None;
            config.dictation_partials = false;
            config.voice_input = false;
        }
        let catalog = config.catalog()?;
        let forge = pilsner_forge::ForgeBridge::new(config.forge.clone())?;
        let tunnels = pilsner_tunnels::TunnelManager::load(home)?;
        Ok(Self {
            config,
            file_revision,
            launch_revision: Arc::new(()),
            catalog,
            forge,
            forge_revision: pilsner_domain::id("forge"),
            tunnels,
        })
    }
}

impl Config {
    pub(crate) fn catalog(&self) -> Result<Catalog> {
        let mut profiles = BTreeMap::new();
        for (id, item) in &self.providers {
            item.validate_model_preferences()?;
            let adapter = item.adapter.as_deref().unwrap_or(id);
            let (native, command, args) = match adapter {
                "antigravity" => (Adapter::Acp, "agy", vec!["acp"]),
                "copilot" => (Adapter::Acp, "copilot", vec!["--acp"]),
                "fx" | "hoplite" | "goose" | "hermes" => (Adapter::Acp, adapter, vec!["acp"]),
                "muse" => (Adapter::Muse, "muse", vec![]),
                "claude-code" => (Adapter::Claude, "claude", vec![]),
                _ => (
                    serde_json::from_value(serde_json::json!(adapter))
                        .with_context(|| format!("invalid adapter for provider {id}"))?,
                    adapter,
                    vec![],
                ),
            };
            ensure!(
                item.command.is_some() || adapter != "acp",
                "configure a command for {id}"
            );
            let mut profile = Profile::new(
                native,
                item.command.clone().unwrap_or_else(|| command.into()),
            );
            profile.acp_dialect = pilsner_providers::AcpDialect::for_adapter(adapter);
            profile.args = if item.args.is_empty() {
                args.into_iter().map(str::to_owned).collect()
            } else {
                item.args.clone()
            };
            profile.enabled = !item.disabled;
            profile.env.clone_from(&item.env);
            if let Some(options) = &item.acp_boolean_options {
                ensure!(
                    native == Adapter::Acp,
                    "acpBooleanOptions requires an ACP provider"
                );
                profile.acp_boolean_options.clone_from(options);
            }
            profile.label.clone_from(&item.label);
            profile.description.clone_from(&item.description);
            profile.models = item.catalog_models();
            profile.modes.clone_from(&item.modes);
            profile.default_model.clone_from(&item.default_model);
            profile.default_mode_id.clone_from(&item.default_mode_id);
            profile.probe = item.probe;
            profile.probe_args.clone_from(&item.probe_args);
            profiles.insert(id.clone(), profile);
        }
        Catalog::new(CatalogConfig {
            profiles,
            ..Default::default()
        })
    }
}

/// Validate a proposed document without starting providers, opening the database, or contacting a relay.
#[cfg(unix)]
pub(crate) fn validate_edit(bytes: &[u8]) -> Result<()> {
    let config = Config::parse(bytes, None)?;
    let listen: std::net::SocketAddr = config.listen.parse()?;
    ensure!(
        listen.ip().is_loopback() || config.allow_remote,
        "remote bind requires allowRemote"
    );
    if let Some(url) = &config.relay_url {
        pilsner_host_links::RelayEndpoint::parse(url)?;
    }
    if let Some(path) = &config.password_file {
        super::config_home::validate_password_file(path)?;
    }
    config.catalog()?;
    pilsner_forge::ForgeBridge::new(config.forge)?;
    Ok(())
}
