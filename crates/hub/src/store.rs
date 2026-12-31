use crate::database::{self, Connection, OptionalExtension, Transaction, params};
use crate::model::{self, Agent, Event, Trigger};
use crate::replies::{Delivery, ReplyTarget, Service};
use crate::schedule::Schedule;
use pilsner_domain::experiment::{HubExperimentBinding, HubExperimentSchedule};
use projects::sequence;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::{Arc, Mutex, MutexGuard},
    time::{SystemTime, UNIX_EPOCH},
};
use subtle::ConstantTimeEq;
use uuid::Uuid;

pub(crate) mod activity;
pub(crate) mod attachments;
pub(crate) mod cli_login;
pub(crate) mod collaboration;
#[cfg(test)]
mod continuation_tests;
mod enrollment;
mod events;
pub(crate) mod execution_mcp;
pub(crate) mod idle;
pub(crate) mod launch_catalog;
pub(crate) mod launch_contract;
mod legacy_schema;
pub(crate) mod projects;
pub(crate) mod public_manual;
#[cfg(test)]
mod research_tests;
#[cfg(test)]
mod schema_tests;
pub(crate) mod swarm_research;
pub(crate) mod swarm_schedule;
pub(crate) mod trigger_chat_posts;
pub(crate) mod trigger_outputs;
pub(crate) mod trigger_steering;
pub(crate) mod worker_control;
pub(crate) mod workflow_notices;
pub(crate) mod workflow_outcomes;
pub(crate) use events::provider_source;

pub type Result<T> = std::result::Result<T, Fault>;
type ExistingLease = (
    String,
    Option<Vec<u8>>,
    Option<i64>,
    i64,
    Option<String>,
    Option<String>,
    bool,
    bool,
    bool,
    Option<String>,
);
pub const LEASE_MS: i64 = 30_000;
pub(crate) const VERSION: i64 = 32;
const WEBHOOK_LIMIT: i64 = 60;
const SCOPES: &[&str] = &[
    "configure",
    "dispatch",
    "workers",
    "activity",
    "projects:read",
    "configuration:validate",
    "configuration:install",
    "runs:dispatch",
    "daemons:enroll",
    "cli:authorize",
];

#[derive(Clone, Copy)]
pub(crate) enum PublicScope {
    Projects,
    Validate,
    Install,
    Dispatch,
    Enroll,
}

impl PublicScope {
    pub fn configuration(install: bool) -> Self {
        if install {
            Self::Install
        } else {
            Self::Validate
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Projects => "projects:read",
            Self::Validate => "configuration:validate",
            Self::Install => "configuration:install",
            Self::Dispatch => "runs:dispatch",
            Self::Enroll => "daemons:enroll",
        }
    }

    fn accepts(self, scope: &str) -> bool {
        scope == self.name()
            || matches!(
                (self, scope),
                (Self::Validate | Self::Install, "configure") | (Self::Dispatch, "dispatch")
            )
    }
}

#[derive(thiserror::Error, Debug)]
pub enum Fault {
    #[error("{0}")]
    Invalid(String),
    #[error("invalid or expired credential")]
    Unauthorized,
    #[error("credential does not grant this operation")]
    Forbidden,
    #[error("resource not found")]
    NotFound,
    #[error("{0}")]
    Conflict(String),
    #[error("rate limit exceeded")]
    RateLimit,
    #[error("database operation failed")]
    Sql(#[from] database::Error),
    #[error("stored data could not be decoded")]
    Json(#[from] serde_json::Error),
    #[error("storage is unavailable")]
    Internal,
}

#[derive(Clone)]
pub struct Store {
    connection: Arc<Mutex<Connection>>,
    bootstrap: [u8; 32],
    launch_contracts: launch_contract::Contracts,
    launch_catalogs: launch_catalog::Catalogs,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct NewCredential {
    pub id: String,
    pub token: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Receipt {
    pub receipt_id: String,
    pub run_ids: Vec<String>,
    pub duplicate: bool,
    pub disposition: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct TriggerRevision {
    pub name: String,
    pub version: i64,
    pub enabled: bool,
    pub authored: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) manual_research: Option<ReviewedResearch>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) swarm_schedule: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) swarm_webhook: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) manual_swarm: Option<swarm_schedule::ReviewedSwarm>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) notify: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReviewedResearch {
    revision: i64,
    workspace: String,
    target: HubExperimentSchedule,
}

impl ReviewedResearch {
    fn from_trigger(trigger: &Trigger, revision: i64) -> Option<Self> {
        if !trigger.enabled || !trigger.on.contains_key("manual.run") {
            return None;
        }
        Some(Self {
            revision,
            workspace: trigger.run.target.workspace()?.to_owned(),
            target: trigger.run.experiment_schedule.clone()?,
        })
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct InstalledTrigger {
    trigger_id: String,
    revision_id: String,
    name: String,
    version: i64,
    active: bool,
}

impl InstalledTrigger {
    fn new(trigger_id: String, name: String, version: i64) -> Self {
        Self {
            revision_id: revision_id(&trigger_id, version).to_string(),
            trigger_id,
            name,
            version,
            active: true,
        }
    }
}

fn revision_id(trigger_id: &str, version: i64) -> Uuid {
    // The trigger UUID and immutable revision version already identify the revision.
    let mut hash = Sha256::new();
    hash.update(b"pilsner.hub.trigger-revision.v1\0");
    hash.update(trigger_id.as_bytes());
    hash.update(version.to_be_bytes());
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&hash.finalize()[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x80;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Uuid::from_bytes(bytes)
}

struct TriggerHead {
    id: String,
    version: i64,
    enabled: bool,
    next: Option<i64>,
    compiled: String,
    same_document: bool,
}

#[derive(Debug, Serialize)]
pub(crate) struct PublicTrigger {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub format: &'static str,
    pub yaml: String,
    #[serde(rename = "revisionId", skip_serializing_if = "Option::is_none")]
    pub revision: Option<Uuid>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Job {
    pub run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub experiment_schedule: Option<HubExperimentSchedule>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<model::Worktree>,
    pub lease_token: String,
    pub workspace: String,
    pub agent: Agent,
    pub prompt: String,
    pub deadline_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_timeout_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_schema: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_mcp: Option<ExecutionMcp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_mcp: Option<ExecutionMcp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_mcp: Option<ExecutionMcp>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub steering: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<crate::attachments::AttachmentLink>,
    pub attempt: i64,
    pub agent_id: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct ExecutionBinding {
    pub run_id: String,
    pub workspace: String,
    pub agent: Agent,
    pub prompt: String,
    pub expires_ms: i64,
}

#[derive(Serialize, Deserialize)]
pub struct ExecutionMcp {
    pub path: String,
    pub token: String,
}

impl std::fmt::Debug for ExecutionMcp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExecutionMcp")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

#[derive(Default)]
pub(crate) struct ClaimFeatures {
    pub idle: bool,
    pub output: bool,
    pub execution_mcp: bool,
    pub session_mcp: bool,
    pub trigger_mcp: bool,
    pub implicit_replies: bool,
    pub experiment_schedules: Vec<String>,
    pub experiment_only: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Report {
    pub lease_token: String,
    pub status: String,
    pub output: Option<Value>,
    pub agent_id: Option<String>,
    #[serde(default)]
    pub session_available: bool,
}

#[derive(Default)]
pub(crate) struct ReportContext<'a> {
    pub grants: Option<&'a crate::project_grants::ProjectGrants>,
    pub observation: Option<idle::Observation>,
    pub session_server: Option<&'a str>,
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ReplyReconciliation {
    Delivered,
    Retry,
}

#[derive(Debug, Serialize)]
pub struct Activity {
    pub runs: Vec<Value>,
    pub unmatched: Vec<Value>,
}

fn migrate_trigger_ids(tx: &Transaction<'_>) -> Result<()> {
    tx.batch("ALTER TABLE triggers ADD COLUMN public_id TEXT")?;
    let (mut org, mut name) = (String::new(), String::new());
    loop {
        let keys: Vec<(String, String)> = tx.query(
            "SELECT org,name FROM triggers WHERE (org,name)>(?1,?2) ORDER BY org,name LIMIT 256",
            params![org, name],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        if keys.is_empty() {
            break;
        }
        for (next_org, next_name) in keys {
            tx.execute(
                "UPDATE triggers SET public_id=?3 WHERE org=?1 AND name=?2",
                params![next_org, next_name, id()],
            )?;
            (org, name) = (next_org, next_name);
        }
    }
    tx.batch("CREATE UNIQUE INDEX triggers_public_id ON triggers(public_id)")?;
    if !tx.is_sqlite() {
        tx.batch("ALTER TABLE triggers ALTER COLUMN public_id SET NOT NULL")?;
    }
    Ok(())
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

fn digest(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}
fn token() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}
fn id() -> String {
    Uuid::new_v4().to_string()
}

fn verify(expected: &[u8], supplied: &str) -> bool {
    supplied.len() <= 1024 && expected.ct_eq(digest(supplied).as_slice()).into()
}

impl Store {
    pub fn open(path: &Path, bootstrap: &str) -> anyhow::Result<Self> {
        Self::initialize(Connection::sqlite(path)?, bootstrap)
    }

    pub fn open_postgres(dsn: &str, bootstrap: &str) -> anyhow::Result<Self> {
        Self::initialize(Connection::postgres(dsn)?, bootstrap)
    }

    fn initialize(mut conn: Connection, bootstrap: &str) -> anyhow::Result<Self> {
        anyhow::ensure!(
            (24..=1024).contains(&bootstrap.len()),
            "bootstrap token must be 24 to 1024 bytes"
        );
        let migration = conn.transaction()?;
        if migration.is_sqlite() {
            let version: i64 = migration.query_row("PRAGMA user_version", [], |row| row.get(0))?;
            anyhow::ensure!(
                (0..=VERSION).contains(&version),
                "unsupported Hub database version {version}"
            );
            if version == 0 {
                let empty: bool = migration.query_row(
                    "SELECT NOT EXISTS(SELECT 1 FROM sqlite_schema WHERE name NOT GLOB 'sqlite_*')",
                    [],
                    |row| row.get(0),
                )?;
                anyhow::ensure!(empty, "unversioned Hub database is not empty");
                migration.batch(include_str!("baseline_sqlite_v32.sql"))?;
            } else if version < VERSION {
                legacy_schema::sqlite(&migration, version)?;
            }
        } else {
            // Schema installation can flush many new relations. Keep the
            // regular query and lock budgets for all subsequent requests.
            migration.batch("SET LOCAL statement_timeout = '90s'")?;
            migration.batch(
                "CREATE TABLE IF NOT EXISTS pilsner_hub_schema_version (
                singleton BOOLEAN PRIMARY KEY DEFAULT TRUE CHECK(singleton), version BIGINT NOT NULL
            )",
            )?;
            let version: Option<i64> = migration
                .query_row(
                    "SELECT version FROM pilsner_hub_schema_version WHERE singleton=TRUE",
                    [],
                    |row| row.get(0),
                )
                .optional()?;
            if let Some(version) = version {
                anyhow::ensure!(
                    (3..=VERSION).contains(&version),
                    "unsupported Hub PostgreSQL database version {version}"
                );
                if version < VERSION {
                    legacy_schema::postgres(&migration, version)?;
                }
            } else {
                let empty: bool = migration.query_row(
                    "SELECT NOT EXISTS(SELECT 1 FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
                        WHERE n.nspname=current_schema() AND c.relkind IN ('r','p','v','m','f','S')
                        AND c.relname<>'pilsner_hub_schema_version')",
                    [], |row| row.get(0),
                )?;
                anyhow::ensure!(empty, "unversioned Hub PostgreSQL schema is not empty");
                migration.batch(include_str!("baseline_postgres_v32.sql"))?;
                migration.execute(
                    "INSERT INTO pilsner_hub_schema_version(singleton,version) VALUES(TRUE,?1)",
                    params![VERSION],
                )?;
            }
        }
        migration.commit()?;
        Ok(Self {
            connection: Arc::new(Mutex::new(conn)),
            bootstrap: digest(bootstrap),
            launch_contracts: Default::default(),
            launch_catalogs: Default::default(),
        })
    }

    fn lock(&self) -> Result<MutexGuard<'_, Connection>> {
        self.connection.lock().map_err(|_| Fault::Internal)
    }

    pub fn require_admin(&self, auth: &str) -> Result<()> {
        if verify(&self.bootstrap, auth) {
            Ok(())
        } else {
            Err(Fault::Unauthorized)
        }
    }

    pub fn require(&self, org: &str, auth: &str, scope: &str) -> Result<()> {
        if self.require_admin(auth).is_ok() {
            return Ok(());
        }
        let conn = self.lock()?;
        self.require_scopes(&conn, org, auth, &[scope])
    }

    pub(crate) fn public_org(&self, auth: &str, scope: PublicScope) -> Result<String> {
        let conn = self.lock()?;
        Self::public_org_from(&conn, auth, scope)
    }

    pub(crate) fn public_daemons(&self, auth: &str) -> Result<(String, Vec<Value>)> {
        let conn = self.lock()?;
        let org = Self::public_org_from(&conn, auth, PublicScope::Validate)?;
        // Do not serialize worker rows: they also contain private workspace grants.
        let daemons = conn.query(
            "SELECT id,name FROM workers WHERE org=?1 AND revoked_ms IS NULL ORDER BY name,id LIMIT 10001",
            params![org],
            |row| Ok(serde_json::json!({"id":row.get::<String>(0)?, "slug":row.get::<String>(1)?})),
        )?;
        if daemons.len() > 10_000 {
            return Err(Fault::Internal);
        }
        Ok((org, daemons))
    }

    fn public_org_from(conn: &Connection, auth: &str, required: PublicScope) -> Result<String> {
        if auth.len() != 64 {
            return Err(Fault::Unauthorized);
        }
        let (org, scopes): (String, String) = conn
            .query_row(
                "SELECT org,scopes FROM organization_keys WHERE verifier=?1 AND revoked_ms IS NULL",
                params![digest(auth).as_slice()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .ok_or(Fault::Unauthorized)?;
        let scopes: Vec<String> = serde_json::from_str(&scopes)?;
        if !scopes.iter().any(|scope| required.accepts(scope)) {
            return Err(Fault::Forbidden);
        }
        Ok(org)
    }

    fn require_scopes(
        &self,
        conn: &Connection,
        org: &str,
        auth: &str,
        required: &[&str],
    ) -> Result<()> {
        if self.require_admin(auth).is_ok() {
            return Ok(());
        }
        if auth.len() != 64 {
            return Err(Fault::Unauthorized);
        }
        let scopes: String = conn.query_row(
            "SELECT scopes FROM organization_keys WHERE org=?1 AND verifier=?2 AND revoked_ms IS NULL",
            params![org, digest(auth).as_slice()], |r| r.get(0)
        ).optional()?.ok_or(Fault::Unauthorized)?;
        let scopes: Vec<String> = serde_json::from_str(&scopes)?;
        if required
            .iter()
            .all(|scope| scopes.iter().any(|s| s == scope))
        {
            Ok(())
        } else {
            Err(Fault::Forbidden)
        }
    }

    pub fn create_org(&self, org: &str, title: &str) -> Result<()> {
        if !model::valid_slug(org) || title.trim().is_empty() || title.len() > 200 {
            return Err(Fault::Invalid("invalid organization ID or title".into()));
        }
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let now = now_ms();
        if tx.execute(
            "INSERT INTO organizations VALUES(?1,?2,?3) ON CONFLICT DO NOTHING",
            params![org, title, now],
        )? == 0
        {
            return Err(Fault::Conflict("organization already exists".into()));
        }
        audit(&tx, org, "create_organization", org, now)?;
        tx.commit()?;
        Ok(())
    }

    pub fn issue_key(&self, org: &str, scopes: Vec<String>) -> Result<NewCredential> {
        if scopes.is_empty() || scopes.iter().any(|x| !SCOPES.contains(&x.as_str())) {
            return Err(Fault::Invalid(format!(
                "provide one or more supported scopes: {}",
                SCOPES.join(", ")
            )));
        }
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        require_org(&tx, org)?;
        let new = NewCredential {
            id: id(),
            token: token(),
        };
        let now = now_ms();
        tx.execute("INSERT INTO organization_keys(id,org,verifier,scopes,created_ms) VALUES(?1,?2,?3,?4,?5)",
            params![new.id, org, digest(&new.token).as_slice(), serde_json::to_string(&scopes)?, now])?;
        audit(&tx, org, "issue_key", &new.id, now)?;
        tx.commit()?;
        Ok(new)
    }

    pub fn revoke_key(&self, org: &str, key: &str) -> Result<()> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let now = now_ms();
        if tx.execute("UPDATE organization_keys SET revoked_ms=?3 WHERE org=?1 AND id=?2 AND revoked_ms IS NULL",
            params![org,key,now])? == 0 { return Err(Fault::NotFound); }
        tx.execute(
            "UPDATE organization_keys SET revoked_ms=?3 WHERE org=?1 AND revoked_ms IS NULL
            AND id IN (SELECT child FROM cli_delegations WHERE parent=?2)",
            params![org, key, now],
        )?;
        audit(&tx, org, "revoke_key", key, now)?;
        tx.commit()?;
        Ok(())
    }

    pub fn enroll(
        &self,
        org: &str,
        name: &str,
        workspaces: BTreeSet<String>,
    ) -> Result<NewCredential> {
        if workspaces.is_empty() {
            return Err(Fault::Invalid(
                "provide a valid worker ID and 1 to 100 workspace IDs".into(),
            ));
        }
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        require_org(&tx, org)?;
        let new = Self::insert_worker(&tx, org, name, workspaces, now_ms())?;
        tx.commit()?;
        Ok(new)
    }

    fn insert_worker(
        tx: &Transaction<'_>,
        org: &str,
        name: &str,
        workspaces: BTreeSet<String>,
        now: i64,
    ) -> Result<NewCredential> {
        if !model::valid_slug(name)
            || workspaces.len() > 100
            || workspaces
                .iter()
                .any(|value| !model::valid_workspace(value))
        {
            return Err(Fault::Invalid(
                "invalid worker name or workspace grants".into(),
            ));
        }
        let new = NewCredential {
            id: id(),
            token: token(),
        };
        if tx.execute("INSERT INTO workers(id,org,name,verifier,workspaces,created_ms) VALUES(?1,?2,?3,?4,?5,?6) ON CONFLICT DO NOTHING",
            params![new.id,org,name,digest(&new.token).as_slice(),serde_json::to_string(&workspaces)?,now])? == 0 {
            return Err(Fault::Conflict("worker name already exists".into()));
        }
        audit(tx, org, "enroll_worker", &new.id, now)?;
        Ok(new)
    }

    pub fn revoke_worker(&self, org: &str, worker: &str) -> Result<()> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        if !worker_control::revoke(&tx, org, worker, now_ms())? {
            return Err(Fault::NotFound);
        }
        tx.commit()?;
        Ok(())
    }

    pub fn save_trigger(
        &self,
        org: &str,
        name: &str,
        yaml: &str,
        expected: Option<i64>,
    ) -> Result<TriggerRevision> {
        self.save_trigger_inner(org, name, yaml, expected, false)
    }

    pub(crate) fn save_dashboard_trigger(
        &self,
        org: &str,
        name: &str,
        yaml: &str,
        expected: Option<i64>,
    ) -> Result<TriggerRevision> {
        self.save_trigger_inner(org, name, yaml, expected, true)
    }

    fn save_trigger_inner(
        &self,
        org: &str,
        name: &str,
        yaml: &str,
        expected: Option<i64>,
        online: bool,
    ) -> Result<TriggerRevision> {
        let mut trigger = Trigger::parse(name, yaml).map_err(Fault::Invalid)?;
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        require_org(&tx, org)?;
        let head = Self::trigger_head(&tx, org, name, yaml)?;
        if expected.is_some_and(|expected| expected != head.as_ref().map_or(0, |row| row.version)) {
            return Err(Fault::Conflict("trigger revision changed".into()));
        }
        let prior: Option<Trigger> = head
            .as_ref()
            .map(|row| serde_json::from_str(&row.compiled))
            .transpose()?;
        Self::validate_experiment_worker(&tx, org, &trigger)?;
        swarm_schedule::validate_worker(&tx, org, &trigger)?;
        let changed = prior.as_ref().is_none_or(|prior| {
            !prior.run.target.same_authored_target(&trigger.run.target)
                || prior.run.agent != trigger.run.agent
                || prior.run.experiment_schedule != trigger.run.experiment_schedule
                || prior.run.swarm_schedule != trigger.run.swarm_schedule
        });
        if changed {
            if (online || matches!(trigger.run.target, model::Target::Directory { .. }))
                && let Some(issue) = self.validate_launch_catalog(&tx, org, &trigger, now_ms())?
            {
                return Err(Fault::Invalid(format!(
                    "run.{}: {}",
                    issue.path(),
                    issue.message
                )));
            }
            self.bind_trigger_directory(&tx, org, &mut trigger, now_ms())?;
            trigger.run.require_launch_catalog = !trigger.run.fixed_schedule()
                && (online
                    || prior
                        .as_ref()
                        .is_some_and(|trigger| trigger.run.require_launch_catalog));
        } else if let Some(prior) = prior {
            trigger.run.require_launch_catalog = prior.run.require_launch_catalog;
            trigger.run.target = prior.run.target;
        }
        let (version, _) = Self::save_trigger_revision(&tx, org, &trigger, yaml, head)?;
        tx.commit()?;
        Ok(TriggerRevision {
            name: name.into(),
            version,
            enabled: trigger.enabled,
            authored: yaml.into(),
            manual_research: ReviewedResearch::from_trigger(&trigger, version),
            swarm_schedule: trigger.run.swarm_schedule.is_some(),
            swarm_webhook: trigger.enabled
                && trigger.run.swarm_schedule.is_some()
                && trigger.on.contains_key("webhook.received"),
            manual_swarm: swarm_schedule::ReviewedSwarm::from_trigger(&trigger, version),
            notify: trigger.run.notify,
        })
    }

    pub(crate) fn public_install_trigger(
        &self,
        org: &str,
        auth: &str,
        mut trigger: Trigger,
        yaml: &str,
        expected: Option<i64>,
    ) -> Result<InstalledTrigger> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        if Self::public_org_from(&tx, auth, PublicScope::Install)? != org {
            return Err(Fault::Unauthorized);
        }
        Self::validate_experiment_worker(&tx, org, &trigger)?;
        swarm_schedule::validate_worker(&tx, org, &trigger)?;
        if let Some(issue) = self.validate_launch_catalog(&tx, org, &trigger, now_ms())? {
            return Err(Fault::Invalid(format!(
                "run.{}: {}",
                issue.path(),
                issue.message
            )));
        }
        self.bind_trigger_directory(&tx, org, &mut trigger, now_ms())?;
        trigger.run.require_launch_catalog = !trigger.run.fixed_schedule();
        let name = &trigger.name;
        let head = Self::trigger_head(&tx, org, name, yaml)?;
        if let Some(row) = head.as_ref()
            && row.same_document
            && expected.is_none_or(|expected| {
                expected == row.version || expected.checked_add(1) == Some(row.version)
            })
        {
            return Ok(InstalledTrigger::new(
                row.id.clone(),
                name.clone(),
                row.version,
            ));
        }
        if expected.is_some_and(|expected| expected != head.as_ref().map_or(0, |row| row.version))
            || (expected.is_none()
                && head.is_some()
                && tx.query_row(
                    "SELECT 1 FROM trigger_revisions WHERE org=?1 AND name=?2 AND authored=?3 LIMIT 1",
                    params![org, name, yaml],
                    |_| Ok(()),
                ).optional()?.is_some())
        {
            return Err(Fault::Conflict("trigger revision changed".into()));
        }
        let (version, trigger_id) = Self::save_trigger_revision(&tx, org, &trigger, yaml, head)?;
        tx.commit()?;
        Ok(InstalledTrigger::new(trigger_id, trigger.name, version))
    }

    fn trigger_head(
        conn: &Connection,
        org: &str,
        name: &str,
        yaml: &str,
    ) -> Result<Option<TriggerHead>> {
        Ok(conn.query_row(
            "SELECT t.public_id,t.active_revision,t.enabled,t.next_schedule_ms,r.compiled,r.authored=?3
             FROM triggers t JOIN trigger_revisions r
             ON r.org=t.org AND r.name=t.name AND r.version=t.active_revision
             WHERE t.org=?1 AND t.name=?2",
            params![org, name, yaml],
            |r| Ok(TriggerHead {
                id: r.get(0)?,
                version: r.get(1)?,
                enabled: r.get(2)?,
                next: r.get(3)?,
                compiled: r.get(4)?,
                same_document: r.get(5)?,
            }),
        ).optional()?)
    }

    pub(crate) fn saved_schedule(
        &self,
        org: &str,
        name: &str,
    ) -> Result<crate::schedule::SavedSchedule> {
        if !model::valid_slug(name) {
            return Err(Fault::NotFound);
        }
        let db = self.lock()?;
        let row = Self::trigger_head(&db, org, name, "")?.ok_or(Fault::NotFound)?;
        drop(db);
        let trigger: Trigger = serde_json::from_str(&row.compiled)?;
        let schedule = trigger
            .on
            .get("schedule.tick")
            .map(Schedule::parse)
            .transpose()
            .map_err(Fault::Invalid)?;
        Ok(crate::schedule::SavedSchedule::inspect(
            row.version,
            schedule.as_ref(),
            row.enabled,
            row.next,
            now_ms(),
        ))
    }

    fn save_trigger_revision(
        tx: &Transaction<'_>,
        org: &str,
        trigger: &Trigger,
        yaml: &str,
        head: Option<TriggerHead>,
    ) -> Result<(i64, String)> {
        let name = &trigger.name;
        let schedule = trigger
            .on
            .get("schedule.tick")
            .map(Schedule::parse)
            .transpose()
            .map_err(Fault::Invalid)?;
        let now = now_ms();
        let version = head
            .as_ref()
            .map_or(0, |row| row.version)
            .checked_add(1)
            .ok_or(Fault::Internal)?;
        let next = if let Some(schedule) = schedule.filter(|_| trigger.enabled) {
            if let Some(row) = head.as_ref().filter(|row| row.enabled) {
                let prior: Trigger = serde_json::from_str(&row.compiled)?;
                let prior = prior
                    .on
                    .get("schedule.tick")
                    .map(Schedule::parse)
                    .transpose()
                    .map_err(Fault::Invalid)?;
                if prior.as_ref() == Some(&schedule) {
                    row.next
                } else {
                    schedule.next(now, None)
                }
            } else {
                schedule.next(now, None)
            }
        } else {
            None
        };
        // A secret issued for an older trigger revision must not signal a new Swarm scope.
        let retire_webhook = trigger.run.swarm_schedule.is_some()
            || head
                .as_ref()
                .map(|prior| serde_json::from_str::<Trigger>(&prior.compiled))
                .transpose()?
                .is_some_and(|prior| prior.run.swarm_schedule.is_some());
        let trigger_id = head.map_or_else(id, |row| row.id);
        tx.execute("INSERT INTO triggers(org,name,active_revision,enabled,next_schedule_ms,public_id) VALUES(?1,?2,?3,?4,?5,?6)
            ON CONFLICT(org,name) DO UPDATE SET active_revision=excluded.active_revision,enabled=excluded.enabled,
            next_schedule_ms=excluded.next_schedule_ms",
            params![org,name,version,trigger.enabled,next,trigger_id])?;
        if retire_webhook {
            tx.execute(
                "UPDATE triggers SET webhook_verifier=NULL WHERE org=?1 AND name=?2",
                params![org, name],
            )?;
        }
        tx.execute(
            "INSERT INTO trigger_revisions VALUES(?1,?2,?3,?4,?5,?6)",
            params![
                org,
                name,
                version,
                yaml,
                serde_json::to_string(trigger)?,
                now
            ],
        )?;
        audit(tx, org, "save_trigger", name, now)?;
        Ok((version, trigger_id))
    }

    pub fn list_triggers(&self, org: &str) -> Result<Vec<TriggerRevision>> {
        let conn = self.lock()?;
        require_org(&conn, org)?;
        let rows = conn.query("SELECT t.name,t.active_revision,t.enabled,r.authored,r.compiled FROM triggers t JOIN trigger_revisions r
            ON r.org=t.org AND r.name=t.name AND r.version=t.active_revision WHERE t.org=?1 AND t.name NOT LIKE 'project:%' ORDER BY t.name",
            params![org], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get::<String>(4)?)))?;
        rows.into_iter()
            .map(|(name, version, enabled, authored, compiled)| {
                let trigger: Trigger = serde_json::from_str(&compiled)?;
                Ok(TriggerRevision {
                    name,
                    version,
                    enabled,
                    authored,
                    manual_research: ReviewedResearch::from_trigger(&trigger, version),
                    swarm_schedule: trigger.run.swarm_schedule.is_some(),
                    swarm_webhook: trigger.enabled
                        && trigger.run.swarm_schedule.is_some()
                        && trigger.on.contains_key("webhook.received"),
                    manual_swarm: swarm_schedule::ReviewedSwarm::from_trigger(&trigger, version),
                    notify: trigger.run.notify,
                })
            })
            .collect()
    }

    pub(crate) fn public_list_triggers(
        &self,
        org: &str,
        after: &str,
        limit: i64,
        include_revision: bool,
    ) -> Result<Vec<PublicTrigger>> {
        let conn = self.lock()?;
        Ok(conn.query(
            "SELECT t.public_id,t.name,t.enabled,r.authored,t.active_revision FROM triggers t
             JOIN trigger_revisions r ON r.org=t.org AND r.name=t.name AND r.version=t.active_revision
             WHERE t.org=?1 AND t.name>?2 AND t.name NOT LIKE 'project:%' ORDER BY t.name LIMIT ?3",
            params![org, after, limit],
            |row| {
                let id: String = row.get(0)?;
                let version: i64 = row.get(4)?;
                Ok(PublicTrigger {
                    revision: include_revision.then(|| revision_id(&id, version)),
                    id,
                    name: row.get(1)?,
                    enabled: row.get(2)?,
                    format: "single_run",
                    yaml: row.get(3)?,
                })
            },
        )?)
    }

    pub fn rotate_webhook(&self, org: &str, name: &str) -> Result<String> {
        self.rotate_webhook_at(org, name, None)
    }

    pub(crate) fn rotate_webhook_at(
        &self,
        org: &str,
        name: &str,
        expected: Option<i64>,
    ) -> Result<String> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let (revision, t) = active_trigger(&tx, org, name)?.ok_or(Fault::NotFound)?;
        if expected.is_some_and(|v| v != revision)
            || (t.run.swarm_schedule.is_some() && (expected.is_none() || !t.enabled))
        {
            return Err(Fault::Conflict(
                "Refresh and review the active trigger revision before rotating its webhook key"
                    .into(),
            ));
        }
        if !t.on.contains_key("webhook.received") {
            return Err(Fault::Invalid("trigger has no webhook event".into()));
        }
        let key = replace_webhook_secret(&tx, org, name, revision)?;
        tx.commit()?;
        Ok(key)
    }

    pub(crate) fn rotate_public_webhook(&self, auth: &str, id: Uuid) -> Result<(String, String)> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let org = Self::public_org_from(&tx, auth, PublicScope::Install)?;
        let name: String = tx
            .query_row(
                "SELECT name FROM triggers WHERE org=?1 AND public_id=?2 AND name NOT LIKE 'project:%'",
                params![org, id.to_string()],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(Fault::NotFound)?;
        let (revision, trigger) = active_trigger(&tx, &org, &name)?.ok_or(Fault::NotFound)?;
        if !trigger.on.contains_key("webhook.received") || trigger.run.swarm_schedule.is_some() {
            return Err(Fault::NotFound);
        }
        let secret = replace_webhook_secret(&tx, &org, &name, revision)?;
        tx.commit()?;
        Ok((format!("/hooks/{org}/{name}"), secret))
    }

    pub(crate) fn dispatch_research(
        &self,
        org: &str,
        name: &str,
        delivery: &str,
        review: ReviewedResearch,
    ) -> Result<Receipt> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let changed =
            || Fault::Conflict("Research trigger changed. Refresh and review it again.".into());
        let (revision, trigger) = active_trigger(&tx, org, name)?.ok_or_else(changed)?;
        if revision != review.revision
            || !trigger.enabled
            || !trigger.on.contains_key("manual.run")
            || trigger.run.experiment_schedule.as_ref() != Some(&review.target)
            || trigger.run.target.workspace() != Some(review.workspace.as_str())
        {
            return Err(changed());
        }
        Self::validate_experiment_worker(&tx, org, &trigger)?;
        let event = Event::manual(None, String::new(), Default::default());
        let receipt = admit(&tx, org, Some(name), delivery, &event, now_ms())?;
        // A reused delivery key may name a receipt from a previous revision.
        let [run] = receipt.run_ids.as_slice() else {
            return Err(changed());
        };
        let matches: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM runs WHERE id=?1 AND org=?2 AND trigger_name=?3
             AND trigger_revision=?4 AND workspace=?5 AND experiment_schedule=?6)",
            params![
                run,
                org,
                name,
                revision,
                review.workspace,
                review.target.schedule_id
            ],
            |row| row.get(0),
        )?;
        if !matches {
            return Err(changed());
        }
        tx.commit()?;
        Ok(receipt)
    }

    pub fn ingest(
        &self,
        org: &str,
        route: Option<&str>,
        delivery: &str,
        event: Event,
    ) -> Result<Receipt> {
        if model::direct_source(&event.source) {
            return Err(Fault::Invalid(
                "direct messages require native intake".into(),
            ));
        }
        if event.github_association.is_some() {
            return Err(Fault::Invalid(
                "GitHub author associations require signed native intake".into(),
            ));
        }
        if event.chat.is_some() {
            return Err(Fault::Invalid(
                "chat conversation facts require signed native intake".into(),
            ));
        }
        if event.linear_scope.is_some() {
            return Err(Fault::Invalid(
                "Linear scope facts require signed native intake".into(),
            ));
        }
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        require_org(&tx, org)?;
        let result = admit(&tx, org, route, delivery, &event, now_ms())?;
        tx.commit()?;
        Ok(result)
    }

    pub fn ingest_signed(
        &self,
        org: &str,
        delivery: &str,
        verified_signature: &[u8],
        event: Event,
    ) -> Result<Receipt> {
        self.ingest_signed_with_reply(org, delivery, verified_signature, event, None)
    }

    // One transaction for a provider batch. Retries after a lost response
    // reuse the original receipts, even when a sender has since been removed.
    pub(crate) fn ingest_messages(&self, org: &str, messages: Vec<(String, Event)>) -> Result<()> {
        if messages.is_empty() {
            return Ok(());
        }
        let mut database = self.lock()?;
        let tx = database.transaction()?;
        require_org(&tx, org)?;
        let now = now_ms();
        for (delivery, message) in messages {
            if !model::direct_source(&message.source) || message.chat.is_none() {
                return Err(Fault::Internal);
            }
            admit(&tx, org, None, &delivery, &message, now)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn ingest_signed_with_reply(
        &self,
        org: &str,
        delivery: &str,
        verified_signature: &[u8],
        event: Event,
        target: Option<ReplyTarget>,
    ) -> Result<Receipt> {
        self.ingest_signed_with_attachments(
            org,
            delivery,
            verified_signature,
            event,
            target,
            Vec::new(),
        )
    }

    pub(crate) fn ingest_signed_with_attachments(
        &self,
        org: &str,
        delivery: &str,
        verified_signature: &[u8],
        event: Event,
        target: Option<ReplyTarget>,
        files: Vec<crate::attachments::Attachment>,
    ) -> Result<Receipt> {
        let mut database = self.lock()?;
        let tx = database.transaction()?;
        require_org(&tx, org)?;
        let receipt = admit_signed(
            &tx,
            org,
            delivery,
            verified_signature,
            &event,
            target.as_ref(),
            files,
        )?;
        tx.commit()?;
        Ok(receipt)
    }

    pub(crate) fn ingest_signed_linear(
        &self,
        org: &str,
        delivery: &str,
        verified_signature: &[u8],
        events: Vec<Event>,
        target: Option<ReplyTarget>,
    ) -> Result<()> {
        let mut database = self.lock()?;
        let tx = database.transaction()?;
        require_org(&tx, org)?;
        for event in events {
            let fingerprint = [verified_signature, event.source.as_bytes()].concat();
            admit_signed(
                &tx,
                org,
                delivery,
                &fingerprint,
                &event,
                target.as_ref(),
                Vec::new(),
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn webhook(
        &self,
        org: &str,
        route: &str,
        auth: &str,
        delivery: &str,
        event: Event,
    ) -> Result<Receipt> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let verifier: Option<Vec<u8>> = tx
            .query_row(
                "SELECT webhook_verifier FROM triggers WHERE org=?1 AND name=?2",
                params![org, route],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        if !verifier.is_some_and(|v| verify(&v, auth)) {
            return Err(Fault::Unauthorized);
        }
        if let Some(result) = duplicate(&tx, org, "webhook.received", route, delivery)? {
            return Ok(result);
        }
        let (_, trigger) = active_trigger(&tx, org, route)?.ok_or(Fault::Unauthorized)?;
        if !trigger.enabled || !trigger.on.contains_key("webhook.received") {
            return Err(Fault::Conflict("webhook trigger is disabled".into()));
        }
        let now = now_ms();
        let count: i64 = tx.query_row("SELECT count(*) FROM receipts WHERE org=?1 AND source='webhook.received' AND route=?2 AND received_ms>?3",
            params![org,route,now-60_000], |r| r.get(0))?;
        if count >= WEBHOOK_LIMIT {
            return Err(Fault::RateLimit);
        }
        let event = if trigger.run.swarm_schedule.is_some() {
            swarm_schedule::validate_worker(&tx, org, &trigger)?;
            if event.source != "webhook.received" {
                return Err(Fault::Invalid("invalid Swarm webhook signal".into()));
            }
            // A fixed webhook is a signal only. Its body is not workflow input.
            let mut fixed = event;
            fixed.body.clear();
            fixed.context = None;
            fixed
        } else {
            event
        };
        let result = admit_swarm_signal(&tx, org, route, delivery, &event, now)?;
        tx.commit()?;
        Ok(result)
    }

    pub fn claim(&self, worker: &str, auth: &str, now: i64) -> Result<Option<Job>> {
        self.claim_with_projects(worker, auth, now, None, false, false)
    }

    pub(crate) fn claim_with_projects(
        &self,
        worker: &str,
        auth: &str,
        now: i64,
        grants: Option<&crate::project_grants::ProjectGrants>,
        idle_capable: bool,
        output_capable: bool,
    ) -> Result<Option<Job>> {
        self.claim_job(
            worker,
            auth,
            now,
            grants,
            ClaimFeatures {
                idle: idle_capable,
                output: output_capable,
                ..Default::default()
            },
        )
    }

    fn validate_experiment_worker(conn: &Connection, org: &str, trigger: &Trigger) -> Result<()> {
        if let Some(target) = &trigger.run.experiment_schedule {
            let workspace = trigger.run.target.workspace().ok_or(Fault::Internal)?;
            let allowed = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM workers w WHERE w.id=?1 AND w.org=?3
                 AND w.revoked_ms IS NULL AND ?2 IN (SELECT value FROM json_each(w.workspaces)))",
                params![target.worker.to_string(), workspace, org],
                |row| row.get::<bool>(0),
            )?;
            if !allowed {
                return Err(Fault::Invalid(
                    "Experiment worker is not granted this workspace".into(),
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn experiment_binding(
        &self,
        worker: &str,
        auth: &str,
        run: &str,
        lease: &str,
        now: i64,
    ) -> Result<HubExperimentBinding> {
        let conn = self.lock()?;
        let (org, workspaces) = worker_grant(&conn, worker, auth)?;
        let (workspace, schedule, compiled, expires_ms, verifier): (String, String, String, i64, Vec<u8>) =
            conn.query_row(
                "SELECT r.workspace,r.experiment_schedule,t.compiled,
                   CASE WHEN r.lease_until_ms<r.deadline_ms THEN r.lease_until_ms ELSE r.deadline_ms END,r.lease_verifier
                 FROM runs r JOIN trigger_revisions t ON t.org=r.org AND t.name=r.trigger_name
                   AND t.version=r.trigger_revision
                 JOIN triggers h ON h.org=t.org AND h.name=t.name AND h.active_revision=t.version
                 WHERE r.id=?1 AND r.worker=?3 AND r.org=?4 AND h.enabled=TRUE
                   AND r.state IN ('leased','running') AND r.lease_until_ms>?5 AND r.deadline_ms>?5
                   AND r.experiment_schedule IS NOT NULL
                   AND r.workspace IN (SELECT value FROM json_each(?2))",
                params![run, workspaces, worker, org, now],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
            ).optional()?.ok_or(Fault::NotFound)?;
        if lease.len() != 64 || !verify(&verifier, lease) {
            return Err(Fault::Unauthorized);
        }
        let trigger: Trigger = serde_json::from_str(&compiled)?;
        let target = trigger.run.experiment_schedule.ok_or(Fault::Internal)?;
        if target.worker.to_string() != worker
            || target.schedule_id != schedule
            || trigger.run.target.workspace() != Some(&workspace)
        {
            return Err(Fault::Internal);
        }
        Ok(HubExperimentBinding {
            run_id: Uuid::parse_str(run).map_err(|_| Fault::Internal)?,
            workspace,
            target,
            expires_ms,
        })
    }

    pub(crate) fn execution_binding(
        &self,
        worker: &str,
        auth: &str,
        run: &str,
        lease: &str,
        now: i64,
    ) -> Result<ExecutionBinding> {
        let conn = self.lock()?;
        let (org, workspace_grant) = worker_grant(&conn, worker, auth)?;
        let (workspace, settings, prompt, expires_ms, verifier): (String, String, String, i64, Vec<u8>) =
            conn.query_row(
                "SELECT workspace,agent,prompt,CASE WHEN lease_until_ms<deadline_ms THEN lease_until_ms ELSE deadline_ms END,lease_verifier
                 FROM runs WHERE id=?1 AND worker=?2 AND org=?3
                   AND state IN ('leased','running') AND lease_until_ms>?4 AND deadline_ms>?4
                   AND workspace IN (SELECT value FROM json_each(?5))
                   AND experiment_schedule IS NULL AND swarm_schedule IS NULL
                   AND trigger_name NOT LIKE 'project:%' AND continue_session=FALSE
                   AND resume_agent_id IS NULL
                   AND NOT EXISTS (SELECT 1 FROM run_idle WHERE run_id=?1)
                   AND NOT EXISTS (SELECT 1 FROM project_run_sequences WHERE run_id=?1)
                   AND NOT EXISTS (SELECT 1 FROM execution_attachments a WHERE a.receipt=runs.receipt)
                   AND NOT EXISTS (SELECT 1 FROM trigger_outputs t
                       LEFT JOIN trigger_implicit_replies i ON i.run_id=t.run_id
                       WHERE t.run_id=runs.id AND (i.run_id IS NULL OR t.capability_root IS NOT NULL))",
                params![run, worker, org, now, workspace_grant],
                |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?)),
            ).optional()?.ok_or(Fault::NotFound)?;
        if lease.len() != 64 || !verify(&verifier, lease) {
            return Err(Fault::Unauthorized);
        }
        let compiled: String = conn.query_row(
            "SELECT t.compiled FROM trigger_revisions t JOIN runs r
               ON r.org=t.org AND r.trigger_name=t.name AND r.trigger_revision=t.version
             WHERE r.id=?1",
            params![run],
            |row| row.get(0),
        )?;
        let trigger: Trigger = serde_json::from_str(&compiled)?;
        if matches!(trigger.run.target, model::Target::Directory { .. }) {
            return Err(Fault::NotFound);
        }
        Ok(ExecutionBinding {
            run_id: run.to_owned(),
            workspace,
            agent: serde_json::from_str(&settings)?,
            prompt,
            expires_ms,
        })
    }

    pub(crate) fn claim_job(
        &self,
        worker: &str,
        auth: &str,
        now: i64,
        grants: Option<&crate::project_grants::ProjectGrants>,
        features: ClaimFeatures,
    ) -> Result<Option<Job>> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let (org, workspaces) = worker_grant(&tx, worker, auth)?;
        expire(&tx, now)?;
        if grants.is_some() {
            tx.execute(
                "INSERT INTO project_worker_presence(worker,last_poll_ms) VALUES(?1,?2)
                 ON CONFLICT(worker) DO UPDATE SET last_poll_ms=excluded.last_poll_ms",
                params![worker, now],
            )?;
        } else {
            tx.execute(
                "DELETE FROM project_worker_presence WHERE worker=?1",
                params![worker],
            )?;
        }
        tx.execute(
            "UPDATE workers SET last_seen_ms=?2 WHERE id=?1",
            params![worker, now],
        )?;
        // Jobs never move to a different daemon once claimed. The pinned worker may recover
        // an expired lease and must remember the stable run ID before sending the prompt.
        let candidates = tx.query(
            "SELECT r.id,r.workspace,r.agent,r.prompt,r.deadline_ms,r.attempts,
                 CASE WHEN r.state='queued' AND p.state='succeeded' AND pw.id IS NOT NULL
                      AND (o.run_id IS NULL OR (imp.run_id IS NOT NULL AND NOT ?9) OR po.capability_root IS NOT NULL)
                      AND p.session_available=TRUE THEN p.local_agent_id ELSE r.resume_agent_id END,
                 r.trigger_name LIKE 'project:%', i.timeout_ms, po.capability_root, steer.run_id IS NOT NULL
             FROM runs r
             LEFT JOIN run_idle i ON i.run_id=r.id
             LEFT JOIN trigger_steers steer ON steer.run_id=r.id
             LEFT JOIN trigger_outputs o ON o.run_id=r.id
             LEFT JOIN trigger_implicit_replies imp ON imp.run_id=r.id
             LEFT JOIN runs p ON r.continue_session=TRUE AND p.run_order=(
               SELECT q.run_order FROM runs q WHERE q.org=r.org AND q.trigger_name=r.trigger_name
               AND q.workspace=r.workspace
               AND (q.trigger_revision=r.trigger_revision OR
                    r.conversation_key LIKE 'conversation:%' OR r.conversation_key LIKE 'key:%')
               AND q.conversation_key IS NOT DISTINCT FROM r.conversation_key
               AND q.run_order<r.run_order ORDER BY q.run_order DESC LIMIT 1
             )
             LEFT JOIN trigger_outputs po ON po.run_id=p.id
             LEFT JOIN workers pw ON pw.id=p.worker AND pw.org=r.org AND pw.revoked_ms IS NULL
               AND r.workspace IN (SELECT value FROM json_each(pw.workspaces))
             WHERE r.org=?1 AND r.workspace IN (SELECT value FROM json_each(?2))
               AND r.swarm_schedule IS NULL
               AND NOT EXISTS (SELECT 1 FROM receipts q WHERE q.id=r.receipt AND q.source='swarm.research_offer')
               AND ((r.experiment_schedule IS NULL AND NOT ?11)
                    OR r.experiment_schedule IN (SELECT value FROM json_each(?10)))
               AND (i.run_id IS NULL OR ?6)
               AND (o.run_id IS NULL OR imp.run_id IS NOT NULL OR ?8)
               AND (?7 OR NOT EXISTS (SELECT 1 FROM project_run_steps s WHERE s.run_id=r.id
                    AND s.state='active' AND s.output_schema IS NOT NULL))
               AND (r.trigger_name NOT LIKE 'project:%' OR (?5 AND r.worker=?3))
               AND ((r.state='queued' AND (r.worker IS NULL OR r.worker=?3)
                 AND (p.state IS NULL OR p.state NOT IN ('queued','leased','running'))
                 AND (p.state IS DISTINCT FROM 'succeeded' OR p.session_available=FALSE OR pw.id IS NULL OR pw.id=?3
                      OR (o.run_id IS NOT NULL AND (imp.run_id IS NULL OR ?9) AND po.capability_root IS NULL)))
                 OR (r.state IN ('leased','running') AND r.worker=?3 AND r.lease_until_ms<=?4))
             ORDER BY CASE WHEN r.state='queued' THEN 1 ELSE 0 END,r.run_order LIMIT 64",
            params![org,workspaces,worker,now,grants.is_some(),features.idle,features.output,features.trigger_mcp,features.implicit_replies,serde_json::to_string(&features.experiment_schedules)?,features.experiment_only], |r| Ok((
              r.get::<String>(0)?,r.get::<String>(1)?,r.get::<String>(2)?,r.get::<String>(3)?,r.get::<i64>(4)?,r.get::<i64>(5)?,r.get::<Option<String>>(6)?,r.get::<bool>(7)?,r.get::<Option<i64>>(8)?,r.get::<Option<String>>(9)?,r.get::<bool>(10)?
            ))
        )?;
        let mut result = None;
        for (
            run_id,
            workspace,
            agent,
            prompt,
            deadline_ms,
            attempts,
            agent_id,
            project,
            idle_timeout_ms,
            root,
            steering,
        ) in candidates
        {
            let agent: Agent = serde_json::from_str(&agent)?;
            let mut scoped = !agent.options.is_empty();
            let mut expected_cwd = None;
            let mut worktree = None;
            let mut experiment_schedule = None;
            if !project {
                let compiled: String = tx.query_row(
                    "SELECT t.compiled FROM trigger_revisions t JOIN runs r
                       ON r.org=t.org AND r.trigger_name=t.name AND r.trigger_revision=t.version
                     WHERE r.id=?1",
                    params![run_id],
                    |row| row.get(0),
                )?;
                let trigger: Trigger = serde_json::from_str(&compiled)?;
                experiment_schedule = trigger.run.experiment_schedule;
                // Reused agents stay on the worker that created them and the
                // connector verifies their exact settings before any restore.
                scoped |= (trigger.run.require_launch_catalog && agent_id.is_none())
                    || matches!(trigger.run.agent, model::RunAgent::Selected(_));
                if let model::Target::Directory {
                    daemon,
                    cwd,
                    binding,
                    worktree: directive,
                } = trigger.run.target
                {
                    scoped = true;
                    let Some(binding) = binding else {
                        continue;
                    };
                    if binding.worker != worker
                        || binding.workspace != workspace
                        || self
                            .directory_binding(&tx, &org, &daemon, &cwd, now)?
                            .as_ref()
                            != Some(&binding)
                    {
                        continue;
                    }
                    expected_cwd = Some(cwd);
                    if directive.is_some()
                        && !self.directory_allows_worktrees(worker, &workspace)?
                    {
                        continue;
                    }
                    worktree = directive.map(|directive| directive.resolved(&run_id));
                }
            }
            if scoped
                && !self.worker_advertises_agent(
                    &tx,
                    worker,
                    &workspaces,
                    &workspace,
                    &agent,
                    now,
                )?
            {
                continue;
            }
            result = Some((
                Job {
                    run_id,
                    expected_cwd,
                    experiment_schedule,
                    worktree,
                    output_schema: None,
                    execution_mcp: None,
                    session_mcp: None,
                    trigger_mcp: None,
                    steering,
                    attachments: Vec::new(),
                    workspace,
                    agent,
                    prompt,
                    deadline_ms,
                    idle_timeout_ms,
                    lease_token: token(),
                    attempt: attempts + 1,
                    agent_id,
                },
                project,
                root,
            ));
            break;
        }
        if let Some((job, project, root)) = result.as_mut() {
            if *project {
                let binding = projects::for_run(&tx, &org, &job.run_id)?.ok_or(Fault::Internal)?;
                if !grants.is_some_and(|g| binding.permits_job(g, &org, job)) {
                    interrupt_project(&tx, &org, &job.run_id, now)?;
                    tx.commit()?;
                    return Ok(None);
                }
                job.expected_cwd = Some(binding.cwd);
            }
            idle::first_claim(&tx, job, now)?;
            tx.execute("UPDATE runs SET state='leased',worker=?2,lease_verifier=?3,lease_until_ms=?4,attempts=?5,status_changed_ms=?6,resume_agent_id=?7 WHERE id=?1",
                params![job.run_id,worker,digest(&job.lease_token).as_slice(),(now+LEASE_MS).min(job.deadline_ms),job.attempt,now,job.agent_id])?;
            let parent = job.run_id.clone();
            if !*project && job.experiment_schedule.is_none() && features.trigger_mcp {
                let predecessor = job.agent_id.as_ref().and(root.as_deref());
                job.trigger_mcp = trigger_outputs::claim(
                    &tx,
                    &self.bootstrap,
                    job,
                    predecessor,
                    features.implicit_replies,
                )?;
                if job.trigger_mcp.is_some() {
                    job.prompt
                        .push_str(&format!("\n\nHub execution ID: {}", job.run_id));
                }
            }
            if *project && let Some(step) = sequence::worker_job(&tx, &job.run_id)? {
                job.run_id = step.id;
                job.output_schema = step.schema;
                // The daemon's idempotent launch requires an identical prompt
                // on recovery, even if a connector changes its MCP preference.
                let use_session = features.session_mcp && (job.attempt == 1 || step.has_session);
                if use_session {
                    job.session_mcp = execution_mcp::claim(&tx, job, true, true)?;
                } else {
                    job.execution_mcp =
                        execution_mcp::claim(&tx, job, features.execution_mcp, false)?;
                }
                if use_session || step.has_session {
                    job.prompt
                        .push_str(&format!("\n\nHub execution ID: {}", job.run_id));
                }
            }
            if job.experiment_schedule.is_none() {
                job.attachments = attachments::links(&tx, &self.bootstrap, job, &parent)?;
            }
        }
        tx.commit()?;
        Ok(result.map(|(job, _, _)| job))
    }

    pub fn report(
        &self,
        worker: &str,
        run: &str,
        auth: &str,
        report: Report,
        now: i64,
    ) -> Result<()> {
        self.report_with_projects(worker, run, auth, report, now, ReportContext::default())
    }

    pub(crate) fn report_with_projects(
        &self,
        worker: &str,
        run: &str,
        auth: &str,
        report: Report,
        now: i64,
        context: ReportContext<'_>,
    ) -> Result<()> {
        if !["running", "succeeded", "failed", "interrupted"].contains(&report.status.as_str()) {
            return Err(Fault::Invalid("invalid worker run status".into()));
        }
        if report.agent_id.as_ref().is_some_and(|id| {
            !id.strip_prefix("agt_").is_some_and(|value| {
                value.len() == 32 && value.bytes().all(|b| b.is_ascii_hexdigit())
            })
        }) || (report.session_available
            && (report.status != "succeeded" || report.agent_id.is_none()))
        {
            return Err(Fault::Invalid(
                "invalid local agent ID or session state".into(),
            ));
        }
        let details = report
            .output
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        if details.as_ref().is_some_and(|d| d.len() > 65_536) {
            return Err(Fault::Invalid("report output exceeds 64 KiB".into()));
        }
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let (org, granted_workspaces) = worker_grant(&tx, worker, auth)?;
        expire(&tx, now)?;
        let target = sequence::report_target(&tx, &org, worker, run, &report);
        let target = match target {
            Ok(target) => target,
            Err(error) => {
                tx.commit()?;
                return Err(error);
            }
        };
        let sequence = match target {
            sequence::Target::Single => None,
            sequence::Target::Active(parent) => Some(parent),
            sequence::Target::Replay => {
                if context.observation.is_some() {
                    return Err(Fault::Conflict(
                        "terminal step cannot accept observations".into(),
                    ));
                }
                tx.commit()?;
                return Ok(());
            }
        };
        let run = sequence.as_deref().unwrap_or(run);
        let prior: Option<ExistingLease> = tx.query_row(
            "SELECT state,lease_verifier,lease_until_ms,deadline_ms,details,local_agent_id,session_available,
             trigger_name LIKE 'project:%',experiment_schedule IS NOT NULL,
             CASE WHEN swarm_schedule IS NOT NULL THEN workspace ELSE NULL END
             FROM runs WHERE org=?1 AND worker=?2 AND id=?3
             AND (?4 OR NOT EXISTS (SELECT 1 FROM project_run_sequences WHERE run_id=?3))",
            params![org,worker,run,sequence.is_some()], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?,r.get(7)?,r.get(8)?,r.get(9)?))
        ).optional()?;
        let (
            state,
            verifier,
            lease,
            deadline,
            previous,
            local_agent,
            session_available,
            project,
            experiment,
            swarm_workspace,
        ) = prior.ok_or(Fault::NotFound)?;
        let (Some(verifier), Some(lease)) = (verifier, lease) else {
            return Err(Fault::Conflict("run has no active lease".into()));
        };
        if report
            .agent_id
            .as_ref()
            .zip(local_agent.as_ref())
            .is_some_and(|(offered, bound)| offered != bound)
        {
            return Err(Fault::Conflict("run agent ID cannot change".into()));
        }
        let lease_matches = if swarm_workspace.is_some() {
            swarm_schedule::report_lease_matches(&verifier, &report.lease_token, details.as_deref())
        } else {
            verify(&verifier, &report.lease_token)
        };
        if !lease_matches {
            return Err(Fault::Conflict("run lease was replaced".into()));
        }
        if experiment
            && (report.agent_id.is_some()
                || context.observation.is_some()
                || context.session_server.is_some()
                || (report.status == "succeeded"
                    && !report
                        .output
                        .as_ref()
                        .is_some_and(model::valid_experiment_receipt)))
        {
            return Err(Fault::Invalid("Invalid experiment schedule report".into()));
        }
        if let Some(workspace) = &swarm_workspace {
            if !serde_json::from_str::<Vec<String>>(&granted_workspaces)?.contains(workspace) {
                return Err(Fault::Forbidden);
            }
            if context.observation.is_some()
                || context.session_server.is_some()
                || !swarm_schedule::valid_report(&report)
            {
                return Err(Fault::Invalid("Invalid Swarm schedule report".into()));
            }
        }
        if !matches!(state.as_str(), "leased" | "running") {
            if state == "timed_out" {
                tx.commit()?;
                return Err(Fault::Conflict("run deadline reached".into()));
            }
            if state == report.status
                && details == previous
                && report.session_available == session_available
            {
                return Ok(());
            }
            return Err(Fault::Conflict("run is already terminal".into()));
        }
        if now >= lease {
            return Err(Fault::Conflict("run lease expired".into()));
        }
        if let Some(server) = context.session_server
            && !project
            && sequence.is_none()
        {
            if report.status != "running"
                || report.agent_id.is_none()
                || !server.strip_prefix("srv_").is_some_and(|value| {
                    value.len() == 32 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
                })
            {
                return Err(Fault::Invalid("invalid session server identity".into()));
            }
            tx.execute(
                "INSERT INTO trigger_session_targets(run_id,server_id) VALUES(?1,?2)
                 ON CONFLICT(run_id) DO NOTHING",
                params![run, server],
            )?;
            let recorded: String = tx.query_row(
                "SELECT server_id FROM trigger_session_targets WHERE run_id=?1",
                params![run],
                |row| row.get(0),
            )?;
            if recorded != server {
                return Err(Fault::Conflict("run server identity cannot change".into()));
            }
        }
        if report.status == "succeeded" && sequence.is_none() {
            trigger_outputs::check_report(&tx, run)?;
        }
        if project {
            let grants = context.grants.ok_or(Fault::Forbidden)?;
            let binding = projects::for_run(&tx, &org, run)?.ok_or(Fault::Internal)?;
            if !binding.permits(grants, &org) {
                interrupt_project(&tx, &org, run, now)?;
                tx.commit()?;
                return Err(Fault::Forbidden);
            }
        }
        if let Some(observation) = context.observation {
            if report.status != "running" || report.agent_id.is_none() || report.output.is_some() {
                return Err(Fault::Invalid(
                    "agent observations require a running agent".into(),
                ));
            }
            idle::observe(&tx, run, observation, now, deadline)?;
        }
        // A sequence result is private material for later jobs, never an activity detail.
        let details = if sequence.is_some() { None } else { details };
        tx.execute(
            "UPDATE runs SET state=?2,details=?3,status_changed_ms=?4,lease_until_ms=?5,
            local_agent_id=COALESCE(local_agent_id,?6),session_available=?7 WHERE id=?1",
            params![
                run,
                report.status,
                details,
                now,
                (now + LEASE_MS).min(deadline),
                report.agent_id,
                report.session_available
            ],
        )?;
        tx.execute(
            "UPDATE workers SET last_seen_ms=?2 WHERE id=?1",
            params![worker, now],
        )?;
        if report.status != "running" {
            idle::finish(&tx, run)?;
            if sequence.is_some() {
                // A terminal worker report is not a delegated tool receipt.
                tx.execute(
                    "UPDATE project_run_steps SET execution_verifier=NULL,execution_deadline_ms=NULL
                     WHERE run_id=?1 AND state='active' AND execution_verifier IS NOT NULL",
                    params![run],
                )?;
                sequence::finish(
                    &tx,
                    run,
                    &org,
                    &report,
                    context.grants.ok_or(Fault::Forbidden)?,
                    now,
                )?;
            } else {
                if report.status == "succeeded" && (experiment || swarm_workspace.is_some()) {
                    workflow_outcomes::bind(&tx, run, experiment, report.output.as_ref(), now)?;
                }
                ready_reply(&tx, run, now)?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn claim_reply(
        &self,
        org: &str,
        connection: &str,
        service: Service,
        now: i64,
    ) -> Result<Option<Delivery>> {
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        if let Some(reply) = trigger_outputs::claim_reply(&tx, org, connection, service, now)? {
            tx.commit()?;
            return Ok(Some(reply));
        }
        let entry: Option<(String, String, String, i64, bool)> = tx.query_row(
            "SELECT o.run_id,o.target,r.state,o.attempts,r.local_agent_id IS NOT NULL FROM reply_outbox o JOIN runs r ON r.id=o.run_id
             WHERE o.org=?1 AND o.connection=?2 AND o.service=?3 AND o.state='ready' AND o.due_ms<=?4
             ORDER BY o.due_ms,o.run_id LIMIT 1",
            params![org,connection,service.as_str(),now],
            |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)),
        ).optional()?;
        let Some((run_id, target, status, attempts, has_agent)) = entry else {
            tx.commit()?;
            return Ok(None);
        };
        if service == Service::Notification && !notification_allowed(&tx, &run_id, None)? {
            if tx.execute(
                "UPDATE reply_outbox SET state='failed' WHERE run_id=?1 AND state='ready'",
                params![run_id],
            )? == 1
            {
                audit(&tx, org, "workflow_notification_revoked", &run_id, now)?;
            }
            tx.commit()?;
            return Ok(None);
        }
        let generation = id();
        if tx.execute(
            "UPDATE reply_outbox SET state='sending',due_ms=?2,generation=?3,attempts=attempts+1
             WHERE run_id=?1 AND state='ready' AND attempts=?4 AND due_ms<=?5",
            params![
                run_id,
                now.saturating_add(crate::replies::CLAIM_MS),
                generation,
                attempts,
                now
            ],
        )? == 0
        {
            return Ok(None);
        }
        tx.commit()?;
        Ok(Some(Delivery {
            run_id,
            reply_id: None,
            body: None,
            generation,
            target: serde_json::from_str(&target)?,
            status,
            attempts: attempts + 1,
            has_agent,
        }))
    }

    pub(crate) fn can_send_notification(&self, run: &str, generation: &str) -> Result<bool> {
        let db = self.lock()?;
        notification_allowed(&db, run, Some(generation))
    }

    pub(crate) fn reconcile_reply(
        &self,
        org: &str,
        auth: &str,
        run: &str,
        expected_attempts: i64,
        action: ReplyReconciliation,
        now: i64,
    ) -> Result<()> {
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        self.require_scopes(&tx, org, auth, &["activity", "dispatch"])?;
        let run = Uuid::parse_str(run)
            .map_err(|_| Fault::NotFound)?
            .to_string();
        if !tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM reply_outbox WHERE run_id=?1 AND org=?2)",
            params![run, org],
            |row| row.get::<bool>(0),
        )? {
            return Err(Fault::NotFound);
        }
        if action == ReplyReconciliation::Retry && expected_attempts >= crate::replies::ATTEMPTS {
            return Err(Fault::Conflict(
                "The reply has reached its delivery attempt limit.".into(),
            ));
        }
        let (next, reason) = match action {
            ReplyReconciliation::Delivered => ("sent", "reply_reconciled_delivered"),
            ReplyReconciliation::Retry => ("ready", "reply_reconciled_retry"),
        };
        if tx.execute(
            "UPDATE reply_outbox SET state=?3,due_ms=?4,generation=NULL
             WHERE run_id=?1 AND org=?2 AND state='uncertain' AND attempts=?5",
            params![run, org, next, now, expected_attempts],
        )? != 1
        {
            return Err(Fault::Conflict(
                "The reply changed. Reload the run and check its current status.".into(),
            ));
        }
        audit(&tx, org, reason, &run, now)?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn finish_reply(&self, job: &Delivery, state: &str, due: i64) -> Result<()> {
        let db = self.lock()?;
        if matches!(job.target, ReplyTarget::WorkflowNotice) {
            return workflow_notices::finish(&db, job, state, due);
        }
        if matches!(job.target, ReplyTarget::WorkflowOutcome) {
            return workflow_outcomes::finish(&db, job, state, due);
        }
        if let Some(id) = &job.reply_id {
            db.execute(
                "UPDATE trigger_replies SET state=?3,due_ms=?4,generation=NULL
             WHERE id=?1 AND generation=?2 AND state='sending'",
                params![id, job.generation, state, due],
            )?;
            return Ok(());
        }
        db.execute(
            "UPDATE reply_outbox SET state=?3,due_ms=?4,generation=NULL
             WHERE run_id=?1 AND generation=?2 AND state='sending'",
            params![job.run_id, job.generation, state, due],
        )?;
        Ok(())
    }

    pub fn tick(&self, now: i64) -> Result<usize> {
        let mut connection = self.lock()?;
        let tx = connection.transaction()?;
        expire(&tx, now)?;
        let due = tx.query("SELECT t.org,t.name,t.next_schedule_ms,r.compiled FROM triggers t
                JOIN trigger_revisions r ON r.org=t.org AND r.name=t.name AND r.version=t.active_revision
                WHERE t.enabled=TRUE AND t.next_schedule_ms<=?1 ORDER BY t.next_schedule_ms,t.org,t.name LIMIT 100",
            params![now], |r| Ok((r.get::<String>(0)?,r.get::<String>(1)?,r.get::<i64>(2)?,r.get::<String>(3)?)))?;
        let mut accepted = 0;
        for (org, name, due, compiled) in due {
            let trigger: Trigger = serde_json::from_str(&compiled)?;
            let schedule = Schedule::parse(trigger.on.get("schedule.tick").ok_or(Fault::Internal)?)
                .map_err(Fault::Invalid)?;
            let active: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM runs r JOIN receipts e ON e.id=r.receipt
                WHERE r.org=?1 AND r.trigger_name=?2 AND r.state IN ('queued','leased','running') AND e.source='schedule.tick')",
                params![org,name], |r| r.get(0))?;
            if !active {
                let event = Event {
                    source: "schedule.tick".into(),
                    connection: None,
                    actor: None,
                    github_association: None,
                    linear_scope: None,
                    chat: None,
                    resource: None,
                    channel: None,
                    label: None,
                    labels: BTreeSet::new(),
                    body: String::new(),
                    inputs: BTreeMap::new(),
                    context: Some(schedule.context(&name, due)),
                };
                let result = admit_swarm_signal(&tx, &org, &name, &due.to_string(), &event, now)?;
                if !result.duplicate {
                    accepted += result.run_ids.len();
                }
            }
            let next = schedule.next(now, Some(due));
            tx.execute(
                "UPDATE triggers SET next_schedule_ms=?3 WHERE org=?1 AND name=?2",
                params![org, name, next],
            )?;
        }
        tx.commit()?;
        Ok(accepted)
    }

    pub fn activity(
        &self,
        org: &str,
        limit: i64,
        offset: i64,
        status: Option<&str>,
    ) -> Result<Activity> {
        self.activity_view(org, limit, offset, status, false)
    }

    pub(crate) fn activity_view(
        &self,
        org: &str,
        limit: i64,
        offset: i64,
        status: Option<&str>,
        summary: bool,
    ) -> Result<Activity> {
        let conn = self.lock()?;
        require_org(&conn, org)?;
        let page = activity::Window::legacy(limit, offset);
        let runs = page.runs(
            &conn,
            org,
            &activity::Filters {
                statuses: status.into_iter().collect(),
                ..Default::default()
            },
            summary,
        )?;
        let unmatched = page.unmatched(&conn, org, None)?;
        Ok(Activity { runs, unmatched })
    }
}

fn audit(tx: &Transaction<'_>, org: &str, action: &str, subject: &str, now: i64) -> Result<()> {
    tx.execute(
        "INSERT INTO audit(org, action, subject, time_ms) VALUES(?1,?2,?3,?4)",
        params![org, action, subject, now],
    )?;
    Ok(())
}

fn require_org(conn: &Connection, org: &str) -> Result<()> {
    if !conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM organizations WHERE id=?1)",
        params![org],
        |r| r.get::<bool>(0),
    )? {
        return Err(Fault::NotFound);
    }
    Ok(())
}

fn worker_grant(conn: &Connection, worker: &str, auth: &str) -> Result<(String, String)> {
    if auth.len() != 64 {
        return Err(Fault::Unauthorized);
    }
    let grant: Option<(String, String, Vec<u8>)> = conn
        .query_row(
            "SELECT org,workspaces,verifier FROM workers WHERE id=?1 AND revoked_ms IS NULL",
            params![worker],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    match grant {
        Some((org, spaces, proof)) if verify(&proof, auth) => Ok((org, spaces)),
        _ => Err(Fault::Unauthorized),
    }
}

fn interrupt_project(tx: &Transaction<'_>, org: &str, run: &str, now: i64) -> Result<()> {
    tx.execute(
        "UPDATE runs SET state='interrupted',status_changed_ms=?2,
         lease_verifier=NULL,lease_until_ms=NULL WHERE id=?1 AND org=?3",
        params![run, now, org],
    )?;
    idle::finish(tx, run)?;
    sequence::close_stopped(tx)?;
    audit(tx, org, "project_grant_changed", run, now)
}

fn ready_reply(conn: &Connection, run: &str, now: i64) -> Result<()> {
    conn.execute(
        "UPDATE reply_outbox SET state='ready',due_ms=?2 WHERE run_id=?1 AND state='waiting'",
        params![run, now],
    )?;
    Ok(())
}

fn notification_allowed(conn: &Connection, run: &str, generation: Option<&str>) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(
           SELECT 1 FROM reply_outbox o JOIN runs r ON r.id=o.run_id AND r.org=o.org
           JOIN triggers t ON t.org=r.org AND t.name=r.trigger_name
           JOIN workers w ON w.id=r.worker AND w.org=r.org
           WHERE o.run_id=?1 AND o.service='notification'
             AND (CAST(?2 AS TEXT) IS NULL OR (o.generation=?2 AND o.state='sending'))
             AND t.enabled=TRUE AND t.active_revision=r.trigger_revision
             AND w.revoked_ms IS NULL AND r.workspace IN (SELECT value FROM json_each(w.workspaces))
         )",
        params![run, generation],
        |row| row.get(0),
    )?)
}

fn register_reply(
    tx: &Transaction<'_>,
    org: &str,
    run: &str,
    connection: &str,
    target: &ReplyTarget,
    now: i64,
) -> Result<()> {
    tx.execute(
        "INSERT INTO reply_outbox(run_id,org,connection,service,target,state,due_ms)
         VALUES(?1,?2,?3,?4,?5,'waiting',?6)",
        params![
            run,
            org,
            connection,
            target.service().as_str(),
            serde_json::to_string(target)?,
            now
        ],
    )?;
    Ok(())
}

fn expire(conn: &Connection, now: i64) -> Result<()> {
    workflow_notices::expire(conn, now)?;
    workflow_outcomes::expire(conn, now)?;
    swarm_research::expire_waiting(conn, now)?;
    let steps_expired = sequence::expire_steps(conn, now)?;
    conn.execute(
        "UPDATE reply_outbox SET state='uncertain',generation=NULL WHERE state='sending' AND due_ms<=?1",
        params![now],
    )?;
    conn.execute(
        "UPDATE trigger_replies SET state='uncertain',generation=NULL WHERE state='sending' AND due_ms<=?1",
        params![now],
    )?;
    conn.execute(
        "UPDATE trigger_chat_posts SET state='uncertain',generation=NULL WHERE state='sending' AND due_ms<=?1",
        params![now],
    )?;
    let hard = conn.execute(
        "UPDATE runs SET state='timed_out',status_changed_ms=?1,details='run deadline reached'
        WHERE state IN ('queued','leased','running') AND deadline_ms<=?1",
        params![now],
    )?;
    let idle = conn.execute(
        "UPDATE runs SET state='timed_out',status_changed_ms=?1,details='agent idle deadline reached'
         WHERE state IN ('leased','running') AND id IN
            (SELECT run_id FROM run_idle WHERE idle_until_ms<=?1)",
        params![now],
    )?;
    if hard > 0 || idle > 0 || steps_expired {
        idle::prune(conn)?;
        sequence::close_stopped(conn)?;
    }
    conn.execute(
        "UPDATE reply_outbox SET state='ready',due_ms=?1 WHERE state='waiting' AND EXISTS
         (SELECT 1 FROM runs WHERE runs.id=reply_outbox.run_id AND runs.state='timed_out')",
        params![now],
    )?;
    Ok(())
}

fn replace_webhook_secret(
    tx: &Transaction<'_>,
    org: &str,
    name: &str,
    revision: i64,
) -> Result<String> {
    let key = token();
    if tx.execute(
        "UPDATE triggers SET webhook_verifier=?3 WHERE org=?1 AND name=?2 AND active_revision=?4",
        params![org, name, digest(&key).as_slice(), revision],
    )? != 1
    {
        return Err(Fault::Conflict(
            "Trigger changed during webhook rotation".into(),
        ));
    }
    audit(tx, org, "rotate_webhook", name, now_ms())?;
    Ok(key)
}

fn active_trigger(conn: &Connection, org: &str, name: &str) -> Result<Option<(i64, Trigger)>> {
    if name.starts_with("project:") {
        return Ok(None);
    }
    conn.query_row("SELECT t.active_revision,r.compiled FROM triggers t JOIN trigger_revisions r
        ON r.org=t.org AND r.name=t.name AND r.version=t.active_revision WHERE t.org=?1 AND t.name=?2",
        params![org,name], |r| Ok((r.get::<i64>(0)?,r.get::<String>(1)?))
    ).optional()?.map(|(v,raw)| Ok((v,serde_json::from_str(&raw)?))).transpose()
}

fn duplicate(
    conn: &Connection,
    org: &str,
    source: &str,
    route: &str,
    delivery: &str,
) -> Result<Option<Receipt>> {
    let known: Option<String> = conn
        .query_row(
            "SELECT id FROM receipts WHERE org=?1 AND source=?2 AND route=?3 AND delivery_key=?4",
            params![org, source, route, delivery],
            |r| r.get(0),
        )
        .optional()?;
    known
        .map(|receipt| known_receipt(conn, receipt))
        .transpose()
}

fn known_receipt(conn: &Connection, receipt_id: String) -> Result<Receipt> {
    let disposition: Option<String> = conn.query_row(
        "SELECT disposition FROM receipts WHERE id=?1",
        params![&receipt_id],
        |r| r.get(0),
    )?;
    let run_ids = conn.query(
        "SELECT id FROM runs WHERE receipt=?1 ORDER BY trigger_name",
        params![&receipt_id],
        |r| r.get(0),
    )?;
    Ok(Receipt {
        receipt_id,
        run_ids,
        duplicate: true,
        disposition,
    })
}

fn admit_signed(
    tx: &Transaction<'_>,
    org: &str,
    delivery: &str,
    verified_signature: &[u8],
    event: &Event,
    target: Option<&ReplyTarget>,
    files: Vec<crate::attachments::Attachment>,
) -> Result<Receipt> {
    if model::direct_source(&event.source) {
        return Err(Fault::Invalid(
            "direct messages require native intake".into(),
        ));
    }
    let connection = event.connection.as_deref().ok_or(Fault::Internal)?;
    let fingerprint = Sha256::digest(verified_signature);
    let replay: Option<String> = tx.query_row(
            "SELECT receipt FROM signed_deliveries WHERE org=?1 AND connection=?2 AND fingerprint=?3",
            params![org,connection,fingerprint.as_slice()], |row| row.get(0)
        ).optional()?;
    if let Some(receipt) = replay {
        return known_receipt(tx, receipt);
    }
    let result = admit_with_reply(tx, org, (None, None), delivery, event, target, now_ms())?;
    if !result.duplicate && !result.run_ids.is_empty() {
        attachments::register(tx, &result.receipt_id, connection, files)?;
    }
    tx.execute(
        "INSERT INTO signed_deliveries VALUES(?1,?2,?3,?4)",
        params![org, connection, fingerprint.as_slice(), result.receipt_id],
    )?;
    Ok(result)
}

fn admit(
    tx: &Transaction<'_>,
    org: &str,
    route: Option<&str>,
    delivery: &str,
    event: &Event,
    now: i64,
) -> Result<Receipt> {
    admit_with_reply(tx, org, (route, None), delivery, event, None, now)
}

fn admit_swarm_signal(
    tx: &Transaction<'_>,
    org: &str,
    route: &str,
    delivery: &str,
    event: &Event,
    now: i64,
) -> Result<Receipt> {
    admit_with_scope(
        tx,
        org,
        (Some(route), None),
        delivery,
        event,
        None,
        now,
        true,
    )
}

fn admit_with_reply(
    tx: &Transaction<'_>,
    org: &str,
    (trigger, receipt_route): (Option<&str>, Option<&str>),
    delivery: &str,
    event: &Event,
    target: Option<&ReplyTarget>,
    now: i64,
) -> Result<Receipt> {
    admit_with_scope(
        tx,
        org,
        (trigger, receipt_route),
        delivery,
        event,
        target,
        now,
        false,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "matches the existing admission scope with an explicit Swarm permit"
)]
fn admit_with_scope(
    tx: &Transaction<'_>,
    org: &str,
    (trigger, receipt_route): (Option<&str>, Option<&str>),
    delivery: &str,
    event: &Event,
    target: Option<&ReplyTarget>,
    now: i64,
    swarm_signal: bool,
) -> Result<Receipt> {
    if delivery.is_empty()
        || delivery.len() > 200
        || !delivery.bytes().all(|b| b.is_ascii_graphic())
    {
        return Err(Fault::Invalid(
            "delivery key must have 1 to 200 printable ASCII characters without spaces".into(),
        ));
    }
    if !model::SOURCES.contains(&event.source.as_str()) {
        return Err(Fault::Invalid("unsupported event source".into()));
    }
    if event.body.len() > model::MAX_PROMPT_BYTES {
        return Err(Fault::Invalid("event body exceeds 64 KiB".into()));
    }
    let route_key = receipt_route
        .or(trigger)
        .unwrap_or(event.connection.as_deref().unwrap_or(""));
    let target = target.filter(|target| {
        event
            .source
            .split_once('.')
            .is_some_and(|(service, _)| service == target.service().as_str())
            && event.connection.is_some()
    });
    if !swarm_signal
        && let Some(route) = trigger
        && active_trigger(tx, org, route)?
            .is_some_and(|(_, trigger)| trigger.run.swarm_schedule.is_some())
    {
        return Err(Fault::Invalid(
            "Swarm dispatch requires the reviewed target".into(),
        ));
    }
    if let Some(result) = duplicate(tx, org, &event.source, route_key, delivery)? {
        return Ok(result);
    }
    let trigger_rows = if let Some(route) = trigger {
        let (revision, trigger) = active_trigger(tx, org, route)?.ok_or(Fault::NotFound)?;
        vec![(revision, trigger)]
    } else {
        tx.query("SELECT t.active_revision,r.compiled FROM triggers t JOIN trigger_revisions r
            ON t.org=r.org AND t.name=r.name AND t.active_revision=r.version WHERE t.org=?1 AND t.enabled=TRUE AND t.name NOT LIKE 'project:%' ORDER BY t.name",
            params![org], |r| Ok((r.get::<i64>(0)?, r.get::<String>(1)?)))?
            .into_iter()
            .map(|(v, data)| Ok((v, serde_json::from_str(&data)?)))
            .collect::<Result<Vec<_>>>()?
    };
    let mut seen_source = false;
    let receipt_id = id();
    let mut run_ids = Vec::new();
    let request = if model::direct_source(&event.source) {
        if event.chat.is_none() || trigger.is_some() {
            return Err(Fault::Forbidden);
        }
        let count: i64 = tx.query_row(
            "SELECT count(*) FROM receipts WHERE org=?1 AND source=?2 AND route=?3 AND received_ms>?4",
            params![org, event.source, route_key, now-60_000], |r| r.get(0))?;
        if count >= WEBHOOK_LIMIT {
            return Err(Fault::RateLimit);
        }
        // Direct receipts are never replayable. Only matched runs need the
        // rendered command; keep sender IDs and message text out of activity.
        let mut redacted = event.clone();
        redacted.actor = None;
        redacted.body.clear();
        redacted.chat = None;
        redacted.context = None;
        serde_json::to_string(&redacted)?
    } else {
        serde_json::to_string(event)?
    };
    tx.execute("INSERT INTO receipts(id,org,source,route,delivery_key,received_ms,request) VALUES(?1,?2,?3,?4,?5,?6,?7)",
        params![receipt_id,org,event.source,route_key,delivery,now,request])?;
    for (revision, trigger) in trigger_rows {
        seen_source |= trigger.enabled && trigger.on.contains_key(&event.source);
        if !trigger.matches(event) {
            continue;
        }
        if trigger.run.swarm_schedule.is_some() {
            if !swarm_signal {
                continue;
            }
            match swarm_schedule::validate_worker(tx, org, &trigger) {
                Ok(()) => (),
                // A revoked worker must not stall the other due Hub triggers.
                Err(Fault::Invalid(_)) if event.source == "schedule.tick" => continue,
                Err(error) => return Err(error),
            }
        }
        if model::direct_source(&event.source) {
            // Reserve the Research verb. A stale or mistyped request must
            // never fall through to an unrelated agent in the same inbox.
            if trigger.run.experiment_schedule.is_some() {
                if event.body != format!("research {} {revision}", trigger.name) {
                    continue;
                }
                Store::validate_experiment_worker(tx, org, &trigger)?;
            } else if event
                .body
                .split_whitespace()
                .next()
                .is_some_and(|word| word.eq_ignore_ascii_case("research"))
            {
                continue;
            }
        }
        let run_id = id();
        let deadline = now + model::runtime_ms(&trigger.run.max_runtime).map_err(Fault::Invalid)?;
        let workspace = trigger.run.target.workspace().ok_or(Fault::Internal)?;
        let fixed_worker = trigger
            .run
            .swarm_schedule
            .as_ref()
            .map(|t| t.worker.to_string())
            .or_else(|| {
                trigger
                    .run
                    .experiment_schedule
                    .as_ref()
                    .map(|t| t.worker.to_string())
            });
        let worker = match &trigger.run.target {
            model::Target::Directory {
                binding: Some(binding),
                ..
            } => Some(binding.worker.as_str()),
            _ => fixed_worker.as_deref(),
        };
        let outputs = trigger_outputs::prepare(&trigger, target);
        let mut selected = None;
        let mut prepared = trigger.resolve_inputs(event).and_then(|inputs| {
            selected = Some(trigger.run.agent.select(&inputs)?);
            outputs.as_ref().map_err(Clone::clone)?;
            let prompt = trigger.render_with_inputs(event, &inputs)?;
            Ok((prompt, trigger.continuation(event, target, &run_id)?))
        });
        let agent = serde_json::to_string(
            &selected.or_else(|| trigger.run.agent.all().next().map(|(_, agent)| agent)),
        )?;
        if let Ok((_, binding)) = &prepared
            && binding.scoped
            && let Some(key) = &binding.key
        {
            type PriorContract = (String, String, Option<String>, String);
            let prior: Option<PriorContract> = tx.query_row(
                "SELECT r.workspace,r.agent,r.worker,v.compiled FROM runs r
                 JOIN trigger_revisions v ON v.org=r.org AND v.name=r.trigger_name AND v.version=r.trigger_revision
                 WHERE r.org=?1 AND r.trigger_name=?2 AND r.conversation_key=?3 AND r.state<>'rejected'
                 ORDER BY r.run_order DESC LIMIT 1",
                params![org, trigger.name, key],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            ).optional()?;
            if let Some((prior_workspace, prior_agent, prior_worker, compiled)) = prior {
                if prior_workspace != workspace
                    || prior_agent != agent
                    || worker.is_some_and(|worker| prior_worker.as_deref() != Some(worker))
                {
                    prepared = Err("run.continuation cannot change the workspace or agent configuration for an existing key".into());
                } else if serde_json::from_str::<Trigger>(&compiled)?.run.tools != trigger.run.tools
                {
                    prepared = Err("run.tools changed; use a new agent or continuation key".into());
                }
            }
        }
        let rejected_binding = |message| -> Result<_> {
            let legacy = if matches!(trigger.run.continuation, model::Continuation::Legacy(_)) {
                Some(
                    trigger
                        .continuation(event, target, &run_id)
                        .map_err(Fault::Invalid)?,
                )
            } else {
                None
            };
            let (reuse, key) = legacy.map_or((false, None), |binding| (binding.reuse, binding.key));
            Ok(("rejected", String::new(), Some(message), reuse, key))
        };
        let (state, prompt, details, continuation, conversation) = match prepared {
            Ok((prompt, binding)) => ("queued", prompt, None, binding.reuse, binding.key),
            Err(message) => rejected_binding(message)?,
        };
        tx.execute("INSERT INTO runs(id,org,receipt,trigger_name,trigger_revision,workspace,agent,prompt,state,
            created_ms,deadline_ms,status_changed_ms,details,continue_session,run_order,conversation_key,worker,experiment_schedule,swarm_schedule) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?10,?12,?13,
             (SELECT COALESCE(MAX(run_order), 0) + 1 FROM runs),?14,?15,?16,?17)",
            params![run_id,org,receipt_id,trigger.name,revision,workspace,
              agent,prompt,state,now,deadline,details,continuation,conversation,worker,
              trigger.run.experiment_schedule.as_ref().map(|target|target.schedule_id.as_str()),
              trigger.run.swarm_schedule.as_ref().map(|target|target.schedule_id.as_str())])?;
        if state == "queued" {
            idle::register(tx, &run_id, &trigger.run)?;
            if let Ok(Some(outputs)) = outputs {
                trigger_outputs::register(tx, &run_id, route_key, outputs)?;
            }
        }
        let destination = match &trigger.run.notify {
            Some(connection) if trigger.run.fixed_schedule() => {
                Some((connection.as_str(), &ReplyTarget::Notification))
            }
            _ if trigger.run.reply => target.map(|target| (route_key, target)),
            _ => None,
        };
        if state == "queued"
            && let Some((connection, target)) = destination
        {
            register_reply(tx, org, &run_id, connection, target, now)?;
        }
        run_ids.push(run_id);
    }
    let disposition = if run_ids.is_empty() {
        Some(
            if seen_source {
                "trigger_filters_rejected"
            } else {
                "no_trigger_for_source"
            }
            .to_owned(),
        )
    } else {
        None
    };
    if let Some(reason) = &disposition {
        tx.execute(
            "UPDATE receipts SET disposition=?2 WHERE id=?1",
            params![receipt_id, reason],
        )?;
    }
    Ok(Receipt {
        receipt_id,
        run_ids,
        duplicate: false,
        disposition,
    })
}
