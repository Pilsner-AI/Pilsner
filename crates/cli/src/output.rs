//! Output shared by commands that support structured formats.
use clap::ValueEnum;
use serde_json::Value;

#[derive(Clone, Copy, ValueEnum, Default)]
pub(crate) enum Output {
    #[default]
    Table,
    Json,
    Yaml,
}

#[derive(Debug)]
pub(crate) struct RenderedError(pub(crate) String);

impl std::fmt::Display for RenderedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for RenderedError {}

pub(crate) fn structured(output: Output, value: &Value) -> String {
    // JSON is also valid YAML 1.2 and keeps strings lossless, including escapes.
    match output {
        Output::Json => value.to_string(),
        Output::Yaml => format!("---\n{value:#}"),
        Output::Table => unreachable!(),
    }
}
