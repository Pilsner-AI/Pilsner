use super::{
    Adapter, Catalog, DiscoveryContext, ExecutableStamp, MAX_CACHE, WORKSPACE_REQUIRED,
    fingerprint, probe, resolved_for_probe, scope_allows,
};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};
use tokio::time::{Instant as Deadline, timeout_at};

const COMMAND_TIMEOUT: &str = "Provider command discovery timed out";
const RETRY_DELAY: Duration = Duration::from_secs(5);
const MIN_FRESHNESS: Duration = Duration::from_secs(1);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlashCommand {
    pub name: String,
    pub description: String,
    pub argument_hint: String,
    pub kind: SlashCommandKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SlashCommandKind {
    Command,
    Skill,
}

type Key = (String, [u8; 32]);
type Outcome = std::result::Result<Vec<SlashCommand>, String>;

struct CachedCommands {
    attempted: Instant,
    executable: ExecutableStamp,
    result: Outcome,
}

#[derive(Default)]
pub(super) struct CommandCache {
    entries: Mutex<HashMap<Key, CachedCommands>>,
    gate: tokio::sync::Mutex<()>,
}

impl CommandCache {
    fn get(&self, key: &Key, executable: &ExecutableStamp, max_age: Duration) -> Option<Outcome> {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(key)
            .filter(|entry| {
                let age = if entry.result.is_ok() {
                    max_age.max(MIN_FRESHNESS)
                } else {
                    RETRY_DELAY
                };
                entry.executable == *executable && entry.attempted.elapsed() < age
            })
            .map(|entry| entry.result.clone())
    }

    fn put(&self, key: Key, entry: CachedCommands) {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if !entries.contains_key(&key)
            && entries.len() >= MAX_CACHE
            && let Some(old) = entries
                .iter()
                .min_by_key(|(_, v)| v.attempted)
                .map(|(k, _)| k.clone())
        {
            entries.remove(&old);
        }
        entries.insert(key, entry);
    }
}

impl Catalog {
    /// Fetch the selected provider's advertised commands without prompting it.
    /// Disabled, opted-out, and unsupported profiles return an empty inventory.
    pub async fn commands(
        &self,
        provider: &str,
        context: &DiscoveryContext,
    ) -> Result<Vec<SlashCommand>> {
        let profile = &self
            .profiles
            .get(provider)
            .context("Unknown provider ID")?
            .profile;
        if profile.enabled && profile.adapter == Adapter::Mock {
            return Ok(vec![SlashCommand {
                name: "mock".into(),
                description: "Reply without starting a turn".into(),
                argument_hint: "handled-command".into(),
                kind: SlashCommandKind::Command,
            }]);
        }
        if !profile.enabled
            || !profile.probe
            // Muse's skill/list is scoped to a session; a catalog query must not create one.
            || matches!(profile.adapter, Adapter::Claude | Adapter::Opencode | Adapter::Muse)
        {
            return Ok(Vec::new());
        }
        anyhow::ensure!(scope_allows(profile, context), WORKSPACE_REQUIRED);
        let deadline = Deadline::now() + context.timeout.min(Duration::from_secs(30));
        let key = (provider.to_owned(), fingerprint(context));
        let resolve = || {
            resolved_for_probe(profile, context)
                .and_then(ExecutableStamp::read)
                .context("Provider executable not found")
        };
        let executable = resolve()?;
        if let Some(result) = self.command_cache.get(&key, &executable, context.max_age) {
            return result.map_err(anyhow::Error::msg);
        }
        let _gate = timeout_at(deadline, self.command_cache.gate.lock())
            .await
            .context(COMMAND_TIMEOUT)?;
        let executable = resolve()?;
        if let Some(result) = self.command_cache.get(&key, &executable, context.max_age) {
            return result.map_err(anyhow::Error::msg);
        }
        anyhow::ensure!(Deadline::now() < deadline, COMMAND_TIMEOUT);
        let result = match timeout_at(
            deadline,
            probe::commands(profile, &executable.path, context, deadline),
        )
        .await
        {
            Ok(Ok(commands)) => Ok(commands),
            Ok(Err(error)) => Err(error.to_string()),
            Err(_) => Err(COMMAND_TIMEOUT.to_owned()),
        };
        self.command_cache.put(
            key,
            CachedCommands {
                attempted: Instant::now(),
                executable,
                result: result.clone(),
            },
        );
        result.map_err(anyhow::Error::msg)
    }
}
