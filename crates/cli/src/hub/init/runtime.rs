use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    time::Duration,
};

const DEADLINE: Duration = Duration::from_secs(15);
const MAX_WORKSPACES: usize = 4096;
const MAX_PROVIDERS: usize = 128;
const MAX_MODELS_PER_PROVIDER: usize = 2048;
const MAX_CHOICES: usize = 128;
const MAX_RUNTIME_OPTIONS: usize = 128;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Runtime {
    pub provider: String,
    pub model: String,
    pub modes: Vec<String>,
    pub thinking: Vec<String>,
}

pub(super) async fn local_workspaces(home: &Path, cwd: &Path) -> Result<Vec<String>> {
    tokio::time::timeout(DEADLINE, async {
        let cwd = canonical_directory(cwd.to_owned()).await?;
        let mut client = local_client(home).await?;
        matching_workspaces(&mut client, &cwd).await
    })
    .await
    .context("Timed out checking local workspaces")?
}

pub(super) async fn create_workspace(home: &Path, cwd: &Path) -> Result<String> {
    tokio::time::timeout(DEADLINE, async {
        let cwd = canonical_directory(cwd.to_owned()).await?;
        let mut client = local_client(home).await?;
        match matching_workspaces(&mut client, &cwd).await?.as_slice() {
            [existing] => return Ok(existing.clone()),
            [] => {}
            _ => anyhow::bail!("Several matching workspaces are now available. Select one and retry."),
        }
        let key = uuid::Uuid::new_v4().to_string();
        let record = client
            .request_keyed(
                "workspace.create",
                json!({"cwd":cwd,"background":false}),
                &key,
            )
            .await
            .map_err(|_| anyhow::anyhow!("Workspace creation could not be confirmed. Check local workspaces before retrying."))?;
        let id = active_workspace(&record)
            .filter(|_| record["background"] == false && matches!(
                record["kind"].as_str(),
                Some("directory" | "local_checkout")
            ))
            .context("The local daemon did not return an active local workspace")?;
        check_directory(&record, &cwd).await?;
        Ok(id.to_owned())
    })
    .await
    .context("Workspace setup timed out. Check local workspaces before retrying.")?
}

async fn local_client(home: &Path) -> Result<crate::Client> {
    crate::connect(home, None).await.map_err(|_| {
        anyhow::anyhow!("Cannot connect to the local Pilsner daemon. Start it and retry.")
    })
}

fn active_workspace(record: &Value) -> Option<&str> {
    (record["archived"] == false)
        .then(|| record["id"].as_str().filter(|id| safe_workspace(id)))
        .flatten()
}

async fn matching_workspaces(client: &mut crate::Client, cwd: &Path) -> Result<Vec<String>> {
    let records = client
        .request("workspace.list", json!({"archived":false}))
        .await
        .map_err(|_| anyhow::anyhow!("Cannot list active local workspaces"))?;
    let cwd = cwd.to_owned();
    tokio::task::spawn_blocking(move || select_workspaces(&records, &cwd))
        .await
        .context("Cannot check local workspace directories")?
}

fn select_workspaces(records: &Value, cwd: &Path) -> Result<Vec<String>> {
    let records = records
        .as_array()
        .context("The local daemon returned an invalid workspace list")?;
    ensure!(
        records.len() <= MAX_WORKSPACES,
        "The local workspace list exceeds the setup limit"
    );
    let mut matches = BTreeSet::new();
    for record in records {
        let Some(id) = active_workspace(record) else {
            continue;
        };
        let Some(path) = record["cwd"]
            .as_str()
            .filter(|path| path.len() <= 4096 && !path.chars().any(char::is_control))
            .map(Path::new)
            .filter(|path| path.is_absolute())
        else {
            continue;
        };
        if path
            .canonicalize()
            .is_ok_and(|path| path == cwd && path.is_dir())
        {
            matches.insert(id);
        }
    }
    ensure!(
        matches.len() <= MAX_CHOICES,
        "Too many local workspaces match this directory"
    );
    Ok(matches.into_iter().map(str::to_owned).collect())
}

pub(super) async fn runtimes(home: &Path, cwd: &Path, workspace: &str) -> Result<Vec<Runtime>> {
    ensure!(safe_workspace(workspace), "Invalid workspace ID");
    tokio::time::timeout(DEADLINE, discover(home, cwd, workspace))
        .await
        .context("Timed out checking the selected workspace and its provider catalog")?
}

async fn discover(home: &Path, cwd: &Path, workspace: &str) -> Result<Vec<Runtime>> {
    let cwd = canonical_directory(cwd.to_owned()).await?;
    let mut client = local_client(home).await?;
    let record = client
        .request("workspace.inspect", json!({"workspaceId": workspace}))
        .await
        .map_err(|_| {
            anyhow::anyhow!(
                "Cannot inspect the selected workspace. Check that it exists and is not archived."
            )
        })?;
    ensure!(
        record["workspaceId"].as_str() == Some(workspace)
            && (record.get("archived").is_none() || record["archived"] == false),
        "The local daemon did not return the selected active workspace"
    );
    check_directory(&record, &cwd).await?;
    let snapshot = client
        .request("provider.list", json!({"workspaceId": workspace}))
        .await
        .map_err(|_| anyhow::anyhow!("Cannot read providers for the selected workspace"))?;
    check_directory(&snapshot, &cwd).await?;
    select(&snapshot)
}

async fn check_directory(response: &Value, expected: &Path) -> Result<()> {
    let cwd = response["cwd"]
        .as_str()
        .filter(|value| value.len() <= 4096 && !value.chars().any(char::is_control))
        .context("The local daemon did not return a usable workspace directory")?;
    let reported = PathBuf::from(cwd);
    ensure!(
        reported.is_absolute(),
        "The local daemon returned a relative workspace directory"
    );
    ensure!(
        canonical_directory(reported).await? == expected,
        "The selected workspace does not match the current directory"
    );
    Ok(())
}

async fn canonical_directory(path: PathBuf) -> Result<PathBuf> {
    let resolved = tokio::task::spawn_blocking(move || -> std::io::Result<_> {
        let path = path.canonicalize()?;
        if !path.is_dir() {
            return Err(std::io::ErrorKind::NotADirectory.into());
        }
        Ok(path)
    })
    .await
    .map_err(|_| anyhow::anyhow!("Cannot check the workspace directory"))?
    .map_err(|_| anyhow::anyhow!("Cannot resolve the workspace directory"))?;
    ensure!(
        resolved
            .to_str()
            .is_some_and(|path| path.len() <= 4096 && !path.chars().any(char::is_control)),
        "The workspace directory cannot be used for Hub setup"
    );
    Ok(resolved)
}

fn safe_workspace(id: &str) -> bool {
    !id.is_empty() && id.len() <= 256 && id.trim() == id && !id.chars().any(char::is_control)
}

fn safe_provider(id: &str) -> bool {
    id.len() <= 64
        && id.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_".contains(&b))
}

fn safe_model(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 256
        && id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_./:@+".contains(&b))
        && id.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

fn option_ids<'a>(record: &'a Value, field: &str) -> Result<Vec<&'a str>> {
    let Some(entries) = record.get(field) else {
        return Ok(Vec::new());
    };
    let entries = entries
        .as_array()
        .context("The local daemon returned an invalid runtime option list")?;
    ensure!(
        entries.len() <= MAX_RUNTIME_OPTIONS,
        "A workspace runtime option list exceeds the setup limit"
    );
    let mut definitions = BTreeMap::new();
    let mut ids = Vec::new();
    for entry in entries {
        let Some(id) = entry["id"]
            .as_str()
            .filter(|id| pilsner_hub_connector::setting_id(id))
        else {
            continue;
        };
        if let Some(previous) = definitions.insert(id, entry) {
            ensure!(previous == entry, "Conflicting runtime option definitions");
        } else if entry.get("enabled").is_none_or(|value| value == true) {
            ids.push(id);
        }
    }
    Ok(ids)
}

fn select(snapshot: &Value) -> Result<Vec<Runtime>> {
    let providers = snapshot["providers"]
        .as_array()
        .context("The local daemon returned an invalid provider catalog")?;
    ensure!(
        providers.len() <= MAX_PROVIDERS,
        "The workspace provider catalog exceeds the setup limit"
    );
    let mut choices = BTreeMap::new();
    let mut providers_seen = BTreeMap::new();
    let mut provider_modes = BTreeMap::new();
    for provider in providers {
        let Some(id) = provider["provider"].as_str().filter(|id| safe_provider(id)) else {
            continue;
        };
        if let Some(previous) = providers_seen.insert(id, provider) {
            ensure!(
                previous == provider,
                "Conflicting runtime provider definitions"
            );
            continue;
        }
        if provider["enabled"] != true
            || provider["status"] != "ready"
            || !provider["error"].is_null()
        {
            continue;
        }
        provider_modes.insert(id, option_ids(provider, "modes")?);
        let models = provider["models"]
            .as_array()
            .context("The local daemon returned an invalid model catalog")?;
        ensure!(
            models.len() <= MAX_MODELS_PER_PROVIDER,
            "A workspace model catalog exceeds the setup limit"
        );
        for model in models {
            if model["provider"].as_str() != Some(id) {
                continue;
            }
            if let Some(model_id) = model["id"].as_str().filter(|id| safe_model(id)) {
                match choices.entry((id, model_id)) {
                    std::collections::btree_map::Entry::Vacant(entry) => {
                        entry.insert((model, option_ids(model, "thinkingOptions")?));
                    }
                    std::collections::btree_map::Entry::Occupied(entry) => {
                        ensure!(
                            entry.get().0 == model,
                            "Conflicting runtime model definitions"
                        );
                    }
                }
            }
        }
    }
    ensure!(
        !choices.is_empty(),
        "No ready provider advertises a usable model for this workspace. Enable a provider and refresh its model catalog, then retry."
    );
    Ok(choices
        .into_iter()
        .take(MAX_CHOICES)
        .map(|((provider, model), (_, thinking))| Runtime {
            provider: provider.into(),
            model: model.into(),
            modes: provider_modes[provider]
                .iter()
                .map(|id| (*id).to_owned())
                .collect(),
            thinking: thinking.into_iter().map(str::to_owned).collect(),
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_choices_use_exact_active_directory_and_valid_ids() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let cwd = temp.path().canonicalize()?;
        let child = cwd.join("child");
        std::fs::create_dir(&child)?;
        let records = json!([
            {"id":"z","cwd":cwd,"archived":false},
            {"id":"a","cwd":cwd,"archived":false},
            {"id":"a","cwd":cwd,"archived":false},
            {"id":"old","cwd":cwd,"archived":true},
            {"id":"missing-archive","cwd":cwd},
            {"id":"bad\nline","cwd":cwd,"archived":false},
            {"id":"child","cwd":child,"archived":false},
            {"id":"relative","cwd":"child","archived":false},
        ]);
        assert_eq!(select_workspaces(&records, &cwd)?, ["a", "z"]);
        assert!(select_workspaces(&json!([]), &cwd)?.is_empty());
        Ok(())
    }

    #[test]
    fn select_keeps_only_ready_enabled_provider_models_and_deduplicates() {
        let snapshot = json!({"providers":[
            {"provider":"one","enabled":true,"status":"ready","models":[
                {"provider":"one","id":"vendor/beta"},
                {"provider":"one","id":"vendor/alpha"},
                {"provider":"one","id":"vendor/beta"},
                {"provider":"other","id":"not-owned"},
                {"provider":"one","id":"../escape"},
                {"provider":"one","id":"escape\nvalue"}
            ]},
            {"provider":"disabled","enabled":false,"status":"ready"},
            {"provider":"loading","enabled":true,"status":"loading"},
            {"provider":"stale","enabled":true,"status":"ready","error":"old catalog"}
        ]});
        assert_eq!(
            select(&snapshot).unwrap(),
            ["vendor/alpha", "vendor/beta"].map(|model| Runtime {
                provider: "one".into(),
                model: model.into(),
                modes: vec![],
                thinking: vec![],
            })
        );
        assert!(
            select(&json!({"providers":[]}))
                .unwrap_err()
                .to_string()
                .contains("No ready provider")
        );
    }

    #[test]
    fn runtime_options_follow_provider_and_model_catalogs() -> Result<()> {
        let snapshot = json!({"providers":[
            {"provider":"z","enabled":true,"status":"ready","models":[{"provider":"z","id":"other"}]},
            {"provider":"a","enabled":true,"status":"ready",
              "modes":[{"id":"Ask.once"},{"id":"Plan-2"},{"id":"Ask.once"},
                       {"id":"disabled","enabled":false},{"id":" leading"},{"id":"path/mode"},{"id":"."}],
              "models":[
                {"provider":"a","id":"two","thinkingOptions":[{"id":"One_1"},{"id":"low"},{"id":"One_1"}]},
                {"provider":"a","id":"one","thinkingOptions":[{"id":"high"},{"id":"bad\nline"},{"id":""}]},
                {"provider":"a","id":"three","thinkingOptions":[]},
              ]}
        ]});
        let choices = select(&snapshot)?;
        assert_eq!(
            choices.iter().map(|r| r.model.as_str()).collect::<Vec<_>>(),
            ["one", "three", "two", "other"]
        );
        assert_eq!(choices[0].modes, ["Ask.once", "Plan-2"]);
        assert_eq!(choices[0].thinking, ["high"]);
        assert!(choices[1].thinking.is_empty());
        assert_eq!(choices[2].thinking, ["One_1", "low"]);
        assert!(choices[3].modes.is_empty() && choices[3].thinking.is_empty());
        Ok(())
    }

    #[test]
    fn conflicting_or_oversized_runtime_options_fail_closed() {
        assert!(
            option_ids(
                &json!({"modes":[{"id":"plan"},{"id":"plan","enabled":false}]}),
                "modes"
            )
            .is_err()
        );
        assert!(
            option_ids(
                &json!({"modes": vec![json!({"id":"x"}); MAX_RUNTIME_OPTIONS + 1]}),
                "modes"
            )
            .is_err()
        );
        let snapshot = json!({"providers":[
            {"provider":"a","enabled":true,"status":"ready","models":[
                {"provider":"a","id":"model","thinkingOptions":[{"id":"high"}]},
                {"provider":"a","id":"model","thinkingOptions":[{"id":"low"}]}
            ]}
        ]});
        assert!(select(&snapshot).is_err());
    }
}
