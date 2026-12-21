use super::*;
use crate::Pending;
use axum::{
    Json, Router,
    extract::State,
    http::HeaderMap,
    response::{IntoResponse, Response},
    routing::{get, put},
};
use serde_json::Value;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use tokio::task::JoinHandle;

const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const WORKSPACE: &str = "private-fixture-workspace";

#[derive(Clone, Copy)]
enum Mode {
    Normal,
    Lost,
    Malformed,
    Redirect,
    WrongIdentity,
    NoCommit,
    DenyAfterPut,
    PartialRead,
}

struct Hub {
    id: Uuid,
    mode: Mode,
    reads: AtomicUsize,
    writes: AtomicUsize,
    updated: AtomicBool,
    allowed: Arc<AtomicBool>,
}

impl Hub {
    fn status(&self) -> Value {
        let updated = self.updated.load(Ordering::SeqCst);
        json!({
            "id":self.id,"name":"fixture",
            "workspaces":if updated {vec![]} else {vec![WORKSPACE]},
            "grantRevision":if updated {6} else {5}
        })
    }
}

async fn inspect_fixture(State(hub): State<Arc<Hub>>, headers: HeaderMap) -> Response {
    assert_eq!(headers["authorization"], format!("Bearer {TOKEN}"));
    hub.reads.fetch_add(1, Ordering::SeqCst);
    let mut status = hub.status();
    if matches!(hub.mode, Mode::PartialRead) {
        status.as_object_mut().unwrap().remove("grantRevision");
    }
    Json(status).into_response()
}

async fn update_fixture(
    State(hub): State<Arc<Hub>>,
    headers: HeaderMap,
    Json(input): Json<Value>,
) -> Response {
    assert_eq!(headers["authorization"], format!("Bearer {TOKEN}"));
    assert_eq!(input, json!({"expectedRevision":5,"workspaces":[]}));
    assert_eq!(hub.writes.fetch_add(1, Ordering::SeqCst), 0);
    if !matches!(hub.mode, Mode::NoCommit) {
        hub.updated.store(true, Ordering::SeqCst);
    }
    match hub.mode {
        Mode::Normal | Mode::PartialRead => Json(hub.status()).into_response(),
        Mode::Lost | Mode::NoCommit => (StatusCode::SERVICE_UNAVAILABLE, TOKEN).into_response(),
        Mode::Malformed => {
            let mut status = hub.status();
            status.as_object_mut().unwrap().remove("workspaces");
            Json(status).into_response()
        }
        Mode::Redirect => (
            StatusCode::TEMPORARY_REDIRECT,
            [("location", "/unexpected")],
        )
            .into_response(),
        Mode::WrongIdentity => {
            let mut status = hub.status();
            status["id"] = json!(Uuid::new_v4());
            Json(status).into_response()
        }
        Mode::DenyAfterPut => {
            hub.allowed.store(false, Ordering::SeqCst);
            Json(hub.status()).into_response()
        }
    }
}

struct Fixture {
    home: tempfile::TempDir,
    server: JoinHandle<std::io::Result<()>>,
    hub: Arc<Hub>,
}

impl Fixture {
    async fn new(mode: Mode) -> Result<Self> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let origin = format!("http://{}", listener.local_addr()?);
        let id = Uuid::new_v4();
        let hub = Arc::new(Hub {
            id,
            mode,
            reads: 0.into(),
            writes: 0.into(),
            updated: false.into(),
            allowed: Arc::new(true.into()),
        });
        let app = Router::new()
            .route(&format!("/v1/workers/{id}"), get(inspect_fixture))
            .route(
                &format!("/v1/workers/{id}/permissions"),
                put(update_fixture),
            )
            .with_state(hub.clone());
        let server = tokio::spawn(async move { axum::serve(listener, app).await });
        let home = tempfile::tempdir()?;
        let guard = RegistrationGuard::acquire(home.path())?;
        let draft = Pending {
            version: 1,
            origin: origin.clone(),
            name: "fixture".into(),
            workspaces: [WORKSPACE.to_owned()].into(),
        };
        guard.reserve(&draft)?;
        guard.save(&Registration {
            version: 1,
            origin,
            id,
            name: draft.name,
            token: TOKEN.into(),
            workspaces: draft.workspaces,
            grant_revision: 5,
            pending_workspaces: None,
        })?;
        Ok(Self { home, server, hub })
    }

    async fn request(&self) -> Result<Registration> {
        let guard = RegistrationGuard::acquire(self.home.path())?;
        let selected = guard.snapshot()?.unwrap();
        let allowed = self.hub.allowed.clone();
        revoke_execution(guard, selected, move || allowed.load(Ordering::SeqCst)).await
    }

    fn saved(&self) -> Result<Registration> {
        let Some(Record::Registered(saved)) = crate::record(self.home.path())? else {
            anyhow::bail!("missing fixture registration");
        };
        Ok(saved)
    }

    fn writes(&self) -> usize {
        self.hub.writes.load(Ordering::SeqCst)
    }

    fn reads(&self) -> usize {
        self.hub.reads.load(Ordering::SeqCst)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

#[tokio::test]
async fn receipt_updates_in_place_and_presence_only_is_read_only() -> Result<()> {
    let fixture = Fixture::new(Mode::Normal).await?;
    let current = fixture.request().await?;
    assert_eq!(current.id, fixture.hub.id);
    assert_eq!(current.name, "fixture");
    assert_eq!(current.grant_revision, 6);
    assert!(current.workspaces.is_empty() && current.pending_workspaces.is_none());
    assert!(fixture.saved()? == current);
    assert!(fixture.request().await? == current);
    assert_eq!((fixture.reads(), fixture.writes()), (2, 1));
    Ok(())
}

#[tokio::test]
async fn ambiguity_pauses_without_readback_or_mutating_retry() -> Result<()> {
    for mode in [
        Mode::Lost,
        Mode::Malformed,
        Mode::Redirect,
        Mode::WrongIdentity,
        Mode::NoCommit,
    ] {
        let fixture = Fixture::new(mode).await?;
        let Err(error) = fixture.request().await else {
            panic!("accepted an invalid receipt")
        };
        assert_eq!(error.to_string(), UNCERTAIN);
        let pending = fixture.saved()?;
        assert_eq!((pending.id, pending.grant_revision), (fixture.hub.id, 5));
        assert!(
            !pending.workspaces.is_empty()
                && pending
                    .pending_workspaces
                    .as_ref()
                    .is_some_and(|ids| ids.is_empty())
        );
        assert!(crate::load(fixture.home.path()).is_err());
        assert_eq!((fixture.reads(), fixture.writes()), (1, 1));
        let retry = fixture.request().await;
        if matches!(mode, Mode::NoCommit) {
            assert!(retry.is_err());
            assert!(fixture.saved()? == pending);
        } else {
            assert_eq!(retry?.grant_revision, 6);
            assert!(fixture.saved()?.pending_workspaces.is_none());
        }
        assert_eq!((fixture.reads(), fixture.writes()), (2, 1));
    }
    Ok(())
}

#[tokio::test]
async fn stale_denied_and_incomplete_inputs_never_retarget() -> Result<()> {
    let fixture = Fixture::new(Mode::PartialRead).await?;
    let guard = RegistrationGuard::acquire(fixture.home.path())?;
    let observed = guard.snapshot()?.unwrap();
    let file = fixture.home.path().join("hub-worker.json");
    let bytes = std::fs::read(&file)?;
    let replacement = file.with_extension("next");
    let mut options = std::fs::OpenOptions::new();
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    options
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&replacement)?
        .write_all(&bytes)?;
    std::fs::rename(&replacement, &file)?;
    assert!(revoke_execution(guard, observed, || true).await.is_err());
    assert_eq!((fixture.reads(), fixture.writes()), (0, 0));
    assert!(fixture.request().await.is_err());
    assert_eq!((fixture.reads(), fixture.writes()), (1, 0));
    assert!(fixture.saved()?.pending_workspaces.is_none());

    let fixture = Fixture::new(Mode::DenyAfterPut).await?;
    assert!(fixture.request().await.is_err());
    assert!(fixture.saved()?.pending_workspaces.is_some());
    assert!(fixture.request().await.is_err());
    assert_eq!((fixture.reads(), fixture.writes()), (1, 1));
    Ok(())
}
