//! Typed provider profiles and budgeted native catalog discovery.
mod commands;
pub mod compact;
mod config;
mod probe;

use anyhow::{Context, Result, ensure};
use chrono::Utc;
pub use commands::{SlashCommand, SlashCommandKind};
pub use config::{
    AcpTemplate, Adapter, CatalogConfig, LaunchOptions, ModeConfig, ModelConfig, Profile,
    acp_templates,
};
use futures_util::{StreamExt, stream};
use pilsner_providers::{AcpDialect, LaunchRequest, resolve_command};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    ffi::OsString,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const MAX_PROFILES: usize = 48;
const MAX_CACHE: usize = 192;

#[derive(Clone)]
pub struct DiscoveryContext {
    pub cwd: PathBuf,
    /// The caller has authorized this working directory as a known workspace.
    pub workspace_scoped: bool,
    pub search_path: OsString,
    /// The only inherited environment for probe processes. Profile values
    /// override these values. The caller selects any provider credentials.
    pub env: BTreeMap<String, String>,
    pub timeout: Duration,
    pub max_age: Duration,
}

impl DiscoveryContext {
    pub fn new(cwd: impl Into<PathBuf>, search_path: impl Into<OsString>) -> Self {
        Self {
            cwd: cwd.into(),
            workspace_scoped: false,
            search_path: search_path.into(),
            env: BTreeMap::new(),
            timeout: Duration::from_secs(5),
            max_age: Duration::from_secs(60),
        }
    }
}

const WORKSPACE_REQUIRED: &str = "Hoplite discovery requires a known workspace";

fn scope_allows(profile: &Profile, context: &DiscoveryContext) -> bool {
    profile.acp_dialect != AcpDialect::Hoplite || context.workspace_scoped
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThinkingOption {
    pub id: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Model {
    #[serde(skip)]
    controls: CodexControls,
    pub provider: String,
    pub id: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    pub is_default: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_window_max_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub thinking_options: Vec<ThinkingOption>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_thinking_option_id: Option<String>,
}

impl Model {
    pub fn native_controls(&self) -> &CodexControls {
        &self.controls
    }

    fn basic(provider: &str, id: &str, label: &str) -> Self {
        Self {
            controls: Default::default(),
            provider: provider.into(),
            id: id.into(),
            label: label.into(),
            description: None,
            aliases: Vec::new(),
            is_default: false,
            context_window_max_tokens: None,
            thinking_options: Vec::new(),
            default_thinking_option_id: None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Mode {
    pub id: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Ready,
    Loading,
    Error,
    Unavailable,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub provider: String,
    pub status: Status,
    pub enabled: bool,
    pub source: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub models: Vec<Model>,
    pub modes: Vec<Mode>,
    pub default_mode_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fetched_at: Option<String>,
}

impl Entry {
    pub fn requires_workspace(&self) -> bool {
        self.status == Status::Unavailable && self.error.as_deref() == Some(WORKSPACE_REQUIRED)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderSnapshot {
    pub cwd: PathBuf,
    pub request_id: String,
    pub generated_at: String,
    pub entries: Vec<Entry>,
}

impl ProviderSnapshot {
    pub fn message(&self) -> Value {
        json!({"type":"get_providers_snapshot_response","payload":self})
    }
}

#[derive(Default, Clone)]
pub(crate) struct Discovered {
    pub(crate) models: Vec<Model>,
    pub(crate) modes: Vec<Mode>,
    pub(crate) default_mode: Option<String>,
}

#[derive(Clone)]
struct Cached {
    attempted: Instant,
    executable: ExecutableStamp,
    success: Option<(Discovered, String)>,
    error: Option<String>,
}

#[derive(Clone, PartialEq, Eq)]
struct ExecutableStamp {
    path: PathBuf,
    len: u64,
    modified: Option<std::time::SystemTime>,
    #[cfg(unix)]
    inode: (u64, u64),
}

impl ExecutableStamp {
    fn read(path: PathBuf) -> Option<Self> {
        let metadata = std::fs::metadata(&path).ok()?;
        Some(Self {
            path,
            len: metadata.len(),
            modified: metadata.modified().ok(),
            #[cfg(unix)]
            inode: {
                use std::os::unix::fs::MetadataExt;
                (metadata.dev(), metadata.ino())
            },
        })
    }
}

type Cache = HashMap<(String, [u8; 32]), Cached>;
struct Configured {
    profile: Profile,
    builtin: bool,
}

#[derive(Clone)]
pub struct Catalog {
    profiles: Arc<BTreeMap<String, Configured>>,
    cache: Arc<Mutex<Cache>>,
    refresh_gate: Arc<tokio::sync::Mutex<()>>,
    command_cache: Arc<commands::CommandCache>,
}

#[derive(Clone, Debug, Default)]
pub struct CodexControls {
    pub plan: bool,
    pub tiers: Vec<ServiceTier>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ServiceTier {
    pub id: String,
    pub name: String,
    pub description: String,
}

fn configured_model<'a>(profile: &'a Profile, id: &'a str) -> &'a str {
    profile
        .models
        .iter()
        .find(|model| model.aliases.iter().any(|alias| alias == id))
        .map_or(id, |model| model.id.as_str())
}

impl Catalog {
    /// Check the configured and discovered entries without probing or doing I/O.
    /// Requiring the launch-time resolution as well as the advertised ID keeps
    /// aliases from silently moving a pinned turn to another model.
    pub fn permits_pinned_codex_model(
        &self,
        context: &DiscoveryContext,
        configured: &str,
        pinned: &str,
    ) -> bool {
        if !self.is_codex("codex") {
            return false;
        }
        let profile = &self.profiles["codex"].profile;
        if configured_model(profile, configured) != pinned {
            return false;
        }
        let cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        let cached = cache.get(&("codex".to_owned(), fingerprint(context)));
        if cached.is_some_and(|entry| entry.error.is_some()) {
            return false;
        }
        let configured_models = profile.models.iter().map(|item| (&item.id, &item.aliases));
        let discovered = cached
            .and_then(|entry| entry.success.as_ref())
            .into_iter()
            .flat_map(|(catalog, _)| &catalog.models)
            .map(|item| (&item.id, &item.aliases));
        let mut found = false;
        for (id, aliases) in configured_models.chain(discovered) {
            if id == pinned {
                found = true;
            } else if id == configured
                || aliases
                    .iter()
                    .any(|alias| alias == pinned || alias == configured)
            {
                return false;
            }
        }
        found
    }

    pub fn enabled_adapter(&self, provider: &str) -> Option<Adapter> {
        self.profiles
            .get(provider)
            .filter(|entry| entry.profile.enabled)
            .map(|entry| entry.profile.adapter)
    }

    pub fn enabled(&self, provider: &str) -> bool {
        self.enabled_adapter(provider).is_some()
    }

    /// Directory filtering must not launch a provider or probe its executable.
    pub fn enabled_ids(&self) -> Vec<String> {
        self.profiles
            .iter()
            .filter(|(_, entry)| entry.profile.enabled)
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// Inspect the configured executable without launching a provider or changing its catalog.
    /// Installation and enablement are independent: a disabled provider may still be installed.
    pub fn installed(&self, provider: &str, context: &DiscoveryContext) -> Result<bool> {
        let entry = self.profiles.get(provider).context("unknown provider ID")?;
        Ok(entry.profile.adapter == Adapter::Mock
            || resolved_for_probe(&entry.profile, context).is_some())
    }

    pub fn is_codex(&self, provider: &str) -> bool {
        self.enabled_adapter(provider) == Some(Adapter::Codex)
    }

    pub fn cached_controls(
        &self,
        provider: &str,
        context: &DiscoveryContext,
        model: Option<&str>,
    ) -> CodexControls {
        if !self.is_codex(provider) {
            return CodexControls::default();
        }
        let profile = &self.profiles[provider].profile;
        let model = model
            .or(profile.default_model.as_deref())
            .map(|id| configured_model(profile, id));
        let key = (provider.to_owned(), fingerprint(context));
        let cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        let Some((catalog, _)) = cache.get(&key).and_then(|v| v.success.as_ref()) else {
            return CodexControls::default();
        };
        let selected = match model {
            Some(id) => catalog
                .models
                .iter()
                .find(|m| m.id == id || m.aliases.iter().any(|a| a == id)),
            None => catalog
                .models
                .iter()
                .find(|m| m.is_default)
                .or_else(|| catalog.models.first()),
        };
        selected.map(|m| m.controls.clone()).unwrap_or_default()
    }

    pub fn new(config: CatalogConfig) -> Result<Self> {
        let mut profiles = builtins();
        ensure!(
            config.profiles.len() <= MAX_PROFILES && config.disabled_builtins.len() <= MAX_PROFILES,
            "too many provider profiles"
        );
        for (id, profile) in config.profiles {
            ensure!(
                !id.is_empty()
                    && id.len() <= 96
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)),
                "invalid provider profile ID"
            );
            profile
                .validate()
                .with_context(|| format!("invalid profile {id}"))?;
            profiles.insert(
                id,
                Configured {
                    profile,
                    builtin: false,
                },
            );
        }
        for id in config.disabled_builtins {
            let entry = profiles
                .get_mut(&id)
                .with_context(|| format!("unknown disabled provider {id}"))?;
            ensure!(entry.builtin, "disable custom profiles with enabled=false");
            entry.profile.enabled = false;
        }
        Ok(Self {
            profiles: Arc::new(profiles),
            cache: Default::default(),
            refresh_gate: Default::default(),
            command_cache: Default::default(),
        })
    }

    /// Used by agent directories and live updates. Never stat or launch an
    /// executable while projecting a conversation.
    pub fn cached_modes(&self, provider: &str, context: &DiscoveryContext) -> Vec<Mode> {
        let Some(entry) = self
            .profiles
            .get(provider)
            .filter(|entry| entry.profile.enabled)
        else {
            return Vec::new();
        };
        let key = (provider.to_owned(), fingerprint(context));
        let mut modes = self
            .cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .and_then(|item| item.success.as_ref())
            .map(|(found, _)| found.modes.clone())
            .unwrap_or_default();
        merge_modes(&entry.profile, &mut modes);
        modes
    }

    /// Does not run any executable. An unseen discoverable catalog is Loading.
    pub fn snapshot(
        &self,
        context: &DiscoveryContext,
        request_id: impl Into<String>,
    ) -> ProviderSnapshot {
        let fingerprint = fingerprint(context);
        let cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        let entries = self
            .profiles
            .iter()
            .map(|(id, entry)| {
                let cached = cache.get(&(id.clone(), fingerprint));
                self.entry(id, entry, cached, context)
            })
            .collect();
        ProviderSnapshot {
            cwd: context.cwd.clone(),
            request_id: request_id.into(),
            generated_at: timestamp(),
            entries,
        }
    }

    /// Refresh all enabled probes under one deadline and at most four children
    /// in flight. The same context uses a cached result until max_age elapses.
    pub async fn refresh(
        &self,
        context: &DiscoveryContext,
        request_id: impl Into<String>,
    ) -> ProviderSnapshot {
        self.refresh_selected(context, request_id, None).await
    }

    /// Only launch probes selected by the caller, never another profile as a side effect.
    pub async fn refresh_selected(
        &self,
        context: &DiscoveryContext,
        request_id: impl Into<String>,
        profiles: Option<&[String]>,
    ) -> ProviderSnapshot {
        let request_id = request_id.into();
        let budget = context.timeout.min(Duration::from_secs(30));
        let deadline = tokio::time::Instant::now() + budget;
        let Ok(_gate) = tokio::time::timeout_at(deadline, self.refresh_gate.lock()).await else {
            return self.snapshot(context, request_id);
        };
        let fingerprint = fingerprint(context);
        let desired: Vec<_> = {
            let cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            self.profiles
                .iter()
                .filter_map(|(id, entry)| {
                    let p = &entry.profile;
                    if profiles.is_some_and(|ids| !ids.contains(id))
                        || !p.enabled
                        || !p.probe
                        || !scope_allows(p, context)
                        || matches!(p.adapter, Adapter::Claude | Adapter::Mock)
                    {
                        return None;
                    }
                    let executable = ExecutableStamp::read(resolved_for_probe(p, context)?)?;
                    if cache.get(&(id.clone(), fingerprint)).is_some_and(|c| {
                        c.executable == executable && c.attempted.elapsed() < context.max_age
                    }) {
                        return None;
                    }
                    Some((id.clone(), entry.profile.clone(), executable))
                })
                .collect()
        };
        let mut jobs = stream::iter(desired)
            .map(|(id, profile, executable)| {
                let context = context.clone();
                async move {
                    let result = if deadline <= tokio::time::Instant::now() {
                        Err("Provider refresh budget exhausted".to_owned())
                    } else {
                        match tokio::time::timeout_at(
                            deadline,
                            probe::run(&id, &profile, &executable.path, &context, deadline),
                        )
                        .await
                        {
                            Ok(Ok(found)) => Ok(found),
                            Ok(Err(err)) => Err(err.to_string()),
                            Err(_) => Err(format!(
                                "Timed out refreshing {} after {}ms",
                                profile.label.as_deref().unwrap_or(&id),
                                budget.as_millis()
                            )),
                        }
                    };
                    (id, executable, result)
                }
            })
            .buffer_unordered(4);
        while let Some((id, executable, result)) = jobs.next().await {
            let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            let key = (id.clone(), fingerprint);
            if !cache.contains_key(&key)
                && cache.len() >= MAX_CACHE
                && let Some(old) = cache
                    .iter()
                    .min_by_key(|(_, v)| v.attempted)
                    .map(|(k, _)| k.clone())
            {
                cache.remove(&old);
            }
            let entry = cache.entry(key).or_insert_with(|| Cached {
                attempted: Instant::now(),
                executable: executable.clone(),
                success: None,
                error: None,
            });
            entry.attempted = Instant::now();
            entry.executable = executable;
            match result {
                Ok(result) => {
                    entry.success = Some((result, timestamp()));
                    entry.error = None;
                }
                Err(error) => entry.error = Some(error),
            }
        }
        self.snapshot(context, request_id)
    }

    pub fn launch(
        &self,
        provider_id: &str,
        cwd: impl Into<PathBuf>,
        prompt: impl Into<String>,
        options: &LaunchOptions,
    ) -> Result<LaunchRequest> {
        let profile = &self
            .profiles
            .get(provider_id)
            .context("unknown provider ID")?
            .profile;
        ensure!(profile.enabled, "provider is disabled");
        let mut request = LaunchRequest::new(profile.adapter.into(), cwd, prompt);
        request.acp_dialect = profile.acp_dialect;
        request.command = Some(profile.command.clone());
        request.args.clone_from(&profile.args);
        request.env.clone_from(&profile.env);
        request
            .acp_boolean_options
            .clone_from(&profile.acp_boolean_options);
        if profile.adapter == Adapter::Opencode {
            request.opencode_model_probe_args = Some(
                profile
                    .args
                    .iter()
                    .chain(&profile.probe_args)
                    .cloned()
                    .collect(),
            );
        }
        let model = options.model.as_ref().or(profile.default_model.as_ref());
        if let Some(id) = model {
            config::validate_value(id, "model ID")?;
            request.model = Some(configured_model(profile, id).to_owned());
            request.acp_allow_unadvertised_model = profile.adapter == Adapter::Acp
                && (profile.default_model.as_ref() == Some(id)
                    || profile
                        .models
                        .iter()
                        .any(|model| Some(&model.id) == request.model.as_ref()));
        }
        if let Some(mode) = options
            .mode_id
            .as_ref()
            .or(profile.default_mode_id.as_ref())
        {
            config::validate_value(mode, "mode ID")?;
            if profile.adapter == Adapter::Muse {
                ensure!(valid_muse_mode(mode), "unsupported Muse approval mode");
                request.muse_mode = Some(mode.clone());
            }
            if let Some(config) = profile.modes.iter().find(|m| m.id == *mode) {
                request.args.extend_from_slice(&config.args);
            } else if profile.adapter == Adapter::Acp {
                request.acp_mode = Some(mode.clone());
            } else if profile.adapter != Adapter::Muse {
                add_native_mode(profile.adapter, mode, &mut request.args)?;
            }
        }
        if let Some(id) = &options.session_id {
            config::validate_value(id, "session ID")?;
            request.session_id = Some(id.clone());
        }
        request.timeout = options.timeout;
        Ok(request)
    }

    fn entry(
        &self,
        id: &str,
        configured: &Configured,
        cached: Option<&Cached>,
        context: &DiscoveryContext,
    ) -> Entry {
        let profile = &configured.profile;
        // The mock adapter runs in the host and has no executable to resolve or probe.
        let resolved =
            profile.adapter == Adapter::Mock || resolved_for_probe(profile, context).is_some();
        let success = cached.and_then(|c| c.success.as_ref());
        let mut catalog = success.map(|(v, _)| v.clone()).unwrap_or_default();
        let probe = profile.probe && !matches!(profile.adapter, Adapter::Claude | Adapter::Mock);
        let status = match (resolved && profile.enabled, success, cached, probe) {
            (false, _, _, _) => Status::Unavailable,
            (true, Some(_), _, _) | (true, _, _, false) => Status::Ready,
            (true, None, Some(_), _) => Status::Error,
            _ => Status::Loading,
        };
        let mut error = cached.and_then(|c| c.error.clone());
        if profile.enabled && !resolved {
            error = Some("Provider executable not found".into());
        }
        let status = if profile.enabled && !scope_allows(profile, context) {
            error = Some(WORKSPACE_REQUIRED.into());
            Status::Unavailable
        } else {
            status
        };
        for model in &profile.models {
            if let Some(existing) = catalog.models.iter_mut().find(|m| m.id == model.id) {
                if let Some(label) = &model.label {
                    existing.label.clone_from(label);
                }
                if model.description.is_some() {
                    existing.description.clone_from(&model.description);
                }
                existing.aliases.clone_from(&model.aliases);
                existing.is_default |= model.is_default;
            } else {
                let mut new =
                    Model::basic(id, &model.id, model.label.as_deref().unwrap_or(&model.id));
                new.description.clone_from(&model.description);
                new.aliases.clone_from(&model.aliases);
                new.is_default = model.is_default;
                catalog.models.push(new);
            }
        }
        if profile.adapter == Adapter::Mock && profile.enabled {
            for fixture in pilsner_providers::MOCK_MODELS {
                let model = if let Some(model) = catalog
                    .models
                    .iter_mut()
                    .find(|model| model.id == fixture.id)
                {
                    model
                } else {
                    catalog
                        .models
                        .push(Model::basic(id, fixture.id, fixture.label));
                    catalog.models.last_mut().expect("added mock model")
                };
                for alias in fixture.aliases {
                    if !model.aliases.iter().any(|existing| existing == alias) {
                        model.aliases.push((*alias).into());
                    }
                }
                model.thinking_options = fixture
                    .thinking
                    .iter()
                    .map(|level| {
                        let mut label = level.to_string();
                        label[..1].make_ascii_uppercase();
                        ThinkingOption {
                            id: (*level).into(),
                            label,
                            description: None,
                        }
                    })
                    .collect();
                model.default_thinking_option_id =
                    fixture.thinking.first().map(|level| (*level).into());
            }
        }
        if let Some(default) = &profile.default_model {
            for model in &mut catalog.models {
                model.is_default = model.id == *default || model.aliases.contains(default);
            }
        }
        merge_modes(profile, &mut catalog.modes);
        Entry {
            provider: id.into(),
            status,
            enabled: profile.enabled,
            source: if configured.builtin {
                "builtin"
            } else {
                "custom"
            }
            .into(),
            label: profile.label.clone().unwrap_or_else(|| id.into()),
            description: profile.description.clone(),
            models: catalog.models,
            modes: catalog.modes,
            default_mode_id: profile
                .default_mode_id
                .clone()
                .or(catalog.default_mode)
                .or_else(|| (profile.adapter == Adapter::Muse).then(|| "onRequest".into())),
            error,
            fetched_at: success.map(|(_, at)| at.clone()),
        }
    }
}

fn timestamp() -> String {
    Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn fingerprint(context: &DiscoveryContext) -> [u8; 32] {
    fn field(hash: &mut Sha256, bytes: &[u8]) {
        hash.update(bytes.len().to_le_bytes());
        hash.update(bytes);
    }
    let mut hash = Sha256::new();
    field(&mut hash, &[u8::from(context.workspace_scoped)]);
    field(&mut hash, context.cwd.as_os_str().as_encoded_bytes());
    field(&mut hash, context.search_path.as_encoded_bytes());
    for (k, v) in &context.env {
        field(&mut hash, k.as_bytes());
        field(&mut hash, v.as_bytes());
    }
    hash.finalize().into()
}

fn builtins() -> BTreeMap<String, Configured> {
    let mut out = BTreeMap::new();
    for (id, label, adapter, probe) in [
        ("claude", "Claude", Adapter::Claude, false),
        ("codex", "Codex", Adapter::Codex, true),
        ("copilot", "Copilot", Adapter::Acp, false),
        ("opencode", "OpenCode", Adapter::Opencode, true),
        ("pi", "Pi", Adapter::Pi, true),
        ("omp", "Oh My Pi", Adapter::Omp, true),
    ] {
        let mut profile = Profile::new(adapter, id);
        profile.label = Some(label.into());
        profile.probe = probe;
        if id == "copilot" {
            profile.args.push("--acp".into());
        }
        if id == "omp" {
            profile.enabled = false;
        }
        out.insert(
            id.into(),
            Configured {
                profile,
                builtin: true,
            },
        );
    }
    out
}

fn merge_modes(profile: &Profile, modes: &mut Vec<Mode>) {
    if modes.is_empty() && (profile.modes.is_empty() || profile.adapter == Adapter::Muse) {
        *modes = native_modes(profile.adapter);
    }
    if !profile.modes.is_empty() {
        for mode in &profile.modes {
            if let Some(item) = modes.iter_mut().find(|m| m.id == mode.id) {
                item.label.clone_from(&mode.label);
                item.description.clone_from(&mode.description);
                item.icon.clone_from(&mode.icon);
            } else {
                modes.push(Mode {
                    id: mode.id.clone(),
                    label: mode.label.clone(),
                    description: mode.description.clone(),
                    icon: mode.icon.clone(),
                });
            }
        }
    }
}

const MUSE_MODES: &[(&str, &str)] = &[
    ("onRequest", "Default"),
    ("promptUnmatched", "Ask"),
    ("denyUnmatched", "Strict"),
];

fn valid_muse_mode(mode: &str) -> bool {
    MUSE_MODES.iter().any(|(id, _)| *id == mode)
}

fn native_modes(adapter: Adapter) -> Vec<Mode> {
    let pairs: &[(&str, &str)] = match adapter {
        Adapter::Muse => MUSE_MODES,
        Adapter::Claude => &[
            ("plan", "Plan Mode"),
            ("default", "Always Ask"),
            ("acceptEdits", "Accept File Edits"),
        ],
        Adapter::Omp => &[("write", "Write Approval"), ("ask", "Always Ask")],
        Adapter::Opencode => &[("build", "Build"), ("plan", "Plan")],
        _ => &[],
    };
    pairs
        .iter()
        .map(|(id, label)| Mode {
            id: (*id).into(),
            label: (*label).into(),
            description: None,
            icon: None,
        })
        .collect()
}

fn add_native_mode(adapter: Adapter, mode: &str, args: &mut Vec<String>) -> Result<()> {
    let (flag, value) = match (adapter, mode) {
        (Adapter::Claude, "plan" | "default" | "acceptEdits") => ("--permission-mode", mode),
        (Adapter::Opencode, "build" | "plan") => ("--agent", mode),
        (Adapter::Omp, "write") => ("--approval-mode", "write"),
        (Adapter::Omp, "ask") => ("--approval-mode", "always-ask"),
        _ => anyhow::bail!("mode {mode} requires configured arguments for this adapter"),
    };
    args.extend([flag.into(), value.into()]);
    Ok(())
}

/// Resolve one configured executable against the explicit discovery PATH.
fn resolved_for_probe(profile: &Profile, context: &DiscoveryContext) -> Option<PathBuf> {
    let path = profile
        .env
        .iter()
        .find(|(key, _)| {
            if cfg!(windows) {
                key.eq_ignore_ascii_case("PATH")
            } else {
                key.as_str() == "PATH"
            }
        })
        .map_or(context.search_path.as_os_str(), |(_, path)| {
            std::ffi::OsStr::new(path)
        });
    resolve_command(&profile.command, &context.cwd, path)
}
