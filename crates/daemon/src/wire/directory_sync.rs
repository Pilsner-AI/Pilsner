//! Host-wide directory versions; socket membership is kept by directory_live.
use super::directory_versions::Versions;
use super::*;
use tokio::sync::OwnedMutexGuard;

const SNAPSHOT_BYTES: usize = 48 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Scope {
    Projects,
    Workspaces(bool),
    Agents(bool),
}

impl Scope {
    fn parse(m: &Value) -> Result<Self> {
        let sync = &m["sync"];
        ensure!(
            sync.is_object()
                && sync
                    .get("generation")
                    .is_none_or(|v| v.as_str().is_some_and(|s| s.len() <= 512))
                && sync.get("afterSeq").is_none_or(Value::is_u64),
            "Invalid directory cursor"
        );
        ensure!(
            m.get("filter").is_none(),
            "Sequenced directory reads do not support filters"
        );
        ensure!(
            m.get("subscribe").is_none_or(Value::is_object),
            "Invalid subscription"
        );
        ensure!(
            m.get("includeBackground").is_none_or(Value::is_boolean),
            "Invalid background flag"
        );
        let background = m["includeBackground"] == true;
        match m["type"].as_str() {
            Some("fetch_agents_request") => {
                ensure!(
                    m["scope"] == "active",
                    "Sequenced agent directory reads require scope=active"
                );
                Ok(Self::Agents(background))
            }
            Some("fetch_workspaces_request") => Ok(Self::Workspaces(background)),
            Some("project.list.request") => Ok(Self::Projects),
            _ => anyhow::bail!("Unknown directory"),
        }
    }

    pub(super) fn generation(self, h: &Host) -> &str {
        match self {
            Self::Agents(true) | Self::Workspaces(true) => &h.directories.background,
            _ => &h.directories.generation,
        }
    }

    // Serialize an observation with its sequence assignment, never with a
    // socket write. A delayed query must not re-version an outdated snapshot.
    pub(super) async fn lock(self, h: &Host) -> OwnedMutexGuard<Versions> {
        match self {
            Self::Projects => &h.directories.projects,
            Self::Agents(bg) => &h.directories.agents[usize::from(bg)],
            Self::Workspaces(bg) => &h.directories.workspaces[usize::from(bg)],
        }
        .clone()
        .lock_owned()
        .await
    }
}

pub(crate) struct Indexes {
    generation: String,
    background: String,
    projects: Arc<Mutex<Versions>>,
    workspaces: [Arc<Mutex<Versions>>; 2],
    agents: [Arc<Mutex<Versions>>; 2],
}

impl Default for Indexes {
    fn default() -> Self {
        let generation = pilsner_domain::id("directories");
        Self {
            background: format!("{generation}:background"),
            generation,
            projects: Default::default(),
            agents: Default::default(),
            workspaces: Default::default(),
        }
    }
}

pub(super) struct Seed {
    pub scope: Scope,
    pub head: u64,
    pub visible: HashMap<String, String>,
}

struct Projection {
    rows: Vec<(String, Value)>,
    visible: HashMap<String, String>,
    bytes: usize,
}

impl Projection {
    fn add(&mut self, id: String, parent: Option<String>, value: Value) -> Result<()> {
        self.bytes += serde_json::to_vec(&value)?.len();
        ensure!(
            self.rows.len() < 65_536 && self.bytes <= SNAPSHOT_BYTES,
            "Directory snapshot exceeds the sync limit; use ordinary paged reads"
        );
        if let Some(parent) = parent {
            self.visible.insert(id.clone(), parent);
        }
        self.rows.push((id, value));
        Ok(())
    }
}

async fn project_rows(h: &Host, scope: Scope) -> Result<Projection> {
    let path = h.home.join("data/pilsner.db");
    let mut projection = Projection {
        rows: Vec::new(),
        visible: HashMap::new(),
        bytes: 0,
    };
    match scope {
        Scope::Projects => anyhow::bail!("Use project icon projection for project lists"),
        Scope::Workspaces(bg) => {
            let attention = directory::attention(h).await;
            let terminals = h.terminal_activity.priorities().await;
            directory::refresh_workspace_heartbeats(h).await;
            let heartbeats = h.background.heartbeat_counts();
            let rows = tokio::task::spawn_blocking(move || {
                Store::read_snapshot(&path, |db| {
                    db.workspace_sync_rows_with_heartbeats(bg, &attention, &terminals, &heartbeats)
                })
            })
            .await??;
            for row in rows {
                projection.add(
                    row.workspace.id.clone(),
                    Some(row.project.id.clone()),
                    directory::workspace_item(row),
                )?;
            }
        }
        Scope::Agents(bg) => {
            let rows = tokio::task::spawn_blocking(move || {
                Store::read_snapshot(&path, |db| db.agent_sync_rows(bg))
            })
            .await??;
            for row in rows {
                projection.add(
                    row.agent.id.clone(),
                    Some(row.workspace.id.clone()),
                    directory::agent_item(h, row).await,
                )?;
            }
        }
    }
    Ok(projection)
}

pub(super) fn validate_project_request(m: &Value) -> Result<()> {
    ensure!(
        serde_json::to_vec(m)?.len() <= 128 * 1024,
        "Directory request too large"
    );
    ensure!(Scope::parse(m)? == Scope::Projects, "Not a project list");
    Ok(())
}

pub(super) async fn project_list(
    h: &Host,
    cursor: &Value,
    rows: Vec<(String, Value)>,
    mut index: OwnedMutexGuard<Versions>,
) -> Result<(Vec<Value>, Value)> {
    let generation = Scope::Projects.generation(h).to_owned();
    let cursor = cursor.clone();
    tokio::task::spawn_blocking(move || index.sync(&generation, &cursor, rows)).await?
}

pub(super) async fn read(h: &Host, m: &Value) -> Result<(Value, Seed)> {
    ensure!(
        serde_json::to_vec(m)?.len() <= 128 * 1024,
        "Directory request too large"
    );
    let scope = Scope::parse(m)?;
    let generation = scope.generation(h).to_owned();
    let cursor = m["sync"].clone();
    let mut index = scope.lock(h).await;
    let Projection { rows, visible, .. } = project_rows(h, scope).await?;
    let (items, sync) =
        tokio::task::spawn_blocking(move || index.sync(&generation, &cursor, rows)).await??;
    let head = sync["headSeq"]
        .as_u64()
        .context("missing directory version")?;
    let mut payload = json!({"requestId":m["requestId"]});
    payload["sync"] = sync;
    payload["entries"] = Value::Array(items);
    payload["pageInfo"] = json!({"nextCursor":null,"prevCursor":null,"hasMore":false});
    if matches!(scope, Scope::Workspaces(_)) {
        payload["emptyProjects"] = json!([]);
    }
    Ok((
        payload,
        Seed {
            scope,
            head,
            visible,
        },
    ))
}
