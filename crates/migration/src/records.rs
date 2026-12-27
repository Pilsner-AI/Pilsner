use crate::{MigrationReport, config::compatible_mode, snapshot::Snapshot};
use anyhow::{Context, Result, ensure};
use rusqlite::{Transaction, params};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::File,
    io::BufReader,
    path::{Path, PathBuf},
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Project {
    project_id: String,
    root_path: String,
    kind: String,
    display_name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProjectName {
    project_id: String,
    custom_name: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Workspace {
    workspace_id: String,
    created_at: Option<String>,
    project_id: String,
    cwd: String,
    kind: String,
    display_name: String,
    title: Option<String>,
    archived_at: Option<String>,
    branch: Option<String>,
    base_branch: Option<String>,
    head: Option<String>,
    main_repo_root: Option<String>,
    worktree_root: Option<String>,
    parent_workspace_id: Option<String>,
    #[serde(default)]
    is_paseo_owned_worktree: bool,
    #[serde(default)]
    background: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Agent {
    id: String,
    provider: String,
    cwd: String,
    workspace_id: Option<String>,
    title: Option<String>,
    created_at: String,
    updated_at: String,
    archived_at: Option<String>,
    #[serde(default)]
    background: bool,
    #[serde(default)]
    internal: bool,
    #[serde(default)]
    labels: HashMap<String, String>,
    config: Option<Value>,
    last_mode_id: Option<String>,
    last_status: Option<String>,
    persistence: Option<Session>,
    runtime_info: Option<Session>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Session {
    session_id: Option<String>,
    model: Option<String>,
    provider: Option<String>,
    native_handle: Option<Value>,
}

pub fn host_id(snapshot: &Snapshot, report: &mut MigrationReport) -> Result<String> {
    let path = snapshot.path().join("server-id");
    if !path.exists() {
        report
            .warnings
            .push("No server-id file; derived a host ID from the snapshot".into());
        return Ok(format!("srv_{}", &snapshot.digest[..32]));
    }
    let id = std::fs::read_to_string(path)?.trim().to_owned();
    valid_key(&id, "server ID")?;
    Ok(id)
}

pub(crate) fn read<T: DeserializeOwned>(path: &Path) -> Result<T> {
    // Do not put arbitrary field values (including prompts) into diagnostics.
    let file = File::open(path).with_context(|| format!("open {}", path.display()))?;
    serde_json::from_reader(BufReader::new(file)).map_err(|err| {
        anyhow::anyhow!(
            "invalid Paseo JSON in {} at line {}, column {}",
            path.display(),
            err.line(),
            err.column()
        )
    })
}

fn registry<T: DeserializeOwned>(snapshot: &Snapshot, path: &str) -> Result<Vec<T>> {
    if snapshot.files.iter().any(|p| p == Path::new(path)) {
        read(&snapshot.path().join(path))
    } else {
        Ok(Vec::new())
    }
}

fn valid_key(value: &str, kind: &str) -> Result<()> {
    ensure!(
        !value.trim().is_empty() && !value.contains('\0'),
        "invalid Paseo {kind}"
    );
    Ok(())
}

fn name(preferred: Option<&str>, fallback: &str) -> String {
    preferred
        .filter(|value| !value.trim().is_empty())
        .unwrap_or(fallback)
        .to_owned()
}

fn stable_id(prefix: &str, cwd: &str) -> String {
    format!(
        "{prefix}_{}",
        base16ct::lower::encode_string(&Sha256::digest(cwd.as_bytes())[..16])
    )
}

// Only the source registry can own an unstamped legacy agent. In particular,
// a recovery row created for a different orphan must never become its parent.
#[derive(Default)]
struct LegacyOwners {
    live: HashMap<PathBuf, (String, String)>,
    all: HashMap<PathBuf, (String, String)>,
}

impl LegacyOwners {
    fn register(&mut self, workspace: &Workspace) {
        let stamp = workspace.created_at.as_deref().unwrap_or("~");
        let record = |index: &mut HashMap<PathBuf, (String, String)>| {
            let entry = index
                .entry(PathBuf::from(&workspace.cwd))
                .or_insert_with(|| (stamp.to_owned(), workspace.workspace_id.clone()));
            if stamp < entry.0.as_str() {
                *entry = (stamp.to_owned(), workspace.workspace_id.clone());
            }
        };
        record(&mut self.all);
        if workspace.archived_at.is_none() {
            record(&mut self.live);
        }
    }

    fn resolve(&self, agent: &Agent, home: Option<&Path>) -> Option<String> {
        let index = if agent.archived_at.is_some() {
            &self.all
        } else {
            &self.live
        };
        let path = Path::new(&agent.cwd);
        if let Some((_, id)) = index.get(path) {
            return Some(id.clone());
        }
        // Do not follow links, inspect checkouts, or inherit a whole home or filesystem.
        if !path.is_absolute()
            || path
                .components()
                .any(|part| part == std::path::Component::ParentDir)
        {
            return None;
        }
        path.ancestors()
            .skip(1)
            .filter(|parent| parent.parent().is_some() && Some(*parent) != home)
            .find_map(|parent| index.get(parent).map(|(_, id)| id.clone()))
    }
}

pub fn import(
    snapshot: &Snapshot,
    tx: &Transaction<'_>,
    host_id: &str,
    report: &mut MigrationReport,
) -> Result<()> {
    let mut roots = HashMap::new();
    for project in registry::<Project>(snapshot, "projects/projects.json")? {
        valid_key(&project.project_id, "project ID")?;
        valid_key(&project.root_path, "project root")?;
        let kind = match project.kind.as_str() {
            "git" => "git",
            "non_git" => "directory",
            _ => anyhow::bail!("unknown Paseo project kind"),
        };
        ensure!(
            roots
                .insert(project.root_path.clone(), project.project_id.clone())
                .is_none(),
            "Paseo has multiple project IDs for one root; Pilsner cannot represent them without losing an ID"
        );
        tx.execute(
            "INSERT INTO projects(id,name,root,kind) VALUES (?1,?2,?3,?4)",
            params![
                project.project_id,
                project.display_name,
                project.root_path,
                kind
            ],
        )?;
        report.projects += 1;
    }

    let mut workspaces = HashMap::new();
    let mut owners = LegacyOwners::default();
    let home = std::env::home_dir();
    for ws in registry::<Workspace>(snapshot, "projects/workspaces.json")? {
        valid_key(&ws.workspace_id, "workspace ID")?;
        valid_key(&ws.cwd, "workspace directory")?;
        let kind = match ws.kind.as_str() {
            "local_checkout" => "local_checkout",
            "worktree" => "worktree",
            "directory" => "directory",
            _ => anyhow::bail!("unknown Paseo workspace kind"),
        };
        let archived = ws.archived_at.is_some();
        let metadata = json!({
            "branch": ws.branch,
            "baseBranch": ws.base_branch,
            "head": ws.head,
            "mainRepoRoot": ws.main_repo_root,
            "worktreeRoot": ws.worktree_root,
            "parentWorkspaceId": ws.parent_workspace_id,
            "isPaseoOwnedWorktree": ws.is_paseo_owned_worktree,
            "archivedAt": ws.archived_at,
        });
        tx.execute(
            "INSERT INTO workspaces(id,project_id,name,cwd,kind,archived,background,metadata)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
            params![
                ws.workspace_id,
                ws.project_id,
                name(ws.title.as_deref(), &ws.display_name),
                ws.cwd,
                kind,
                archived,
                ws.background,
                metadata.to_string()
            ],
        )
        .context("insert Paseo workspace (its project must be present)")?;
        owners.register(&ws);
        workspaces.insert(ws.workspace_id, ws.cwd);
        report.workspaces += 1;
        report.worktrees += usize::from(kind == "worktree");
    }

    let mut agents = BTreeMap::new();
    for file in snapshot.files.iter().filter(|p| p.starts_with("agents")) {
        let agent: Agent = read(&snapshot.path().join(file))?;
        valid_key(&agent.id, "agent ID")?;
        valid_key(&agent.cwd, "agent working directory")?;
        valid_key(&agent.provider, "provider name")?;
        ensure!(
            agents.insert(agent.id.clone(), agent).is_none(),
            "duplicate Paseo agent ID"
        );
    }

    let mut recovered_workspace_count = 0usize;
    for agent in agents.values() {
        let workspace_id = agent
            .workspace_id
            .clone()
            .or_else(|| owners.resolve(agent, home.as_deref()))
            .unwrap_or_else(|| stable_id("wks_paseo", &agent.cwd));
        valid_key(&workspace_id, "workspace ID")?;
        if let Some(cwd) = workspaces.get(&workspace_id) {
            if cwd != &agent.cwd {
                report.warnings.push("An agent working directory differs from its registered workspace; kept the workspace association".into());
            }
        } else {
            // Older agents can predate the registry. Never probe or create their cwd.
            let project = if let Some(project) = roots.get(&agent.cwd) {
                project.clone()
            } else {
                let project = stable_id("prj_paseo", &agent.cwd);
                tx.execute(
                    "INSERT INTO projects(id,name,root,kind) VALUES (?1,?2,?2,'directory')",
                    params![project, agent.cwd],
                )?;
                roots.insert(agent.cwd.clone(), project.clone());
                report.projects += 1;
                project
            };
            tx.execute(
                "INSERT INTO workspaces(id,project_id,name,cwd,kind,archived) VALUES (?1,?2,?3,?3,'directory',1)",
                params![workspace_id, project, agent.cwd],
            )?;
            workspaces.insert(workspace_id.clone(), agent.cwd.clone());
            report.workspaces += 1;
            recovered_workspace_count += 1;
        }
        let model = agent
            .config
            .as_ref()
            .and_then(|v| v["model"].as_str())
            .or_else(|| agent.runtime_info.as_ref()?.model.as_deref());
        let saved_mode = agent
            .config
            .as_ref()
            .and_then(|v| v["modeId"].as_str())
            .or(agent.last_mode_id.as_deref());
        let mode = compatible_mode(&agent.provider, saved_mode);
        let thinking = agent
            .config
            .as_ref()
            .and_then(|v| v["thinkingOptionId"].as_str())
            .filter(|v| !v.trim().is_empty() && v.len() <= 512 && !v.chars().any(char::is_control));
        let resumable = compatible_session(agent);
        let session = agent
            .persistence
            .as_ref()
            .and_then(|s| s.session_id.as_deref())
            .or_else(|| agent.runtime_info.as_ref()?.session_id.as_deref());
        let status = match agent.last_status.as_deref() {
            Some("closed") => "closed",
            Some("running" | "initializing") if session.is_none() => "closed",
            _ => "idle",
        };
        tx.execute(
            "INSERT INTO agents(id,workspace_id,provider,model,title,status,background,archived,created,updated,session_id,mode_id,thinking_option_id,archived_at,internal,labels)
             VALUES (?1,?2,?3,?4,?5,?16,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)",
            params![agent.id, workspace_id, agent.provider, model, name(agent.title.as_deref(), &agent.id),
                agent.background || agent.internal, agent.archived_at.is_some() || agent.internal,
                agent.created_at, agent.updated_at, resumable,mode,thinking,agent.archived_at,agent.internal,
                serde_json::to_string(&agent.labels)?,status],
        )?;
        if let Some(session) = session.filter(|id| metadata_session_id(id)) {
            tx.execute(
                "INSERT INTO paseo_import_agent_metadata VALUES (?1,?2,?3)",
                params![agent.id, session, resumable.is_some()],
            )?;
        }
        report.sessions_resumable += usize::from(resumable.is_some());
        report.sessions_not_resumable += usize::from(session.is_some() && resumable.is_none());
        report.agents += 1;
    }
    if recovered_workspace_count > 0 {
        report.warnings.push(format!(
            "Created {recovered_workspace_count} archived workspace records for agents without a matching registry entry"
        ));
    }

    const PARENT_AGENT: &str = "paseo.parent-agent-id";
    const PARENT_SERVER: &str = "paseo.parent-server-id";
    let parents: HashMap<&str, &str> = agents
        .values()
        .filter_map(|agent| {
            let parent = agent.labels.get(PARENT_AGENT)?;
            (parent != &agent.id
                && agents.contains_key(parent)
                && agent
                    .labels
                    .get(PARENT_SERVER)
                    .is_none_or(|id| id == host_id))
            .then_some((agent.id.as_str(), parent.as_str()))
        })
        .collect();
    let cycles = cyclic_parent_links(&parents);
    let mut skipped_parents = 0;
    for agent in agents.values() {
        if let Some(parent) = parents.get(agent.id.as_str())
            && !cycles.contains(agent.id.as_str())
        {
            tx.execute(
                "UPDATE agents SET parent_id=?1 WHERE id=?2",
                params![parent, agent.id],
            )?;
        } else if agent.labels.contains_key(PARENT_AGENT)
            || agent.labels.contains_key(PARENT_SERVER)
        {
            // The directory also checks the legacy labels. Keeping them here would hide the
            // conversation from root views even though the relational parent was rejected.
            let mut labels = agent.labels.clone();
            labels.remove(PARENT_AGENT);
            labels.remove(PARENT_SERVER);
            tx.execute(
                "UPDATE agents SET labels=?1 WHERE id=?2",
                params![serde_json::to_string(&labels)?, agent.id],
            )?;
            skipped_parents += 1;
        }
    }
    if skipped_parents > 0 {
        report.warnings.push(format!(
            "Skipped {skipped_parents} missing, external or invalid agent parent links ({} cyclic)",
            cycles.len()
        ));
    }
    Ok(())
}

fn cyclic_parent_links<'a>(parents: &HashMap<&'a str, &'a str>) -> HashSet<&'a str> {
    let mut visited = HashSet::new();
    let mut cycles = HashSet::new();
    for &start in parents.keys() {
        let mut path = Vec::new();
        let mut current = start;
        while let Some(&parent) = parents.get(current) {
            if !visited.insert(current) {
                // Drop each participating edge, but preserve descendants that point to a
                // recovered root. The result is independent of registry iteration order.
                if let Some(index) = path.iter().position(|&agent| agent == current) {
                    cycles.extend(path[index..].iter().copied());
                }
                break;
            }
            path.push(current);
            current = parent;
        }
    }
    cycles
}

pub(super) fn import_project_names(snapshot: &Snapshot, tx: &Transaction<'_>) -> Result<()> {
    for project in registry::<ProjectName>(snapshot, "projects/projects.json")? {
        let custom_name = project
            .custom_name
            .as_deref()
            .map(|name| {
                name.trim_matches(|c: char| (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}')
            })
            .filter(|name| !name.is_empty());
        tx.execute(
            "UPDATE projects SET custom_name=?2 WHERE id=?1",
            params![project.project_id, custom_name],
        )?;
    }
    Ok(())
}

#[derive(Deserialize)]
struct LabelDefinition {
    name: String,
    color: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum LabelTransactionPhase {
    Prepared,
    Committed,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LabelTransaction {
    phase: LabelTransactionPhase,
    before_labels: Vec<LabelDefinition>,
    before_workspaces: Vec<LabelTransactionWorkspace>,
    #[serde(rename = "afterLabels")]
    _after_labels: Vec<LabelDefinition>,
    #[serde(rename = "afterWorkspaces")]
    _after_workspaces: Vec<LabelTransactionWorkspace>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LabelTransactionWorkspace {
    workspace_id: String,
    #[serde(default, deserialize_with = "present_labels")]
    labels: Option<Vec<String>>,
    #[serde(rename = "updatedAt")]
    _updated_at: String,
}

fn present_labels<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<Vec<String>>, D::Error> {
    Vec::deserialize(deserializer).map(Some)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorkspaceAnnotations {
    workspace_id: String,
    title: Option<String>,
    pinned_at: Option<String>,
    labels: Option<Vec<String>>,
    metadata: Option<serde_json::Map<String, Value>>,
}

#[derive(Deserialize)]
struct AgentAnnotations {
    id: String,
    metadata: Option<serde_json::Map<String, Value>>,
}

fn normalized_label(name: &str) -> String {
    // Paseo follows ECMAScript whitespace when normalizing label names.
    name.split(|c: char| (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

pub(super) fn import_annotations(
    snapshot: &Snapshot,
    tx: &Transaction<'_>,
    report: &mut MigrationReport,
) -> Result<()> {
    let journal = snapshot
        .path()
        .join("projects/workspace-labels.transaction.json");
    let transaction = if journal.exists() {
        Some(
            read::<LabelTransaction>(&journal)
                .context("invalid Paseo workspace label transaction")?,
        )
    } else {
        None
    };
    // Both pinned versions undo a prepared transaction using the before-images.
    // A committed journal is only cleanup state; its images can already be stale.
    let mut undo_labels = HashMap::new();
    let definitions = match transaction {
        Some(LabelTransaction {
            phase: LabelTransactionPhase::Prepared,
            before_labels,
            before_workspaces,
            ..
        }) => {
            for ws in before_workspaces {
                valid_key(&ws.workspace_id, "workspace label undo target")?;
                ensure!(
                    undo_labels.insert(ws.workspace_id, ws.labels).is_none(),
                    "ambiguous Paseo workspace label undo target"
                );
            }
            report.warnings.push(
                "Recovered a prepared Paseo workspace label transaction in the import; source unchanged".into(),
            );
            before_labels
        }
        _ => registry::<LabelDefinition>(snapshot, "projects/workspace-labels.json")?,
    };

    let mut catalog = HashMap::new();
    for label in definitions {
        let name = normalized_label(&label.name);
        valid_key(&name, "workspace label")?;
        let key = name.to_lowercase();
        ensure!(
            matches!(
                label.color.as_str(),
                "violet"
                    | "sky"
                    | "emerald"
                    | "orange"
                    | "pink"
                    | "indigo"
                    | "teal"
                    | "red"
                    | "amber"
                    | "blue"
            ),
            "invalid Paseo workspace label color"
        );
        ensure!(
            !catalog.contains_key(&key),
            "duplicate Paseo workspace label"
        );
        tx.execute(
            "INSERT INTO workspace_labels(key,name,color) VALUES (?1,?2,?3)",
            params![key, name, label.color],
        )?;
        catalog.insert(key, name);
    }

    let mut uncatalogued = 0usize;
    for ws in registry::<WorkspaceAnnotations>(snapshot, "projects/workspaces.json")? {
        let mut seen = HashSet::new();
        let mut labels = Vec::new();
        let assignments = undo_labels.remove(&ws.workspace_id).unwrap_or(ws.labels);
        for assigned in assignments.into_iter().flatten() {
            let name = normalized_label(&assigned);
            valid_key(&name, "workspace label assignment")?;
            let key = name.to_lowercase();
            if seen.insert(key.clone()) {
                labels.push(if let Some(display_name) = catalog.get(&key) {
                    display_name.clone()
                } else {
                    uncatalogued += 1;
                    name
                });
            }
        }
        tx.execute(
            "UPDATE workspaces SET metadata=json_set(metadata, '$.title', ?2, '$.pinnedAt', ?3,
               '$.labels', json(?4), '$.metadata', json(?5)) WHERE id=?1",
            params![
                ws.workspace_id,
                ws.title,
                ws.pinned_at,
                serde_json::to_string(&labels)?,
                serde_json::to_string(&ws.metadata.unwrap_or_default())?,
            ],
        )?;
    }
    if uncatalogued > 0 {
        report.warnings.push(format!(
            "Preserved {uncatalogued} workspace label assignments without catalog definitions"
        ));
    }

    for path in snapshot.files.iter().filter(|p| p.starts_with("agents")) {
        let agent: AgentAnnotations = read(&snapshot.path().join(path))?;
        if let Some(metadata) = agent.metadata {
            tx.execute(
                "UPDATE agents SET metadata=?2 WHERE id=?1",
                params![agent.id, serde_json::to_string(&metadata)?],
            )?;
        }
    }
    Ok(())
}

fn metadata_session_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))
}

fn compatible_session(agent: &Agent) -> Option<&str> {
    if agent.internal {
        return None;
    }
    let saved = agent.persistence.as_ref()?;
    let id = saved.session_id.as_deref()?;
    if saved.provider.as_deref() != Some(agent.provider.as_str())
        || saved.native_handle.as_ref().and_then(Value::as_str) != Some(id)
        || agent.runtime_info.as_ref().is_some_and(|runtime| {
            runtime
                .provider
                .as_deref()
                .is_some_and(|provider| provider != agent.provider)
                || runtime
                    .session_id
                    .as_deref()
                    .is_some_and(|runtime_id| runtime_id != id)
        })
    {
        return None;
    }
    match agent.provider.as_str() {
        "codex" | "claude" if id.len() == 36 && uuid::Uuid::parse_str(id).is_ok() => Some(id),
        "opencode" if id.starts_with("ses_") && id.len() >= 12 && metadata_session_id(id) => {
            Some(id)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::stable_id;

    #[test]
    fn imported_id_keeps_its_lowercase_sha256_prefix() {
        assert_eq!(
            stable_id("project", "abc"),
            "project_ba7816bf8f01cfea414140de5dae2223"
        );
    }
}
