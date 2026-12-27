//! Fresh, workspace-scoped choices reported by the connectors with execution grants.
use super::*;

const TTL_MS: i64 = 60_000;
const MAX_WORKERS: usize = 1024;
pub(crate) type Catalogs = Arc<Mutex<BTreeMap<String, Reported>>>;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct WorkspaceCatalog {
    pub(crate) workspace: String,
    pub(crate) providers: Vec<Provider>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Provider {
    pub(crate) id: String,
    modes: BTreeSet<String>,
    models: BTreeMap<String, BTreeSet<String>>,
    default_model: Option<String>,
}

pub(crate) struct Reported {
    until: i64,
    spaces: String,
    grant_revision: i64,
    catalogs: Vec<WorkspaceCatalog>,
}

fn choice(value: &str) -> bool {
    !value.is_empty() && value.len() <= 256 && !value.chars().any(char::is_control)
}

pub(crate) struct Validation {
    pub(crate) field: &'static str,
    pub(crate) message: &'static str,
}

impl Validation {
    pub(crate) fn path(&self) -> String {
        if self.field == "target" {
            "target.workspace".into()
        } else {
            format!("agent.{}", self.field)
        }
    }
}

impl Store {
    pub(crate) fn publish_launch_catalog(
        &self,
        worker: &str,
        auth: &str,
        catalogs: Vec<WorkspaceCatalog>,
        now: i64,
    ) -> Result<()> {
        let conn = self.lock()?;
        let (_, spaces) = worker_grant(&conn, worker, auth)?;
        let grant_revision: i64 = conn.query_row(
            "SELECT COALESCE(g.revision,0) FROM workers w LEFT JOIN worker_grant_revisions g ON g.worker=w.id WHERE w.id=?1",
            params![worker], |row| row.get(0),
        )?;
        let granted: BTreeSet<String> = serde_json::from_str(&spaces)?;
        let mut workspaces = BTreeSet::new();
        if catalogs.len() > 100
            || catalogs.iter().any(|catalog| {
                !workspaces.insert(&catalog.workspace)
                    || !granted.contains(&catalog.workspace)
                    || catalog.providers.len() > 32
                    || {
                        let mut providers = BTreeSet::new();
                        catalog.providers.iter().any(|provider| {
                            !providers.insert(&provider.id)
                                || !model::valid_slug(&provider.id)
                                || provider.modes.len() > 64
                                || !provider.modes.iter().all(|value| choice(value))
                                || provider.models.len() > 128
                                || provider.models.iter().any(|(model, thinking)| {
                                    !choice(model)
                                        || thinking.len() > 32
                                        || !thinking.iter().all(|value| choice(value))
                                })
                                || provider
                                    .default_model
                                    .as_ref()
                                    .is_some_and(|model| !provider.models.contains_key(model))
                        })
                    }
            })
        {
            return Err(Fault::Invalid("Invalid or ungranted launch catalog".into()));
        }
        let mut current = self.launch_catalogs.lock().map_err(|_| Fault::Internal)?;
        current.retain(|_, report| report.until > now);
        if current.len() >= MAX_WORKERS && !current.contains_key(worker) {
            return Err(Fault::RateLimit);
        }
        current.insert(
            worker.to_owned(),
            Reported {
                until: now.saturating_add(TTL_MS),
                spaces,
                grant_revision,
                catalogs,
            },
        );
        Ok(())
    }

    pub(crate) fn with_launch_choices<T>(
        &self,
        conn: &Connection,
        org: &str,
        workspace: &str,
        now: i64,
        read: impl FnOnce(Vec<&WorkspaceCatalog>) -> T,
    ) -> Result<T> {
        let workers: Vec<(String, String, i64)> = conn.query(
            "SELECT w.id,w.workspaces,COALESCE(g.revision,0) FROM workers w
             LEFT JOIN worker_grant_revisions g ON g.worker=w.id WHERE w.org=?1 AND w.revoked_ms IS NULL",
            params![org],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        let current = self.launch_catalogs.lock().map_err(|_| Fault::Internal)?;
        let catalogs = workers
            .iter()
            .filter_map(|(id, grant, revision)| {
                current.get(id).filter(|report| {
                    report.until > now
                        && report.spaces == *grant
                        && report.grant_revision == *revision
                })
            })
            .filter_map(|report| {
                report
                    .catalogs
                    .iter()
                    .find(|catalog| catalog.workspace == workspace)
            })
            .collect();
        Ok(read(catalogs))
    }

    pub(super) fn validate_launch_catalog(
        &self,
        conn: &Connection,
        org: &str,
        trigger: &Trigger,
        now: i64,
    ) -> Result<Option<Validation>> {
        self.with_launch_choices(conn, org, &trigger.run.target.workspace, now, |catalogs| {
            let agent = &trigger.run.agent;
            let invalid = |field, message| Some(Validation { field, message });
            if catalogs.is_empty() {
                return invalid(
                    "target",
                    "No connected worker reports choices for this workspace",
                );
            }
            let mut providers = catalogs
                .into_iter()
                .flat_map(|catalog| &catalog.providers)
                .filter(|provider| provider.id == agent.provider)
                .peekable();
            if providers.peek().is_none() {
                return invalid(
                    "provider",
                    "Provider is unavailable on the target workspace",
                );
            }
            let mut models = providers
                .filter(|provider| {
                    agent
                        .model
                        .as_ref()
                        .is_none_or(|model| provider.models.contains_key(model))
                })
                .peekable();
            if models.peek().is_none() {
                return invalid("model", "Model is unavailable for this provider");
            }
            let mut modes = models
                .filter(|provider| {
                    agent
                        .mode
                        .as_ref()
                        .is_none_or(|mode| provider.modes.contains(mode))
                })
                .peekable();
            if modes.peek().is_none() {
                return invalid("mode", "Mode is unavailable for this provider");
            }
            if let Some(thinking) = &agent.thinking_option_id
                && !modes.any(|provider| {
                    agent
                        .model
                        .as_ref()
                        .or(provider.default_model.as_ref())
                        .and_then(|model| provider.models.get(model))
                        .is_some_and(|options| options.contains(thinking))
                })
            {
                return invalid(
                    "thinkingOptionId",
                    "Thinking option is unavailable for this model",
                );
            }
            if !agent.options.is_empty() {
                return invalid(
                    "options",
                    "Provider options are unavailable through this connector",
                );
            }
            None
        })
    }

    pub(crate) fn trigger_launch_validation(
        &self,
        org: &str,
        trigger: &Trigger,
    ) -> Result<Option<Validation>> {
        let db = self.lock()?;
        self.validate_launch_catalog(&db, org, trigger, now_ms())
    }

    pub(crate) fn trigger_launch_selection(&self, org: &str, workspace: &str) -> Result<Value> {
        let db = self.lock()?;
        self.with_launch_choices(
            &db,
            org,
            workspace,
            now_ms(),
            |catalogs| serde_json::json!({"online":!catalogs.is_empty(),"catalogs":catalogs}),
        )
    }
}
