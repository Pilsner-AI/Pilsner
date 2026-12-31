//! Managed Swarm approvals over a real local WebSocket and SQLite store.
#[path = "support/daemon_fixture.rs"]
mod daemon_fixture;

use anyhow::{Context, Result, ensure};
use chrono::Utc;
use daemon_fixture::DaemonFixture;
use futures_util::{SinkExt, StreamExt};
use pilsner_client::{Auth, Client};
use pilsner_daemon::{
    access::{AccessPolicy, Origin, SwarmRecheck, SwarmRedemption},
    init_home, serve_with_policy,
};
use pilsner_domain::{
    Workspace,
    collaboration::{CollaborationRole, CollaborationSubjectKind, WorkspaceMembership},
    id,
    swarm::{SwarmActor, SwarmEvaluationInput, SwarmHumanHandoff, SwarmPolicy, SwarmRun},
};
use pilsner_storage::Store;
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{net::TcpStream, sync::oneshot, time::timeout};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async, tungstenite::Message};

const INSPECT: &str = "workspace.swarm.inspect.request";
const UPDATE: &str = "workspace.swarm.policy.update.request";
const NODE: &str = "workspace.swarm.node.request";
const CONTROL: &str = "workspace.swarm.control.request";
const SWARM: &str = "fixture-swarm";
const ADMIN: &str = "fixture-admin";
const WORKER: &str = "fixture-worker";
const EDITOR: &str = "fixture-editor";
const REASON: &str = "Independently reviewed the failed check";
const OVERRIDE_CODE: &str = "TEST_OVERRIDE_AAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
const POLICY_CODE: &str = "TEST_POLICY_BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB";

#[derive(Clone, Copy, Default)]
enum Mode {
    Allowed,
    #[default]
    Required,
    Denied,
}

#[derive(Default)]
struct State {
    delay: Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>,
    mode: Mode,
    admissions: usize,
    available: Vec<(&'static str, String)>,
    spent: Vec<&'static str>,
}

struct Policy {
    state: Mutex<State>,
    workspace: String,
}

fn admin_change(method: &str, target: &Value) -> bool {
    method == UPDATE || (method == NODE && target["operation"]["action"] == "override")
}

fn resource(method: &str, target: &Value) -> String {
    // The synthetic gate distinguishes the reviewed proposal from every other proposal.
    let fields = if method == UPDATE {
        json!([target["expectedPolicyRevision"], target["policy"]])
    } else {
        json!([
            target["expectedPolicyRevision"],
            target["expectedRunRevision"],
            target["runId"],
            target["nodeId"],
            target["attemptId"],
            target["operation"]
        ])
    };
    format!(
        "fixture/{}/{}/{}",
        target["workspaceId"], target["swarmId"], fields
    )
}

impl AccessPolicy for Policy {
    fn admit_swarm_change(
        self: Arc<Self>,
        origin: Origin,
        session: Option<&str>,
        method: &str,
        target: &Value,
    ) -> Result<Option<SwarmRedemption>> {
        self.authorize(origin, session, method, target)?;
        let Some((ready, resume)) = self.state.lock().unwrap().delay.take() else {
            return Ok(None);
        };
        Ok(Some(Box::pin(async move {
            ready
                .send(())
                .map_err(|_| anyhow::anyhow!("missing test listener"))?;
            resume.await?;
            let validated: SwarmRecheck = Box::new(|_| Ok(()));
            Ok(validated)
        })))
    }

    fn swarm_approval_scope(
        &self,
        origin: Origin,
        session: Option<&str>,
        method: &str,
        target: &Value,
    ) -> Result<Option<String>> {
        ensure!(origin == Origin::Organization && matches!(session, Some(ADMIN | WORKER)));
        ensure!(admin_change(method, target) && target["workspaceId"] == self.workspace);
        ensure!(
            target.get("approval").is_none(),
            "credential sent to preview"
        );
        match self.state.lock().unwrap().mode {
            Mode::Allowed => Ok(None),
            Mode::Required => Ok(Some(resource(method, target))),
            Mode::Denied => anyhow::bail!("fixture managed policy denied this change"),
        }
    }

    fn authorize(
        &self,
        origin: Origin,
        session: Option<&str>,
        method: &str,
        target: &Value,
    ) -> Result<()> {
        ensure!(origin != Origin::Organization || matches!(session, Some(ADMIN | WORKER | EDITOR)));
        if admin_change(method, target) {
            let mut state = self.state.lock().unwrap();
            state.admissions += 1;
            ensure!(origin == Origin::Organization && session == Some(ADMIN));
            ensure!(target["workspaceId"] == self.workspace);
            match state.mode {
                Mode::Allowed => (),
                Mode::Denied => anyhow::bail!("fixture managed policy denied this change"),
                Mode::Required => {
                    let expected = resource(method, target);
                    let index = state
                        .available
                        .iter()
                        .position(|(code, scope)| target["approval"] == *code && scope == &expected)
                        .context("fixture needs a one-use approval for this exact change")?;
                    let (code, _) = state.available.remove(index);
                    state.spent.push(code);
                }
            }
        }
        Ok(())
    }
}

impl Policy {
    fn count(&self, admissions: usize, spent: &[&str]) {
        let state = self.state.lock().unwrap();
        assert_eq!(state.admissions, admissions);
        assert_eq!(state.spent, spent);
    }

    fn mode(&self, mode: Mode) {
        self.state.lock().unwrap().mode = mode;
    }

    fn approve(&self, code: &'static str, preview: &Value) -> Result<()> {
        let scope = preview["approvalResource"]
            .as_str()
            .context("missing approval resource")?;
        self.state
            .lock()
            .unwrap()
            .available
            .push((code, scope.into()));
        Ok(())
    }
}

struct Wire(WebSocketStream<MaybeTlsStream<TcpStream>>);

impl Wire {
    async fn connect(url: &str, subject: &str) -> Result<Self> {
        let (socket, _) = connect_async(url).await?;
        let mut wire = Self(socket);
        wire.send(&json!({
            "type":"hello","protocolVersion":1,"clientId":id("test"),"clientType":"browser",
            "auth":{"kind":"organization","token":subject}
        }))
        .await?;
        assert_eq!(
            timeout(Duration::from_secs(15), wire.receive()).await??["payload"]["status"],
            "server_info"
        );
        Ok(wire)
    }

    async fn send(&mut self, frame: &Value) -> Result<()> {
        self.0.send(Message::Text(frame.to_string().into())).await?;
        Ok(())
    }

    async fn receive(&mut self) -> Result<Value> {
        while let Some(frame) = self.0.next().await {
            let Message::Text(text) = frame? else {
                continue;
            };
            for code in [OVERRIDE_CODE, POLICY_CODE] {
                assert!(
                    !text.contains(code),
                    "response exposed an approval credential"
                );
            }
            let frame: Value = serde_json::from_str(&text)?;
            if frame["type"] == "session" {
                return Ok(frame["message"].clone());
            }
        }
        anyhow::bail!("Swarm test socket closed")
    }

    async fn call(&mut self, method: &str, mut body: Value) -> Result<Value> {
        let request = id("request");
        body["type"] = json!(method);
        body["requestId"] = json!(request);
        body["swarmId"] = json!(SWARM);
        self.send(&json!({"type":"session","message":body})).await?;
        timeout(Duration::from_secs(15), async {
            loop {
                let reply = self.receive().await?;
                if reply["payload"]["requestId"] == request {
                    return Ok(reply);
                }
            }
        })
        .await
        .with_context(|| format!("waiting for a reply to {method}"))?
    }

    async fn accepted(&mut self, method: &str, body: Value) -> Result<Value> {
        let reply = self.call(method, body).await?;
        assert_eq!(
            reply["type"],
            method.replace(".request", ".response"),
            "{reply}"
        );
        Ok(reply["payload"].clone())
    }

    async fn refused(&mut self, method: &str, body: Value, reason: &str) -> Result<()> {
        let reply = self.call(method, body).await?;
        assert_eq!(reply["type"], "rpc_error", "{reply}");
        assert_eq!(reply["payload"]["code"], "swarm_request_refused");
        assert!(
            reply["payload"]["error"]
                .as_str()
                .is_some_and(|error| error.contains(reason)),
            "{reply}"
        );
        Ok(())
    }
}

fn actor(subject: &str, role: CollaborationRole) -> SwarmActor {
    SwarmActor {
        id: subject.into(),
        role,
    }
}

fn seed(db: &mut Store, path: &Path) -> Result<(SwarmRun, String, String)> {
    let now = Utc::now().to_rfc3339();
    let cwd = path.to_str().context("invalid fixture path")?;
    let project = db.register(cwd, "fixture", false)?;
    let workspace = db
        .create_workspace(
            "fixture-workspace-create",
            Workspace {
                id: id("wks"),
                project_id: project.id,
                name: "Swarm fixture".into(),
                cwd: cwd.into(),
                kind: "local".into(),
                archived: false,
                background: false,
            },
        )?
        .id;
    for (subject, role) in [
        (ADMIN, CollaborationRole::Admin),
        (WORKER, CollaborationRole::Admin),
        (EDITOR, CollaborationRole::Editor),
    ] {
        db.upsert_collaboration_membership(
            &WorkspaceMembership {
                id: format!("member-{subject}"),
                workspace_id: workspace.clone(),
                subject_id: subject.into(),
                subject_kind: CollaborationSubjectKind::Person,
                role,
                revision: 1,
                created_at: now.clone(),
                updated_at: now.clone(),
                expires_at: None,
                revoked: false,
            },
            "local-owner",
        )?;
    }
    db.create_swarm(&serde_json::from_value(json!({
        "id":SWARM,"workspaceId":workspace,"ownerId":WORKER,"title":"Managed Swarm fixture",
        "nodes":[{"id":"review","title":"Review fixture work","kind":"analysis","riskClass":"r0",
                  "maxAttempts":1,"requiredArtifacts":["summary"]}],
        "autoApproveThrough":0,"createdAt":now,"updatedAt":now,
    }))?)?;
    let worker = actor(WORKER, CollaborationRole::Admin);
    let mut run = db.start_swarm(SWARM, &worker, "fixture-start", 1, &now)?;
    let attempt = db.swarm_attempts(&run.id)?.remove(0).id;
    run = db.handoff_swarm_attempt(
        &run.id,
        &SwarmHumanHandoff {
            attempt_id: attempt.clone(),
            expected_run_revision: run.revision,
            expected_policy_revision: 1,
            summary: "Fixture work awaiting evidence".into(),
        },
        &worker,
        &now,
    )?;
    for (rubric, passed, blocking) in [
        ("quality", false, true),
        ("correctness", false, true),
        ("performance", true, true),
        ("style", false, false),
    ] {
        run = db.record_swarm_evaluation(
            &attempt,
            1,
            &actor(EDITOR, CollaborationRole::Editor),
            &SwarmEvaluationInput {
                rubric: rubric.into(),
                score: None,
                blocking,
                passed,
                reason: Some("Synthetic verdict".into()),
            },
            &now,
        )?;
    }
    Ok((run, attempt, workspace))
}

fn evaluation<'a>(snapshot: &'a Value, rubric: &str) -> &'a Value {
    snapshot["evaluations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["rubric"] == rubric)
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn managed_swarm_approval_is_previewed_and_spent_only_for_a_valid_change() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path().join("home");
    init_home(&home)?;
    fs::write(
        home.join("config.json"),
        serde_json::to_vec(&json!({
            "listen":"127.0.0.1:0", "providers":{"codex":{"disabled":true,"probe":false}}
        }))?,
    )?;
    let mut db = Store::open(&home.join("data/pilsner.db"))?;
    let (run, attempt, workspace) = seed(&mut db, dir.path()).context("seed Swarm fixture")?;
    let policy = Arc::new(Policy {
        state: Mutex::default(),
        workspace,
    });
    let daemon = DaemonFixture::start(
        &home,
        serve_with_policy(home.clone(), None, None, policy.clone()),
    )
    .await?;
    let url = format!("ws://{}/ws", daemon.endpoint.listen);
    let mut admin = Wire::connect(&url, ADMIN).await?;
    let mut worker = Wire::connect(&url, WORKER).await?;
    let mut editor = Wire::connect(&url, EDITOR).await?;

    let select = json!({"runId":run.id});
    policy.mode(Mode::Allowed);
    let allowed = admin.accepted(INSPECT, select.clone()).await?;
    assert_eq!(allowed["canManagePolicy"], true);
    assert_eq!(allowed["policyApprovalRequired"], false);
    assert_eq!(evaluation(&allowed, "quality")["canOverride"], true);
    assert_eq!(evaluation(&allowed, "quality")["approvalRequired"], false);
    policy.count(0, &[]);

    policy.mode(Mode::Required);
    let current = admin.accepted(INSPECT, select.clone()).await?;
    assert_eq!(current["canManagePolicy"], true);
    assert_eq!(current["policyApprovalRequired"], true);
    let quality = evaluation(&current, "quality");
    assert_eq!(quality["canOverride"], true);
    assert_eq!(quality["approvalRequired"], true);
    assert_eq!(evaluation(&current, "performance")["canOverride"], false);
    assert_eq!(evaluation(&current, "style")["canOverride"], false);
    assert_eq!(
        evaluation(&worker.accepted(INSPECT, select.clone()).await?, "quality")["canOverride"],
        false
    );
    assert_eq!(
        editor.accepted(INSPECT, select.clone()).await?["canManagePolicy"],
        false
    );

    let mut review = json!({"runId":run.id,"adminReview":{
        "action":"override","runId":run.id,"evaluationId":quality["id"],"reason":REASON,
        "expectedRunRevision":run.revision,"expectedPolicyRevision":1,
    }});
    review["adminReview"]["expectedRunRevision"] = json!(run.revision + 1);
    admin
        .refused(INSPECT, review.clone(), "run revision is stale")
        .await?;
    review["adminReview"]["expectedRunRevision"] = json!(run.revision);
    worker
        .refused(INSPECT, review.clone(), "evaluation review unavailable")
        .await?;
    let preview = admin.accepted(INSPECT, review.clone()).await?;
    policy.approve(OVERRIDE_CODE, &preview)?;

    let mut command = json!({
        "runId":run.id,"attemptId":attempt,"nodeId":"review","idempotencyKey":"fixture-override",
        "expectedRunRevision":run.revision,"expectedPolicyRevision":1,"approval":OVERRIDE_CODE,
        "operation":{"action":"override","evaluationId":quality["id"],"reason":REASON},
    });
    editor
        .refused(NODE, command.clone(), "requires a workspace admin")
        .await?;
    worker
        .refused(NODE, command.clone(), "cannot override your own swarm work")
        .await?;
    command["expectedRunRevision"] = json!(run.revision + 1);
    admin
        .refused(NODE, command.clone(), "run revision is stale")
        .await?;
    command["expectedRunRevision"] = json!(run.revision);
    command["expectedPolicyRevision"] = json!(2);
    admin
        .refused(NODE, command.clone(), "policy revision is stale")
        .await?;
    command["expectedPolicyRevision"] = json!(1);
    command["attemptId"] = json!("missing-attempt");
    admin
        .refused(NODE, command.clone(), "attempt does not belong")
        .await?;
    command["attemptId"] = json!(attempt);
    command["operation"]["evaluationId"] = evaluation(&current, "performance")["id"].clone();
    admin
        .refused(NODE, command.clone(), "exact failed blocking evaluation")
        .await?;
    command["operation"]["evaluationId"] = quality["id"].clone();
    policy.count(0, &[]);

    policy.mode(Mode::Denied);
    let denied = admin.accepted(INSPECT, select.clone()).await?;
    assert_eq!(denied["canManagePolicy"], false);
    assert_eq!(denied["policyApprovalRequired"], false);
    assert_eq!(evaluation(&denied, "quality")["canOverride"], false);
    admin
        .refused(INSPECT, review.clone(), "evaluation review unavailable")
        .await?;
    admin
        .refused(NODE, command.clone(), "fixture managed policy denied")
        .await?;
    policy.count(0, &[]);

    policy.mode(Mode::Required);
    let reply = admin.accepted(NODE, command.clone()).await?;
    assert_eq!(reply["accepted"], true);
    policy.count(1, &[OVERRIDE_CODE]);
    let after = admin.accepted(INSPECT, select.clone()).await?;
    for rubric in ["quality", "correctness", "performance", "style"] {
        assert_eq!(
            evaluation(&after, rubric)["overridden"],
            rubric == "quality"
        );
    }
    assert_eq!(evaluation(&after, "quality")["canOverride"], false);
    assert!(
        evaluation(&after, "quality")
            .get("approvalRequired")
            .is_none()
    );
    assert_eq!(evaluation(&after, "correctness")["canOverride"], true);
    admin
        .refused(INSPECT, review, "run revision is stale")
        .await?;

    command.as_object_mut().unwrap().remove("approval");
    policy.mode(Mode::Denied);
    admin
        .refused(NODE, command.clone(), "fixture managed policy denied")
        .await?;
    policy.mode(Mode::Required);
    let replay = admin.accepted(NODE, command).await?;
    assert_eq!(replay["revision"], reply["revision"]);
    policy.count(1, &[OVERRIDE_CODE]);

    let mut cancel = json!({"runId":run.id,"action":"cancel","expectedRunRevision":reply["revision"],
        "expectedPolicyRevision":1,"approval":POLICY_CODE});
    admin
        .refused(CONTROL, cancel.clone(), "invalid managed approval")
        .await?;
    cancel.as_object_mut().unwrap().remove("approval");
    admin.accepted(CONTROL, cancel).await?;
    let terminal = admin.accepted(INSPECT, select.clone()).await?;
    assert!(
        terminal["evaluations"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| { row["canOverride"] == false && row.get("approvalRequired").is_none() })
    );

    let proposed = SwarmPolicy {
        require_two_person_r3: true,
        ..Default::default()
    };
    let preview = admin
        .accepted(
            INSPECT,
            json!({"adminReview":{
                "action":"policy","expectedPolicyRevision":1,"policy":proposed,
            }}),
        )
        .await?;
    policy.approve(POLICY_CODE, &preview)?;
    let mut update = json!({"expectedPolicyRevision":2,"policy":proposed,"approval":POLICY_CODE});
    admin
        .refused(UPDATE, update.clone(), "policy revision is stale")
        .await?;
    update["expectedPolicyRevision"] = json!(1);
    editor
        .refused(UPDATE, update.clone(), "requires a workspace admin")
        .await?;
    let mut invalid = update.clone();
    invalid["policy"]["hostAllowlist"] = json!(["host-fixture", "host-fixture"]);
    admin
        .refused(UPDATE, invalid, "invalid swarm policy allowlist")
        .await?;
    policy.count(1, &[OVERRIDE_CODE]);
    assert_eq!(admin.accepted(UPDATE, update).await?["policyRevision"], 2);
    policy.count(2, &[OVERRIDE_CODE, POLICY_CODE]);
    assert!(db.swarm_policy(SWARM)?.require_two_person_r3);
    assert_eq!(admin.accepted(INSPECT, select).await?["policyRevision"], 2);

    // Management can answer after the workspace has revoked its administrator.
    let change =
        json!({"action":"policy","expectedPolicyRevision":2,"policy":SwarmPolicy::default()});
    let preview = admin
        .accepted(INSPECT, json!({"adminReview":change}))
        .await?;
    policy.approve(POLICY_CODE, &preview)?;
    let (ready, started) = oneshot::channel();
    let (resume, delayed) = oneshot::channel();
    policy.state.lock().unwrap().delay = Some((ready, delayed));
    let mut proposal = change;
    proposal.as_object_mut().unwrap().remove("action");
    proposal["approval"] = json!(POLICY_CODE);
    let during = async {
        timeout(Duration::from_secs(10), started).await??;
        let observed = worker.accepted(INSPECT, json!({})).await?;
        assert_eq!(observed["policyRevision"], 2);
        let membership = db
            .collaboration_membership(&policy.workspace, ADMIN)?
            .unwrap();
        db.revoke_collaboration_membership(
            &policy.workspace,
            ADMIN,
            membership.revision,
            "local-owner",
            &Utc::now().to_rfc3339(),
        )?;
        resume
            .send(())
            .map_err(|_| anyhow::anyhow!("approval reply dropped"))
    };
    tokio::try_join!(
        admin.refused(UPDATE, proposal, "membership revoked"),
        during
    )?;
    assert_eq!(db.swarm_policy_revision(SWARM)?, 2);
    assert!(db.swarm_policy(SWARM)?.require_two_person_r3);

    let mut local = Client::connect(
        &url,
        Auth::Local(fs::read_to_string(home.join("runtime/local-credential"))?),
    )
    .await?;
    daemon.stop(&mut local).await
}
