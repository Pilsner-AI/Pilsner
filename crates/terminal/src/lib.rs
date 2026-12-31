//! A host-local PTY manager and versioned worker control protocol.

mod activity;
mod activity_http;
mod keys;
mod manager;
mod mouse;
mod palette;
mod wire;
#[cfg(unix)]
mod zsh;

pub use activity::{
    TerminalActivity, TerminalActivityAttentionReason, TerminalActivityState,
    TerminalActivityUpdate,
};
pub use manager::{
    CreateTerminal, MAX_SCRIPT_WAIT_MS, ScriptInfo, ScriptRunResult, ScriptUnavailableReason,
    TerminalCapture, TerminalCaptureOptions, TerminalError, TerminalInfo, TerminalManager,
    TerminalOutput, TerminalReplay,
};
pub use mouse::{MouseAction, TerminalMouse};
pub use palette::TerminalColors;
pub use wire::{PreparedDrain, TerminalClient, WorkerDescriptor, serve_worker};
