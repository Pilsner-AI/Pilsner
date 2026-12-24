use anyhow::{Context, Result, ensure};
use pilsner_providers::{AcpDialect, Provider};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::PathBuf, time::Duration};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Adapter {
    Codex,
    Claude,
    Acp,
    Pi,
    Omp,
    Muse,
    Opencode,
    Mock,
}

impl From<Adapter> for Provider {
    fn from(value: Adapter) -> Self {
        match value {
            Adapter::Codex => Self::Codex,
            Adapter::Claude => Self::Claude,
            Adapter::Acp => Self::Acp,
            Adapter::Pi => Self::Pi,
            Adapter::Omp => Self::Omp,
            Adapter::Muse => Self::Muse,
            Adapter::Opencode => Self::OpenCode,
            Adapter::Mock => Self::Mock,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelConfig {
    pub id: String,
    pub label: Option<String>,
    pub description: Option<String>,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub is_default: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModeConfig {
    pub id: String,
    pub label: String,
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
}

/// Owner-controlled command and arguments. Treat this configuration as executable code.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Profile {
    pub adapter: Adapter,
    #[serde(skip)]
    pub acp_dialect: AcpDialect,
    pub command: PathBuf,
    pub label: Option<String>,
    pub description: Option<String>,
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Custom providers must explicitly enable subprocess discovery.
    #[serde(default)]
    pub probe: bool,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub probe_args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Owner-set native ACP options; never exposed as per-agent controls.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub acp_boolean_options: BTreeMap<String, bool>,
    #[serde(default)]
    pub models: Vec<ModelConfig>,
    #[serde(default)]
    pub modes: Vec<ModeConfig>,
    pub default_model: Option<String>,
    pub default_mode_id: Option<String>,
}

impl Profile {
    pub fn new(adapter: Adapter, command: impl Into<PathBuf>) -> Self {
        Self {
            adapter,
            acp_dialect: AcpDialect::Standard,
            command: command.into(),
            label: None,
            description: None,
            enabled: true,
            probe: false,
            args: Vec::new(),
            probe_args: Vec::new(),
            env: BTreeMap::new(),
            acp_boolean_options: BTreeMap::new(),
            models: Vec::new(),
            modes: Vec::new(),
            default_model: None,
            default_mode_id: None,
        }
    }

    pub(crate) fn validate(&self) -> Result<()> {
        ensure!(
            !self.command.as_os_str().is_empty(),
            "provider command is empty"
        );
        validate_args(&self.args)?;
        validate_args(&self.probe_args)?;
        ensure!(
            self.acp_dialect == AcpDialect::Standard || self.adapter == Adapter::Acp,
            "ACP dialect requires an ACP profile"
        );
        ensure!(
            self.acp_boolean_options.is_empty() || self.adapter == Adapter::Acp,
            "acpBooleanOptions requires an ACP provider"
        );
        ensure!(
            self.acp_boolean_options.len() <= 16
                && self.acp_boolean_options.keys().all(|key| {
                    !key.is_empty()
                        && key.len() <= 512
                        && key.trim() == key
                        && !key.chars().any(char::is_control)
                }),
            "invalid acpBooleanOptions"
        );
        ensure!(
            self.env.len() <= 100
                && self.env.iter().all(|(key, val)| {
                    !key.is_empty()
                        && key.len() <= 128
                        && !key.contains(['=', '\0'])
                        && val.len() <= 16 * 1024
                        && !val.contains('\0')
                }),
            "invalid provider environment"
        );
        ensure!(
            self.models.len() <= 256 && self.modes.len() <= 64,
            "provider catalog exceeds profile limits"
        );
        let mut models = std::collections::HashSet::new();
        for model in &self.models {
            validate_value(&model.id, "model id")?;
            ensure!(models.insert(&model.id), "duplicate configured model");
            ensure!(
                model.aliases.len() <= 32,
                "too many configured model aliases"
            );
            for alias in &model.aliases {
                validate_value(alias, "model alias")?;
            }
        }
        let mut modes = std::collections::HashSet::new();
        for mode in &self.modes {
            validate_value(&mode.id, "mode id")?;
            if let Some(icon) = &mode.icon {
                ensure!(
                    (1..=64).contains(&icon.len())
                        && icon.as_bytes()[0].is_ascii_alphabetic()
                        && icon.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')),
                    "invalid mode icon"
                );
            }
            ensure!(
                self.adapter != Adapter::Muse || crate::valid_muse_mode(&mode.id),
                "unsupported Muse approval mode"
            );
            ensure!(modes.insert(&mode.id), "duplicate configured mode");
            validate_args(&mode.args)?;
        }
        if let Some(id) = &self.default_model {
            validate_value(id, "default model")?;
        }
        if let Some(id) = &self.default_mode_id {
            validate_value(id, "default mode")?;
            ensure!(
                self.adapter != Adapter::Muse || crate::valid_muse_mode(id),
                "unsupported Muse approval mode"
            );
        }
        Ok(())
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CatalogConfig {
    #[serde(default)]
    pub profiles: BTreeMap<String, Profile>,
    #[serde(default)]
    pub disabled_builtins: Vec<String>,
}

#[derive(Clone, Default)]
pub struct LaunchOptions {
    pub model: Option<String>,
    pub mode_id: Option<String>,
    pub session_id: Option<String>,
    pub timeout: Option<Duration>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AcpTemplate {
    pub id: String,
    pub title: String,
    pub command: Vec<String>,
}

impl AcpTemplate {
    /// Build an explicit ACP profile. It will not run during discovery unless
    /// the owner sets `probe = true`.
    pub fn profile(&self) -> Result<Profile> {
        let (command, args) = self.command.split_first().context("empty ACP template")?;
        let mut profile = Profile::new(Adapter::Acp, command);
        profile.acp_dialect = AcpDialect::for_adapter(&self.id);
        profile.label = Some(self.title.clone());
        profile.args = args.to_vec();
        Ok(profile)
    }
}

pub fn acp_templates() -> Vec<AcpTemplate> {
    serde_json::from_str(include_str!("acp-templates.json")).expect("pinned ACP template table")
}

fn yes() -> bool {
    true
}

pub(crate) fn validate_value(value: &str, name: &str) -> Result<()> {
    ensure!(
        !value.trim().is_empty() && value.len() <= 512 && !value.contains('\0'),
        "invalid {name}"
    );
    Ok(())
}

fn validate_args(args: &[String]) -> Result<()> {
    ensure!(
        args.len() <= 128 && args.iter().all(|s| s.len() <= 8192 && !s.contains('\0')),
        "invalid provider arguments"
    );
    Ok(())
}
