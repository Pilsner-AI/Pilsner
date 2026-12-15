use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    io::{Read, Write},
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tokio::sync::broadcast;

const HISTORY_ROWS: usize = 10_000;
const MAX_REPLAY_BYTES: usize = 4 * 1024 * 1024;
const MAX_INPUT_BYTES: usize = 256 * 1024;
const MAX_ACTIVE: usize = 64;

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
    #[error("terminal quota exceeded")]
    Capacity,
    #[error("terminal worker protocol error: {0}")]
    Protocol(String),
    #[error("terminal worker authentication failed")]
    Authentication,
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalOutput {
    pub revision: u64,
    #[serde(with = "crate::wire::bytes")]
    pub bytes: Vec<u8>,
}

struct Screen {
    info: TerminalInfo,
    parser: vt100::Parser,
    revision: u64,
}

impl Screen {
    fn capture(&mut self) -> TerminalReplay {
        let (rows, cols) = (self.info.rows, self.info.cols);
        let screen = self.parser.screen_mut();
        screen.set_scrollback(usize::MAX);
        let retained_history = screen.scrollback();
        let mut ansi = Vec::new();
        let visible = usize::from(rows);
        let mut remaining = retained_history;
        // Take the same cut for busy terminals and quiescent terminals. Do
        // not hold a second backing grid or log all PTY bytes during output.
        'history: while remaining > 0 {
            screen.set_scrollback(remaining);
            let count = remaining.min(visible);
            for row in screen.rows_formatted(0, cols).take(count) {
                if ansi.len() + row.len() + 4 > MAX_REPLAY_BYTES {
                    break 'history;
                }
                ansi.extend_from_slice(b"\x1b[0m");
                ansi.extend(row);
                ansi.extend_from_slice(b"\r\n");
            }
            remaining -= count;
        }
        screen.set_scrollback(0);
        // Push the retained lines out of the grid before restoring the
        // actual screen, otherwise the serializer's clear erases them.
        if !ansi.is_empty() {
            for _ in 0..rows {
                ansi.extend_from_slice(b"\r\n");
            }
        }
        ansi.extend(screen.state_formatted());
        TerminalReplay {
            revision: self.revision,
            retained_history,
            rows,
            cols,
            ansi,
        }
    }
}

struct Terminal {
    state: Mutex<Screen>,
    master: Mutex<Box<dyn MasterPty + Send>>,
    writer: Mutex<Box<dyn Write + Send>>,
    killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
    output: broadcast::Sender<TerminalOutput>,
}

#[derive(Clone, Default)]
pub struct TerminalManager(Arc<Mutex<HashMap<String, Arc<Terminal>>>>);

fn pty(err: impl std::fmt::Display) -> TerminalError {
    TerminalError::Pty(err.to_string())
}

fn dimensions(rows: u16, cols: u16) -> Result<PtySize, TerminalError> {
    if rows == 0 || cols == 0 || rows > 500 || cols > 500 {
        return Err(TerminalError::Dimensions);
    }
    Ok(PtySize {
        rows,
        cols,
        pixel_width: 0,
        pixel_height: 0,
    })
}

fn blocking_result(error: tokio::task::JoinError) -> TerminalError {
    pty(error)
}

impl TerminalManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn create(&self, options: CreateTerminal) -> Result<TerminalInfo, TerminalError> {
        let state = self.clone();
        tokio::task::spawn_blocking(move || state.open(options))
            .await
            .map_err(blocking_result)?
    }

    fn open(&self, options: CreateTerminal) -> Result<TerminalInfo, TerminalError> {
        let size = dimensions(options.rows, options.cols)?;
        let mut terminals = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if terminals.len() >= MAX_ACTIVE {
            return Err(TerminalError::Capacity);
        }
        let pair = native_pty_system().openpty(size).map_err(pty)?;
        let mut reader = pair.master.try_clone_reader().map_err(pty)?;
        let writer = pair.master.take_writer().map_err(pty)?;
        let mut cmd = CommandBuilder::new(&options.program);
        cmd.cwd(&options.cwd);
        cmd.args(&options.args);
        for (key, value) in &options.env {
            cmd.env(key, value);
        }
        let id = uuid::Uuid::new_v4().to_string();
        cmd.env("PILSNER_TERMINAL_ID", &id);
        let mut child = pair.slave.spawn_command(cmd).map_err(pty)?;
        drop(pair.slave);
        let info = TerminalInfo {
            id: id.clone(),
            cwd: options.cwd,
            program: options.program,
            rows: options.rows,
            cols: options.cols,
            pid: child.process_id(),
            exit_code: None,
        };
        let (output, _) = broadcast::channel(256);
        let terminal = Arc::new(Terminal {
            state: Mutex::new(Screen {
                info: info.clone(),
                parser: vt100::Parser::new(size.rows, size.cols, HISTORY_ROWS),
                revision: 0,
            }),
            master: Mutex::new(pair.master),
            writer: Mutex::new(writer),
            killer: Mutex::new(child.clone_killer()),
            output,
        });
        terminals.insert(id, terminal.clone());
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
                        state.revision += 1;
                        let _ = owner.output.send(TerminalOutput {
                            revision: state.revision,
                            bytes: buffer[..count].to_vec(),
                        });
                    }
                }
            }
        });
        let owner = Arc::downgrade(&terminal);
        std::thread::spawn(move || {
            let code = child
                .wait()
                .ok()
                .map(|status| status.exit_code())
                .unwrap_or(1);
            if let Some(terminal) = owner.upgrade() {
                terminal
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .info
                    .exit_code = Some(code);
            }
        });
        Ok(info)
    }

    fn get(&self, id: &str) -> Result<Arc<Terminal>, TerminalError> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned()
            .ok_or_else(|| TerminalError::NotFound(id.to_owned()))
    }

    pub async fn list(&self) -> Vec<TerminalInfo> {
        let entries: Vec<_> = self
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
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
            writer.write_all(&bytes)?;
            writer.flush()?;
            Ok(())
        })
        .await
        .map_err(blocking_result)?
    }

    pub async fn resize(&self, id: &str, rows: u16, cols: u16) -> Result<(), TerminalError> {
        let size = dimensions(rows, cols)?;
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
            state.parser.screen_mut().set_size(rows, cols);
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
        let terminal = self.get(id)?;
        tokio::task::spawn_blocking(move || {
            let state = terminal.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.info.exit_code.is_none() {
                terminal
                    .killer
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .kill()?;
            }
            Ok::<_, TerminalError>(())
        })
        .await
        .map_err(blocking_result)??;
        self.0.lock().unwrap_or_else(|e| e.into_inner()).remove(id);
        Ok(())
    }
}
