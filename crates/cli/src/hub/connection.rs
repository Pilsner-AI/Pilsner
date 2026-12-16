//! Manage a local connector identity independently of a human Hub login.
use super::Rows;
use anyhow::Result;
use clap::Args;
use std::path::Path;

#[derive(Args)]
pub(super) struct Connect {
    /// Hub origin; omit to use the selected login or PILSNER_HUB_URL.
    pub origin: Option<String>,
    /// Unique worker slug. Defaults to a generated name.
    #[arg(long)]
    pub name: Option<String>,
    /// Explicitly enable execution. Omit to register for presence only.
    #[arg(long, value_parser = ["hub.execute"])]
    pub permission: Option<String>,
    /// Workspace ID allowed to receive jobs. Repeat for multiple workspaces.
    #[arg(long = "allow-workspace")]
    pub workspaces: Vec<String>,
}

#[derive(clap::Subcommand)]
pub(super) enum Permissions {
    /// Show verified permissions for the registered worker.
    List,
    /// Set the complete workspace allowlist with a fresh organization approval.
    Grant {
        #[arg(value_parser = ["hub.execute"])]
        permission: String,
        #[arg(long = "allow-workspace", required = true)]
        workspaces: Vec<String>,
    },
    /// Remove all execution grants but preserve worker identity.
    Revoke {
        #[arg(value_parser = ["hub.execute"])]
        permission: String,
    },
}

#[cfg(unix)]
pub(super) use unix::{
    connect, disconnect_matching, grant_initial, manage, permissions, register_identity,
    verify_worker,
};

#[cfg(not(unix))]
pub(super) async fn register_identity(
    _: &Path,
    _: &crate::hub::http::Hub,
) -> Result<pilsner_hub_connector::Registration> {
    anyhow::bail!("Private Hub worker storage is unavailable on this platform")
}

#[cfg(not(unix))]
pub(super) async fn grant_initial(
    _: &Path,
    _: &crate::hub::http::Hub,
    _: &pilsner_hub_connector::Registration,
    _: &str,
) -> Result<pilsner_hub_connector::Registration> {
    anyhow::bail!("Private Hub worker storage is unavailable on this platform")
}

#[cfg(not(unix))]
pub(super) async fn verify_worker(_: &pilsner_hub_connector::Registration) -> Result<()> {
    anyhow::bail!("Private Hub worker storage is unavailable on this platform")
}

pub(super) const LOCAL_ONLY: &str =
    "Local registration removed without contacting Hub. Revoke the worker on Hub separately.";

#[cfg(not(unix))]
pub(super) async fn permissions(_: &Path, _: Permissions, _: Option<String>) -> Result<Rows> {
    anyhow::bail!("Private Hub worker storage is unavailable on this platform")
}

#[cfg(not(unix))]
pub(super) async fn connect(
    _: &Path,
    _: Connect,
    _: Option<String>,
    _: Option<String>,
) -> Result<Rows> {
    anyhow::bail!("Private Hub worker storage is unavailable on this platform")
}

#[cfg(not(unix))]
pub(super) async fn manage(_: &Path, _: Option<bool>) -> Result<Rows> {
    anyhow::bail!("Private Hub worker storage is unavailable on this platform")
}

#[cfg(unix)]
mod unix {
    use super::*;
    use crate::hub::http::{EnrollmentRejected, Hub};
    use anyhow::{Context, bail, ensure};
    use pilsner_hub_connector::{
        Pending, Record, Registration, RegistrationGuard, record, validate_grant,
    };
    use reqwest::StatusCode;
    use serde::Deserialize;
    use serde_json::json;
    use std::collections::BTreeSet;
    use uuid::Uuid;

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Grant {
        token: String,
        expires_at: String,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Issued {
        id: Uuid,
        token: String,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Inspection {
        id: Uuid,
        name: String,
        workspaces: BTreeSet<String>,
        #[serde(default)]
        grant_revision: i64,
        last_seen_ms: Option<i64>,
    }

    const UNKNOWN: &str = "Enrollment may have succeeded. Check the worker name on Hub and revoke any abandoned registration before clearing local state with hub disconnect --force.";
    const UNCERTAIN: &str = "Worker polling is paused. Repeat the same permission command to reconcile with Hub, or disconnect this worker.";

    fn row(
        worker: Option<&Record>,
        state: &str,
        last_seen: Option<i64>,
        warning: Option<&str>,
    ) -> Rows {
        let (origin, id, name, grants) = match worker {
            Some(Record::Registered(w)) => (
                Some(&w.origin),
                Some(w.id),
                Some(&w.name),
                Some(&w.workspaces),
            ),
            Some(Record::Pending(d)) => (Some(&d.origin), None, Some(&d.name), Some(&d.workspaces)),
            None => (None, None, None, None),
        };
        let revision = match worker {
            Some(Record::Registered(w)) => Some(w.grant_revision),
            _ => None,
        };
        let permissions = if state == "registered" && grants.is_some_and(|s| !s.is_empty()) {
            "hub.execute"
        } else {
            ""
        };
        Rows {
            data: json!([{"state":state, "hub":origin, "daemonId":id, "name":name,
                "permissions":permissions, "workspaces":grants, "lastSeenMs":last_seen,
                "grantRevision":revision, "warning":warning}]),
            id: "state",
            columns: &[
                ("STATE", "state"),
                ("HUB", "hub"),
                ("NAME", "name"),
                ("DAEMON", "daemonId"),
                ("PERMISSIONS", "permissions"),
                ("WARNING", "warning"),
            ],
        }
    }

    pub(in crate::hub) async fn connect(
        home: &Path,
        args: Connect,
        selected: Option<String>,
        key: Option<String>,
    ) -> Result<Rows> {
        ensure!(
            args.origin.is_none() || selected.is_none(),
            "specify one Hub origin"
        );
        let name = args.name.unwrap_or_else(generated_name);
        let count = args.workspaces.len();
        let workspaces: BTreeSet<_> = args.workspaces.into_iter().collect();
        ensure!(count == workspaces.len(), "duplicate workspace ID");
        ensure!(
            args.permission.is_some() == (count > 0),
            "execution requires both --permission hub.execute and at least one --allow-workspace"
        );
        validate_grant(&name, &workspaces)?;
        let hub = Hub::new(home, args.origin.or(selected), key)?;
        let (worker, status) = register(home, &hub, name, workspaces).await?;
        Ok(row(
            Some(&Record::Registered(worker)),
            "registered",
            status.last_seen_ms,
            None,
        ))
    }

    fn generated_name() -> String {
        format!("daemon-{}", Uuid::new_v4().simple())
    }

    pub(in crate::hub) async fn register_identity(home: &Path, hub: &Hub) -> Result<Registration> {
        register(home, hub, generated_name(), BTreeSet::new())
            .await
            .map(|(worker, _)| worker)
    }

    async fn register(
        home: &Path,
        hub: &Hub,
        name: String,
        workspaces: BTreeSet<String>,
    ) -> Result<(Registration, Inspection)> {
        let storage = RegistrationGuard::acquire(home)?;
        ensure!(
            storage.current()?.is_none(),
            "A Hub registration already exists; check hub status before reconnecting"
        );
        let exchange = Hub::worker(&hub.origin, grant_token(hub).await?)?;
        let draft = Pending {
            version: 1,
            name,
            origin: hub.origin.clone(),
            workspaces,
        };
        storage.reserve(&draft)?;
        let issued: Issued = match exchange
            .post(
                "/v1/workers/enroll",
                &json!({"name":draft.name,"workspaces":draft.workspaces}),
                StatusCode::CREATED,
            )
            .await
        {
            Ok(issued) => issued,
            Err(error) if error.is::<EnrollmentRejected>() => {
                storage.remove(&Record::Pending(draft))?;
                return Err(error);
            }
            Err(error) => return Err(error.context(UNKNOWN)),
        };
        let worker = Registration {
            version: 1,
            grant_revision: 0,
            pending_workspaces: None,
            id: issued.id,
            token: issued.token,
            name: draft.name,
            origin: draft.origin,
            workspaces: draft.workspaces,
        };
        // A connector may already be polling this home. Publish only after the
        // server confirms the exact worker identity and requested grants.
        let status = verify(&worker).await.context(UNKNOWN)?;
        storage.save(&worker).context(UNKNOWN)?;
        Ok((worker, status))
    }

    fn now_ms() -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as i64
    }

    async fn grant_token(hub: &Hub) -> Result<String> {
        let grant: Grant = hub.enrollment().await?;
        ensure!(
            chrono::DateTime::parse_from_rfc3339(&grant.expires_at)
                .is_ok_and(|ts| ts.timestamp_millis() > now_ms())
                && (32..=1024).contains(&grant.token.len())
                && grant.token.bytes().all(|b| b.is_ascii_graphic()),
            "Invalid or expired Hub enrollment grant"
        );
        Ok(grant.token)
    }

    mod permissions;
    pub(in crate::hub) use permissions::{grant_initial, permissions};

    pub(in crate::hub) async fn verify_worker(worker: &Registration) -> Result<()> {
        verify(worker).await.map(|_| ())
    }

    async fn verify(worker: &Registration) -> Result<Inspection> {
        worker.validate()?;
        let hub = Hub::worker(&worker.origin, worker.token.clone())?;
        let status: Inspection = hub
            .get(&format!("/v1/workers/{}", worker.id))
            .await
            .context("Could not verify worker on Hub")?;
        ensure!(
            matches_worker(&status, worker),
            "Hub returned a different worker identity or workspace grant"
        );
        Ok(status)
    }

    fn matches_worker(status: &Inspection, worker: &Registration) -> bool {
        status.id == worker.id
            && status.name == worker.name
            && status.grant_revision == worker.grant_revision
            && status.workspaces == worker.workspaces
    }

    pub(in crate::hub) async fn manage(home: &Path, disconnect_mode: Option<bool>) -> Result<Rows> {
        let Some(force) = disconnect_mode else {
            return match record(home)? {
                None => Ok(row(None, "disconnected", None, None)),
                Some(saved) => match &saved {
                    Record::Registered(worker) if worker.pending_workspaces.is_some() => {
                        Ok(row(Some(&saved), "unknown", None, Some(UNCERTAIN)))
                    }
                    Record::Registered(worker) => {
                        let status = verify(worker).await?;
                        Ok(row(Some(&saved), "registered", status.last_seen_ms, None))
                    }
                    Record::Pending(_) => Ok(row(Some(&saved), "unknown", None, Some(UNKNOWN))),
                },
            };
        };
        let saved = disconnect(home, None, force).await?;
        Ok(row(
            saved.as_ref(),
            "disconnected",
            None,
            (force && saved.is_some()).then_some(LOCAL_ONLY),
        ))
    }

    pub(in crate::hub) async fn disconnect_matching(
        home: &Path,
        origin: &str,
        force: bool,
    ) -> Result<bool> {
        Ok(disconnect(home, Some(origin), force).await?.is_some())
    }

    async fn disconnect(
        home: &Path,
        expected: Option<&str>,
        force: bool,
    ) -> Result<Option<Record>> {
        let storage = RegistrationGuard::acquire(home)?;
        let Some(saved) = storage.current()? else {
            return Ok(None);
        };
        let actual = match &saved {
            Record::Registered(worker) => &worker.origin,
            Record::Pending(draft) => &draft.origin,
        };
        if expected.is_some_and(|origin| origin != actual) {
            return Ok(None);
        }
        if !force {
            let Record::Registered(worker) = &saved else {
                bail!("{UNKNOWN}")
            };
            Hub::worker(&worker.origin, worker.token.clone())?
                .revoke(worker.id)
                .await?;
        }
        storage.remove(&saved)?;
        Ok(Some(saved))
    }
}
