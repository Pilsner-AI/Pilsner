//! Host-owned usage sources and the Paseo v0.21.3 usage wire contract.
mod antigravity_cli;
mod normalize;
mod profiles;
mod transport;

pub use profiles::{ProfileReport, ProfileTarget};

use anyhow::{Result, ensure};
use chrono::{DateTime, SecondsFormat, Utc};
use futures_util::{StreamExt, stream};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fs::OpenOptions,
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::Mutex;

const CONFIG_LIMIT: u64 = 512 * 1024;
const MAX_ACCOUNTS: usize = 24;

#[derive(Debug, Clone)]
pub struct AgentScope {
    pub id: String,
    pub provider: String,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Source {
    Codex,
    Claude,
    Copilot,
    Omp,
    Amp,
    Cursor,
    Grok,
    Kimi,
    Minimax,
    Zai,
    OpenrouterHost,
    OpencodeGo,
    Muse,
    Antigravity,
}

impl Source {
    fn identity(self) -> (&'static str, &'static str) {
        match self {
            Self::Codex => ("codex", "Codex"),
            Self::Claude => ("claude", "Claude"),
            Self::Copilot => ("copilot", "GitHub Copilot"),
            Self::Omp => ("omp", "Oh My Pi"),
            Self::Amp => ("amp", "Amp"),
            Self::Cursor => ("cursor", "Cursor"),
            Self::Grok => ("grok", "Grok"),
            Self::Kimi => ("kimi", "Kimi"),
            Self::Minimax => ("minimax", "MiniMax"),
            Self::Zai => ("zai", "Z.ai"),
            Self::OpenrouterHost => ("openrouter-host", "OpenRouter"),
            Self::OpencodeGo => ("opencode-go", "OpenCode Go"),
            Self::Muse => ("muse", "Muse Code"),
            Self::Antigravity => ("antigravity", "Antigravity"),
        }
    }

    fn ttl(self) -> Duration {
        Duration::from_secs(if self == Self::Claude { 900 } else { 300 })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    version: u8,
    accounts: Vec<Account>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Account {
    source: Source,
    key: String,
    label: Option<String>,
    agent_id: Option<String>,
    provider: Option<String>,
    #[serde(
        default,
        deserialize_with = "deserialize_models",
        skip_serializing_if = "Option::is_none"
    )]
    models: Option<Vec<String>>,
    plan_label: Option<String>,
    #[serde(default)]
    manual: bool,
    #[serde(default)]
    fixture: Option<Value>,
    native: Option<Native>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cli: Option<antigravity_cli::Input>,
}

// Omission retains provider-wide matching; null must not silently widen a selector.
fn deserialize_models<'de, D>(input: D) -> Result<Option<Vec<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Vec::deserialize(input).map(Some)
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Native {
    token_env: String,
    meter: Option<Meter>,
}

#[derive(Copy, Clone, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Meter {
    Key,
    Credits,
    Global,
    China,
}

impl Account {
    fn id(&self) -> String {
        format!("{}:{}", self.source.identity().0, self.key)
    }

    fn matches(&self, scope: Option<&AgentScope>) -> bool {
        match scope {
            None => self.agent_id.is_none(),
            Some(agent) => {
                self.agent_id.as_deref() == Some(&agent.id)
                    && self.provider.as_ref().is_none_or(|p| p == &agent.provider)
            }
        }
    }

    fn validate(&self) -> Result<()> {
        ensure!(identifier(&self.key), "invalid usage account key");
        for value in [&self.agent_id, &self.provider].into_iter().flatten() {
            ensure!(identifier(value), "invalid usage scope");
        }
        if let Some(models) = &self.models {
            ensure!(
                self.agent_id.is_none() && (1..=32).contains(&models.len()),
                "usage model selectors require a host account and 1 to 32 model IDs"
            );
            let mut seen = HashSet::new();
            for model in models {
                ensure!(
                    !model.is_empty()
                        && model.len() <= 512
                        && model.trim() == model
                        && !model.chars().any(char::is_control)
                        && seen.insert(model),
                    "invalid or duplicate usage model ID"
                );
            }
        }
        for value in [&self.label, &self.plan_label].into_iter().flatten() {
            ensure!(
                !value.trim().is_empty()
                    && value.len() <= 128
                    && !value.chars().any(char::is_control),
                "invalid usage display label"
            );
        }
        ensure!(
            [
                self.fixture.is_some(),
                self.native.is_some(),
                self.cli.is_some()
            ]
            .into_iter()
            .filter(|present| *present)
            .count()
                == 1,
            "choose one usage input"
        );
        if let Some(native) = &self.native {
            let name = &native.token_env;
            ensure!(
                name.strip_prefix("PILSNER_USAGE_")
                    .is_some_and(|tail| !tail.is_empty())
                    && name.len() <= 96
                    && name
                        .bytes()
                        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_'),
                "tokenEnv must name a PILSNER_USAGE_ environment variable"
            );
            ensure!(
                transport::endpoint(self.source, native.meter).is_some(),
                "native API is unsupported for this source or meter"
            );
        }
        if let Some(cli) = &self.cli {
            ensure!(
                cfg!(unix)
                    && self.source == Source::Antigravity
                    && self.manual
                    && self.agent_id.is_none()
                    && cli.valid(),
                "CLI usage requires a manual Antigravity host account and an absolute executable"
            );
        }
        Ok(())
    }
}

fn identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

pub(crate) fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

#[derive(Clone)]
struct Snapshot {
    entry: Value,
    completed: Instant,
    fetched: bool,
    successful: Option<(String, Value)>,
    until: Instant,
}

type Slot = Arc<Mutex<Option<Snapshot>>>;

pub struct UsageService {
    path: PathBuf,
    enabled: bool,
    client: Option<reqwest::Client>,
    slots: Mutex<HashMap<String, Slot>>,
    requests: tokio::sync::Semaphore,
}

impl UsageService {
    pub fn new(home: &Path, enabled: bool) -> Self {
        Self {
            path: home.join("data/usage-sources.json"),
            enabled,
            client: enabled.then(transport::client).flatten(),
            slots: Mutex::new(HashMap::new()),
            requests: tokio::sync::Semaphore::new(8),
        }
    }

    /// Pass the resolved, authorized agent when the request carries an agentId.
    pub async fn wire(&self, request: &Value, agent: Option<&AgentScope>) -> Option<Vec<Value>> {
        let kind = request.get("type")?.as_str()?;
        if !matches!(
            kind,
            "usage.list_reports.request" | "provider.usage.list.request"
        ) {
            return None;
        }
        let request_id = request.get("requestId")?.as_str()?;
        let legacy = kind == "provider.usage.list.request";
        let mut messages = Vec::new();
        let outcome = if !self.enabled {
            Err("Usage is off on this host.")
        } else if legacy {
            self.list(None, None, false).await
        } else {
            match parse_options(request, agent) {
                Ok((scope, ids, force)) => self.list(scope, ids.as_ref(), force).await,
                Err(error) => Err(error),
            }
        };

        match (legacy, outcome) {
            (true, Ok(entries)) => {
                let providers: Vec<_> = entries.iter().filter_map(legacy_report).collect();
                let fetched_at = entries.iter().filter_map(|entry| entry["fetchedAt"].as_str()).min().map(str::to_owned).unwrap_or_else(|| iso(Utc::now()));
                messages.push(json!({"type":"provider.usage.list.response","payload":{
                    "requestId":request_id,"fetchedAt":fetched_at,"providers":providers
                }}));
            }
            (true, Err(error)) => messages.push(json!({"type":"rpc_error","payload":{
                "requestId":request_id,"requestType":kind,"error":error,"code":"provider_usage_list_failed"
            }})),
            (false, Ok(entries)) => {
                for entry in entries {
                    messages.push(json!({"type":"usage.list_reports.update","payload":{
                        "requestId":request_id,"report":entry
                    }}));
                }
                messages.push(done(request_id, None));
            }
            (false, Err(error)) => messages.push(done(request_id, Some(error))),
        }
        Some(messages)
    }

    async fn list(
        &self,
        agent: Option<&AgentScope>,
        ids: Option<&HashSet<&str>>,
        force: bool,
    ) -> Result<Vec<Value>, &'static str> {
        let _permit = self
            .requests
            .try_acquire()
            .map_err(|_| "Usage is busy. Try again shortly.")?;
        let path = self.path.clone();
        let config = tokio::task::spawn_blocking(move || load_config(&path))
            .await
            .map_err(|_| "Usage configuration could not be read.")??;
        let jobs = config.into_iter().filter(|account| {
            account.matches(agent) && ids.is_none_or(|ids| ids.contains(account.id().as_str()))
        });
        let entries = stream::iter(jobs)
            .map(|account| {
                // CLI accounts run only on a refresh targeting this one host report.
                let force = force
                    && (account.cli.is_none()
                        || (agent.is_none() && ids.is_some_and(|ids| ids.len() == 1)));
                self.get(account, agent, force)
            })
            .buffer_unordered(4);
        let mut entries: Vec<Value> = entries.collect().await;
        entries.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
        Ok(entries)
    }

    async fn get(&self, account: Account, agent: Option<&AgentScope>, force: bool) -> Value {
        let started = Instant::now();
        let fetched_at = iso(Utc::now());
        let token = account
            .native
            .as_ref()
            .and_then(|native| transport::token(&native.token_env));
        let mut hash = Sha256::new();
        hash.update(serde_json::to_vec(&account).expect("JSON account is serializable"));
        if let Some(agent) = agent {
            hash.update([0]);
            hash.update(agent.provider.as_bytes());
        }
        if let Some(token) = &token {
            hash.update([0]);
            hash.update(Sha256::digest(token.as_bytes()));
        }
        let key = base16ct::lower::encode_string(&hash.finalize());
        let slot = {
            let mut slots = self.slots.lock().await;
            if slots.len() >= MAX_ACCOUNTS * 8 && !slots.contains_key(&key) {
                slots.retain(|_, slot| slot.try_lock().is_err());
            }
            slots
                .entry(key)
                .or_insert_with(|| Arc::new(Mutex::new(None)))
                .clone()
        };
        let mut cached = slot.lock().await;
        if let Some(snapshot) = cached.as_ref()
            && (!force && (account.manual || Instant::now() < snapshot.until)
                || (force && snapshot.fetched && started < snapshot.completed))
        {
            return snapshot.entry.clone();
        }

        let mut report = if account.manual && !force {
            json!({"status":"not_fetched"})
        } else if let Some(raw) = &account.fixture {
            normalize::normalize(account.source, raw)
        } else if let Some(cli) = &account.cli {
            antigravity_cli::fetch(cli, &self.path).await
        } else if let (Some(client), Some(native), Some(token)) =
            (&self.client, &account.native, token)
        {
            transport::fetch(client, account.source, native, token).await
        } else {
            json!({"status":"error","error":"Usage credential or HTTPS client is unavailable."})
        };
        let mut successful = cached.as_ref().and_then(|old| old.successful.clone());
        if report["status"] == "available" {
            if let Some(name) = &account.plan_label {
                report["planLabel"] = json!(name);
            }
            successful = Some((iso(Utc::now()), report.clone()));
        }
        let ttl = retry_delay(&report).unwrap_or_else(|| {
            if report["status"] == "available" {
                account.source.ttl()
            } else {
                Duration::from_secs(30)
            }
        });
        let mut entry = json!({
            "id":account.id(), "account": {}, "fetchedAt":fetched_at,
            "sourceId":account.source.identity().0, "sourceLabel":account.source.identity().1,
            "report":report,
        });
        if let Some(label) = account.label {
            entry["account"]["label"] = json!(label);
        }
        if account.manual {
            entry["refresh"] = json!("manual");
        }
        if let Some((at, data)) = &successful {
            entry["successfulAt"] = json!(at);
            if report["status"] != "available" {
                entry["lastSuccessful"] = json!({"fetchedAt":at,"report":data});
            }
        }
        let completed = Instant::now();
        *cached = Some(Snapshot {
            entry: entry.clone(),
            completed,
            fetched: report["status"] != "not_fetched",
            successful,
            until: completed + ttl,
        });
        entry
    }
}

fn retry_delay(report: &Value) -> Option<Duration> {
    let at = DateTime::parse_from_rfc3339(report["retryAt"].as_str()?).ok()?;
    let delay = at.signed_duration_since(Utc::now()).to_std().ok()?;
    Some(delay.min(Duration::from_secs(3600)))
}

fn done(request: &str, error: Option<&str>) -> Value {
    json!({"type":"usage.list_reports.response","payload":{"requestId":request,"error":error}})
}

type Options<'a> = (Option<&'a AgentScope>, Option<HashSet<&'a str>>, bool);

fn parse_options<'a>(
    request: &'a Value,
    agent: Option<&'a AgentScope>,
) -> Result<Options<'a>, &'static str> {
    let scope = match request.get("agentId") {
        Some(value) => {
            let id = value.as_str().ok_or("Invalid agentId.")?;
            Some(
                agent
                    .filter(|agent| agent.id == id)
                    .ok_or("Unknown agent.")?,
            )
        }
        None => None,
    };
    let ids = request
        .get("reportIds")
        .map(|value| {
            let values = value
                .as_array()
                .filter(|values| values.len() <= 128)
                .ok_or("Invalid reportIds.")?;
            values
                .iter()
                .map(|value| value.as_str().ok_or("Invalid reportIds."))
                .collect()
        })
        .transpose()?;
    let force = request
        .get("forceRefresh")
        .map(|value| value.as_bool().ok_or("Invalid forceRefresh."))
        .transpose()?
        .unwrap_or(false);
    Ok((scope, ids, force))
}

fn load_config(path: &Path) -> Result<Vec<Account>, &'static str> {
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    if let Ok(meta) = path.symlink_metadata()
        && !meta.file_type().is_file()
    {
        return Err("Usage configuration must be a regular file.");
    }
    let file = match opts.open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err("Usage configuration could not be opened."),
    };
    let meta = file
        .metadata()
        .map_err(|_| "Usage configuration could not be read.")?;
    if !meta.is_file() || meta.len() > CONFIG_LIMIT {
        return Err("Usage configuration must be a regular file of at most 512 KiB.");
    }
    let mut bytes = Vec::new();
    file.take(CONFIG_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "Usage configuration could not be read.")?;
    if bytes.len() as u64 > CONFIG_LIMIT {
        return Err("Usage configuration must be at most 512 KiB.");
    }
    let config: Config =
        serde_json::from_slice(&bytes).map_err(|_| "Invalid usage configuration JSON.")?;
    if config.version != 1 || config.accounts.len() > MAX_ACCOUNTS {
        return Err("Unsupported usage configuration version or too many accounts.");
    }
    let mut seen = HashSet::new();
    for account in &config.accounts {
        account.validate().map_err(
            |_| "Invalid usage account configuration; see the usage source documentation.",
        )?;
        if account.cli.is_some() && !antigravity_cli::private_config(path, &meta) {
            return Err("Antigravity CLI requires a private owner usage configuration.");
        }
        if !seen.insert((account.agent_id.as_deref(), account.id())) {
            return Err("Duplicate usage report ID in the same scope.");
        }
    }
    Ok(config.accounts)
}

fn legacy_report(entry: &Value) -> Option<Value> {
    let report = &entry["report"];
    let status = report["status"].as_str()?;
    if status == "not_fetched" {
        return None;
    }
    let error = match status {
        "error" => report["error"].as_str(),
        "unavailable" => report["problem"]["detail"]
            .as_str()
            .or(Some("Usage is unavailable.")),
        _ => None,
    };
    let label = entry["sourceLabel"].as_str()?;
    let name = entry["account"]["label"].as_str().map_or_else(
        || label.to_string(),
        |account| format!("{label} ({account})"),
    );
    Some(json!({
        "providerId":entry["sourceId"],"displayName":name,
        "sourceLabel":entry["sourceLabel"],"status":status,"planLabel":report["planLabel"],
        "fetchedAt":entry["fetchedAt"],"windows":report["windows"].as_array().cloned().unwrap_or_default(),
        "balances":report["balances"].as_array().cloned().unwrap_or_default(),
        "details":report["details"].as_array().cloned().unwrap_or_default(),"error":error
    }))
}
