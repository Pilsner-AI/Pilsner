//! Read the model inventory used by the OpenCode CLI runtime.
use crate::{LaunchRequest, ProviderError, process::provider_command};
use serde_json::Value;
use std::{process::Stdio, time::Duration};
use tokio::{io::AsyncReadExt, process::Child, time::timeout};

const MAX_BYTES: usize = 1024 * 1024;
const MAX_MODELS: usize = 512;
const MAX_VARIANTS: usize = 64;
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

pub struct InventoryModel {
    pub id: String,
    pub variants: Vec<String>,
}

pub(crate) fn is_model_id(id: &str) -> bool {
    id.len() <= 512
        && !id.starts_with('-')
        && !id.contains(|c: char| c.is_whitespace() || c.is_control() || c == '"')
        && id
            .split_once('/')
            .is_some_and(|(provider, model)| !provider.is_empty() && !model.is_empty())
}

pub async fn read_models(mut child: Child) -> Result<Vec<InventoryModel>, ProviderError> {
    let output = child.stdout.take().ok_or_else(invalid_inventory)?;
    let mut bytes = Vec::new();
    output
        .take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() > MAX_BYTES {
        let _ = child.kill().await;
        return Err(invalid_inventory());
    }
    if !child.wait().await?.success() {
        return Err(invalid_inventory());
    }
    let text = std::str::from_utf8(&bytes).map_err(|_| invalid_inventory())?;
    Ok(parse_models(text))
}

fn invalid_inventory() -> ProviderError {
    ProviderError::Protocol("OpenCode model inventory failed".into())
}

fn parse_models(text: &str) -> Vec<InventoryModel> {
    // `models --verbose` prints one provider/model line followed by its JSON
    // object. Plain output uses the same headers without the objects.
    let mut headers = text
        .split_inclusive('\n')
        .scan(0, |offset, line| {
            let start = *offset;
            *offset += line.len();
            Some((start, *offset, line.trim()))
        })
        .filter(|(_, _, line)| is_model_id(line))
        .peekable();
    let mut models = Vec::new();
    while let Some((_, body, id)) = headers.next() {
        let end = headers.peek().map_or(text.len(), |(start, _, _)| *start);
        let (provider, model) = id.split_once('/').expect("validated model ID");
        let detail = serde_json::Deserializer::from_str(&text[body..end])
            .into_iter::<Value>()
            .next()
            .and_then(Result::ok)
            .filter(|v| {
                v["providerID"].as_str() == Some(provider) && v["id"].as_str() == Some(model)
            });
        let variants = detail
            .as_ref()
            .and_then(|v| v["variants"].as_object())
            .into_iter()
            .flat_map(|variants| variants.iter())
            .filter(|(id, value)| {
                id.as_str() != "default"
                    && !id.is_empty()
                    && id.len() <= 512
                    && id.trim() == id.as_str()
                    && !id.chars().any(char::is_control)
                    && value.is_object()
            })
            .take(MAX_VARIANTS)
            .map(|(id, _)| id.clone())
            .collect();
        models.push(InventoryModel {
            id: id.into(),
            variants,
        });
        if models.len() == MAX_MODELS {
            break;
        }
    }
    models
}

pub(crate) async fn verify_variant(request: &LaunchRequest) -> Result<(), ProviderError> {
    let (Some(model), Some(variant)) = (&request.model, &request.thinking_option_id) else {
        return Ok(());
    };
    let (mut command, program) = provider_command(request)?;
    let child = command
        .args(
            request
                .opencode_model_probe_args
                .as_ref()
                .unwrap_or(&request.args),
        )
        .args(["models", "--verbose"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|source| ProviderError::Spawn { program, source })?;
    let budget = request.timeout.unwrap_or(PROBE_TIMEOUT).min(PROBE_TIMEOUT);
    let models = timeout(budget, read_models(child))
        .await
        .map_err(|_| ProviderError::Timeout)??;
    if models
        .iter()
        .find(|entry| &entry.id == model)
        .is_some_and(|entry| entry.variants.contains(variant))
    {
        Ok(())
    } else {
        Err(ProviderError::Unsupported(
            "the requested OpenCode thinking option for this model",
        ))
    }
}
