//! A host-local PTY manager and versioned worker control protocol.

mod keys;
mod manager;
mod wire;

pub use manager::{
    CreateTerminal, ScriptInfo, TerminalCapture, TerminalCaptureOptions, TerminalError,
    TerminalInfo, TerminalManager, TerminalOutput, TerminalReplay,
};
pub use wire::{TerminalClient, WorkerDescriptor, serve_worker};
