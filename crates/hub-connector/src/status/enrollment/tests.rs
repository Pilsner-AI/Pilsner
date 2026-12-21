use super::*;
use axum::{
    Json,
    extract::Request,
    middleware::{self, Next},
    response::{IntoResponse, Response},
};
use pilsner_hub::{
    http::{AppState, router},
    store::Store,
};
use serde_json::Value;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

const MINT: &str = "/api/v1/daemons/enrollment-tokens";
const ENROLL: &str = "/v1/workers/enroll";

#[derive(Clone, Copy)]
enum Mode {
    Normal,
    Lost,
    Redirect,
    PartialRead,
    RevokePolicy,
}

struct Fixture {
    _root: tempfile::TempDir,
    home: tempfile::TempDir,
    origin: String,
    operator: String,
    server: tokio::task::JoinHandle<std::io::Result<()>>,
    effects: Arc<AtomicUsize>,
    reads: Arc<AtomicUsize>,
    allowed: Arc<AtomicBool>,
}

impl Fixture {
    async fn start(mode: Mode) -> Result<Self> {
        let root = tempfile::tempdir()?;
        let home = crate::status::fixture_home()?;
        let store = Store::open(
            &root.path().join("hub.db"),
            "synthetic-hub-enrollment-bootstrap",
        )?;
        store.create_org("fixture", "Fixture")?;
        let operator = store
            .issue_key("fixture", vec!["daemons:enroll".into()])?
            .token;
        let effects = Arc::new(AtomicUsize::new(0));
        let reads = Arc::new(AtomicUsize::new(0));
        let allowed = Arc::new(AtomicBool::new(true));
        let watch = middleware::from_fn({
            let effects = effects.clone();
            let reads = reads.clone();
            let allowed = allowed.clone();
            move |request: Request, next: Next| {
                let effects = effects.clone();
                let reads = reads.clone();
                let allowed = allowed.clone();
                async move {
                    let path = request.uri().path();
                    let enrolling = path == ENROLL;
                    let inspect = path.starts_with("/v1/workers/") && !enrolling;
                    if enrolling {
                        effects.fetch_add(1, Ordering::SeqCst);
                    }
                    if inspect {
                        reads.fetch_add(1, Ordering::SeqCst);
                    }
                    let response = next.run(request).await;
                    intercept(mode, enrolling, inspect, response, &allowed).await
                }
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let origin = format!("http://{}", listener.local_addr()?);
        let app = router(AppState {
            store,
            integration: None,
        })
        .layer(watch);
        let server = tokio::spawn(async move { axum::serve(listener, app).await });
        Ok(Self {
            _root: root,
            home,
            origin,
            operator,
            server,
            effects,
            reads,
            allowed,
        })
    }

    async fn mint(&self) -> Result<String> {
        let response = transport()?
            .post(format!("{}{MINT}", self.origin))
            .bearer_auth(&self.operator)
            .send()
            .await?;
        assert_eq!(response.status(), StatusCode::CREATED);
        Ok(response.json::<Value>().await?["token"]
            .as_str()
            .unwrap()
            .to_owned())
    }

    async fn enroll(&self, token: String) -> Result<Registration> {
        let guard = RegistrationGuard::acquire(self.home.path())?;
        let allowed = self.allowed.clone();
        enroll_presence(guard, self.origin.clone(), token, move || {
            allowed.load(Ordering::SeqCst)
        })
        .await
    }

    fn counts(&self) -> (usize, usize) {
        (
            self.effects.load(Ordering::SeqCst),
            self.reads.load(Ordering::SeqCst),
        )
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

async fn intercept(
    mode: Mode,
    enroll: bool,
    inspect: bool,
    response: Response,
    allowed: &AtomicBool,
) -> Response {
    if enroll && response.status() == StatusCode::CREATED {
        return match mode {
            Mode::Lost => StatusCode::BAD_GATEWAY.into_response(),
            Mode::Redirect => {
                (StatusCode::TEMPORARY_REDIRECT, [("location", "/incorrect")]).into_response()
            }
            Mode::RevokePolicy => {
                allowed.store(false, Ordering::SeqCst);
                response
            }
            _ => response,
        };
    }
    if inspect && response.status() == StatusCode::OK && matches!(mode, Mode::PartialRead) {
        let bytes = axum::body::to_bytes(response.into_body(), MAX_BYTES)
            .await
            .unwrap();
        let mut value: Value = serde_json::from_slice(&bytes).unwrap();
        value.as_object_mut().unwrap().remove("grantRevision");
        return Json(value).into_response();
    }
    response
}

#[tokio::test]
async fn real_hub_enrolls_presence_only_and_preserves_the_first_registration() -> Result<()> {
    let fixture = Fixture::start(Mode::Normal).await?;
    let token = fixture.mint().await?;
    let worker = fixture.enroll(token.clone()).await?;
    assert!(worker.name.starts_with("daemon-"));
    assert!(worker.token != token);
    assert!(worker.workspaces.is_empty() && worker.pending_workspaces.is_none());
    assert_eq!(worker.grant_revision, 0);
    assert!(
        matches!(crate::record(fixture.home.path())?, Some(Record::Registered(saved)) if saved == worker)
    );
    assert!(fixture.enroll(fixture.mint().await?).await.is_err());
    assert_eq!(fixture.counts(), (1, 1));
    Ok(())
}

#[tokio::test]
async fn definite_rejection_clears_only_its_reservation() -> Result<()> {
    let fixture = Fixture::start(Mode::Normal).await?;
    let Err(error) = fixture.enroll(fixture.operator.clone()).await else {
        panic!("API key accepted")
    };
    assert_eq!(error.to_string(), REJECTED);
    assert!(crate::record(fixture.home.path())?.is_none());
    assert_eq!(fixture.counts(), (1, 0));
    assert!(
        fixture
            .enroll("not-an-enrollment-grant".into())
            .await
            .is_err()
    );
    assert_eq!(fixture.counts(), (1, 0));
    Ok(())
}

#[tokio::test]
async fn failed_validation_or_delivery_retains_a_private_reservation() -> Result<()> {
    for (mode, reads) in [
        (Mode::Lost, 0),
        (Mode::Redirect, 0),
        (Mode::PartialRead, 1),
        (Mode::RevokePolicy, 0),
    ] {
        let fixture = Fixture::start(mode).await?;
        let token = fixture.mint().await?;
        assert!(fixture.enroll(token.clone()).await.is_err());
        assert!(
            matches!(crate::record(fixture.home.path())?, Some(Record::Pending(draft)) if draft.workspaces.is_empty())
        );
        let on_disk = std::fs::read_to_string(fixture.home.path().join("hub-worker.json"))?;
        assert!(!on_disk.contains(&token));
        assert_eq!(fixture.counts(), (1, reads));
        assert!(fixture.enroll(token).await.is_err());
        assert_eq!(fixture.counts(), (1, reads));
    }
    Ok(())
}
