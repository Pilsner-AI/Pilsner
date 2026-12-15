//! Node-API bridge for the shared Pilsner client engine. No platform or renderer state.
use napi::{Error, Result, Status};
use napi_derive::napi;
use pilsner_client_engine::ClientEngine;

#[napi]
#[derive(Default)]
pub struct NativeEngine {
    engine: ClientEngine,
}

#[napi]
impl NativeEngine {
    #[napi(constructor)]
    pub fn new() -> Self {
        Self::default()
    }

    #[napi]
    pub fn process_timeline(&self, input: String) -> Result<String> {
        response(ClientEngine::process_timeline(input.as_bytes()))
    }

    #[napi]
    pub fn process_workspace(&mut self, input: String) -> Result<String> {
        response(self.engine.process_workspace(input.as_bytes()))
    }
}

fn response(bytes: Option<Vec<u8>>) -> Result<String> {
    let bytes = bytes
        .ok_or_else(|| Error::new(Status::InvalidArg, "Invalid or oversized client projection"))?;
    String::from_utf8(bytes)
        .map_err(|_| Error::new(Status::GenericFailure, "Projection encoding failed"))
}
