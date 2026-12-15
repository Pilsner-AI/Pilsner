//! Discover and validate workspace automation files without executing them.

use anyhow::{Context, Result, bail, ensure};
use cap_std::fs::Dir;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, io::ErrorKind, path::Path};

const MAX_BYTES: usize = 256 * 1024;
const MAX_COMMAND_BYTES: usize = 8192;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum ConfigFile {
    #[serde(rename = "pilsner.json")]
    Pilsner,
    #[serde(rename = "paseo.json")]
    Paseo,
}

impl ConfigFile {
    pub const fn filename(self) -> &'static str {
        match self {
            Self::Pilsner => "pilsner.json",
            Self::Paseo => "paseo.json",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigReport {
    pub selected: Option<ConfigFile>,
    pub conflict: bool,
    pub status: ConfigStatus,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfigStatus {
    Absent,
    Valid(WorkspaceConfig),
    Invalid { message: String },
}

/// Supplied by the host from its trust policy. Configuration cannot opt itself in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutomationTrust {
    Untrusted,
    Trusted,
}

impl ConfigReport {
    pub fn config(&self) -> Result<Option<&WorkspaceConfig>> {
        match &self.status {
            ConfigStatus::Absent => Ok(None),
            ConfigStatus::Valid(config) => Ok(Some(config)),
            ConfigStatus::Invalid { message } => bail!("{message}"),
        }
    }

    pub fn automation(&self, trust: AutomationTrust) -> Result<Option<&WorkspaceConfig>> {
        ensure!(
            trust == AutomationTrust::Trusted,
            "Workspace automation requires a trusted source"
        );
        self.config()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkspaceConfig {
    pub setup: Vec<String>,
    pub teardown: Vec<String>,
    pub scripts: BTreeMap<String, ScriptConfig>,
    pub terminals: Vec<TerminalPreset>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ScriptKind {
    #[default]
    Script,
    Service,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct ScriptConfig {
    #[serde(rename = "type", default)]
    pub kind: ScriptKind,
    pub command: String,
    pub port: Option<u16>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct TerminalPreset {
    pub name: Option<String>,
    pub command: String,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Commands {
    Single(String),
    Multiple(Vec<String>),
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct RawWorktree {
    setup: Option<Commands>,
    teardown: Option<Commands>,
    terminals: Vec<TerminalPreset>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct RawConfig {
    worktree: RawWorktree,
    scripts: BTreeMap<String, ScriptConfig>,
}

/// Inspect only the explicitly supplied workspace directory. The host owns path authorization.
pub async fn read(root: &Path) -> Result<ConfigReport> {
    let root = root.to_owned();
    tokio::task::spawn_blocking(move || detect(&crate::files::open_dir(&root)?)).await?
}

fn detect(dir: &Dir) -> Result<ConfigReport> {
    let exists = |file: ConfigFile| match dir.symlink_metadata(file.filename()) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    };
    let pilsner = exists(ConfigFile::Pilsner)?;
    let paseo = exists(ConfigFile::Paseo)?;
    let selected = if pilsner {
        Some(ConfigFile::Pilsner)
    } else if paseo {
        Some(ConfigFile::Paseo)
    } else {
        None
    };
    let status = match selected {
        None => ConfigStatus::Absent,
        Some(file) => match load(dir, file) {
            Ok(config) => ConfigStatus::Valid(config),
            Err(error) => ConfigStatus::Invalid {
                message: format!("{}: {error:#}", file.filename()),
            },
        },
    };
    Ok(ConfigReport {
        selected,
        conflict: pilsner && paseo,
        status,
    })
}

fn load(dir: &Dir, file: ConfigFile) -> Result<WorkspaceConfig> {
    ensure!(
        dir.symlink_metadata(file.filename())?.is_file(),
        "Configuration must be a regular file"
    );
    let text = crate::files::bounded_text(dir, file.filename(), MAX_BYTES)
        .context("Cannot read configuration")?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    ensure!(
        text.trim_start().starts_with('{'),
        "Configuration must be a JSON object"
    );
    let raw: RawConfig = serde_json::from_str(text).map_err(|error| {
        let kind = match error.classify() {
            serde_json::error::Category::Data => "Invalid configuration field or value",
            _ => "Malformed JSON",
        };
        anyhow::anyhow!("{kind} at line {}, column {}", error.line(), error.column())
    })?;
    let mut scripts = raw.scripts;
    ensure!(scripts.len() <= 128, "At most 128 scripts are supported");
    for (name, entry) in &mut scripts {
        validate_name(name).context("Invalid script name")?;
        entry.command = entry.command.trim().to_owned();
        validate_command(&entry.command).context("Invalid script command")?;
        ensure!(
            entry.port.is_none_or(|port| port > 0)
                && (entry.kind == ScriptKind::Service || entry.port.is_none()),
            "Only services may declare a port from 1 to 65535"
        );
    }
    let mut terminals = raw.worktree.terminals;
    ensure!(
        terminals.len() <= 32,
        "At most 32 terminal presets are supported"
    );
    for preset in &mut terminals {
        preset.name = preset.name.take().and_then(|name| {
            let name = name.trim();
            (!name.is_empty()).then(|| name.to_owned())
        });
        if let Some(name) = &preset.name {
            validate_name(name).context("Invalid terminal preset name")?;
        }
        preset.command = preset.command.trim().to_owned();
        validate_command(&preset.command).context("Invalid terminal preset command")?;
    }
    Ok(WorkspaceConfig {
        setup: parse_commands(raw.worktree.setup).context("Invalid worktree setup")?,
        teardown: parse_commands(raw.worktree.teardown).context("Invalid worktree teardown")?,
        scripts,
        terminals,
    })
}

fn parse_commands(commands: Option<Commands>) -> Result<Vec<String>> {
    let mut commands = match commands {
        None => Vec::new(),
        Some(Commands::Single(command)) => vec![command],
        Some(Commands::Multiple(commands)) => commands,
    };
    ensure!(commands.len() <= 16, "At most 16 commands are supported");
    commands.retain(|command| !command.trim().is_empty());
    for command in &commands {
        validate_command(command)?;
    }
    Ok(commands)
}

fn validate_name(name: &str) -> Result<()> {
    ensure!(
        !name.trim().is_empty() && name.len() <= 128 && !name.chars().any(char::is_control),
        "Names must contain 1 to 128 bytes without control characters"
    );
    Ok(())
}

fn validate_command(command: &str) -> Result<()> {
    ensure!(
        !command.is_empty() && command.len() <= MAX_COMMAND_BYTES && !command.contains('\0'),
        "Commands must contain 1 to {MAX_COMMAND_BYTES} bytes without NUL"
    );
    Ok(())
}
