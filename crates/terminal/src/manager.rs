use crate::{
    TerminalActivity, TerminalActivityAttentionReason, TerminalActivityState,
    TerminalActivityUpdate,
};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    io::{Read, Write},
    num::NonZeroU16,
    path::PathBuf,
    sync::{Arc, Mutex, Weak, mpsc},
    time::{Duration, Instant},
};
use tokio::sync::{broadcast, oneshot, watch};

const HISTORY_ROWS: usize = 10_000;
const MAX_REPLAY_BYTES: usize = 4 * 1024 * 1024;
const MAX_INPUT_BYTES: usize = 256 * 1024;
const MAX_ACTIVE: usize = 64;
const SCRIPT_RECEIPT_TTL: Duration = Duration::from_secs(600);
const SCRIPT_RECEIPT_LIMIT: usize = 512;
pub const MAX_SCRIPT_WAIT_MS: u64 = 5_000;
const REAP_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Debug, thiserror::Error)]
pub enum TerminalError {
    #[error("terminal {0} was not found")]
    NotFound(String),
    #[error("terminal {0} exited")]
    Exited(String),
    #[error("PTY error: {0}")]
    Pty(String),
    #[error("invalid terminal dimensions")]
    Dimensions,
    #[error("terminal input frame is too large")]
    InputLimit,
    #[error("terminal capture is too large; request a smaller line range")]
    CaptureLimit,
    #[error("the running terminal worker does not support MCP terminal operations")]
    ToolsUnavailable,
    #[error("the running terminal worker does not support terminal activity")]
    ActivityUnavailable,
    #[error("invalid terminal workspace or name")]
    ToolRegistration,
    #[error("terminal quota exceeded")]
    Capacity,
    #[error("terminal worker is retiring")]
    Retiring,
    #[error("terminal worker protocol error: {0}")]
    Protocol(String),
    #[error("terminal worker authentication failed")]
    Authentication,
    #[error("the running terminal worker does not support workspace scripts")]
    ScriptUnavailable,
    #[error("workspace script is already running: {0}")]
    ScriptAlreadyRunning(String),
    #[error("workspace script was not found: {0}")]
    ScriptNotFound(String),
    #[error("the running terminal worker does not support exact workspace script results")]
    ScriptWaitUnavailable,
    #[error("invalid workspace script registration")]
    ScriptRegistration,
    #[error("terminal worker I/O: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateTerminal {
    pub cwd: PathBuf,
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub rows: u16,
    pub cols: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_colors: Option<crate::TerminalColors>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalInfo {
    pub id: String,
    pub cwd: PathBuf,
    pub program: PathBuf,
    pub rows: u16,
    pub cols: u16,
    pub pid: Option<u32>,
    pub exit_code: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<TerminalActivity>,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct TerminalCaptureOptions {
    pub start: Option<i64>,
    pub end: Option<i64>,
    pub strip_ansi: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalCapture {
    pub lines: Vec<String>,
    pub total_lines: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptInfo {
    pub name: String,
    pub terminal_id: String,
    pub port: Option<u16>,
    pub running: bool,
    pub exit_code: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ScriptUnavailableReason {
    NotFound,
    WaitFailed,
    WorkerUnavailable,
    OlderWorker,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "status",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ScriptRunResult {
    Pending,
    Timeout,
    Exited { exit_code: u32 },
    Signaled { signal: String },
    Unavailable { reason: ScriptUnavailableReason },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalReplay {
    pub revision: u64,
    pub retained_history: usize,
    pub rows: u16,
    pub cols: u16,
    #[serde(with = "crate::wire::bytes")]
    pub ansi: Vec<u8>,
}

impl TerminalReplay {
    /// Serialize the newest retained rows and the live viewport as one ANSI stream.
    /// `skip_padding` excludes trailing history rows from an older padded replay.
    pub fn from_screen(
        screen: &mut vt100::Screen,
        revision: u64,
        history_limit: usize,
        skip_padding: usize,
    ) -> Self {
        Self::snapshot(screen, revision, history_limit, skip_padding, &[])
    }

    fn snapshot(
        screen: &mut vt100::Screen,
        revision: u64,
        history_limit: usize,
        skip_padding: usize,
        modes: &[u8],
    ) -> Self {
        let (rows, cols) = screen.size();
        let (rows, cols) = (rows.get(), cols.get());
        let height = usize::from(rows);
        let raw_history = screen.scrollback_len();
        let history_end = raw_history.saturating_sub(skip_padding);

        screen.set_scrollback(0);
        let mut formatted = screen.rows_formatted(0, cols);
        let first_visible = formatted.next().unwrap_or_default();
        let mut tail = Vec::new();
        for (index, row) in formatted.enumerate() {
            // vt100 marks a row as wrapped when it continues the previous row.
            // The preceding row therefore owns the missing newline.
            if !screen.row_wrapped(u16::try_from(index).unwrap()) {
                tail.extend_from_slice(b"\r\n");
            }
            tail.extend_from_slice(REPLAY_RESET_ATTRS);
            tail.extend_from_slice(row.as_bytes());
        }
        tail.extend_from_slice(REPLAY_RESET_ATTRS);
        tail.extend(screen.cursor_state_formatted().into_bytes());
        tail.extend(screen.attributes_formatted().into_bytes());
        tail.extend(screen.input_mode_formatted().into_bytes());
        tail.extend_from_slice(modes);

        let mut seam = None;
        if height > 1 && history_end > 0 && skip_padding == 0 && history_limit > 0 {
            screen.set_scrollback(1);
            if screen.row_wrapped(0) {
                seam = screen.rows_formatted(0, cols).nth(1);
            }
        }
        let visible_bytes = REPLAY_CLEAR.len()
            + REPLAY_RESET_ATTRS.len()
            + first_visible
                .len()
                .max(seam.as_ref().map_or(0, String::len))
            + tail.len();
        let history_budget = MAX_REPLAY_BYTES.saturating_sub(visible_bytes);

        // Walk back from the newest row. Include the previous row in each
        // viewport so vt100 can generate its continuation at the next row.
        let oldest = history_end.saturating_sub(history_limit);
        let mut end = history_end;
        let mut history = VecDeque::new();
        let mut history_bytes = 0;
        'history: while end > oldest && history_bytes < history_budget {
            let start = end.saturating_sub((height - 1).max(1)).max(oldest);
            let overlap = usize::from(start > 0 && height > 1);
            screen.set_scrollback(raw_history - start + overlap);
            let batch: Vec<_> = screen
                .rows_formatted(0, cols)
                .enumerate()
                .skip(overlap)
                .take(end - start)
                .map(|(row, data)| {
                    let continues = if start + row - overlap + 1 == history_end {
                        seam.is_some()
                    } else {
                        // `row_wrapped` describes whether the current row
                        // continues the row above it. The formatted row is
                        // already identified by `row`, so looking ahead would
                        // lose hard breaks at history boundaries.
                        screen.row_wrapped(u16::try_from(row).unwrap())
                    };
                    (data, continues)
                })
                .collect();
            for (data, continues) in batch.into_iter().rev() {
                let size = Self::history_row_size(&data, continues);
                if history_bytes + size > history_budget {
                    break 'history;
                }
                history.push_front((data, continues));
                history_bytes += size;
            }
            end = start;
        }

        // If we cut away its predecessor the first retained row must start
        // at column zero on a fresh grid, even if it was a continuation.
        while !history.is_empty() {
            screen.set_scrollback(raw_history - (history_end - history.len()));
            let (first, continues) = history.front_mut().unwrap();
            let standalone = screen.rows_formatted(0, cols).next().unwrap_or_default();
            history_bytes = history_bytes - first.len() + standalone.len();
            if history_bytes <= history_budget {
                *first = standalone;
                break;
            }
            history_bytes -= Self::history_row_size(&standalone, *continues);
            history.pop_front();
        }
        screen.set_scrollback(0);

        let retained_history = history.len();
        let mut ansi = Vec::with_capacity(visible_bytes + history_bytes);
        ansi.extend_from_slice(REPLAY_CLEAR);
        for (row, continues) in history {
            ansi.extend_from_slice(REPLAY_RESET_ATTRS);
            ansi.extend(row.into_bytes());
            if !continues {
                ansi.extend_from_slice(b"\r\n");
            }
        }
        let first_visible = if retained_history == 0 {
            first_visible
        } else {
            seam.unwrap_or(first_visible)
        };
        ansi.extend_from_slice(REPLAY_RESET_ATTRS);
        ansi.extend(first_visible.into_bytes());
        ansi.extend(tail);
        Self {
            revision,
            retained_history,
            rows,
            cols,
            ansi,
        }
    }

    /// Reconstruct a shortened snapshot with the same parser callbacks as
    /// the PTY. Screen-only reconstruction loses the extended keyboard modes.
    pub fn with_history_limit(&self, limit: usize) -> Result<Self, TerminalError> {
        let (_, rows, cols) = dimensions(self.rows, self.cols)?;
        let limit = limit.min(self.retained_history).min(HISTORY_ROWS);
        let mut parser = vt100::Parser::new_with_callbacks(
            rows,
            cols,
            limit + usize::from(self.rows),
            crate::keys::InputModes::default(),
        );
        parser.process(&self.ansi);
        let modes = parser.callbacks().replay();
        let screen = parser.screen_mut();
        screen.set_scrollback(usize::MAX);
        let actual = screen.scrollback();
        // Older workers emitted padding between the history and live grid.
        let padding = actual
            .saturating_sub(self.retained_history)
            .min(usize::from(self.rows));
        Ok(Self::snapshot(
            screen,
            self.revision,
            limit.min(actual.saturating_sub(padding)),
            padding,
            &modes,
        ))
    }

    fn history_row_size(data: &str, continues: bool) -> usize {
        REPLAY_RESET_ATTRS.len() + data.len() + if continues { 0 } else { 2 }
    }
}

const REPLAY_RESET_ATTRS: &[u8] = b"\x1b[0m";
const REPLAY_CLEAR: &[u8] = b"\x1b[0m\x1b[H\x1b[J";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalOutput {
    pub revision: u64,
    #[serde(with = "crate::wire::bytes")]
    pub bytes: Vec<u8>,
}

struct Screen {
    info: TerminalInfo,
    parser: vt100::Parser<crate::keys::InputModes>,
    revision: u64,
    closed: bool,
}

impl Screen {
    fn capture_lines(
        &mut self,
        options: TerminalCaptureOptions,
    ) -> Result<TerminalCapture, TerminalError> {
        let rows = usize::from(self.info.rows);
        let cols = self.info.cols;
        let screen = self.parser.screen_mut();
        screen.set_scrollback(usize::MAX);
        let history = screen.scrollback();
        let total = history + rows;
        let oldest = |index: i64| {
            let total = total as i64;
            let index = if index < 0 {
                total.saturating_add(index)
            } else {
                index
            };
            index.clamp(0, total - 1) as usize
        };
        let start = options.start.map(oldest).unwrap_or(0);
        let end = options.end.map(oldest).unwrap_or(total - 1);
        let result = (|| {
            let mut lines = Vec::new();
            let mut encoded_size = 0;
            let mut offset = start;
            while offset <= end {
                let (scrollback, skip, count) = if offset < history {
                    (history - offset, 0, (history - offset).min(rows))
                } else {
                    (0, offset - history, total - offset)
                };
                screen.set_scrollback(scrollback);
                let take = count.min(end - offset + 1);
                // The upstream capture reads cell text. Formatting attributes are
                // never emitted, including when the caller sets stripAnsi=false.
                for line in screen.rows(0, cols).skip(skip).take(take) {
                    let line = line.trim_end();
                    encoded_size += serde_json::to_vec(line)
                        .map_err(|err| TerminalError::Protocol(err.to_string()))?
                        .len()
                        + 1;
                    if encoded_size > 192 * 1024 {
                        return Err(TerminalError::CaptureLimit);
                    }
                    lines.push(line.to_owned());
                }
                offset += take;
            }
            Ok(TerminalCapture {
                lines,
                total_lines: total,
            })
        })();
        screen.set_scrollback(0);
        result
    }

    fn capture(&mut self) -> TerminalReplay {
        let modes = self.parser.callbacks().replay();
        TerminalReplay::snapshot(
            self.parser.screen_mut(),
            self.revision,
            HISTORY_ROWS,
            0,
            &modes,
        )
    }
}

struct Terminal {
    state: Mutex<Screen>,
    master: Mutex<Box<dyn MasterPty + Send>>,
    writer: Mutex<Box<dyn Write + Send>>,
    responses: std::sync::OnceLock<mpsc::SyncSender<Vec<u8>>>,
    stop: mpsc::SyncSender<(bool, StopReply)>,
    exit: watch::Sender<Exit>,
    script_result: Mutex<Option<ScriptRunResult>>,
    script: bool,
    output: broadcast::Sender<TerminalOutput>,
    activity_updates: broadcast::Sender<TerminalActivityUpdate>,
    activity_token: Option<String>,
}

impl Terminal {
    fn queue_replies(self: &Arc<Self>, replies: Vec<u8>) {
        if replies.is_empty() {
            return;
        }
        // A PTY that writes queries without reading replies must not strand
        // the output pump or a worker request behind a full input pipe.
        let tx = self.responses.get_or_init(|| {
            let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(8);
            let owner = Arc::downgrade(self);
            std::thread::spawn(move || {
                for bytes in rx {
                    let Some(owner) = owner.upgrade() else { break };
                    let mut writer = owner.writer.lock().unwrap_or_else(|e| e.into_inner());
                    if writer
                        .write_all(&bytes)
                        .and_then(|_| writer.flush())
                        .is_err()
                    {
                        break;
                    }
                }
            });
            tx
        });
        let _ = tx.try_send(replies);
    }
}

type StopReply = oneshot::Sender<std::io::Result<()>>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Exit {
    Live,
    Reaped,
    WaitFailed,
}

struct Script {
    terminal_id: String,
    port: Option<u16>,
}

#[derive(Default)]
struct State {
    retiring: bool,
    draining: bool,
    closing: HashSet<String>,
    terminals: HashMap<String, Arc<Terminal>>,
    scripts: HashMap<(String, String), Script>,
    script_receipts: HashMap<(String, String), ScriptReceipt>,
}

struct ScriptReceipt {
    created: Instant,
    info: ScriptInfo,
}

#[derive(Clone)]
pub struct TerminalManager(
    Arc<Mutex<State>>,
    broadcast::Sender<TerminalActivityUpdate>,
    Option<Arc<str>>,
    #[cfg(unix)] Option<Arc<crate::zsh::Startup>>,
);

/// An authenticated caller's reversible reservation of this worker's complete roster.
pub(crate) struct Drain {
    manager: TerminalManager,
    pub(crate) terminals: Vec<TerminalInfo>,
    pub(crate) scripts: BTreeMap<String, Vec<ScriptInfo>>,
}

impl Drop for Drain {
    fn drop(&mut self) {
        self.manager
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .draining = false;
    }
}

impl Drain {
    pub(crate) async fn commit(self) -> Result<(), TerminalError> {
        // Once the commit is admitted, the worker owns its bounded completion
        // even if the controller disconnects before receiving the receipt.
        tokio::spawn(self.finish()).await.map_err(blocking_result)?
    }

    async fn finish(self) -> Result<(), TerminalError> {
        let targets = {
            let state = self.manager.0.lock().unwrap_or_else(|e| e.into_inner());
            state.terminals.values().cloned().collect::<Vec<_>>()
        };
        let mut tasks = tokio::task::JoinSet::new();
        for terminal in targets {
            tasks.spawn(async move { stop_and_reap(&terminal, true).await });
        }
        let mut all_reaped = true;
        while let Some(result) = tasks.join_next().await {
            all_reaped &= matches!(result, Ok(Ok(())));
        }
        let mut state = self.manager.0.lock().unwrap_or_else(|e| e.into_inner());
        state.retiring = all_reaped;
        state.terminals.retain(|_, terminal| {
            if *terminal.exit.borrow() != Exit::Reaped {
                return true;
            }
            mark_closed(terminal);
            false
        });
        let State {
            terminals, scripts, ..
        } = &mut *state;
        scripts.retain(|_, script| terminals.contains_key(&script.terminal_id));
        if !all_reaped {
            return Err(TerminalError::Protocol(
                "terminal drain could not confirm all child exits".into(),
            ));
        }
        Ok(())
    }
}

struct Closing {
    manager: TerminalManager,
    id: String,
}

impl Drop for Closing {
    fn drop(&mut self) {
        self.manager
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .closing
            .remove(&self.id);
    }
}

impl Default for TerminalManager {
    fn default() -> Self {
        Self(
            Arc::default(),
            broadcast::channel(256).0,
            None,
            #[cfg(unix)]
            None,
        )
    }
}

impl Terminal {
    fn announce_activity(&self, info: &TerminalInfo) {
        let _ = self.activity_updates.send(TerminalActivityUpdate {
            terminal_id: info.id.clone(),
            activity: info.activity,
        });
    }

    fn report_activity(
        &self,
        report: TerminalActivityState,
        token: Option<&str>,
    ) -> Result<(), TerminalError> {
        if let Some(token) = token
            && !self
                .activity_token
                .as_ref()
                .is_some_and(|expected| crate::wire::token_matches(expected, token))
        {
            return Err(TerminalError::Authentication);
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.closed || state.info.exit_code.is_some() {
            return Err(TerminalError::Exited(state.info.id.clone()));
        }
        let (next, reason) = crate::activity::transition(state.info.activity, report);
        self.replace_activity(&mut state.info, next, reason);
        Ok(())
    }

    fn replace_activity(
        &self,
        info: &mut TerminalInfo,
        state: TerminalActivityState,
        reason: Option<TerminalActivityAttentionReason>,
    ) {
        if info
            .activity
            .is_some_and(|current| current.state == state && current.attention_reason == reason)
        {
            return;
        }
        info.activity = Some(TerminalActivity {
            state,
            attention_reason: reason,
            changed_at: crate::activity::changed_at(),
        });
        self.announce_activity(info);
    }
}

fn pty(err: impl std::fmt::Display) -> TerminalError {
    TerminalError::Pty(err.to_string())
}

fn dimensions(rows: u16, cols: u16) -> Result<(PtySize, NonZeroU16, NonZeroU16), TerminalError> {
    let valid = |value| {
        NonZeroU16::new(value)
            .filter(|value| value.get() <= 500)
            .ok_or(TerminalError::Dimensions)
    };
    Ok((
        PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        },
        valid(rows)?,
        valid(cols)?,
    ))
}

fn blocking_result(error: tokio::task::JoinError) -> TerminalError {
    pty(error)
}

impl TerminalManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn with_activity_url(url: String) -> Self {
        Self {
            2: Some(url.into()),
            ..Self::default()
        }
    }

    #[cfg(unix)]
    pub(crate) fn with_zsh_startup(mut self, startup: crate::zsh::Startup) -> Self {
        self.3 = Some(Arc::new(startup));
        self
    }

    pub(crate) fn subscribe_activity(&self) -> broadcast::Receiver<TerminalActivityUpdate> {
        self.1.subscribe()
    }

    pub(crate) fn set_activity(
        &self,
        id: &str,
        state: TerminalActivityState,
    ) -> Result<(), TerminalError> {
        self.get(id)?.report_activity(state, None)
    }

    pub(crate) fn report_activity(
        &self,
        id: &str,
        token: &str,
        state: TerminalActivityState,
    ) -> Result<(), TerminalError> {
        self.get(id)?.report_activity(state, Some(token))
    }

    pub(crate) fn clear_attention(&self, id: &str, finished_only: bool) -> bool {
        let Ok(terminal) = self.get(id) else {
            return false;
        };
        let mut state = terminal.state.lock().unwrap_or_else(|e| e.into_inner());
        let reason = state
            .info
            .activity
            .and_then(|activity| activity.attention_reason);
        if reason.is_none()
            || (finished_only && reason != Some(TerminalActivityAttentionReason::Finished))
        {
            return false;
        }
        terminal.replace_activity(&mut state.info, TerminalActivityState::Idle, None);
        true
    }

    pub async fn create(&self, options: CreateTerminal) -> Result<TerminalInfo, TerminalError> {
        let state = self.clone();
        tokio::task::spawn_blocking(move || state.open(options, None, None))
            .await
            .map_err(blocking_result)?
    }

    pub(crate) fn prepare_drain(&self) -> Result<Drain, TerminalError> {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if state.retiring || state.draining || !state.closing.is_empty() {
            return Err(TerminalError::Retiring);
        }
        state.draining = true;
        let mut terminals = state
            .terminals
            .values()
            .map(|terminal| {
                terminal
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .info
                    .clone()
            })
            .collect::<Vec<_>>();
        terminals.sort_by(|a, b| a.id.cmp(&b.id));
        let scripts = inventory(&state);
        Ok(Drain {
            manager: self.clone(),
            terminals,
            scripts,
        })
    }

    /// Close admission under the same lock used to launch a PTY.
    pub(crate) fn retire_if_idle(&self) -> bool {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if state.draining
            || !state.closing.is_empty()
            || state
                .terminals
                .values()
                .any(|terminal| *terminal.exit.borrow() != Exit::Reaped)
        {
            return false;
        }
        state.retiring = true;
        true
    }

    pub(crate) async fn create_bound(
        &self,
        options: CreateTerminal,
        workspace: String,
        name: Option<String>,
    ) -> Result<TerminalInfo, TerminalError> {
        if validate_script_key(&workspace, name.as_deref()).is_err() {
            return Err(TerminalError::ToolRegistration);
        }
        let state = self.clone();
        tokio::task::spawn_blocking(move || state.open(options, Some(workspace), name))
            .await
            .map_err(blocking_result)?
    }

    fn open(
        &self,
        options: CreateTerminal,
        workspace: Option<String>,
        name: Option<String>,
    ) -> Result<TerminalInfo, TerminalError> {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if state.retiring || state.draining {
            return Err(TerminalError::Retiring);
        }
        // Exited MCP shells no longer participate in the live catalog.
        let closing = state.closing.clone();
        state.terminals.retain(|id, terminal| {
            let info = &terminal
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .info;
            closing.contains(id)
                || terminal.script
                || info.workspace.is_none()
                || *terminal.exit.borrow() != Exit::Reaped
        });
        if state.terminals.len() >= MAX_ACTIVE {
            return Err(TerminalError::Capacity);
        }
        let name = name.or_else(|| {
            workspace.as_ref().map(|_| {
                let count = state
                    .terminals
                    .values()
                    .filter(|terminal| {
                        let state = terminal.state.lock().unwrap_or_else(|e| e.into_inner());
                        state.info.cwd == options.cwd && state.info.exit_code.is_none()
                    })
                    .count();
                format!("Terminal {}", count + 1)
            })
        });
        let (info, terminal) = self.open_terminal(options, false, workspace, name)?;
        state.terminals.insert(info.id.clone(), terminal);
        Ok(info)
    }

    fn open_terminal(
        &self,
        options: CreateTerminal,
        script: bool,
        workspace: Option<String>,
        name: Option<String>,
    ) -> Result<(TerminalInfo, Arc<Terminal>), TerminalError> {
        let (size, rows, cols) = dimensions(options.rows, options.cols)?;
        let pair = native_pty_system().openpty(size).map_err(pty)?;
        let mut reader = pair.master.try_clone_reader().map_err(pty)?;
        let writer = pair.master.take_writer().map_err(pty)?;
        let mut cmd = CommandBuilder::new(&options.program);
        let palette = options
            .default_colors
            .as_ref()
            .map(crate::palette::Palette::new)
            .map(|value| {
                value.ok_or_else(|| TerminalError::Protocol("invalid terminal palette".into()))
            })
            .transpose()?
            .unwrap_or_default();
        cmd.cwd(&options.cwd);
        cmd.args(&options.args);
        for (key, value) in &options.env {
            cmd.env(key, value);
        }
        if !options.env.contains_key("COLORFGBG") && std::env::var_os("COLORFGBG").is_none() {
            cmd.env("COLORFGBG", palette.colorfgbg());
        }
        #[cfg(unix)]
        if !script
            && options.args.is_empty()
            && options
                .program
                .file_name()
                .is_some_and(|name| name == "zsh")
            && let Some(startup) = &self.3
        {
            startup.configure(&mut cmd);
        }
        let id = uuid::Uuid::new_v4().to_string();
        let activity_token = self
            .2
            .as_ref()
            .map(|_| uuid::Uuid::new_v4().simple().to_string());
        for (id_key, token_key, url_key) in [
            (
                "PILSNER_TERMINAL_ID",
                "PILSNER_ACTIVITY_TOKEN",
                "PILSNER_TERMINAL_ACTIVITY_URL",
            ),
            (
                "PASEO_TERMINAL_ID",
                "PASEO_ACTIVITY_TOKEN",
                "PASEO_TERMINAL_ACTIVITY_URL",
            ),
        ] {
            cmd.env_remove(id_key);
            cmd.env_remove(token_key);
            cmd.env_remove(url_key);
            if let (Some(token), Some(url)) = (&activity_token, &self.2) {
                cmd.env(id_key, &id);
                cmd.env(token_key, token);
                cmd.env(url_key, url.as_ref());
            }
        }
        cmd.env("PILSNER_TERMINAL_ID", &id);
        let child = pair.slave.spawn_command(cmd).map_err(pty)?;
        drop(pair.slave);
        let info = TerminalInfo {
            id: id.clone(),
            cwd: options.cwd,
            program: options.program,
            rows: options.rows,
            cols: options.cols,
            pid: child.process_id(),
            exit_code: None,
            workspace,
            name,
            activity: None,
        };
        let (output, _) = broadcast::channel(256);
        let (stop, requests) = mpsc::sync_channel(1);
        let mut callbacks = crate::keys::InputModes::default();
        callbacks.set_palette(palette);
        let terminal = Arc::new(Terminal {
            state: Mutex::new(Screen {
                info: info.clone(),
                parser: vt100::Parser::new_with_callbacks(rows, cols, HISTORY_ROWS, callbacks),
                revision: 0,
                closed: false,
            }),
            master: Mutex::new(pair.master),
            writer: Mutex::new(writer),
            responses: std::sync::OnceLock::new(),
            stop,
            exit: watch::channel(Exit::Live).0,
            script_result: Mutex::new(None),
            script,
            output,
            activity_updates: self.1.clone(),
            activity_token,
        });
        let reader_owner = Arc::downgrade(&terminal);
        std::thread::spawn(move || {
            let mut buffer = [0; 16 * 1024];
            loop {
                match reader.read(&mut buffer) {
                    Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                    Ok(0) | Err(_) => break,
                    Ok(count) => {
                        let Some(owner) = reader_owner.upgrade() else {
                            break;
                        };
                        let mut state = owner.state.lock().unwrap_or_else(|e| e.into_inner());
                        state.parser.process(&buffer[..count]);
                        let replies = state.parser.callbacks_mut().take_replies();
                        state.revision += 1;
                        let _ = owner.output.send(TerminalOutput {
                            revision: state.revision,
                            bytes: buffer[..count].to_vec(),
                        });
                        owner.queue_replies(replies);
                    }
                }
            }
        });
        let owner = Arc::downgrade(&terminal);
        std::thread::spawn(move || wait_child(child, requests, owner));
        Ok((info, terminal))
    }

    fn get(&self, id: &str) -> Result<Arc<Terminal>, TerminalError> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .terminals
            .get(id)
            .cloned()
            .ok_or_else(|| TerminalError::NotFound(id.to_owned()))
    }

    pub async fn list(&self) -> Vec<TerminalInfo> {
        let entries: Vec<_> = self
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .terminals
            .values()
            .cloned()
            .collect();
        let mut infos: Vec<_> = entries
            .iter()
            .map(|terminal| {
                terminal
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .info
                    .clone()
            })
            .collect();
        infos.sort_by(|a, b| a.id.cmp(&b.id));
        infos
    }

    pub async fn input(&self, id: &str, bytes: Vec<u8>) -> Result<(), TerminalError> {
        if bytes.len() > MAX_INPUT_BYTES {
            return Err(TerminalError::InputLimit);
        }
        let terminal = self.get(id)?;
        tokio::task::spawn_blocking(move || {
            let mut writer = terminal.writer.lock().unwrap_or_else(|e| e.into_inner());
            if matches!(bytes.as_slice(), [0x03] | [0x1b]) {
                let mut state = terminal.state.lock().unwrap_or_else(|e| e.into_inner());
                if state
                    .info
                    .activity
                    .is_some_and(|activity| activity.state == TerminalActivityState::Working)
                {
                    state.info.activity = None;
                    terminal.announce_activity(&state.info);
                }
            }
            writer.write_all(&bytes)?;
            writer.flush()?;
            Ok(())
        })
        .await
        .map_err(blocking_result)?
    }

    pub(crate) async fn send_mouse(
        &self,
        id: &str,
        event: crate::TerminalMouse,
    ) -> Result<(), TerminalError> {
        let terminal = self.get(id)?;
        tokio::task::spawn_blocking(move || {
            let bytes = {
                let state = terminal.state.lock().unwrap_or_else(|e| e.into_inner());
                if state.info.exit_code.is_some() {
                    return Err(TerminalError::Exited(state.info.id.clone()));
                }
                event.encode(state.parser.screen())
            };
            if let Some(bytes) = bytes {
                let mut writer = terminal.writer.lock().unwrap_or_else(|e| e.into_inner());
                writer.write_all(&bytes)?;
                writer.flush()?;
            }
            Ok(())
        })
        .await
        .map_err(blocking_result)?
    }

    pub(crate) async fn capture_lines(
        &self,
        id: &str,
        options: TerminalCaptureOptions,
    ) -> Result<TerminalCapture, TerminalError> {
        let terminal = self.get(id)?;
        tokio::task::spawn_blocking(move || {
            let mut state = terminal.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.closed || (!terminal.script && state.info.exit_code.is_some()) {
                return Err(TerminalError::Exited(state.info.id.clone()));
            }
            state.capture_lines(options)
        })
        .await
        .map_err(blocking_result)?
    }

    pub(crate) async fn send_keys(
        &self,
        id: &str,
        keys: String,
        literal: bool,
    ) -> Result<(), TerminalError> {
        if keys.len() > crate::keys::MAX_KEYS {
            return Err(TerminalError::InputLimit);
        }
        let terminal = self.get(id)?;
        let bytes = {
            let state = terminal.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.info.exit_code.is_some() {
                return Err(TerminalError::Exited(state.info.id.clone()));
            }
            crate::keys::encode(
                keys,
                literal,
                state.parser.screen().application_cursor(),
                state.parser.callbacks(),
            )
        };
        self.input(id, bytes).await
    }

    pub async fn resize(&self, id: &str, rows: u16, cols: u16) -> Result<(), TerminalError> {
        let (size, parser_rows, parser_cols) = dimensions(rows, cols)?;
        let terminal = self.get(id)?;
        tokio::task::spawn_blocking(move || {
            let mut state = terminal.state.lock().unwrap_or_else(|e| e.into_inner());
            terminal
                .master
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .resize(size)
                .map_err(pty)?;
            state.info.rows = rows;
            state.info.cols = cols;
            state.parser.set_size(parser_rows, parser_cols);
            Ok(())
        })
        .await
        .map_err(blocking_result)?
    }

    pub async fn set_palette(
        &self,
        id: &str,
        colors: crate::TerminalColors,
    ) -> Result<(), TerminalError> {
        let palette = crate::palette::Palette::new(&colors)
            .ok_or_else(|| TerminalError::Protocol("invalid terminal palette".into()))?;
        let terminal = self.get(id)?;
        tokio::task::spawn_blocking(move || {
            let mut state = terminal.state.lock().unwrap_or_else(|e| e.into_inner());
            let callbacks = state.parser.callbacks_mut();
            callbacks.set_palette(palette);
            terminal.queue_replies(callbacks.take_replies());
            Ok(())
        })
        .await
        .map_err(blocking_result)?
    }

    pub async fn replay(&self, id: &str) -> Result<TerminalReplay, TerminalError> {
        let terminal = self.get(id)?;
        tokio::task::spawn_blocking(move || {
            Ok(terminal
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .capture())
        })
        .await
        .map_err(blocking_result)?
    }

    pub async fn subscribe(
        &self,
        id: &str,
    ) -> Result<broadcast::Receiver<TerminalOutput>, TerminalError> {
        Ok(self.get(id)?.output.subscribe())
    }

    pub async fn observe(
        &self,
        id: &str,
    ) -> Result<(TerminalReplay, broadcast::Receiver<TerminalOutput>), TerminalError> {
        let terminal = self.get(id)?;
        tokio::task::spawn_blocking(move || {
            let mut state = terminal.state.lock().unwrap_or_else(|e| e.into_inner());
            let output = terminal.output.subscribe();
            Ok((state.capture(), output))
        })
        .await
        .map_err(blocking_result)?
    }

    pub async fn close(&self, id: &str) -> Result<(), TerminalError> {
        let (closing, terminal) = {
            let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
            claim_close(self, &mut state, id)?
        };
        tokio::spawn(async move {
            stop_and_reap(&terminal, terminal.script).await?;
            let mut state = closing.manager.0.lock().unwrap_or_else(|e| e.into_inner());
            if state.terminals.remove(&closing.id).is_some() {
                state
                    .scripts
                    .retain(|_, script| script.terminal_id != closing.id);
                mark_closed(&terminal);
            }
            Ok(())
        })
        .await
        .map_err(blocking_result)?
    }

    pub(crate) async fn start_script(
        &self,
        workspace: String,
        name: String,
        port: Option<u16>,
        options: CreateTerminal,
        operation_key: Option<String>,
    ) -> Result<ScriptInfo, TerminalError> {
        validate_script_key(&workspace, Some(&name))?;
        if port == Some(0)
            || operation_key.as_ref().is_some_and(|key| {
                key.trim().is_empty() || key.len() > 256 || key.chars().any(char::is_control)
            })
        {
            return Err(TerminalError::ScriptRegistration);
        }
        let manager = self.clone();
        tokio::task::spawn_blocking(move || {
            let mut state = manager.0.lock().unwrap_or_else(|e| e.into_inner());
            if state.retiring || state.draining {
                return Err(TerminalError::Retiring);
            }
            let receipt_key = operation_key.map(|op| (workspace.clone(), op));
            let key = (workspace, name);
            if let Some(receipt_key) = &receipt_key {
                state
                    .script_receipts
                    .retain(|_, receipt| receipt.created.elapsed() < SCRIPT_RECEIPT_TTL);
                if let Some(receipt) = state.script_receipts.get(receipt_key) {
                    if receipt.info.name != key.1 {
                        return Err(TerminalError::Protocol(
                            "operation key already belongs to a different script".into(),
                        ));
                    }
                    return Ok(state
                        .scripts
                        .get(&key)
                        .filter(|run| run.terminal_id == receipt.info.terminal_id)
                        .and_then(|run| {
                            state
                                .terminals
                                .get(&run.terminal_id)
                                .map(|terminal| script_info(&key.1, run, terminal))
                        })
                        .unwrap_or_else(|| receipt.info.clone()));
                }
                if state.script_receipts.len() >= SCRIPT_RECEIPT_LIMIT {
                    return Err(TerminalError::Capacity);
                }
            }
            let previous = state.scripts.get(&key);
            if let Some(script) = previous
                && let Some(terminal) = state.terminals.get(&script.terminal_id)
                && (*terminal.exit.borrow() != Exit::Reaped
                    || state.closing.contains(&script.terminal_id))
            {
                return Err(TerminalError::ScriptAlreadyRunning(key.1));
            }
            if previous.is_none() && state.terminals.len() >= MAX_ACTIVE {
                return Err(TerminalError::Capacity);
            }
            let (info, terminal) =
                manager.open_terminal(options, true, Some(key.0.clone()), Some(key.1.clone()))?;
            let script = Script {
                terminal_id: info.id.clone(),
                port,
            };
            let view = script_info(&key.1, &script, &terminal);
            if let Some(old) = state.scripts.insert(key, script) {
                state.terminals.remove(&old.terminal_id);
            }
            state.terminals.insert(info.id, terminal);
            if let Some(receipt_key) = receipt_key {
                state.script_receipts.insert(
                    receipt_key,
                    ScriptReceipt {
                        created: Instant::now(),
                        info: view.clone(),
                    },
                );
            }
            Ok(view)
        })
        .await
        .map_err(blocking_result)?
    }

    pub(crate) async fn wait_script(
        &self,
        workspace: String,
        name: String,
        terminal_id: String,
        timeout_ms: u64,
    ) -> Result<ScriptRunResult, TerminalError> {
        validate_script_key(&workspace, Some(&name))?;
        if timeout_ms > MAX_SCRIPT_WAIT_MS
            || !uuid::Uuid::parse_str(&terminal_id).is_ok_and(|id| id.to_string() == terminal_id)
        {
            return Err(TerminalError::ScriptRegistration);
        }
        let terminal = {
            let state = self.0.lock().unwrap_or_else(|e| e.into_inner());
            state
                .scripts
                .get(&(workspace, name))
                .filter(|script| script.terminal_id == terminal_id)
                .and_then(|script| state.terminals.get(&script.terminal_id))
                .cloned()
        };
        let Some(terminal) = terminal else {
            return Ok(ScriptRunResult::Unavailable {
                reason: ScriptUnavailableReason::NotFound,
            });
        };
        if timeout_ms > 0 {
            let mut exit = terminal.exit.subscribe();
            let _ = tokio::time::timeout(
                Duration::from_millis(timeout_ms),
                exit.wait_for(|status| *status != Exit::Live),
            )
            .await;
        }
        let result = terminal
            .script_result
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        Ok(result.unwrap_or(if timeout_ms == 0 {
            ScriptRunResult::Pending
        } else {
            ScriptRunResult::Timeout
        }))
    }

    pub(crate) fn list_scripts(&self, workspace: &str) -> Result<Vec<ScriptInfo>, TerminalError> {
        validate_script_key(workspace, None)?;
        let state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let mut scripts: Vec<_> = state
            .scripts
            .iter()
            .filter_map(|((scope, name), script)| {
                (scope == workspace)
                    .then(|| {
                        state
                            .terminals
                            .get(&script.terminal_id)
                            .map(|terminal| script_info(name, script, terminal))
                    })
                    .flatten()
            })
            .collect();
        scripts.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(scripts)
    }

    pub(crate) fn script_inventory(&self) -> BTreeMap<String, Vec<ScriptInfo>> {
        let state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        inventory(&state)
    }

    pub(crate) async fn stop_script(
        &self,
        workspace: String,
        name: String,
    ) -> Result<(), TerminalError> {
        validate_script_key(&workspace, Some(&name))?;
        let (closing, terminal) = {
            let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
            let key = (workspace, name);
            let id = state
                .scripts
                .get(&key)
                .map(|script| script.terminal_id.clone())
                .ok_or(TerminalError::ScriptNotFound(key.1))?;
            claim_close(self, &mut state, &id)?
        };
        tokio::spawn(async move {
            let _closing = closing;
            stop_and_reap(&terminal, true).await
        })
        .await
        .map_err(blocking_result)?
    }
}

fn inventory(state: &State) -> BTreeMap<String, Vec<ScriptInfo>> {
    let mut workspaces: BTreeMap<String, Vec<ScriptInfo>> = BTreeMap::new();
    for ((workspace, name), script) in &state.scripts {
        if let Some(terminal) = state.terminals.get(&script.terminal_id) {
            workspaces
                .entry(workspace.clone())
                .or_default()
                .push(script_info(name, script, terminal));
        }
    }
    for scripts in workspaces.values_mut() {
        scripts.sort_by(|a, b| a.name.cmp(&b.name));
    }
    workspaces
}

fn claim_close(
    manager: &TerminalManager,
    state: &mut State,
    id: &str,
) -> Result<(Closing, Arc<Terminal>), TerminalError> {
    if state.retiring || state.draining || state.closing.contains(id) {
        return Err(TerminalError::Retiring);
    }
    let terminal = state
        .terminals
        .get(id)
        .cloned()
        .ok_or_else(|| TerminalError::NotFound(id.to_owned()))?;
    state.closing.insert(id.to_owned());
    Ok((
        Closing {
            manager: manager.clone(),
            id: id.to_owned(),
        },
        terminal,
    ))
}

fn mark_closed(terminal: &Terminal) {
    let mut screen = terminal.state.lock().unwrap_or_else(|e| e.into_inner());
    screen.closed = true;
    screen.info.activity = None;
    terminal.announce_activity(&screen.info);
}

fn validate_script_key(workspace: &str, name: Option<&str>) -> Result<(), TerminalError> {
    fn valid(value: &str, limit: usize) -> bool {
        !value.trim().is_empty() && value.len() <= limit && !value.chars().any(char::is_control)
    }
    if valid(workspace, 256) && name.is_none_or(|name| valid(name, 128)) {
        Ok(())
    } else {
        Err(TerminalError::ScriptRegistration)
    }
}

fn exit_code(terminal: &Terminal) -> Option<u32> {
    terminal
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .info
        .exit_code
}

fn record_exit(terminal: &Weak<Terminal>, result: std::io::Result<portable_pty::ExitStatus>) {
    if let Some(terminal) = terminal.upgrade() {
        let mut state = terminal.state.lock().unwrap_or_else(|e| e.into_inner());
        let (result, script_result) = match result {
            Ok(status) => {
                let code = status.exit_code();
                state.info.exit_code = Some(code);
                let result = match status.signal() {
                    Some(signal) => ScriptRunResult::Signaled {
                        signal: signal.to_owned(),
                    },
                    None => ScriptRunResult::Exited { exit_code: code },
                };
                (Exit::Reaped, result)
            }
            Err(_) => {
                state.info.exit_code = Some(1);
                (
                    Exit::WaitFailed,
                    ScriptRunResult::Unavailable {
                        reason: ScriptUnavailableReason::WaitFailed,
                    },
                )
            }
        };
        if terminal.script {
            *terminal
                .script_result
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(script_result);
        }
        state.info.activity = None;
        if !state.closed {
            terminal.announce_activity(&state.info);
        }
        terminal.exit.send_replace(result);
    }
}

fn script_info(name: &str, script: &Script, terminal: &Terminal) -> ScriptInfo {
    let exit_code = exit_code(terminal).map(|code| code as i32);
    ScriptInfo {
        name: name.into(),
        terminal_id: script.terminal_id.clone(),
        port: script.port,
        running: exit_code.is_none(),
        exit_code,
    }
}

async fn stop_and_reap(terminal: &Terminal, escalate: bool) -> Result<(), TerminalError> {
    let mut exit = terminal.exit.subscribe();
    tokio::time::timeout(REAP_TIMEOUT, async {
        if *exit.borrow() == Exit::Live {
            let (reply, received) = oneshot::channel();
            if terminal.stop.try_send((escalate, reply)).is_ok()
                && let Ok(result) = received.await
            {
                result?;
            }
        }
        if matches!(
            exit.wait_for(|status| *status != Exit::Live)
                .await
                .as_deref(),
            Ok(Exit::Reaped)
        ) {
            Ok(())
        } else {
            Err(TerminalError::Protocol(
                "terminal child exit not confirmed".into(),
            ))
        }
    })
    .await
    .map_err(|_| TerminalError::Protocol("terminal child exit timed out".into()))?
}

fn wait_child(
    mut child: Box<dyn Child + Send + Sync>,
    stop: mpsc::Receiver<(bool, StopReply)>,
    owner: Weak<Terminal>,
) {
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                record_exit(&owner, Ok(status));
                return;
            }
            Ok(None) => (),
            Err(error) => {
                record_exit(&owner, Err(error));
                return;
            }
        }
        match stop.recv_timeout(Duration::from_millis(50)) {
            // The same thread owns kill and wait, so it cannot signal a
            // child already reaped by a different waiter.
            Ok((escalate, reply)) => {
                let result = if escalate {
                    child.kill()
                } else {
                    child.clone_killer().kill()
                };
                let sent = result.is_ok();
                let _ = reply.send(result);
                if sent && escalate {
                    record_exit(&owner, child.wait());
                    return;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => (),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let _ = child.kill();
                let _ = child.wait();
                return;
            }
        }
    }
}

#[cfg(all(test, unix))]
mod drain_tests {
    use super::*;

    fn shell(root: &std::path::Path) -> CreateTerminal {
        CreateTerminal {
            default_colors: None,
            cwd: root.into(),
            program: "/bin/sh".into(),
            args: Vec::new(),
            env: BTreeMap::new(),
            rows: 24,
            cols: 80,
        }
    }

    #[tokio::test]
    async fn prepare_and_abort_fence_creates_closes_and_scripts() -> Result<(), TerminalError> {
        let root = tempfile::tempdir()?;
        let manager = TerminalManager::default();
        let initial = manager.create(shell(root.path())).await?;
        let drain = manager.prepare_drain()?;
        assert_eq!(drain.terminals[0].id, initial.id);
        assert!(drain.scripts.is_empty());
        assert!(matches!(
            manager.prepare_drain(),
            Err(TerminalError::Retiring)
        ));
        assert!(matches!(
            manager.create(shell(root.path())).await,
            Err(TerminalError::Retiring)
        ));
        assert!(matches!(
            manager
                .create_bound(shell(root.path()), "scope".into(), None)
                .await,
            Err(TerminalError::Retiring)
        ));
        assert!(matches!(
            manager
                .start_script(
                    "scope".into(),
                    "script".into(),
                    None,
                    shell(root.path()),
                    None
                )
                .await,
            Err(TerminalError::Retiring)
        ));
        assert!(matches!(
            manager.close(&initial.id).await,
            Err(TerminalError::Retiring)
        ));
        assert!(!manager.retire_if_idle());
        assert!(manager.list().await[0].exit_code.is_none());
        drop(drain);
        manager.close(&initial.id).await?;
        assert!(manager.list().await.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn commit_reaps_owned_shell_and_script_before_retiring() -> Result<(), TerminalError> {
        let root = tempfile::tempdir()?;
        let manager = TerminalManager::default();
        let interactive = manager.create(shell(root.path())).await?;
        let script = manager
            .start_script(
                "scope".into(),
                "script".into(),
                Some(43210),
                shell(root.path()),
                None,
            )
            .await?;
        let owned = [
            manager.get(&interactive.id)?,
            manager.get(&script.terminal_id)?,
        ];
        let drain = manager.prepare_drain()?;
        assert_eq!(drain.terminals.len(), 2);
        assert_eq!(drain.scripts["scope"], [script]);
        assert!(matches!(
            manager.stop_script("scope".into(), "script".into()).await,
            Err(TerminalError::Retiring)
        ));
        drain.commit().await?;
        assert!(
            owned
                .iter()
                .all(|terminal| *terminal.exit.borrow() == Exit::Reaped)
        );
        assert!(manager.list().await.is_empty());
        assert!(manager.script_inventory().is_empty());
        assert!(matches!(
            manager.create(shell(root.path())).await,
            Err(TerminalError::Retiring)
        ));
        Ok(())
    }

    #[tokio::test]
    async fn unconfirmed_exit_is_retained_and_reopens_admission() -> Result<(), TerminalError> {
        let root = tempfile::tempdir()?;
        let manager = TerminalManager::default();
        let initial = manager.create(shell(root.path())).await?;
        let unconfirmed = manager.get(&initial.id)?;
        stop_and_reap(&unconfirmed, true).await?;
        // Inject the failed-wait outcome only after the real fixture child is reaped.
        unconfirmed.exit.send_replace(Exit::WaitFailed);
        let recovered = manager.create(shell(root.path())).await?;
        let drain = manager.prepare_drain()?;
        assert!(drain.commit().await.is_err());
        assert!(manager.close(&initial.id).await.is_err());
        assert!(manager.get(&recovered.id).is_err());
        assert_eq!(manager.list().await[0].id, initial.id);
        let next = manager.create(shell(root.path())).await?;
        manager.close(&next.id).await?;
        Ok(())
    }
}

#[cfg(test)]
mod resize_tests {
    use super::*;

    #[cfg(unix)]
    #[tokio::test]
    async fn activity_capability_expires_on_exit_and_removal() {
        use tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            net::TcpStream,
            time::timeout,
        };

        let (manager, _server) = crate::activity_http::serve().await.unwrap();
        let authority = manager
            .2
            .as_deref()
            .unwrap()
            .strip_prefix("http://")
            .unwrap()
            .split('/')
            .next()
            .unwrap();
        let mut updates = manager.subscribe_activity();
        let dir = tempfile::tempdir().unwrap();
        let options = || CreateTerminal {
            default_colors: None,
            cwd: dir.path().into(),
            program: "/bin/sh".into(),
            args: vec!["-c".into(), "IFS= read -r line".into()],
            env: BTreeMap::new(),
            rows: 5,
            cols: 40,
        };
        let first = manager.create(options()).await.unwrap();
        let second = manager.create(options()).await.unwrap();
        let token = manager
            .get(&first.id)
            .unwrap()
            .activity_token
            .clone()
            .unwrap();
        let report = |id: String, host: String, signal: &'static str| {
            let token = token.clone();
            async move {
                timeout(Duration::from_secs(3), async {
                    let body = serde_json::json!({"terminalId": id, "token": token, "state": signal});
                    let mut socket = TcpStream::connect(authority).await.unwrap();
                    let request = format!("POST /api/terminal-activity HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.to_string().len());
                    socket.write_all(request.as_bytes()).await.unwrap();
                    let mut response = Vec::new();
                    socket.read_to_end(&mut response).await.unwrap();
                    String::from_utf8(response).unwrap()
                }).await.unwrap()
            }
        };
        let next = |mut updates: broadcast::Receiver<TerminalActivityUpdate>| async move {
            let update = timeout(Duration::from_secs(3), updates.recv())
                .await
                .unwrap()
                .unwrap();
            (updates, update)
        };
        assert!(
            report(first.id.clone(), "example.invalid".into(), "running")
                .await
                .starts_with("HTTP/1.1 403")
        );
        assert!(
            report(second.id.clone(), authority.into(), "running")
                .await
                .starts_with("HTTP/1.1 403")
        );
        assert!(
            report(first.id.clone(), authority.into(), "bad-state")
                .await
                .starts_with("HTTP/1.1 400")
        );
        assert!(updates.try_recv().is_err());
        assert!(
            report(first.id.clone(), authority.into(), "running")
                .await
                .starts_with("HTTP/1.1 204")
        );
        let (updates, event) = next(updates).await;
        assert_eq!(event.terminal_id, first.id);
        assert_eq!(
            event.activity.unwrap().state,
            TerminalActivityState::Working
        );

        manager.input(&first.id, b"exit\n".to_vec()).await.unwrap();
        let (updates, event) = next(updates).await;
        assert_eq!(event.terminal_id, first.id);
        assert_eq!(event.activity, None);
        assert!(
            report(first.id.clone(), authority.into(), "running")
                .await
                .starts_with("HTTP/1.1 403")
        );
        manager.close(&first.id).await.unwrap();
        let (_updates, event) = next(updates).await;
        assert_eq!(event.terminal_id, first.id);
        assert_eq!(event.activity, None);
        assert!(manager.list().await.iter().all(|info| info.id != first.id));
        assert!(
            report(first.id, authority.into(), "running")
                .await
                .starts_with("HTTP/1.1 403")
        );
        manager.close(&second.id).await.unwrap();
    }

    #[test]
    fn replay_preserves_hard_breaks_and_soft_wraps_across_history_and_viewport() {
        let (_, rows, cols) = dimensions(3, 6).unwrap();
        let mut source = vt100::Parser::new(rows, cols, 20);
        source.process(
            b"hard!!\r\n\r\n00000011111122222233333344444455555566\r\n\
                \x1b[31;4mABCDE!\x1b[0m\x1b[44m\x1b[?1h\x1b[?25l\x1b[?2004h",
        );
        let replay = TerminalReplay::from_screen(source.screen_mut(), 17, 20, 0);
        assert_eq!(replay.revision, 17);
        assert_eq!((replay.rows, replay.cols), (3, 6));
        assert_eq!(replay.retained_history, 7);

        let mut restored = vt100::Parser::new(rows, cols, 20);
        restored.process(&replay.ansi);
        assert!(restored.screen().scrollback_len() >= 6);
        assert_eq!(source.screen().scrollback(), 0);
        assert!(
            restored
                .screen()
                .contents()
                .replace('\n', "")
                .contains("55555566ABCDE!")
        );
        assert_eq!(restored.screen().cursor_position(), (2, 6));
        assert!(restored.screen().application_cursor());
        assert!(restored.screen().bracketed_paste());
        assert!(restored.screen().hide_cursor());
        assert!(restored.screen().cell(2, 5).unwrap().underline());
        assert_eq!(
            restored.screen().cell(2, 5).unwrap().fgcolor(),
            vt100::Color::Idx(1)
        );

        source.screen_mut().set_scrollback(0);
        restored.screen_mut().set_scrollback(0);
        source.process(b"x");
        restored.process(b"x");
        assert_eq!(restored.screen().contents(), source.screen().contents());
        assert_eq!(restored.screen().cursor_position(), (2, 1));
        assert_eq!(
            restored.screen().cell(2, 0).unwrap().bgcolor(),
            vt100::Color::Idx(4)
        );
    }

    #[test]
    fn replay_keeps_wide_cells_and_erased_continuation_cells() {
        let (_, rows, cols) = dimensions(3, 6).unwrap();
        let mut source = vt100::Parser::new(rows, cols, 20);
        source.process("1234界xy\x1b[2;1H\x1b[X\x1b[2;4Hq\r\nlast\r\nmore".as_bytes());
        assert_eq!(source.screen().scrollback_len(), 1);
        source.screen_mut().set_scrollback(1);
        assert!(source.screen().row_wrapped(0));
        let replay = TerminalReplay::from_screen(source.screen_mut(), 0, 20, 0);

        let mut restored = vt100::Parser::new(rows, cols, 20);
        restored.process(&replay.ansi);
        assert_eq!(restored.screen().contents(), " y q\nlast\nmore");
        assert!(!restored.screen().cell(0, 0).unwrap().has_contents());
        restored.screen_mut().set_scrollback(1);
        assert!(restored.screen().row_wrapped(0));
        assert!(restored.screen().cell(0, 4).unwrap().is_wide());
        assert!(restored.screen().cell(0, 5).unwrap().is_wide_continuation());
        assert_eq!(restored.screen().contents(), "1234界 y q\nlast");
    }

    #[test]
    fn limited_replay_keeps_the_newest_rows_and_omits_old_padding() {
        let (_, rows, cols) = dimensions(2, 4).unwrap();
        let mut source = vt100::Parser::new(rows, cols, 20);
        source.process(b"old\r\nabcdEFGHijk\r\nlast");
        let replay = TerminalReplay::from_screen(source.screen_mut(), 0, 1, 0);
        assert_eq!(replay.retained_history, 1);
        let mut restored = vt100::Parser::new(rows, cols, 20);
        restored.process(&replay.ansi);
        assert_eq!(restored.screen().scrollback_len(), 1);
        restored.screen_mut().set_scrollback(1);
        assert_eq!(restored.screen().contents(), "EFGHijk");
        assert!(restored.screen().row_wrapped(0));
    }

    #[test]
    fn replay_byte_limit_keeps_recent_history_and_reports_the_exact_count() {
        let (_, rows, cols) = dimensions(2, 500).unwrap();
        let mut source = vt100::Parser::new(rows, cols, 1000);
        let styled = "\x1b[38;2;100;101;102ma\x1b[38;2;250;251;252mb".repeat(240);
        for index in 0..500 {
            let line = format!("\x1b[0mrow-{index:03}:{styled}\r\n");
            source.process(line.as_bytes());
        }
        source.process(b"\x1b[0mvisible\r\ntail");
        assert_eq!(source.screen().scrollback_len(), 500);

        let replay = TerminalReplay::from_screen(source.screen_mut(), 0, 1000, 0);
        assert!(replay.ansi.len() <= MAX_REPLAY_BYTES);
        assert!((1..500).contains(&replay.retained_history));
        let mut restored = vt100::Parser::new(rows, cols, 1000);
        restored.process(&replay.ansi);
        assert_eq!(restored.screen().scrollback_len(), replay.retained_history);
        assert_eq!(restored.screen().contents(), "visible\ntail");
        restored
            .screen_mut()
            .set_scrollback(replay.retained_history);
        assert!(
            restored
                .screen()
                .contents()
                .starts_with(&format!("row-{:03}:", 500 - replay.retained_history))
        );
        restored.screen_mut().set_scrollback(1);
        assert!(restored.screen().contents().starts_with("row-499:"));
    }

    #[test]
    fn height_changes_keep_the_cursor_rows_and_round_trip_the_replay() {
        let (_, rows, cols) = dimensions(4, 20).unwrap();
        let mut state = Screen {
            info: TerminalInfo {
                id: "resize-fixture".into(),
                cwd: PathBuf::new(),
                program: PathBuf::new(),
                rows: rows.get(),
                cols: cols.get(),
                pid: None,
                exit_code: None,
                workspace: None,
                name: None,
                activity: None,
            },
            parser: vt100::Parser::new_with_callbacks(
                rows,
                cols,
                10,
                crate::keys::InputModes::default(),
            ),
            revision: 1,
            closed: false,
        };
        state
            .parser
            .process(b"one\r\ntwo\r\nthree\r\n\x1b[31mfour\x1b[0m\x1b[?1h");
        let (_, short, _) = dimensions(2, cols.get()).unwrap();
        state.parser.set_size(short, cols);
        state.info.rows = short.get();
        assert_eq!(state.parser.screen().contents(), "three\nfour");
        let captured = state
            .capture_lines(TerminalCaptureOptions::default())
            .unwrap();
        assert_eq!(captured.lines, ["one", "two", "three", "four"]);

        let replay = state.capture();
        assert_eq!(replay.retained_history, 2);
        let mut restored = vt100::Parser::new(short, cols, 10);
        restored.process(&replay.ansi);
        assert_eq!(restored.screen().contents(), "three\nfour");
        assert_eq!(
            restored.screen().cell(1, 0).unwrap().fgcolor(),
            vt100::Color::Idx(1)
        );
        assert!(restored.screen().application_cursor());

        state
            .parser
            .process(b"\x1b[>7u\x1b[?9001h\x1b[?2004h\x1b[?");
        state.parser.process(b"u");
        assert_eq!(state.parser.callbacks_mut().take_replies(), b"\x1b[?7u");
        let modes = state.capture();
        for snapshot in [&modes, &modes.with_history_limit(0).unwrap()] {
            let mut reader = vt100::Parser::new_with_callbacks(
                short,
                cols,
                10,
                crate::keys::InputModes::default(),
            );
            reader.process(&snapshot.ansi);
            assert_eq!(reader.screen().contents(), "three\nfour");
            assert!(reader.screen().bracketed_paste());
            assert!(reader.screen().application_cursor());
            assert_eq!(reader.callbacks().replay(), b"\x1b[=7;1u\x1b[?9001h");
            assert!(reader.callbacks_mut().take_replies().is_empty());
        }
        state.parser.process(b"\x1b[<u\x1b[?9001l");
        assert!(state.parser.callbacks().replay().is_empty());

        state.parser.set_size(rows, cols);
        state.info.rows = rows.get();
        assert_eq!(state.parser.screen().contents(), "one\ntwo\nthree\nfour");
        assert_eq!(state.capture().retained_history, 0);
    }
}
