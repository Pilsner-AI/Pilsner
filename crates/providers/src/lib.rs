//! Process-backed adapters for installed coding agent tools.
mod acp_dialects;
mod acp_selection;
mod acp_tools;
mod background_jobs;
mod task_inventory;
pub use acp_selection::{acp_model_selector, acp_thinking_selector};
pub mod claude_rewind;
mod claude_subagents;
mod claude_workflows;
mod codex_background;
mod codex_children;
mod codex_controls;
pub mod codex_goal;
pub use codex_controls::codex_server_version;
mod codex_instructions;
mod codex_rewind;
mod codex_schema;
mod images;
mod mcp_servers;
pub use mcp_servers::validate_mcp_servers;
mod mock_fixture;
mod mock_permissions;
pub use mock_fixture::{MOCK_MODELS, MockFixture};
mod muse;
mod muse_permission;
mod muse_questions;
pub use muse::MUSE_MSP_FINGERPRINT;
mod native_approval;
pub mod opencode;
mod opencode_managed;
pub use images::PromptImage;
mod permission;
pub mod pi_rewind;
mod process;
mod protocol;
mod thinking;
mod usage;
pub use usage::{PROVIDER_USAGE_EVENT, ProviderUsage, TokenUsage, UsageScope};

pub use codex_rewind::{
    CodexHistoryTurn, CodexRewindEvidence, CodexRewindOutcome, CodexSessionSummary,
    list_codex_sessions, list_codex_sessions_in_workspaces, read_codex_history, read_codex_import,
    rewind_codex, verify_codex_source,
};

pub use permission::{
    PermissionChoice, PermissionDecision, PermissionEvent, PermissionId, PermissionKind,
    PermissionListener, PermissionQuestions, PermissionReason, PermissionRequest,
    PermissionResolution, PermissionTool,
};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    ffi::OsStr,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::sync::{mpsc, oneshot};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    Codex,
    Claude,
    Acp,
    Muse,
    Pi,
    Omp,
    OpenCode,
    /// Deterministic in-process provider used only by isolated E2E fixtures.
    Mock,
}

impl Provider {
    pub const ALL: [Self; 8] = [
        Self::Codex,
        Self::Claude,
        Self::Acp,
        Self::Muse,
        Self::Pi,
        Self::Omp,
        Self::OpenCode,
        Self::Mock,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Claude => "claude",
            Self::Acp => "acp",
            Self::Muse => "muse",
            Self::Pi => "pi",
            Self::Omp => "omp",
            Self::OpenCode => "opencode",
            Self::Mock => "mock",
        }
    }

    pub fn default_command(self) -> Option<&'static str> {
        match self {
            Self::Acp | Self::Muse | Self::Mock => None,
            _ => Some(self.id()),
        }
    }
}

impl std::str::FromStr for Provider {
    type Err = ProviderError;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "codex" => Ok(Self::Codex),
            "claude" | "claude-code" => Ok(Self::Claude),
            "acp" => Ok(Self::Acp),
            "muse" => Ok(Self::Muse),
            "pi" => Ok(Self::Pi),
            "omp" => Ok(Self::Omp),
            "opencode" => Ok(Self::OpenCode),
            "mock" => Ok(Self::Mock),
            _ => Err(ProviderError::UnknownProvider(value.into())),
        }
    }
}

/// First-party protocol quirks selected by the configured adapter, never by model output.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AcpDialect {
    #[default]
    Standard,
    Antigravity,
    Hoplite,
    Goose,
    Hermes,
}

impl AcpDialect {
    pub fn for_adapter(adapter: &str) -> Self {
        match adapter {
            "antigravity" => Self::Antigravity,
            "hoplite" => Self::Hoplite,
            "goose" => Self::Goose,
            "hermes" => Self::Hermes,
            _ => Self::Standard,
        }
    }
}

#[derive(Clone)]
pub struct LaunchRequest {
    pub provider: Provider,
    pub retain_native_background: bool,
    pub cwd: PathBuf,
    pub prompt: String,
    /// Additional developer instructions for the Codex app-server.
    pub system_prompt: Option<String>,
    /// Explicit, host-validated MCP servers for this session.
    pub mcp_servers: Option<Value>,
    pub bundled_mcp_server: Option<String>,
    /// Native output schema for this Codex turn only.
    pub output_schema: Option<Value>,
    pub images: Vec<PromptImage>,
    pub model: Option<String>,
    /// Native preferences used only by the ACP adapter.
    pub acp_dialect: AcpDialect,
    pub acp_mode: Option<String>,
    /// Native MSP mode. Never inferred from the model name.
    pub muse_mode: Option<String>,
    /// Explicitly authorized native boolean settings, keyed by their advertised ACP IDs.
    pub acp_boolean_options: BTreeMap<String, bool>,
    pub thinking_option_id: Option<String>,
    /// Profile arguments for OpenCode inventory, without run-only mode flags.
    pub opencode_model_probe_args: Option<Vec<String>>,
    pub mock_fixture: Option<MockFixture>,
    pub codex_plan_mode: Option<bool>,
    pub codex_service_tier: Option<String>,
    pub native_approval: Option<(
        pilsner_domain::native_approval::Adapter,
        serde_json::Map<String, Value>,
    )>,
    /// A catalog profile may explicitly authorize a static model absent from discovery.
    pub acp_allow_unadvertised_model: bool,
    pub session_id: Option<String>,
    pub command: Option<PathBuf>,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub timeout: Option<Duration>,
}

impl LaunchRequest {
    pub fn select_thinking(&mut self, value: Option<String>) -> Result<(), ProviderError> {
        self.thinking_option_id = value;
        thinking::prepare(self)
    }

    pub fn new(provider: Provider, cwd: impl Into<PathBuf>, prompt: impl Into<String>) -> Self {
        Self {
            provider,
            retain_native_background: false,
            cwd: cwd.into(),
            prompt: prompt.into(),
            system_prompt: None,
            mcp_servers: None,
            bundled_mcp_server: None,
            output_schema: None,
            images: Vec::new(),
            model: None,
            acp_dialect: AcpDialect::Standard,
            acp_mode: None,
            muse_mode: None,
            acp_boolean_options: BTreeMap::new(),
            thinking_option_id: None,
            opencode_model_probe_args: None,
            mock_fixture: None,
            codex_plan_mode: None,
            codex_service_tier: None,
            native_approval: None,
            acp_allow_unadvertised_model: false,
            session_id: None,
            command: None,
            args: Vec::new(),
            env: BTreeMap::new(),
            timeout: None,
        }
    }
}

impl std::fmt::Debug for LaunchRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LaunchRequest")
            .field("provider", &self.provider)
            .field("cwd", &self.cwd)
            .field("model", &self.model)
            .field("session_id", &self.session_id)
            .finish_non_exhaustive()
    }
}

/// Internal signal emitted only after a native interrupt settles with cancellation.
pub const PROVIDER_CONFIRMED_INTERRUPT: &str = "pilsner_confirmed_interrupt";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ProviderEvent {
    SessionStarted {
        session_id: String,
    },
    TextDelta {
        text: String,
    },
    ReasoningDelta {
        text: String,
    },
    Todo {
        text: String,
        completed: bool,
    },
    Warning {
        message: String,
    },
    Native {
        kind: String,
        payload: Value,
    },
    BackgroundWork {
        items: Vec<ProviderJob>,
    },
    MockBackgroundShell {
        duration_ms: u64,
    },
    ChildObserved {
        observation: ProviderChildObservation,
    },
    Completed,
    Cancelled,
    Failed {
        message: String,
    },
}

/// One live job projected from the current provider process's roster.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderJob {
    pub id: String,
    pub kind: String,
    pub description: Option<String>,
    #[serde(skip)]
    pub owned_command: Option<String>,
}

/// A live provider child and its immediate parent, as identified by a spawn item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderChildObservation {
    pub thread_id: String,
    pub parent_thread_id: String,
    pub call_id: String,
    pub update: ProviderChildUpdate,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ProviderChildUpdate {
    Started,
    WorkflowStarted {
        description: String,
    },
    ClaudeAgentStarted {
        name: String,
        prompt: String,
    },
    ClaudeBackground {
        task: String,
        summary: String,
        output: String,
    },
    TurnStarted {
        turn_id: String,
    },
    Status {
        status: ProviderChildStatus,
    },
    TextDelta {
        text: String,
    },
    Tool {
        item_id: String,
        kind: ProviderChildTool,
        completed: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderChildStatus {
    Running,
    Completed,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderChildTool {
    CommandExecution,
    FileChange,
    McpToolCall,
    DynamicToolCall,
    WebSearch,
}

impl ProviderEvent {
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Cancelled | Self::Failed { .. }
        )
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    #[error("unknown provider: {0}")]
    UnknownProvider(String),
    #[error("provider {0} requires an executable command")]
    MissingCommand(&'static str),
    #[error("could not launch {program}: {source}")]
    Spawn {
        program: PathBuf,
        source: std::io::Error,
    },
    #[error("provider I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("provider protocol: {0}")]
    Protocol(String),
    #[error("provider run has finished")]
    Closed,
    #[error("provider does not support {0} in the current execution mode")]
    Unsupported(&'static str),
    #[error("provider did not confirm the operation before its deadline")]
    Timeout,
    #[error("permission request is not pending")]
    UnknownPermission,
    #[error("choice is not available for this permission request")]
    UnsupportedPermissionChoice,
    #[error("invalid permission decision options")]
    InvalidPermissionOptions,
    #[error("permission decision options are unavailable for this request")]
    UnsupportedPermissionOptions,
    #[error("permission requires an answer for each question header in updatedInput.answers")]
    InvalidPermissionAnswers,
}

pub struct ProviderRun {
    pub events: mpsc::Receiver<ProviderEvent>,
    pub control: ProviderControl,
}

#[derive(Debug, Clone)]
pub struct ProviderControl(mpsc::Sender<process::Control>);

impl ProviderControl {
    pub async fn cancel(&self) -> Result<(), ProviderError> {
        self.submit(process::Operation::Cancel).await
    }

    /// Interrupt the current provider turn without falling back to a session stop.
    pub async fn interrupt_exact(&self) -> Result<(), ProviderError> {
        self.submit(process::Operation::InterruptExact).await
    }

    pub async fn steer(&self, prompt: String) -> Result<(), ProviderError> {
        self.submit(process::Operation::Steer(prompt)).await
    }

    pub async fn continue_background(
        &self,
        prompt: String,
        images: Vec<PromptImage>,
    ) -> Result<(), ProviderError> {
        self.submit(process::Operation::ContinueBackground(prompt, images))
            .await
    }

    pub async fn stop_native_job(&self, job: String) -> Result<(), ProviderError> {
        self.submit(process::Operation::StopNativeJob(job)).await
    }

    pub async fn resolve_permission(
        &self,
        id: PermissionId,
        decision: impl Into<PermissionDecision>,
    ) -> Result<(), ProviderError> {
        self.submit(process::Operation::Permission(id, decision.into()))
            .await
    }

    async fn submit(&self, op: process::Operation) -> Result<(), ProviderError> {
        let (reply, response) = oneshot::channel();
        self.0
            .send(process::Control { op, reply })
            .await
            .map_err(|_| ProviderError::Closed)?;
        response.await.map_err(|_| ProviderError::Closed)?
    }
}

pub async fn launch(request: LaunchRequest) -> Result<ProviderRun, ProviderError> {
    process::launch(request, None).await
}

pub async fn launch_with_permissions(
    request: LaunchRequest,
    listener: PermissionListener,
) -> Result<ProviderRun, ProviderError> {
    process::launch(request, Some(listener)).await
}

/// Resolve a command without running it. Resolution is relative to the launch cwd.
pub fn resolve_command(program: &Path, cwd: &Path, search_path: &OsStr) -> Option<PathBuf> {
    fn executable(path: &Path) -> bool {
        let Ok(meta) = path.metadata() else {
            return false;
        };
        if !meta.is_file() {
            return false;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if meta.permissions().mode() & 0o111 == 0 {
                return false;
            }
        }
        true
    }

    let resolve = |p: PathBuf| {
        let p = if p.is_absolute() { p } else { cwd.join(p) };
        if executable(&p) {
            return Some(p);
        }
        #[cfg(windows)]
        if p.extension().is_none() {
            for ext in ["exe", "com", "cmd", "bat"] {
                let candidate = p.with_extension(ext);
                if executable(&candidate) {
                    return Some(candidate);
                }
            }
        }
        None
    };

    if program.is_absolute() || program.components().count() > 1 || program.starts_with(".") {
        resolve(program.to_owned())
    } else {
        std::env::split_paths(search_path).find_map(|dir| resolve(dir.join(program)))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderAvailability {
    pub provider: Provider,
    pub command: PathBuf,
    pub resolved: Option<PathBuf>,
}

pub fn discover(cwd: &Path, search_path: &OsStr) -> Vec<ProviderAvailability> {
    Provider::ALL
        .into_iter()
        .filter_map(|provider| {
            let command = PathBuf::from(provider.default_command()?);
            let resolved = resolve_command(&command, cwd, search_path);
            Some(ProviderAvailability {
                provider,
                command,
                resolved,
            })
        })
        .collect()
}
