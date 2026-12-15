//! A host-local PTY manager and versioned worker control protocol.

mod manager;
mod wire;

pub use manager::{
    CreateTerminal, ScriptInfo, TerminalError, TerminalInfo, TerminalManager, TerminalOutput,
    TerminalReplay,
};
pub use wire::{TerminalClient, WorkerDescriptor, serve_worker};
