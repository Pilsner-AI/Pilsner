use crate::{Adapter, Discovered, DiscoveryContext, Mode, Model, Profile, ThinkingOption};
use anyhow::{Context, Result, ensure};
use pilsner_providers::{
    AcpDialect, acp_model_selector, acp_thinking_selector,
    opencode::{InventoryModel, read_models},
};
use serde_json::{Value, json};
use std::{collections::HashSet, path::Path, process::Stdio, time::Duration};
mod commands;
mod goose;
mod muse;
pub(crate) use commands::commands;

use tokio::{
    io::{self, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
    time::{Instant, timeout_at},
};

const MAX_LINE: usize = 256 * 1024;
const MAX_BYTES: usize = 1024 * 1024;
const MAX_LINES: usize = 512;
const MAX_ENTRIES: usize = 512;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ProbeKind {
    Models,
    PlainModels,
    Commands,
}

pub(crate) async fn run(
    id: &str,
    profile: &Profile,
    program: &Path,
    context: &DiscoveryContext,
    deadline: Instant,
) -> Result<Discovered> {
    if profile.adapter == Adapter::Opencode {
        let now = Instant::now();
        let verbose_deadline = now + deadline.saturating_duration_since(now).mul_f64(0.5);
        let verbose = async {
            let child = spawn(
                profile,
                program,
                context,
                verbose_deadline,
                ProbeKind::Models,
            )
            .await?;
            Ok::<_, anyhow::Error>(read_models(child).await?)
        };
        // Leave time for plain discovery if the CLI rejects or stalls on --verbose.
        let inventory = match timeout_at(verbose_deadline, verbose).await {
            Ok(Ok(models)) if !models.is_empty() => models,
            _ => {
                let child =
                    spawn(profile, program, context, deadline, ProbeKind::PlainModels).await?;
                read_models(child).await?
            }
        };
        return finish(Discovered {
            models: inventory
                .into_iter()
                .map(|model| opencode_model(id, model))
                .collect(),
            ..Default::default()
        });
    }
    let mut child = spawn(profile, program, context, deadline, ProbeKind::Models).await?;
    let output = child
        .stdout
        .take()
        .context("Provider stdout could not be opened")?;
    let mut rpc = Rpc::open(&mut child, output)?;
    rpc.strict_msp = profile.adapter == Adapter::Muse;
    let result = match profile.adapter {
        Adapter::Codex => codex(id, &mut rpc, deadline).await,
        Adapter::Acp => acp(id, &mut rpc, profile.acp_dialect, &context.cwd, deadline).await,
        Adapter::Pi | Adapter::Omp => pi(id, &mut rpc).await,
        Adapter::Muse => {
            let reserve = Duration::from_millis(400)
                .min(deadline.saturating_duration_since(Instant::now()) / 3);
            timeout_at(deadline - reserve, muse::catalog(id, &mut rpc))
                .await
                .unwrap_or_else(|_| Err(anyhow::anyhow!("Muse catalog probe timed out")))
        }
        _ => unreachable!(),
    };
    let reap_deadline = if profile.adapter == Adapter::Muse {
        deadline.min(Instant::now() + Duration::from_millis(400))
    } else {
        deadline
    };
    reap(
        &mut child,
        rpc,
        matches!(profile.adapter, Adapter::Acp | Adapter::Muse),
        reap_deadline,
    )
    .await;
    finish(result?)
}

fn opencode_model(provider: &str, entry: InventoryModel) -> Model {
    let mut model = Model::basic(provider, &entry.id, &entry.id);
    if !entry.variants.is_empty() {
        model.default_thinking_option_id = Some("default".into());
        model.thinking_options.push(ThinkingOption {
            id: "default".into(),
            label: "Default".into(),
            description: None,
        });
        model
            .thinking_options
            .extend(entry.variants.into_iter().map(|id| ThinkingOption {
                label: id.clone(),
                id,
                description: None,
            }));
    }
    model
}

async fn spawn(
    profile: &Profile,
    program: &Path,
    context: &DiscoveryContext,
    deadline: Instant,
    kind: ProbeKind,
) -> Result<Child> {
    ensure!(
        crate::scope_allows(profile, context),
        crate::WORKSPACE_REQUIRED
    );
    ensure!(
        context.cwd.is_absolute(),
        "Provider probe requires an absolute working directory"
    );
    let mut command = Command::new(program);
    command
        .current_dir(&context.cwd)
        .env_clear()
        .envs(&context.env)
        .env("PATH", &context.search_path)
        .envs(&profile.env)
        .args(&profile.args)
        .args(&profile.probe_args)
        .stdout(Stdio::piped())
        .stdin(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    match profile.adapter {
        Adapter::Codex => {
            command.arg("app-server");
        }
        Adapter::Muse => {
            command.args(["serve", "--sandbox-network", "proxy-only"]);
        }
        Adapter::Acp => {
            command.env("NO_BROWSER", "true");
        }
        Adapter::Pi => {
            command.args(["--mode", "rpc", "--no-session"]);
        }
        Adapter::Omp => {
            command.args(["--mode", "rpc-ui"]);
            if kind != ProbeKind::Commands {
                command.arg("--no-skills");
            }
            command.args(["--no-session", "--no-title"]);
        }
        Adapter::Opencode => {
            command
                .env("PWD", &context.cwd)
                .arg("models")
                .stdin(Stdio::null());
            if kind == ProbeKind::Models {
                command.arg("--verbose");
            }
        }
        Adapter::Claude | Adapter::Mock => anyhow::bail!("provider uses configured catalog models"),
    }
    // A just-installed executable can still have a writer. ETXTBSY means
    // exec never ran; never retry a process after a protocol failure.
    let mut delays = [5, 15, 40, 80].into_iter().map(Duration::from_millis);
    loop {
        match command.spawn() {
            Ok(child) => return Ok(child),
            Err(error) => {
                if error.kind() == std::io::ErrorKind::ExecutableFileBusy
                    && let Some(delay) = delays.next()
                    && Instant::now() + delay < deadline
                {
                    tokio::time::sleep(delay).await;
                    continue;
                }
                anyhow::bail!(
                    "Failed to start provider catalog process: {:?}",
                    error.kind()
                );
            }
        }
    }
}

const ACP_CLOSE_GRACE: Duration = Duration::from_millis(500);
// A close reply can precede final provider writes and process exit. Both
// phases still share the original discovery deadline, including reaping.
const ACP_EXIT_RESERVE: Duration = Duration::from_secs(1);
const REAP_RESERVE: Duration = Duration::from_millis(25);

fn acp_cleanup_reserve(deadline: Instant) -> Duration {
    (ACP_CLOSE_GRACE + ACP_EXIT_RESERVE + REAP_RESERVE)
        .min(deadline.saturating_duration_since(Instant::now()) / 2)
}

async fn close_acp(rpc: &mut Rpc, session_id: &str, deadline: Instant) {
    let now = Instant::now();
    let exit_reserve =
        (ACP_EXIT_RESERVE + REAP_RESERVE).min(deadline.saturating_duration_since(now) / 3);
    let stop = (now + ACP_CLOSE_GRACE).min(deadline - exit_reserve);
    let _ = timeout_at(
        stop,
        rpc.request(3, "session/close", json!({"sessionId":session_id})),
    )
    .await;
}

async fn reap(child: &mut Child, rpc: Rpc, graceful: bool, deadline: Instant) {
    let Rpc { input, output, .. } = rpc;
    // EOF requests process shutdown without breaking its stdout during final writes.
    drop(input);
    if graceful {
        let now = Instant::now();
        let reserve = REAP_RESERVE.min(deadline.saturating_duration_since(now) / 2);
        let mut drain = output.take(MAX_BYTES as u64);
        let mut sink = io::sink();
        let cooperative = async {
            tokio::select! {
                biased;
                exited = child.wait() => exited.is_ok(),
                drained = io::copy(&mut drain, &mut sink) => {
                    // A closed stream is not proof the process exited. If the
                    // output budget was exhausted, fall back to a forced stop.
                    drained.is_ok_and(|bytes| bytes < MAX_BYTES as u64)
                        && child.wait().await.is_ok()
                }
            }
        };
        if timeout_at(deadline - reserve, cooperative)
            .await
            .is_ok_and(|exited| exited)
        {
            return;
        }
    } else {
        drop(output);
    }
    let _ = child.start_kill();
    let _ = timeout_at(deadline, child.wait()).await;
}

fn supports_acp_close(init: &Value) -> bool {
    init.pointer("/agentCapabilities/sessionCapabilities/close")
        .is_some_and(|v| !v.is_null() && v != false)
}

fn finish(mut result: Discovered) -> Result<Discovered> {
    ensure!(
        result.models.len() <= MAX_ENTRIES && result.modes.len() <= MAX_ENTRIES,
        "Provider catalog exceeded entry limit"
    );
    let mut ids = HashSet::new();
    result.models.retain(|m| ids.insert(m.id.clone()));
    ids.clear();
    result.modes.retain(|m| ids.insert(m.id.clone()));
    Ok(result)
}

struct Rpc {
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    scratch: Vec<u8>,
    bytes: usize,
    lines: usize,
    strict_msp: bool,
}

impl Rpc {
    fn open(child: &mut Child, output: ChildStdout) -> Result<Self> {
        Ok(Self {
            input: child
                .stdin
                .take()
                .context("Provider stdin could not be opened")?,
            output: BufReader::new(output),
            bytes: 0,
            lines: 0,
            strict_msp: false,
            scratch: Vec::new(),
        })
    }

    async fn send(&mut self, value: Value) -> Result<()> {
        let mut data = serde_json::to_vec(&value)?;
        data.push(b'\n');
        self.input
            .write_all(&data)
            .await
            .map_err(|_| anyhow::anyhow!("Provider closed its catalog input"))?;
        Ok(())
    }

    async fn next_reply_or_notification(&mut self) -> Result<Option<Value>> {
        loop {
            self.scratch.clear();
            loop {
                let buf = self.output.fill_buf().await?;
                if buf.is_empty() {
                    return Ok(None);
                }
                let split = buf.iter().position(|b| *b == b'\n');
                let len = split.map_or(buf.len(), |x| x + 1);
                self.bytes += len;
                ensure!(
                    self.scratch.len() + len <= MAX_LINE && self.bytes <= MAX_BYTES,
                    "Provider catalog output exceeded byte limit"
                );
                self.scratch.extend_from_slice(&buf[..len]);
                self.output.consume(len);
                if split.is_some() {
                    break;
                }
            }
            self.lines += 1;
            ensure!(
                self.lines <= MAX_LINES,
                "Provider catalog output exceeded frame limit"
            );
            let Ok(value) = serde_json::from_slice::<Value>(&self.scratch) else {
                ensure!(!self.strict_msp, "Muse returned malformed MSP JSON");
                continue;
            };
            if self.strict_msp {
                ensure!(
                    value["jsonrpc"] == "2.0",
                    "Muse returned an invalid MSP frame"
                );
                if let Some(method) = value.get("method") {
                    ensure!(
                        method.as_str().is_some_and(|s| !s.is_empty()),
                        "Muse returned an invalid MSP method"
                    );
                } else {
                    ensure!(
                        value.get("id").is_some()
                            && (value.get("result").is_some() ^ value.get("error").is_some()),
                        "Muse returned an invalid MSP reply"
                    );
                    ensure!(
                        !value["id"].is_null(),
                        "Muse returned an uncorrelated MSP reply"
                    );
                }
            }
            if value.get("method").is_some()
                && let Some(request_id) = value.get("id")
            {
                self.send(json!({"jsonrpc":"2.0","id":request_id,"error":{"code":-32601,"message":"Catalog discovery does not expose client methods"}})).await?;
                continue;
            }
            return Ok(Some(value));
        }
    }

    async fn reply(&mut self, id: &Value) -> Result<Value> {
        self.reply_with_notifications(id, |_| {}).await
    }

    async fn reply_with_notifications(
        &mut self,
        id: &Value,
        mut notify: impl FnMut(Value),
    ) -> Result<Value> {
        while let Some(value) = self.next_reply_or_notification().await? {
            if value.get("method").is_some() {
                notify(value);
                continue;
            }
            if value.get("id") != Some(id) {
                continue;
            }
            ensure!(
                !value.get("error").is_some_and(|e| !e.is_null()) && value["success"] != false,
                "Provider rejected its catalog request"
            );
            return Ok(value);
        }
        anyhow::bail!("Provider closed without returning its catalog")
    }

    async fn request(&mut self, id: u64, method: &str, params: Value) -> Result<Value> {
        self.send(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))
            .await?;
        self.reply(&json!(id))
            .await?
            .get("result")
            .cloned()
            .context("Provider catalog response has no result")
    }
}

fn text<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v[key]
        .as_str()
        .filter(|s| !s.trim().is_empty() && s.len() <= 512 && !s.contains('\0'))
}

async fn init_codex(rpc: &mut Rpc) -> Result<Value> {
    let initialized = rpc.request(1,"initialize",json!({"clientInfo":{"name":"pilsner","title":"Pilsner","version":env!("CARGO_PKG_VERSION")},"capabilities":{"experimentalApi":true}})).await?;
    rpc.send(json!({"jsonrpc":"2.0","method":"initialized","params":{}}))
        .await?;
    Ok(initialized)
}

async fn codex(id: &str, rpc: &mut Rpc, deadline: Instant) -> Result<Discovered> {
    let initialized = init_codex(rpc).await?;
    // Since 0.156, Codex accepts Flex even when model/list omits it.
    let supports_flex = pilsner_providers::codex_server_version(&initialized["userAgent"])
        .is_some_and(|v| v >= (0, 156, 0));
    let mut cursor = None::<String>;
    let mut models = Vec::new();
    for seq in 2..10 {
        let result = rpc
            .request(
                seq,
                "model/list",
                cursor
                    .as_ref()
                    .map_or_else(|| json!({}), |c| json!({"cursor":c})),
            )
            .await?;
        let data = result["data"]
            .as_array()
            .context("Codex model list is malformed")?;
        ensure!(
            models.len() + data.len() <= MAX_ENTRIES,
            "Codex model list exceeded entry limit"
        );
        for item in data {
            let Some(model_id) = text(item, "id").or_else(|| text(item, "model")) else {
                continue;
            };
            let mut model =
                Model::basic(id, model_id, text(item, "displayName").unwrap_or(model_id));
            model.description = text(item, "description").map(str::to_owned);
            model.is_default = item["isDefault"] == true;
            model.context_window_max_tokens = item["contextWindow"].as_u64();
            model.default_thinking_option_id =
                text(item, "defaultReasoningEffort").map(str::to_owned);
            if let Some(efforts) = item["supportedReasoningEfforts"].as_array() {
                model.thinking_options = efforts
                    .iter()
                    .filter_map(|effort| {
                        let id = text(effort, "reasoningEffort")?;
                        Some(ThinkingOption {
                            id: id.to_owned(),
                            label: id.to_owned(),
                            description: text(effort, "description").map(str::to_owned),
                        })
                    })
                    .take(16)
                    .collect();
            }
            let mut seen = HashSet::new();
            model.controls.tiers = item["serviceTiers"]
                .as_array()
                .into_iter()
                .flatten()
                .take(32)
                .filter_map(|tier| serde_json::from_value::<crate::ServiceTier>(tier.clone()).ok())
                .filter(|t| {
                    !t.id.is_empty()
                        && t.id != "default"
                        && t.id.len() <= 128
                        && t.id
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))
                        && !t.name.trim().is_empty()
                        && t.name.len() <= 128
                        && t.description.len() <= 1024
                        && seen.insert(t.id.clone())
                })
                .collect();
            if supports_flex && !seen.contains("flex") {
                model.controls.tiers.insert(
                    0,
                    crate::ServiceTier {
                        id: "flex".into(),
                        name: "Flex".into(),
                        description: "Slower processing, reduced usage".into(),
                    },
                );
            }
            models.push(model);
        }
        let Some(next) = text(&result, "nextCursor") else {
            ensure!(
                !models.is_empty() || data.is_empty(),
                "Codex model list did not contain usable IDs"
            );
            // Older servers may not have this optional RPC. Do not discard
            // successful model discovery when they decline or do not reply.
            let until =
                (Instant::now() + Duration::from_secs(2)).min(deadline - Duration::from_millis(20));
            if until > Instant::now()
                && let Ok(Ok(modes)) =
                    timeout_at(until, rpc.request(10, "collaborationMode/list", json!({}))).await
                && let Some(modes) = modes["data"].as_array()
                && ["plan", "default"]
                    .iter()
                    .all(|kind| modes.iter().any(|entry| entry["mode"] == *kind))
            {
                for model in &mut models {
                    model.controls.plan = true;
                }
            }
            return Ok(Discovered {
                models,
                ..Default::default()
            });
        };
        ensure!(
            cursor.as_deref() != Some(next),
            "Codex model pagination made no progress"
        );
        cursor = Some(next.to_owned());
    }
    anyhow::bail!("Codex model pagination exceeded page limit")
}

async fn pi(id: &str, rpc: &mut Rpc) -> Result<Discovered> {
    let key = "pilsner-catalog";
    rpc.send(json!({"type":"get_available_models","id":key}))
        .await?;
    let result = rpc.reply(&json!(key)).await?;
    ensure!(
        result["type"] == "response"
            && result["success"] == true
            && result["command"] == "get_available_models",
        "Invalid Pi/Omp model reply"
    );
    let data = result["data"]["models"]
        .as_array()
        .context("Pi/Omp model list is malformed")?;
    ensure!(
        data.len() <= MAX_ENTRIES,
        "Pi/Omp model list exceeded entry limit"
    );
    let models: Vec<_> = data
        .iter()
        .filter_map(|item| {
            let name = text(item, "id")?;
            let model_id = text(item, "provider")
                .map_or_else(|| name.into(), |provider| format!("{provider}/{name}"));
            let mut model = Model::basic(id, &model_id, text(item, "name").unwrap_or(name));
            model.context_window_max_tokens = item["contextWindow"].as_u64();
            Some(model)
        })
        .collect();
    ensure!(
        !models.is_empty() || data.is_empty(),
        "Pi/Omp catalog did not contain usable IDs"
    );
    Ok(Discovered {
        models,
        ..Default::default()
    })
}

async fn init_acp(rpc: &mut Rpc) -> Result<Value> {
    let init=rpc.request(1,"initialize",json!({
        "protocolVersion":1,"clientCapabilities":{},
        "clientInfo":{"name":"pilsner","title":"Pilsner","version":env!("CARGO_PKG_VERSION")}
    })).await?;
    ensure!(
        init["protocolVersion"] == 1,
        "Unsupported ACP protocol version"
    );
    Ok(init)
}

async fn acp(
    id: &str,
    rpc: &mut Rpc,
    dialect: AcpDialect,
    cwd: &Path,
    deadline: Instant,
) -> Result<Discovered> {
    let init = init_acp(rpc).await?;
    let result = rpc
        .request(2, "session/new", json!({"cwd":cwd,"mcpServers":[]}))
        .await?;
    let session_id = text(&result, "sessionId").context("ACP catalog returned no session ID")?;
    let discovery = async {
        let mut discovered = acp_catalog(id, &result, dialect)?;
        if dialect == AcpDialect::Antigravity && !discovered.models.is_empty() {
            let stop = deadline - acp_cleanup_reserve(deadline);
            timeout_at(
                stop,
                antigravity_thinking(rpc, session_id, &result, &mut discovered.models),
            )
            .await
            .context("Antigravity model discovery timed out")??;
        }
        if dialect == AcpDialect::Goose
            && let Some(models) =
                goose::models(id, rpc, deadline - acp_cleanup_reserve(deadline)).await
        {
            discovered.models = models;
        }
        Ok(discovered)
    }
    .await;
    if supports_acp_close(&init) {
        close_acp(rpc, session_id, deadline).await;
    }
    discovery
}

fn acp_catalog(id: &str, result: &Value, dialect: AcpDialect) -> Result<Discovered> {
    let per_model = dialect == AcpDialect::Antigravity;
    let model_state = &result["models"];
    let mode_state = &result["modes"];
    let (model_select, model_options) = options(result, "model")?;
    let (thinking_default, thinking_options) = if per_model {
        (None, Vec::new())
    } else {
        options(result, "thought_level")?
    };
    let default_model;
    let mut models: Vec<_> = if let Some(available) = model_state["availableModels"]
        .as_array()
        .filter(|list| !list.is_empty())
    {
        ensure!(
            available.len() <= MAX_ENTRIES,
            "ACP models exceeded entry limit"
        );
        default_model = text(model_state, "currentModelId");
        available
            .iter()
            .filter_map(|item| {
                let model_id = text(item, "modelId")?;
                let mut model = Model::basic(id, model_id, text(item, "name").unwrap_or(model_id));
                model.description = text(item, "description").map(str::to_owned);
                model.is_default = Some(model_id) == default_model;
                if !per_model {
                    apply_acp_thinking(
                        &mut model,
                        &item["_meta"],
                        thinking_default,
                        &thinking_options,
                    );
                }
                Some(model)
            })
            .collect()
    } else {
        default_model = model_select;
        model_options
            .into_iter()
            .map(|choice| {
                let mut model = Model::basic(id, choice.id, choice.name);
                model.description = choice.desc.map(str::to_owned);
                model.is_default = Some(choice.id) == default_model;
                if !per_model {
                    apply_acp_thinking(
                        &mut model,
                        choice.meta,
                        thinking_default,
                        &thinking_options,
                    );
                }
                model
            })
            .collect()
    };
    let policy = (dialect == AcpDialect::Hermes)
        .then(|| hermes_policy(result))
        .flatten();
    let fallback_modes = if policy.is_none() {
        options(result, "mode")?
    } else {
        (None, Vec::new())
    };
    let default_mode;
    let mut modes: Vec<_> = if let Some((selected, choices)) = policy {
        default_mode = selected;
        choices.into_iter().map(mode_choice).collect()
    } else if let Some(available) = mode_state["availableModes"]
        .as_array()
        .filter(|list| !list.is_empty())
    {
        ensure!(
            available.len() <= MAX_ENTRIES,
            "ACP modes exceeded entry limit"
        );
        default_mode = text(mode_state, "currentModeId");
        available
            .iter()
            .filter_map(|item| {
                let value = text(item, "id")?;
                Some(Mode {
                    id: value.into(),
                    label: text(item, "name").unwrap_or(value).into(),
                    description: text(item, "description").map(str::to_owned),
                    icon: None,
                })
            })
            .collect()
    } else {
        let (mode_select, mode_options) = fallback_modes;
        default_mode = mode_select;
        mode_options.into_iter().map(mode_choice).collect()
    };
    ensure!(
        model_state["availableModels"]
            .as_array()
            .is_none_or(|v| v.is_empty())
            || !models.is_empty(),
        "ACP model catalog has no valid entries"
    );
    ensure!(
        mode_state["availableModes"]
            .as_array()
            .is_none_or(|v| v.is_empty())
            || !modes.is_empty(),
        "ACP mode catalog has no valid entries"
    );
    if dialect == AcpDialect::Hermes {
        modes.retain(|mode| !matches!(mode.id.as_str(), "full-access" | "full_access"));
    }
    if let Some(default) = default_model {
        for model in &mut models {
            model.is_default = model.id == default;
        }
    }
    Ok(Discovered {
        models,
        default_mode: default_mode
            .filter(|id| modes.iter().any(|mode| mode.id == *id))
            .map(str::to_owned),
        modes,
    })
}

async fn antigravity_thinking(
    rpc: &mut Rpc,
    session: &str,
    opening: &Value,
    models: &mut [Model],
) -> Result<()> {
    ensure!(
        models.len() <= 32,
        "Antigravity model probe exceeded selection limit"
    );
    let model_selector = acp_model_selector(&opening["configOptions"])
        .context("Antigravity did not advertise a model selector")?;
    let config_id = text(model_selector, "id").context("Antigravity model selector has no ID")?;
    let original = text(model_selector, "currentValue")
        .context("Antigravity did not report its current model")?;
    ensure!(
        models.iter().any(|model| model.id == original),
        "Antigravity current model is not advertised"
    );
    let mut state = opening.clone();
    let mut current = original.to_owned();
    let mut seen = HashSet::new();
    let mut next_id = 10;
    for model in models {
        ensure!(
            seen.insert(model.id.clone()),
            "Antigravity repeated a model ID"
        );
        if current != model.id {
            state = antigravity_select(rpc, next_id, session, config_id, &model.id).await?;
            next_id += 1;
            current.clone_from(&model.id);
        }
        let (selected, choices) = options(&state, "thought_level")?;
        apply_acp_thinking(model, &Value::Null, selected, &choices);
    }
    if current != original {
        antigravity_select(rpc, next_id, session, config_id, original).await?;
    }
    Ok(())
}

async fn antigravity_select(
    rpc: &mut Rpc,
    id: u64,
    session: &str,
    config_id: &str,
    model: &str,
) -> Result<Value> {
    let result = rpc
        .request(
            id,
            "session/set_config_option",
            json!({
                "sessionId":session,"configId":config_id,"value":model
            }),
        )
        .await?;
    let selector = acp_model_selector(&result["configOptions"])
        .context("Antigravity did not return its model selector")?;
    ensure!(
        selector["id"] == config_id && selector["currentValue"] == model,
        "Antigravity did not confirm the selected model"
    );
    Ok(result)
}

struct Choice<'a> {
    id: &'a str,
    name: &'a str,
    desc: Option<&'a str>,
    meta: &'a Value,
}

fn options<'a>(session: &'a Value, category: &str) -> Result<(Option<&'a str>, Vec<Choice<'a>>)> {
    let options = &session["configOptions"];
    let selector = match category {
        "model" => acp_model_selector(options),
        "thought_level" => acp_thinking_selector(options, None),
        _ => options.as_array().and_then(|options| {
            options
                .iter()
                .find(|opt| opt["category"] == category && opt["type"] == "select")
        }),
    };
    let Some(selector) = selector else {
        return Ok((None, Vec::new()));
    };
    selector_choices(selector)
}

fn hermes_policy(session: &Value) -> Option<(Option<&str>, Vec<Choice<'_>>)> {
    let selector = session["configOptions"]
        .as_array()?
        .iter()
        .find(|opt| opt["id"] == "edit_approval_policy" && opt["type"] == "select")?;
    let (selected, mut choices) = selector_choices(selector).ok()?;
    choices.retain(|choice| matches!(choice.id, "ask" | "workspace_session" | "session"));
    (!choices.is_empty()).then_some((selected, choices))
}

fn mode_choice(choice: Choice<'_>) -> Mode {
    Mode {
        id: choice.id.into(),
        label: choice.name.into(),
        description: choice.desc.map(str::to_owned),
        icon: None,
    }
}

fn selector_choices(selector: &Value) -> Result<(Option<&str>, Vec<Choice<'_>>)> {
    let mut options = Vec::new();
    if let Some(list) = selector["options"].as_array() {
        for item in list {
            if let Some(group) = item["options"].as_array() {
                options.extend(group.iter().filter_map(choice).take(MAX_ENTRIES + 1));
            } else if let Some(choice) = choice(item) {
                options.push(choice);
            }
            ensure!(
                options.len() <= MAX_ENTRIES,
                "ACP selector exceeded entry limit"
            );
        }
    }
    Ok((text(selector, "currentValue"), options))
}

fn choice(v: &Value) -> Option<Choice<'_>> {
    let id = text(v, "value")?;
    Some(Choice {
        id,
        name: text(v, "name").unwrap_or(id),
        desc: text(v, "description"),
        meta: &v["_meta"],
    })
}

fn apply_acp_thinking(
    model: &mut Model,
    meta: &Value,
    session_default: Option<&str>,
    choices: &[Choice<'_>],
) {
    let efforts = meta["reasoningEfforts"].as_array();
    if meta["supportsReasoningEffort"] == false || efforts.is_some_and(Vec::is_empty) {
        return;
    }
    if let Some(efforts) = efforts.filter(|efforts| efforts.len() <= 16) {
        let mut ids = HashSet::new();
        let items: Vec<_> = efforts
            .iter()
            .filter_map(|item| {
                let id = text(item, "value").or_else(|| text(item, "id"))?;
                ids.insert(id).then(|| ThinkingOption {
                    id: id.into(),
                    label: text(item, "label").unwrap_or(id).into(),
                    description: text(item, "description").map(str::to_owned),
                })
            })
            .collect();
        if items.len() == efforts.len() {
            let marked = efforts
                .iter()
                .find(|effort| effort["default"] == true)
                .and_then(|effort| text(effort, "value").or_else(|| text(effort, "id")));
            model.default_thinking_option_id = [
                session_default.filter(|_| model.is_default),
                text(meta, "reasoningEffort"),
                marked,
            ]
            .into_iter()
            .flatten()
            .find(|id| ids.contains(id))
            .map(str::to_owned);
            model.thinking_options = items;
            return;
        }
    }
    let mut seen = HashSet::new();
    model.thinking_options = choices
        .iter()
        .filter(|item| seen.insert(item.id))
        .take(16)
        .map(|item| ThinkingOption {
            id: item.id.into(),
            label: item.name.into(),
            description: item.desc.map(str::to_owned),
        })
        .collect();
    model.default_thinking_option_id = session_default
        .filter(|id| model.thinking_options.iter().any(|option| option.id == *id))
        .map(str::to_owned);
}
