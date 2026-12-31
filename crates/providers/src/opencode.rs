//! Read the model inventory used by the OpenCode CLI runtime.
use crate::{LaunchRequest, ProviderError, process::provider_command};
use serde_json::Value;
use std::path::Path;
use std::{process::Stdio, time::Duration};
use tokio::{io::AsyncReadExt, process::Child, time::timeout};

const MAX_BYTES: usize = 1024 * 1024;
const MAX_MODELS: usize = 512;
const MAX_VARIANTS: usize = 64;
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
const SESSION_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, Copy)]
pub(crate) enum RunDialect {
    V1,
    V2 { native_jobs: bool },
}

pub(crate) fn split_run_agent(args: &[String]) -> (&[String], Option<&str>) {
    match args {
        [shared @ .., flag, agent]
            if flag == "--agent" && matches!(agent.as_str(), "build" | "plan") =>
        {
            (shared, Some(agent))
        }
        _ => (args, None),
    }
}

pub(crate) async fn run_dialect(request: &LaunchRequest) -> Result<RunDialect, ProviderError> {
    let invalid = || ProviderError::Unsupported("the OpenCode CLI version for starting a turn");
    let (mut command, program) = provider_command(request)?;
    let mut child = command
        .args(split_run_agent(&request.args).0)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|source| ProviderError::Spawn { program, source })?;
    let budget = request.timeout.unwrap_or(PROBE_TIMEOUT).min(PROBE_TIMEOUT);
    timeout(budget, async {
        let mut bytes = Vec::new();
        child
            .stdout
            .take()
            .ok_or_else(invalid)?
            .take(129)
            .read_to_end(&mut bytes)
            .await?;
        if bytes.len() > 128 || !child.wait().await?.success() {
            return Err(invalid());
        }
        let reported = std::str::from_utf8(&bytes).map_err(|_| invalid())?.trim();
        let (dialect, version) = if let Some(version) = reported.strip_prefix("1.") {
            (RunDialect::V1, version)
        } else if let Some(version) = reported.strip_prefix("opencode v2.") {
            (
                RunDialect::V2 {
                    native_jobs: version == "7.0",
                },
                version,
            )
        } else {
            return Err(invalid());
        };
        let (minor, patch) = version.split_once('.').ok_or_else(invalid)?;
        if [minor, patch]
            .iter()
            .any(|part| part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()))
        {
            return Err(invalid());
        }
        Ok(dialect)
    })
    .await
    .map_err(|_| ProviderError::Timeout)?
}

#[derive(Clone)]
pub struct OpenCodeSession {
    pub id: String,
    pub title: String,
    pub updated_millis: i64,
}

pub(crate) fn session_id(value: &str) -> bool {
    value.starts_with("ses_")
        && (5..=128).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

async fn session_command(request: &LaunchRequest, args: &[&str]) -> Result<Value, ProviderError> {
    let bytes = read_cli(request, args).await?;
    if args.first() == Some(&"session") && bytes.iter().all(|b| b.is_ascii_whitespace()) {
        return Ok(Value::Array(vec![]));
    }
    serde_json::from_slice(&bytes).map_err(|_| invalid_session())
}

pub async fn read_cli(request: &LaunchRequest, args: &[&str]) -> Result<Vec<u8>, ProviderError> {
    let (mut command, program) = provider_command(request)?;
    let mut child = command
        .args(&request.args)
        .env("PWD", &request.cwd)
        .arg("--pure")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|source| ProviderError::Spawn { program, source })?;
    timeout(Duration::from_secs(10), async {
        let mut bytes = Vec::new();
        child
            .stdout
            .take()
            .ok_or_else(invalid_session)?
            .take(SESSION_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .await?;
        if bytes.len() > SESSION_BYTES || !child.wait().await?.success() {
            return Err(invalid_session());
        }
        Ok(bytes)
    })
    .await
    .map_err(|_| ProviderError::Timeout)?
}

pub async fn start_session_server(
    request: &LaunchRequest,
    port: u16,
    password: &str,
) -> Result<Child, ProviderError> {
    use tokio::io::{AsyncBufReadExt, BufReader};
    let (mut command, program) = provider_command(request)?;
    let mut child = command
        .args(&request.args)
        .env("PWD", &request.cwd)
        .env("OPENCODE_SERVER_USERNAME", "opencode")
        .env("OPENCODE_SERVER_PASSWORD", password)
        .args([
            "--pure",
            "serve",
            "--hostname",
            "127.0.0.1",
            "--port",
            &port.to_string(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|source| ProviderError::Spawn { program, source })?;
    let output = child.stdout.take().ok_or_else(invalid_session)?;
    let mut output = BufReader::new(output.take(1024));
    let mut line = String::new();
    timeout(Duration::from_secs(10), output.read_line(&mut line))
        .await
        .map_err(|_| ProviderError::Timeout)??;
    if line.trim() != format!("opencode server listening on http://127.0.0.1:{port}") {
        return Err(invalid_session());
    }
    Ok(child)
}

fn invalid_session() -> ProviderError {
    ProviderError::Protocol("Could not verify the saved OpenCode session".into())
}

pub async fn list_sessions(request: &LaunchRequest) -> Result<Vec<OpenCodeSession>, ProviderError> {
    let payload = session_command(
        request,
        &["session", "list", "--format", "json", "--max-count", "200"],
    )
    .await?;
    let Some(rows) = payload.as_array().filter(|rows| rows.len() <= 200) else {
        return Err(invalid_session());
    };
    Ok(rows
        .iter()
        .filter_map(|row| {
            let id = row["id"].as_str().filter(|id| session_id(id))?;
            let cwd = row["directory"].as_str()?;
            if Path::new(cwd) != request.cwd {
                return None;
            }
            let title = row["title"].as_str()?;
            let updated_millis = row["updated"]
                .as_i64()
                .or_else(|| row["time"]["updated"].as_i64())?;
            Some(OpenCodeSession {
                id: id.into(),
                title: title.chars().take(256).collect(),
                updated_millis,
            })
        })
        .collect())
}

pub async fn export_session(request: &LaunchRequest, id: &str) -> Result<Value, ProviderError> {
    if !session_id(id) {
        return Err(invalid_session());
    }
    let payload = session_command(request, &["export", id]).await?;
    if payload["info"]["id"] != id
        || payload["info"]["directory"].as_str().map(Path::new) != Some(request.cwd.as_path())
        || payload["info"]["revert"].is_object()
        || !payload["messages"]
            .as_array()
            .is_some_and(|rows| !rows.is_empty() && rows.len() <= 512)
    {
        return Err(invalid_session());
    }
    Ok(payload)
}

pub struct SavedOpenCodeTurn {
    pub id: String,
    pub prompt: String,
    pub response: String,
}

pub async fn read_import(
    request: &LaunchRequest,
    id: &str,
) -> Result<(String, Vec<SavedOpenCodeTurn>), ProviderError> {
    let payload = export_session(request, id).await?;
    let title = payload["info"]["title"]
        .as_str()
        .ok_or_else(invalid_session)?;
    let (messages, remainder) = payload["messages"]
        .as_array()
        .ok_or_else(invalid_session)?
        .as_chunks::<2>();
    let mut turns = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for pair in messages {
        let user = &pair[0]["info"];
        let assistant = &pair[1]["info"];
        let user_id = user["id"].as_str().ok_or_else(invalid_session)?;
        let assistant_id = assistant["id"].as_str().ok_or_else(invalid_session)?;
        if user["role"] != "user"
            || assistant["role"] != "assistant"
            || user["sessionID"] != id
            || assistant["sessionID"] != id
            || assistant["parentID"] != user_id
            || !assistant["time"]["completed"].is_number()
            || assistant["finish"] != "stop"
            || !assistant["error"].is_null()
            || ![user_id, assistant_id].into_iter().all(|id| {
                id.starts_with("msg_")
                    && (5..=128).contains(&id.len())
                    && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                    && seen.insert(id)
            })
        {
            return Err(invalid_session());
        }
        turns.push(SavedOpenCodeTurn {
            id: user_id.into(),
            prompt: saved_text(&pair[0], id, user_id, false)?,
            response: saved_text(&pair[1], id, assistant_id, true)?,
        });
    }
    if !remainder.is_empty() || turns.is_empty() {
        return Err(invalid_session());
    }
    Ok((
        title
            .chars()
            .filter(|c| !c.is_control())
            .take(256)
            .collect(),
        turns,
    ))
}

fn saved_text(
    message: &Value,
    session: &str,
    id: &str,
    assistant: bool,
) -> Result<String, ProviderError> {
    let mut text = String::new();
    for part in message["parts"].as_array().ok_or_else(invalid_session)? {
        if part["sessionID"] != session || part["messageID"] != id {
            return Err(invalid_session());
        }
        match part["type"].as_str() {
            Some("text") if part["synthetic"] != true && part["ignored"] != true => {
                text.push_str(part["text"].as_str().ok_or_else(invalid_session)?);
            }
            Some("step-start" | "step-finish") if assistant => {}
            _ => return Err(invalid_session()),
        }
    }
    if text.trim().is_empty() || text.len() > 64 * 1024 || text.contains('\0') {
        return Err(invalid_session());
    }
    Ok(text)
}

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
        .env("PWD", &request.cwd)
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
