use super::*;

const NOW: &str = "2026-12-29T00:00:00Z";
const LATER: &str = "2026-12-29T02:00:00Z";

fn actor(id: &str, role: CollaborationRole) -> SwarmActor {
    SwarmActor {
        id: id.into(),
        role,
    }
}

fn operator() -> SwarmActor {
    actor("operator", CollaborationRole::Editor)
}

fn before() -> Result<(tempfile::TempDir, Store, SwarmDefinition)> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(&dir.path().join("host.db"))?;
    let (workspace, _, _) = store.open_project("swarm", "/swarm-fixture", "swarm", false)?;
    let graph = SwarmDefinition {
        id: id("swarm"),
        read_only_review: None,
        workspace_id: workspace.id,
        owner_id: "operator".into(),
        title: "Fixture swarm".into(),
        nodes: Vec::new(),
        budget: SwarmBudget::default(),
        auto_approve_through: 2,
        evaluator_required: false,
        created_at: NOW.into(),
        updated_at: NOW.into(),
    };
    Ok((dir, store, graph))
}

fn target(id: &str, deps: &[&str]) -> SwarmNode {
    SwarmNode {
        id: id.into(),
        title: id.into(),
        kind: SwarmNodeKind::Analysis,
        depends_on: deps.iter().map(|s| s.to_string()).collect(),
        risk_class: SwarmRiskClass::R0,
        max_attempts: 1,
        agent_id: None,
        host_id: None,
        topology: SwarmTopology::Local,
        required_artifacts: Vec::new(),
        provider: None,
        experiment_id: None,
        paired_measurement: None,
        hub_measurement: None,
        paired_agent: None,
        prompt: None,
        reserved_cents: 0,
    }
}

fn run(store: &Store, id: &str) -> Result<SwarmRun> {
    run_by_id(&store.0, id)
}

#[test]
fn timers_require_a_local_owner_definition_and_the_current_host() -> Result<()> {
    let (_dir, mut store, mut graph) = before()?;
    graph.nodes = vec![target("observe", &[])];
    store.create_swarm(&graph)?;
    let digest = Store::swarm_definition_digest(&graph)?;
    assert!(store.scheduled_swarm_digest(&graph.id).is_err());
    assert!(
        store
            .start_scheduled_swarm(&graph.id, "automation-job", 1, &digest, NOW)
            .is_err()
    );
    graph.id = id("swarm");
    graph.owner_id = "local-owner".into();
    graph.nodes[0].host_id = Some("other-host".into());
    assert!(scheduled_template(&graph, &store.server_id()?).is_err());
    graph.nodes[0].host_id = Some(store.server_id()?);
    scheduled_template(&graph, &store.server_id()?)?;
    graph.nodes = vec![target("approval", &[]), paired_target()];
    assert!(scheduled_template(&graph, &store.server_id()?).is_err());
    Ok(())
}

#[test]
fn timed_start_freezes_scope_keeps_approval_and_records_only_one_run() -> Result<()> {
    let (_dir, mut store, mut graph) = before()?;
    graph.owner_id = "local-owner".into();
    let owner = actor(&graph.owner_id, CollaborationRole::Admin);
    let mut review = target("review", &[]);
    review.risk_class = SwarmRiskClass::R3;
    graph.nodes = vec![review, target("join", &["review"])];
    store.create_swarm(&graph)?;
    let digest = store.scheduled_swarm_digest(&graph.id)?;
    let key = "automation-frozen";
    let start = |db: &mut Store, key: &str, policy, hash: &str| {
        db.start_scheduled_swarm(&graph.id, key, policy, hash, NOW)
    };
    assert!(start(&mut store, key, 2, &digest).is_err());
    assert!(start(&mut store, key, 1, &"ab".repeat(32)).is_err());
    assert!(start(&mut store, "ordinary-key", 1, &digest).is_err());
    assert!(
        store
            .start_swarm(&graph.id, &owner, "schedule:automation-frozen", 1, NOW)
            .is_err()
    );
    let first = start(&mut store, key, 1, &digest)?;
    assert_eq!(start(&mut store, key, 1, &digest)?.id, first.id);
    assert!(start(&mut store, key, 1, &"ab".repeat(32)).is_err());
    assert!(start(&mut store, "automation-overlap", 1, &digest).is_err());
    let attempt = last(&store, &first, "review")?;
    assert_eq!(attempt.status, "waiting_approval");
    assert_eq!(store.swarm_attempts(&first.id)?.len(), 1);
    let approval = store.swarm_approvals(&first.id)?.remove(0);
    assert!(
        store
            .decide_swarm_approval_scoped(&approval.id, 1, true, &owner, "own timer", NOW)
            .is_err()
    );
    assert!(
        store
            .claim_swarm_attempt(&first.id, &claim_for(&first, &attempt, 1, 0), NOW)
            .is_err()
    );
    let starts: i64 = store.0.query_row(
        "SELECT count(*) FROM swarm_audit WHERE action='start' AND actor_id='local-owner'
         AND run_id=?1 AND json_extract(detail_json,'$.trigger')='schedule'
         AND json_extract(detail_json,'$.definitionDigest')=?2",
        params![first.id, digest],
        |row| row.get(0),
    )?;
    assert_eq!(starts, 1);
    Ok(())
}

fn last(store: &Store, run: &SwarmRun, node: &str) -> Result<SwarmAttempt> {
    store
        .swarm_attempts(&run.id)?
        .into_iter()
        .rfind(|a| a.node_id == node)
        .context("missing fixture attempt")
}

fn claim_for(
    run: &SwarmRun,
    attempt: &SwarmAttempt,
    policy_revision: i64,
    reserved_cents: u64,
) -> SwarmClaim {
    SwarmClaim {
        attempt_id: attempt.id.clone(),
        expected_run_revision: run.revision,
        expected_policy_revision: policy_revision,
        worker_id: "fixture-worker".into(),
        reserved_cents,
    }
}

fn completed(success: bool, spent_cents: u64) -> SwarmAttemptResult {
    SwarmAttemptResult {
        success,
        spent_cents,
        failure_reason: None,
        summary: None,
        metrics: Default::default(),
    }
}

fn paired_target() -> SwarmNode {
    SwarmNode {
        kind: SwarmNodeKind::Experiment,
        risk_class: SwarmRiskClass::R2,
        max_attempts: 2,
        topology: SwarmTopology::PairedHosts,
        host_id: Some("destination".into()),
        experiment_id: Some("destination-experiment".into()),
        hub_measurement: None,
        paired_measurement: Some(pilsner_domain::swarm::PairedMeasurement {
            workspace_id: "destination-workspace".into(),
            registration_id: "destination-registration".into(),
            binding: "ab".repeat(32),
            managed: false,
        }),
        ..target("measure", &["approval"])
    }
}

#[test]
fn paired_placement_preserves_legacy_graphs_and_refuses_invalid_shapes() -> Result<()> {
    let (_dir, mut store, mut graph) = before()?;
    let legacy = target("approval", &[]);
    let encoded = serde_json::to_value(&legacy)?;
    assert!(encoded.get("pairedMeasurement").is_none());
    assert_eq!(serde_json::from_value::<SwarmNode>(encoded)?, legacy);
    let paired = paired_target();
    graph.nodes = vec![legacy, paired.clone()];
    for wrong in [
        SwarmNode {
            kind: SwarmNodeKind::Analysis,
            ..paired.clone()
        },
        SwarmNode {
            topology: SwarmTopology::Local,
            ..paired.clone()
        },
        SwarmNode {
            host_id: None,
            ..paired.clone()
        },
        SwarmNode {
            experiment_id: None,
            ..paired.clone()
        },
        SwarmNode {
            risk_class: SwarmRiskClass::R1,
            ..paired.clone()
        },
        SwarmNode {
            agent_id: Some("agent".into()),
            ..paired.clone()
        },
        SwarmNode {
            provider: Some("mock".into()),
            ..paired.clone()
        },
        SwarmNode {
            prompt: Some("prompt".into()),
            ..paired.clone()
        },
        SwarmNode {
            reserved_cents: 1,
            ..paired.clone()
        },
    ] {
        graph.nodes[1] = wrong;
        assert!(store.create_swarm(&graph).is_err());
    }
    for invalid in [
        "ABCDEF".repeat(11),
        "A".repeat(64),
        "z".repeat(64),
        "a".repeat(63),
    ] {
        graph.nodes[1] = paired.clone();
        graph.nodes[1].paired_measurement.as_mut().unwrap().binding = invalid;
        assert!(graph.validate().is_err());
    }
    graph.nodes[1] = paired;
    store.create_swarm(&graph)?;
    assert_eq!(store.swarm_definition(&graph.id)?, graph);
    assert!(
        store
            .start_swarm(&graph.id, &operator(), "unlisted", 1, NOW)
            .is_err()
    );
    Ok(())
}

fn start_paired(store: &mut Store, mut graph: SwarmDefinition) -> Result<(SwarmRun, i64)> {
    graph.nodes = vec![
        SwarmNode {
            kind: SwarmNodeKind::Approval,
            ..target("approval", &[])
        },
        paired_target(),
        target("follow-up", &["measure"]),
    ];
    store.create_swarm(&graph)?;
    let policy = store.update_swarm_policy(
        &graph.id,
        &SwarmPolicy {
            host_allowlist: vec!["destination".into()],
            ..Default::default()
        },
        1,
        &operator(),
        NOW,
    )?;
    let started = store.start_swarm(&graph.id, &operator(), "paired-run", policy, NOW)?;
    assert_eq!(
        store.start_swarm(&graph.id, &operator(), "paired-run", policy, NOW)?,
        started
    );
    assert!(last(store, &started, "measure").is_err());
    let [approval] = store
        .swarm_approvals(&started.id)?
        .try_into()
        .map_err(|_| anyhow::anyhow!("expected one prerequisite approval"))?;
    store.decide_swarm_approval_scoped(
        &approval.id,
        policy,
        true,
        &actor("reviewer", CollaborationRole::Admin),
        "approve prerequisite",
        NOW,
    )?;
    Ok((run(store, &started.id)?, policy))
}

#[test]
fn paired_claim_survives_restart_and_releases_dependencies_only_on_finished_result() -> Result<()> {
    let (dir, mut store, graph) = before()?;
    let (started, policy) = start_paired(&mut store, graph)?;
    let attempt = last(&store, &started, "measure")?;
    assert_eq!(attempt.status, "queued");
    assert!(store.pending_paired_measurements()?.is_empty());
    let mut claim = claim_for(&started, &attempt, policy, 0);
    claim.worker_id = "swarmworker_paired1".into();
    let grant = SwarmDeviceGrant {
        device_id: "device".into(),
        membership_id: "membership".into(),
        membership_revision: 1,
    };
    assert!(
        store
            .claim_swarm_attempt_with_device(&started.id, &claim, NOW, Some(&grant))
            .is_err()
    );
    assert!(
        store
            .handoff_swarm_attempt(
                &started.id,
                &SwarmHumanHandoff {
                    attempt_id: attempt.id.clone(),
                    expected_run_revision: started.revision,
                    expected_policy_revision: policy,
                    summary: "pretend measurement".into(),
                },
                &operator(),
                NOW
            )
            .is_err()
    );
    let dispatch = store
        .claim_swarm_attempt(&started.id, &claim, NOW)?
        .unwrap();
    assert!(store.claim_swarm_attempt(&started.id, &claim, NOW).is_err());
    assert!(
        store
            .linked_experiment_result(&dispatch, &format!("exprun_swarm_{}", attempt.id))
            .is_err()
    );
    assert!(
        store
            .record_swarm_evaluation(
                &attempt.id,
                policy,
                &operator(),
                &SwarmEvaluationInput {
                    rubric: "force completion".into(),
                    passed: true,
                    blocking: true,
                    score: None,
                    reason: None,
                },
                NOW
            )
            .is_err()
    );
    store.observe_paired_measurement(
        &attempt.id,
        &claim.worker_id,
        Some("exprun_paired_original"),
        "review",
    )?;
    drop(store);
    let mut store = Store::open(&dir.path().join("host.db"))?;
    assert_eq!(
        store
            .paired_measurement_pin(&attempt.id, &claim.worker_id)?
            .as_deref(),
        Some("exprun_paired_original")
    );
    assert!(
        store
            .observe_paired_measurement(
                &attempt.id,
                &claim.worker_id,
                Some("exprun_paired_replacement"),
                "review"
            )
            .is_err()
    );
    assert_eq!(
        store.paired_measurement_states(&started.id)?,
        [json!({"attemptId":attempt.id,"stage":"review"})]
    );
    store.recover_swarms(NOW)?;
    store.recover_swarm_workers(NOW)?;
    assert_eq!(
        store.pending_paired_measurements()?,
        vec![(dispatch, claim.worker_id.clone())]
    );
    assert!(last(&store, &started, "follow-up").is_err());
    let current = run(&store, &started.id)?;
    let paused = store.control_swarm(
        &started.id,
        SwarmControl::Pause,
        current.revision,
        &operator(),
        NOW,
    )?;
    assert!(
        store
            .validate_swarm_dispatch(&attempt.id, policy, &claim.worker_id, NOW)
            .is_err()
    );
    assert_eq!(store.pending_paired_measurements()?.len(), 1);
    // This is the internal scheduler boundary; the caller verifies the
    // destination's durable Keep before reporting success.
    let mut result = completed(true, 0);
    result.metrics.insert("bytes".into(), 14);
    let settled =
        store.finish_swarm_attempt(&attempt.id, policy, &claim.worker_id, &result, NOW)?;
    assert_eq!(
        store.paired_measurement_states(&started.id)?,
        [json!({"attemptId":attempt.id,"stage":"kept","bytes":14})]
    );
    assert_eq!(settled.status, paused.status);
    assert!(store.pending_paired_measurements()?.is_empty());
    assert!(
        store
            .finish_swarm_attempt(&attempt.id, policy, &claim.worker_id, &result, NOW)
            .is_err()
    );
    assert!(last(&store, &started, "follow-up").is_err());
    store.control_swarm(
        &started.id,
        SwarmControl::Resume,
        settled.revision,
        &operator(),
        NOW,
    )?;
    assert_eq!(last(&store, &started, "follow-up")?.status, "queued");
    Ok(())
}

#[test]
fn paired_failure_retries_with_a_new_claim_and_terminal_runs_never_release_successors() -> Result<()>
{
    for cancel in [true, false] {
        let (dir, mut store, graph) = before()?;
        let (started, policy) = start_paired(&mut store, graph)?;
        let first = last(&store, &started, "measure")?;
        let mut claim = claim_for(&started, &first, policy, 0);
        claim.worker_id = "swarmworker_first".into();
        store
            .claim_swarm_attempt(&started.id, &claim, NOW)?
            .unwrap();
        let failed = store.finish_swarm_attempt(
            &first.id,
            policy,
            &claim.worker_id,
            &completed(false, 0),
            NOW,
        )?;
        let retried = store.control_swarm(
            &started.id,
            SwarmControl::Retry {
                node_id: first.node_id,
            },
            failed.revision,
            &operator(),
            NOW,
        )?;
        let second = last(&store, &started, "measure")?;
        assert_ne!(first.id, second.id);
        let mut retry_claim = claim_for(&retried, &second, policy, 0);
        retry_claim.worker_id.clone_from(&claim.worker_id);
        assert!(
            store
                .claim_swarm_attempt(&started.id, &retry_claim, NOW)
                .is_err()
        );
        retry_claim.worker_id = "swarmworker_second".into();
        store
            .claim_swarm_attempt(&started.id, &retry_claim, NOW)?
            .unwrap();
        if cancel {
            let current = run(&store, &started.id)?;
            store.control_swarm(
                &started.id,
                SwarmControl::Cancel,
                current.revision,
                &operator(),
                NOW,
            )?;
        } else {
            store.recover_swarms(LATER)?;
        }
        assert!(store.pending_paired_measurements()?.is_empty());
        assert_eq!(store.pending_measurement_stops()?.len(), 1);
        drop(store);
        let mut store = Store::open(&dir.path().join("host.db"))?;
        let pending = store.pending_measurement_stops()?;
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].0.attempt.id, second.id);
        assert_eq!(pending[0].1, retry_claim.worker_id);
        if cancel {
            store.observe_paired_measurement(
                &second.id,
                &retry_claim.worker_id,
                None,
                "canceled",
            )?;
        } else {
            store.expire_paired_stops(LATER)?;
            assert!(
                store
                    .paired_measurement_states(&started.id)?
                    .iter()
                    .any(|row| row["attemptId"] == second.id && row["stage"] == "stopUnconfirmed")
            );
        }
        assert!(store.pending_measurement_stops()?.is_empty());
        assert!(
            store
                .finish_swarm_attempt(
                    &second.id,
                    policy,
                    &retry_claim.worker_id,
                    &completed(true, 0),
                    NOW
                )
                .is_err()
        );
        assert!(last(&store, &started, "follow-up").is_err());
    }
    Ok(())
}

#[test]
fn direct_parent_reviews_only_exact_low_risk_dispatch_under_frozen_budget() -> Result<()> {
    let (_dir, mut store, mut graph) = before()?;
    graph.auto_approve_through = 0;
    graph.budget.provider_budget_cents = 15;
    let agent = |name: &str, risk, kind, cents| {
        let mut node = target(name, &[]);
        node.risk_class = risk;
        node.kind = kind;
        node.agent_id = Some(name.into());
        node.provider = Some("codex".into());
        node.prompt = Some("private frozen fixture prompt".into());
        node.reserved_cents = cents;
        node
    };
    graph.nodes = vec![
        agent("child", SwarmRiskClass::R1, SwarmNodeKind::Analysis, 10),
        agent("child2", SwarmRiskClass::R1, SwarmNodeKind::Review, 6),
        agent(
            "grandchild",
            SwarmRiskClass::R1,
            SwarmNodeKind::Analysis,
            10,
        ),
        agent("sibling", SwarmRiskClass::R1, SwarmNodeKind::Review, 10),
        agent("highrisk", SwarmRiskClass::R2, SwarmNodeKind::Analysis, 10),
        agent("coding", SwarmRiskClass::R1, SwarmNodeKind::Coding, 10),
    ];
    for (id, parent, status) in [
        ("parent", None, "running"),
        ("other-parent", None, "idle"),
        ("child", Some("parent"), "idle"),
        ("child2", Some("parent"), "idle"),
        ("grandchild", Some("child"), "idle"),
        ("sibling", Some("other-parent"), "idle"),
        ("highrisk", Some("parent"), "idle"),
        ("coding", Some("parent"), "idle"),
    ] {
        store.0.execute(
            "INSERT INTO agents(id,workspace_id,provider,title,status,background,parent_id)
         VALUES(?1,?2,'codex',?1,?3,0,?4)",
            params![id, graph.workspace_id, status, parent],
        )?;
    }
    store.create_swarm(&graph)?;
    let policy = SwarmPolicy {
        provider_allowlist: vec!["codex".into()],
        allow_parent_review: true,
        ..Default::default()
    };
    assert!(!store.swarm_parent_review_enabled(&graph.workspace_id)?);
    assert!(
        store
            .update_swarm_policy(&graph.id, &policy, 1, &operator(), NOW)
            .is_err()
    );
    let admin = actor("administrator", CollaborationRole::Admin);
    store.update_swarm_policy(&graph.id, &policy, 1, &admin, NOW)?;
    assert!(store.swarm_parent_review_enabled(&graph.workspace_id)?);
    let run = store.start_swarm(&graph.id, &operator(), "start", 2, NOW)?;
    let reviews = store.swarm_parent_reviews(&graph.workspace_id, "parent", NOW)?;
    assert_eq!(reviews.len(), 2);
    assert!(
        store
            .swarm_parent_reviews(&graph.workspace_id, "other-parent", NOW)?
            .is_empty()
    );
    assert!(
        store
            .swarm_parent_reviews(&graph.workspace_id, "parent", LATER)?
            .is_empty()
    );
    let review = reviews
        .iter()
        .find(|review| review.child_agent_id == "child")
        .unwrap();
    let other = reviews
        .iter()
        .find(|review| review.child_agent_id == "child2")
        .unwrap();
    assert_eq!(review.provider, "codex");
    assert_eq!(review.reserved_cents, 10);
    assert!(!serde_json::to_string(review)?.contains("private frozen"));
    let mut decision = SwarmParentDecision {
        review: review.clone(),
        approve: true,
        reason: "scoped review".into(),
    };
    assert!(
        store
            .decide_swarm_parent_review(&graph.workspace_id, "other-parent", &decision, NOW)
            .is_err()
    );
    assert!(
        store
            .decide_swarm_parent_review(&graph.workspace_id, "parent", &decision, LATER)
            .is_err()
    );
    decision.review.run_revision += 1;
    assert!(
        store
            .decide_swarm_parent_review(&graph.workspace_id, "parent", &decision, NOW)
            .is_err()
    );
    decision.review = review.clone();
    store.0.execute(
        "UPDATE agents SET parent_id='other-parent' WHERE id='child'",
        [],
    )?;
    assert!(
        store
            .decide_swarm_parent_review(&graph.workspace_id, "parent", &decision, NOW)
            .is_err()
    );
    store
        .0
        .execute("UPDATE agents SET parent_id='parent' WHERE id='child'", [])?;
    store.decide_swarm_parent_review(&graph.workspace_id, "parent", &decision, NOW)?;
    assert_eq!(last(&store, &run, "child")?.status, "queued");
    decision.approve = false;
    assert!(
        store
            .decide_swarm_parent_review(&graph.workspace_id, "parent", &decision, NOW)
            .is_err()
    );
    decision.review = other.clone();
    assert!(
        store
            .decide_swarm_parent_review(&graph.workspace_id, "parent", &decision, NOW)
            .is_err()
    );
    let refresh = store.swarm_parent_reviews(&graph.workspace_id, "parent", NOW)?;
    assert_eq!(refresh.len(), 1);
    decision.review = refresh[0].clone();
    store.decide_swarm_parent_review(&graph.workspace_id, "parent", &decision, NOW)?;
    assert_eq!(last(&store, &run, "child2")?.status, "failed");
    let votes: i64 = store
        .0
        .query_row("SELECT COUNT(*) FROM swarm_approval_votes", [], |row| {
            row.get(0)
        })?;
    assert_eq!(votes, 0);
    for action in [
        "approval.parent.decide",
        "approval.parent.refused",
        "approval.parent.replay",
    ] {
        let present: bool = store.0.query_row(
            "SELECT EXISTS(SELECT 1 FROM swarm_audit WHERE action=?1)",
            [action],
            |row| row.get(0),
        )?;
        assert!(present, "{action}");
    }
    Ok(())
}

#[test]
fn reassignment_reopens_gate_and_keeps_the_template_and_sibling() -> Result<()> {
    let (_dir, mut store, mut graph) = before()?;
    let mut node = target("node", &[]);
    node.risk_class = SwarmRiskClass::R3;
    node.agent_id = Some("original".into());
    node.provider = Some("mock".into());
    node.prompt = Some("frozen prompt".into());
    node.reserved_cents = 7;
    graph.nodes = vec![node.clone(), target("sibling", &[])];
    let (other, _, _) = store.open_project("other", "/other", "other", false)?;
    for (agent, workspace, provider) in [
        ("original", graph.workspace_id.as_str(), "mock"),
        ("replacement", graph.workspace_id.as_str(), "mock"),
        ("foreign", other.id.as_str(), "mock"),
        ("wrong-provider", graph.workspace_id.as_str(), "codex"),
    ] {
        store.0.execute("INSERT INTO agents(id,workspace_id,provider,title,status,background) VALUES(?1,?2,?3,?1,'idle',0)", params![agent,workspace,provider])?;
    }
    store.create_swarm(&graph)?;
    let policy = SwarmPolicy {
        provider_allowlist: vec!["mock".into()],
        require_two_person_r3: true,
        ..Default::default()
    };
    store.update_swarm_policy(&graph.id, &policy, 1, &operator(), NOW)?;
    let initial = store.start_swarm(&graph.id, &operator(), "start", 2, NOW)?;
    let attempt = last(&store, &initial, "node")?;
    let sibling = last(&store, &initial, "sibling")?;
    let original = store.swarm_approvals(&initial.id)?[0].id.clone();
    let first = actor("first", CollaborationRole::Editor);
    let second = actor("second", CollaborationRole::Editor);
    let reassigner = actor("owner", CollaborationRole::Admin);
    for voter in [&first, &second] {
        store.decide_swarm_approval_scoped(&original, 2, true, voter, "initial review", NOW)?;
    }
    let queued = run(&store, &initial.id)?;
    let change = SwarmReassignment {
        attempt_id: attempt.id.clone(),
        expected_run_revision: queued.revision,
        expected_policy_revision: 2,
        agent_id: "replacement".into(),
        reason: "operator reassigned queued work".into(),
    };
    for rejected in [
        SwarmReassignment {
            agent_id: "foreign".into(),
            ..change.clone()
        },
        SwarmReassignment {
            agent_id: "wrong-provider".into(),
            ..change.clone()
        },
        SwarmReassignment {
            expected_run_revision: queued.revision - 1,
            ..change.clone()
        },
        SwarmReassignment {
            expected_policy_revision: 1,
            ..change.clone()
        },
    ] {
        assert!(
            store
                .reassign_swarm_attempt(&initial.id, &rejected, &reassigner, NOW)
                .is_err()
        );
    }
    assert!(
        store
            .reassign_swarm_attempt(&initial.id, &change, &first, NOW)
            .is_err()
    );
    let updated = store.reassign_swarm_attempt(&initial.id, &change, &reassigner, NOW)?;
    assert_eq!(last(&store, &updated, "node")?.status, "waiting_approval");
    assert_eq!(last(&store, &updated, "sibling")?, sibling);
    let effective = store
        .swarm_run_definition(&updated.id)?
        .context("missing frozen definition")?;
    assert_eq!(
        effective.nodes[0],
        SwarmNode {
            agent_id: Some("replacement".into()),
            ..node.clone()
        }
    );
    assert_eq!(store.swarm_definition(&graph.id)?.nodes[0], node);
    let approvals = store.swarm_approvals(&initial.id)?;
    assert_eq!(
        approvals
            .iter()
            .find(|item| item.id == original)
            .unwrap()
            .status,
        "canceled"
    );
    let next = &approvals
        .iter()
        .find(|item| item.status == "pending")
        .unwrap()
        .id;
    assert!(
        store
            .decide_swarm_approval_scoped(&original, 2, true, &first, "stale vote", NOW)
            .is_err()
    );
    assert!(
        store
            .decide_swarm_approval_scoped(next, 2, true, &reassigner, "self approval", NOW)
            .is_err()
    );
    let after_first =
        store.decide_swarm_approval_scoped(next, 2, true, &first, "fresh vote", NOW)?;
    assert_eq!(
        last(&store, &after_first, "node")?.status,
        "waiting_approval"
    );
    let approved = store.decide_swarm_approval_scoped(next, 2, true, &second, "fresh vote", NOW)?;
    let ready = last(&store, &approved, "node")?;
    let dispatched = store
        .claim_swarm_attempt(&approved.id, &claim_for(&approved, &ready, 2, 7), NOW)?
        .unwrap();
    assert_eq!(dispatched.node.agent_id.as_deref(), Some("replacement"));
    assert_eq!(dispatched.node.prompt.as_deref(), Some("frozen prompt"));
    assert_eq!(dispatched.reserved_cents, 7);
    assert!(
        store
            .reassign_swarm_attempt(
                &initial.id,
                &SwarmReassignment {
                    expected_run_revision: run(&store, &initial.id)?.revision,
                    agent_id: "original".into(),
                    ..change
                },
                &reassigner,
                NOW
            )
            .is_err()
    );
    Ok(())
}

#[test]
fn reassignment_targets_only_the_queued_retry() -> Result<()> {
    let (dir, mut store, mut graph) = before()?;
    let mut node = target("node", &[]);
    node.agent_id = Some("first-agent".into());
    node.provider = Some("mock".into());
    node.prompt = Some("same work".into());
    node.max_attempts = 2;
    graph.nodes = vec![node];
    for agent in ["first-agent", "second-agent"] {
        store.0.execute("INSERT INTO agents(id,workspace_id,provider,title,status,background) VALUES(?1,?2,'mock',?1,'idle',0)", params![agent,graph.workspace_id])?;
    }
    store.create_swarm(&graph)?;
    store.update_swarm_policy(
        &graph.id,
        &SwarmPolicy {
            provider_allowlist: vec!["mock".into()],
            ..Default::default()
        },
        1,
        &operator(),
        NOW,
    )?;
    let initial = store.start_swarm(&graph.id, &operator(), "start", 2, NOW)?;
    let one = last(&store, &initial, "node")?;
    let claim = claim_for(&initial, &one, 2, 0);
    store
        .claim_swarm_attempt(&initial.id, &claim, NOW)?
        .context("unused initial slot")?;
    let failed =
        store.finish_swarm_attempt(&one.id, 2, &claim.worker_id, &completed(false, 0), NOW)?;
    let retry = store.control_swarm(
        &initial.id,
        SwarmControl::Retry {
            node_id: "node".into(),
        },
        failed.revision,
        &operator(),
        NOW,
    )?;
    let two = last(&store, &retry, "node")?;
    let owner = actor("owner", CollaborationRole::Admin);
    let change = SwarmReassignment {
        attempt_id: two.id.clone(),
        expected_run_revision: retry.revision,
        expected_policy_revision: 2,
        agent_id: "second-agent".into(),
        reason: "move queued retry".into(),
    };
    assert!(
        store
            .reassign_swarm_attempt(
                &initial.id,
                &SwarmReassignment {
                    attempt_id: one.id.clone(),
                    ..change.clone()
                },
                &owner,
                NOW
            )
            .is_err()
    );
    let moved = store.reassign_swarm_attempt(&initial.id, &change, &owner, NOW)?;
    assert_eq!(last(&store, &moved, "node")?, two);
    drop(store);
    let mut store = Store::open(&dir.path().join("host.db"))?;
    assert!(
        store
            .claim_swarm_attempt(&moved.id, &claim_for(&retry, &two, 2, 0), NOW)
            .is_err()
    );
    let claim = store
        .claim_swarm_attempt(&moved.id, &claim_for(&moved, &two, 2, 0), NOW)?
        .context("unused retry slot")?;
    assert_eq!(claim.node.agent_id.as_deref(), Some("second-agent"));
    assert_eq!(claim.attempt.attempt, 2);
    let audit: String = store.0.query_row(
        "SELECT detail_json FROM swarm_audit WHERE run_id=?1 AND action='reassign'",
        [&moved.id],
        |row| row.get(0),
    )?;
    let audit: Value = serde_json::from_str(&audit)?;
    assert_eq!(audit["previousAgentId"], "first-agent");
    assert_eq!(audit["agentId"], "second-agent");
    assert_eq!(audit["reason"], change.reason);
    assert_eq!(store.swarm_attempts(&moved.id)?[0].status, "failed");
    Ok(())
}

#[test]
fn workflow_alerts_coalesce_by_run_and_survive_restart_without_replaying_approvals() -> Result<()> {
    use crate::MobilePushTransport;
    let (dir, mut store, mut graph) = before()?;
    let now: i64 = store.0.query_row(
        "SELECT CAST(unixepoch('subsec')*1000 AS INTEGER)",
        [],
        |row| row.get(0),
    )?;
    let allowed = json!({"enabled":true,"events":{"workflowReview":true}});
    let muted = json!({"enabled":false,"events":{"workflowReview":true}});
    for (device, prefs) in [(1, Some(&allowed)), (2, Some(&muted)), (3, None)] {
        store.register_mobile_push([device; 32], [device; 32], None, &[0; 32], prefs, now)?;
    }
    store.set_workflow_push_transport(Some(MobilePushTransport::SocketReceipts))?;
    let mut gate = target("first", &[]);
    gate.kind = SwarmNodeKind::Approval;
    let mut second = gate.clone();
    second.id = "second".into();
    graph.nodes = vec![gate, second, target("proof", &[])];
    store.create_swarm(&graph)?;
    let run = store.start_swarm(&graph.id, &operator(), "start", 1, NOW)?;
    assert_eq!(
        store.start_swarm(&graph.id, &operator(), "start", 1, NOW)?,
        run
    );
    assert_eq!(store.mobile_push_status(now)?["pending"], 1);
    // A registration after both approvals is eligible only for the next event.
    store.register_mobile_push([4; 32], [4; 32], None, &[0; 32], Some(&allowed), now)?;
    let attempt = last(&store, &run, "proof")?;
    let run = store.handoff_swarm_attempt(
        &run.id,
        &SwarmHumanHandoff {
            attempt_id: attempt.id,
            expected_run_revision: run.revision,
            expected_policy_revision: 1,
            summary: "Private review".into(),
        },
        &operator(),
        NOW,
    )?;
    assert_eq!(store.mobile_push_status(now)?["pending"], 3);
    store.register_mobile_push([4; 32], [4; 32], None, &[0; 32], Some(&muted), now)?;
    store.register_mobile_push([4; 32], [4; 32], None, &[0; 32], Some(&allowed), now)?;
    drop(store);
    let mut store = Store::open(&dir.path().join("host.db"))?;
    let claim = store.claim_mobile_push(now + 10_000)?.unwrap();
    assert_eq!(claim.targets, vec![([1; 32], [1; 32])]);
    assert_eq!(claim.event.kind, "swarm_approval");
    assert_eq!(claim.event.resource_id, run.id);
    assert_eq!(
        store
            .workflow_review_for_push(NOW, &claim.event)?
            .unwrap()
            .count,
        2
    );
    let proof = store.claim_mobile_push(now + 10_000)?.unwrap();
    assert_eq!(proof.event.kind, "swarm_evidence");
    assert_eq!(proof.targets, vec![([1; 32], [1; 32])]);
    let withdrawn = store.claim_mobile_push(now + 10_000)?.unwrap();
    assert!(withdrawn.targets.is_empty());
    assert_eq!(
        store
            .workflow_review_for_push(NOW, &proof.event)?
            .unwrap()
            .count,
        1
    );
    let mut mismatch = proof.event.clone();
    mismatch.workspace_id = "other".into();
    assert!(store.workflow_review_for_push(NOW, &mismatch)?.is_none());
    assert!(
        store
            .workflow_review_for_push(LATER, &claim.event)?
            .is_none()
    );
    store.control_swarm(&run.id, SwarmControl::Pause, run.revision, &operator(), NOW)?;
    assert!(store.workflow_review_for_push(NOW, &claim.event)?.is_none());
    assert!(store.workflow_review_for_push(NOW, &proof.event)?.is_none());
    Ok(())
}

#[test]
fn workflow_attention_groups_only_current_reviews_in_active_workspaces() -> Result<()> {
    let (_dir, mut store, mut graph) = before()?;
    let mut first = target("first", &[]);
    first.kind = SwarmNodeKind::Approval;
    let mut second = first.clone();
    second.id = "second".into();
    graph.nodes = vec![first, second, target("evidence", &[])];
    store.create_swarm(&graph)?;
    let start = store.start_swarm(&graph.id, &operator(), "start", 1, NOW)?;
    let later = "2026-12-29T00:00:01Z";
    let evidence = last(&store, &start, "evidence")?;
    let run = store.handoff_swarm_attempt(
        &start.id,
        &SwarmHumanHandoff {
            attempt_id: evidence.id,
            expected_run_revision: start.revision,
            expected_policy_revision: 1,
            summary: "Waiting for proof".into(),
        },
        &operator(),
        later,
    )?;
    let rows = store.workflow_attention(later, 101)?;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].kind, "swarmEvidence");
    assert_eq!(rows[0].count, 1);
    assert_eq!(rows[0].since, "2026-12-29T00:00:01.000Z");
    assert_eq!(rows[1].kind, "swarmApproval");
    assert_eq!(rows[1].count, 2);
    assert_eq!(store.workflow_attention(later, 1)?, rows[..1]);
    assert!(
        store
            .visible_workflow_attention(later, 1, false, true)?
            .is_empty()
    );
    assert!(store.workflow_attention(later, 0)?.is_empty());
    let paused = store.control_swarm(
        &run.id,
        SwarmControl::Pause,
        run.revision,
        &operator(),
        later,
    )?;
    assert!(store.workflow_attention(later, 101)?.is_empty());
    store.control_swarm(
        &run.id,
        SwarmControl::Resume,
        paused.revision,
        &operator(),
        later,
    )?;
    assert_eq!(store.workflow_attention(later, 101)?, rows);

    // A stale waiting row must not resurface after a later attempt exists.
    store.0.execute(
        "INSERT INTO swarm_attempts(id,run_id,node_id,attempt,status)
         VALUES('replacement',?1,'first',2,'queued')",
        [&run.id],
    )?;
    assert_eq!(store.workflow_attention(later, 101)?[1].count, 1);
    store.archive_workspace(&graph.workspace_id, true)?;
    assert!(store.workflow_attention(later, 101)?.is_empty());
    Ok(())
}

#[test]
fn workflow_attention_caps_results_with_stable_ties() -> Result<()> {
    let (_dir, mut store, mut graph) = before()?;
    let mut gate = target("gate", &[]);
    gate.kind = SwarmNodeKind::Approval;
    graph.nodes = vec![gate];
    let mut run_ids = Vec::new();
    for i in 0..103 {
        graph.id = format!("fixture-swarm-{i}");
        store.create_swarm(&graph)?;
        run_ids.push(
            store
                .start_swarm(&graph.id, &operator(), "start", 1, NOW)?
                .id,
        );
    }
    run_ids.sort_unstable();
    let rows = store.workflow_attention(NOW, usize::MAX)?;
    assert_eq!(rows.len(), 101);
    assert_eq!(
        rows.iter()
            .map(|row| row.run_id.as_str())
            .collect::<Vec<_>>(),
        run_ids[..101]
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
    );
    Ok(())
}

#[test]
fn approval_nodes_require_a_vote_and_never_wait_for_a_worker() -> Result<()> {
    for (vote, evidence) in [(false, false), (true, false), (true, true)] {
        let (_dir, mut store, mut graph) = before()?;
        let mut gate = target("decision", &[]);
        gate.kind = SwarmNodeKind::Approval;
        if evidence {
            gate.required_artifacts = vec!["test-report".into()];
        }
        graph.nodes = vec![gate, target("join", &["decision"])];
        store.create_swarm(&graph)?;
        let start = store.start_swarm(&graph.id, &operator(), "start", 1, NOW)?;
        let attempt = last(&store, &start, "decision")?;
        assert_eq!(attempt.status, "waiting_approval");
        let approval = store.swarm_approvals(&start.id)?.remove(0);
        assert_eq!(approval.action, "review");
        let rows = store.workflow_attention(NOW, 101)?;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].kind, "swarmApproval");
        assert_eq!(rows[0].run_id, start.id);
        assert_eq!(rows[0].workspace_id, graph.workspace_id);
        assert_eq!(rows[0].subject_id, graph.id);
        assert_eq!(rows[0].title, graph.title);
        assert_eq!(rows[0].count, 1);
        assert_eq!(rows[0].since, "2026-12-29T00:00:00.000Z");
        assert!(
            store
                .workflow_attention(&approval.expires_at, 101)?
                .is_empty()
        );
        let reviewer = actor("reviewer", CollaborationRole::Editor);
        let current = store.decide_swarm_approval_scoped(
            &approval.id,
            1,
            vote,
            &reviewer,
            "Reviewed the proposal",
            NOW,
        )?;
        if !vote {
            assert_eq!(current.status, SwarmRunStatus::Failed);
            assert!(last(&store, &start, "join").is_err());
            assert!(store.workflow_attention(NOW, 101)?.is_empty());
            continue;
        }
        if evidence {
            assert_eq!(last(&store, &start, "decision")?.status, "waiting_evidence");
            assert!(last(&store, &start, "join").is_err());
            let rows = store.workflow_attention(NOW, 101)?;
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].kind, "swarmEvidence");
            assert_eq!(rows[0].run_id, start.id);
            assert!(store.workflow_attention(LATER, 101)?.is_empty());
            store.record_swarm_artifact(
                &attempt.id,
                1,
                &reviewer,
                &SwarmArtifactInput {
                    kind: "test".into(),
                    title: "Results".into(),
                    content: "Checks passed".into(),
                },
                NOW,
            )?;
        }
        assert!(store.workflow_attention(NOW, 101)?.is_empty());
        assert_eq!(last(&store, &start, "decision")?.status, "completed");
        assert_eq!(last(&store, &start, "join")?.status, "queued");
        assert_eq!(run(&store, &start.id)?.active_children, 0);
    }
    Ok(())
}

struct ReviewFixture {
    _dir: tempfile::TempDir,
    store: Store,
    graph: SwarmDefinition,
    initial: SwarmRun,
    attempt: SwarmAttempt,
    worker: String,
    turn: String,
}

fn start_review(adapter: &str) -> Result<ReviewFixture> {
    let (dir, mut store, mut graph) = before()?;
    let mut review = target("review", &[]);
    review.kind = SwarmNodeKind::Review;
    review.agent_id = Some("one".into());
    review.provider = Some("mock".into());
    review.prompt = Some("Verify the release notes".into());
    graph.nodes = vec![review];
    store.0.execute("INSERT INTO agents(id,workspace_id,provider,model,title,status,background) VALUES ('one',?1,'mock','original','Review','idle',0)", [&graph.workspace_id])?;
    store.create_swarm(&graph)?;
    store.update_swarm_policy(
        &graph.id,
        &SwarmPolicy {
            provider_allowlist: vec!["mock".into()],
            ..Default::default()
        },
        1,
        &actor("admin", CollaborationRole::Admin),
        NOW,
    )?;
    let initial = store.start_swarm(&graph.id, &operator(), "run", 2, NOW)?;
    let attempt = last(&store, &initial, "review")?;
    let claim = claim_for(&initial, &attempt, 2, 0);
    store
        .claim_swarm_attempt(&initial.id, &claim, NOW)?
        .unwrap();
    let key = format!("swarm-agent-v1:{}", attempt.id);
    let (turn, _) = store.enqueue_swarm_turn("one", &key, "Verify the release notes")?;
    store.claim_swarm_turn("one", &turn, adapter)?.unwrap();
    store.record("one", "turn_started", json!({"turnId":turn}))?;
    Ok(ReviewFixture {
        _dir: dir,
        store,
        graph,
        initial,
        attempt,
        worker: claim.worker_id,
        turn,
    })
}

#[test]
fn review_requires_the_final_visible_answer_not_combined_progress() -> Result<()> {
    for adapter in ["codex", "claude", "pi", "omp"] {
        for stream_last in [true, false] {
            let ReviewFixture {
                _dir,
                mut store,
                graph,
                initial,
                attempt,
                worker,
                turn,
            } = start_review(adapter)?;
            for (index, reply) in ["Checking the source.", "    Confirmed.\n"]
                .into_iter()
                .enumerate()
            {
                if index == 0 || stream_last {
                    store.record("one", "text_delta", json!({"turnId": turn, "text": reply}))?;
                }
                let (kind, payload) = match adapter {
                    "codex" => (
                        "item/completed",
                        json!({"params":{"item":{"id":index,"type":"agentMessage","text":reply}}}),
                    ),
                    _ => (
                        if adapter == "claude" {
                            "assistant"
                        } else {
                            "message_end"
                        },
                        json!({"message":{"role":"assistant","content":[{"type":"text","text":reply}]}}),
                    ),
                };
                store.record(
                    "one",
                    "native",
                    json!({"turnId":turn, "kind":kind, "payload":payload}),
                )?;
            }
            store.record(
                "one",
                "completed",
                json!({"turnId":turn,"metrics":[{"label":"Model","value":"original"}]}),
            )?;
            store.finish_swarm_attempt(&attempt.id, 2, &worker, &completed(true, 0), NOW)?;
            let report = store.local_swarm_review(
                &graph.workspace_id,
                &initial.id,
                "review",
                &attempt.id,
                "one",
            )?;
            assert_eq!(
                report.as_ref().map(|(_, text)| text.as_str()),
                stream_last.then_some("    Confirmed.\n"),
                "{adapter}"
            );
        }
    }
    Ok(())
}

#[test]
fn local_review_is_bound_to_the_actual_turn_and_not_the_mutable_agent() -> Result<()> {
    let ReviewFixture {
        _dir: dir,
        mut store,
        graph,
        initial,
        attempt,
        worker,
        turn,
    } = start_review("mock")?;
    store.record(
        "one",
        "reasoning_delta",
        json!({"turnId":turn,"text":"private chain"}),
    )?;
    let output = store.record(
        "one",
        "text_delta",
        json!({"turnId":turn,"text":"README.md:12 matches. pass"}),
    )?;
    store.record(
        "one",
        "text_delta",
        json!({"turnId":turn,"text":"word=private-value"}),
    )?;
    store.record(
        "one",
        "completed",
        json!({"turnId":turn,"metrics":[{"label":"Model","value":"original"}]}),
    )?;
    let read = |db: &Store| {
        db.local_swarm_review(
            &graph.workspace_id,
            &initial.id,
            "review",
            &attempt.id,
            "one",
        )
    };
    assert!(read(&store)?.is_none());
    store.finish_swarm_attempt(&attempt.id, 2, &worker, &completed(true, 0), NOW)?;
    store
        .0
        .execute("UPDATE agents SET model='different' WHERE id='one'", [])?;
    drop(store);
    let store = Store::open(&dir.path().join("host.db"))?;
    assert!(read(&store)?.is_none(), "secret split across events");
    let replace_first = |text: &str| -> Result<()> {
        store.0.execute(
            "UPDATE timeline SET data=json_set(data,'$.text',?2) WHERE seq=?1 AND agent_id='one'",
            params![output.seq, text],
        )?;
        Ok(())
    };
    replace_first("README.md:12 matches.\n    Code: ")?;
    let (identity, report) = read(&store)?.expect("exact report");
    assert_eq!(identity.model, "original");
    assert_eq!(
        report,
        "README.md:12 matches.\n    Code: word=private-value"
    );
    for unsafe_text in [
        "{\"access_token\": \"sensitive\"}",
        "Authorization: Bearer sample",
        "a\0b",
    ] {
        replace_first(unsafe_text)?;
        assert!(read(&store)?.is_none());
    }
    replace_first("First line.\n")?;
    let metrics = |values: Value| -> Result<()> {
        store.0.execute(
            "UPDATE timeline SET data=json_set(data,'$.metrics',json(?1)) WHERE agent_id='one' AND kind='completed'",
            [values.to_string()],
        )?;
        Ok(())
    };
    metrics(json!([]))?;
    assert!(read(&store)?.is_none());
    let model = json!({"label":"Model", "value":"original"});
    metrics(json!([model, model]))?;
    assert!(read(&store)?.is_none());
    metrics(json!([model]))?;
    assert!(read(&store)?.is_some());
    assert!(
        store
            .local_swarm_review("other", &initial.id, "review", &attempt.id, "one")?
            .is_none()
    );
    assert!(
        store
            .local_swarm_review(&graph.workspace_id, &initial.id, "review", "other", "one")?
            .is_none()
    );
    store.0.execute(
        "UPDATE timeline SET data=json_set(data,'$.text',?2) WHERE seq=?1 AND agent_id='one'",
        params![output.seq, "x".repeat(4097)],
    )?;
    assert!(read(&store)?.is_none());
    store.0.execute(
        "UPDATE timeline SET retired_by=99 WHERE agent_id='one' AND seq=?1",
        [output.seq],
    )?;
    assert!(read(&store)?.is_none());
    Ok(())
}

#[test]
fn restart_settles_exact_agent_receipts_and_never_replays() -> Result<()> {
    let (dir, mut store, mut graph) = before()?;
    let nodes = ["completed", "interrupted", "pending", "absent"];
    for name in nodes {
        let mut node = target(name, &[]);
        node.agent_id = Some(name.into());
        node.provider = Some("mock".into());
        node.prompt = Some("frozen prompt".into());
        node.reserved_cents = 5;
        node.max_attempts = 2;
        graph.nodes.push(node);
        store.0.execute("INSERT INTO agents(id,workspace_id,provider,title,status,background) VALUES(?1,?2,'mock',?1,'idle',0)",
            params![name,graph.workspace_id])?;
    }
    graph
        .nodes
        .push(target("join", &["completed", "interrupted"]));
    store.create_swarm(&graph)?;
    store.update_swarm_policy(
        &graph.id,
        &SwarmPolicy {
            provider_allowlist: vec!["mock".into()],
            ..Default::default()
        },
        1,
        &actor("policyadmin", CollaborationRole::Admin),
        NOW,
    )?;
    let initial = store.start_swarm(&graph.id, &operator(), "start", 2, NOW)?;
    let mut pending = None;
    for name in nodes {
        let attempt = last(&store, &initial, name)?;
        let mut claim = claim_for(&run(&store, &initial.id)?, &attempt, 2, 5);
        claim.worker_id = id("swarmworker");
        store
            .claim_swarm_attempt(&initial.id, &claim, NOW)?
            .unwrap();
        if name == "absent" {
            continue;
        }
        let key = format!("swarm-agent-v1:{}", attempt.id);
        let (message, _) = store.enqueue_swarm_turn(name, &key, "frozen prompt")?;
        if name == "pending" {
            pending = Some(message);
        } else {
            store.claim_swarm_turn(name, &message, "mock")?.unwrap();
            if name == "completed" {
                store.record(name, "completed", json!({}))?;
            }
        }
    }
    let (neighbor, _) = store.enqueue("pending", "different", "another operator's message")?;
    drop(store);
    let mut store = Store::open(&dir.path().join("host.db"))?;
    store.recover_swarms(NOW)?;
    store.recover()?;
    store.recover_swarm_workers(NOW)?;
    let recovered = run(&store, &initial.id)?;
    assert_eq!(recovered.active_children, 0);
    assert_eq!(recovered.spent_cents, 20);
    assert_eq!(last(&store, &initial, "completed")?.status, "completed");
    for name in ["pending", "interrupted", "absent"] {
        assert_eq!(last(&store, &initial, name)?.status, "failed");
    }
    assert!(last(&store, &initial, "join").is_err());
    assert_eq!(
        store.send_outcome("pending", &pending.unwrap())?.as_deref(),
        Some("withdrawn")
    );
    let remaining = store.pending("pending")?;
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].id, neighbor);
    assert!(remaining[0].held);
    store.recover_swarm_workers(NOW)?;
    assert_eq!(run(&store, &initial.id)?, recovered);
    Ok(())
}

#[test]
fn sixteen_claims_join_dependencies_and_survive_restart() -> Result<()> {
    let (dir, mut store, mut graph) = before()?;
    let roots: Vec<_> = (0..17).map(|i| format!("root-{i}")).collect();
    graph.nodes = roots.iter().map(|id| target(id, &[])).collect();
    graph.nodes.push(target(
        "join",
        &roots.iter().map(String::as_str).collect::<Vec<_>>(),
    ));
    graph.budget.max_parallel = 20;
    store.create_swarm(&graph)?;
    let initial = store.start_swarm(&graph.id, &operator(), "start-1", 1, NOW)?;
    let mut current = initial.clone();
    assert_eq!(
        store
            .start_swarm(&graph.id, &operator(), "start-1", 1, NOW)?
            .id,
        initial.id
    );
    assert!(
        store
            .start_swarm(&graph.id, &operator(), "start-2", 1, NOW)
            .is_err()
    );
    assert!(last(&store, &current, "join").is_err());
    let mut claimed = Vec::new();
    for root in &roots[..16] {
        let attempt = last(&store, &current, root)?;
        let grant = store
            .claim_swarm_attempt(&current.id, &claim_for(&current, &attempt, 1, 0), NOW)?
            .unwrap();
        assert_eq!(grant.node.id, *root);
        current = run(&store, &current.id)?;
        claimed.push(grant);
    }
    assert_eq!(current.active_children, 16);
    let attempt = last(&store, &current, &roots[16])?;
    let full_claim = claim_for(&current, &attempt, 1, 0);
    assert!(
        store
            .claim_swarm_attempt(&current.id, &full_claim, NOW)?
            .is_none()
    );
    assert!(
        store
            .set_swarm_status(&graph.id, SwarmRunStatus::Canceled)
            .is_err()
    );
    let already = &claimed[0].attempt.id;
    assert!(
        store
            .validate_swarm_dispatch(already, 1, "wrong-worker", NOW)
            .is_err()
    );
    drop(store);
    let mut store = Store::open(&dir.path().join("host.db"))?;
    assert_eq!(store.recover_swarms(NOW)?[0].active_children, 16);
    store.validate_swarm_dispatch(already, 1, "fixture-worker", NOW)?;
    for item in claimed {
        current = store.finish_swarm_attempt(
            &item.attempt.id,
            1,
            "fixture-worker",
            &completed(true, 0),
            NOW,
        )?;
    }
    assert!(last(&store, &current, "join").is_err());
    assert!(
        store
            .claim_swarm_attempt(&current.id, &full_claim, NOW)
            .is_err()
    );
    store
        .claim_swarm_attempt(&current.id, &claim_for(&current, &attempt, 1, 0), NOW)?
        .unwrap();
    current =
        store.finish_swarm_attempt(&attempt.id, 1, "fixture-worker", &completed(true, 0), NOW)?;
    let join = last(&store, &current, "join")?;
    store
        .claim_swarm_attempt(&current.id, &claim_for(&current, &join, 1, 0), NOW)?
        .unwrap();
    current =
        store.finish_swarm_attempt(&join.id, 1, "fixture-worker", &completed(true, 0), NOW)?;
    assert_eq!(current.status, SwarmRunStatus::Completed);
    assert!(
        store
            .control_swarm(
                &current.id,
                SwarmControl::Resume,
                current.revision,
                &operator(),
                NOW
            )
            .is_err()
    );
    Ok(())
}

#[test]
fn exact_policy_two_person_approval_and_independent_evidence() -> Result<()> {
    let (_dir, mut store, mut graph) = before()?;
    let mut root = target("review", &[]);
    root.risk_class = SwarmRiskClass::R3;
    root.required_artifacts = vec!["summary".into()];
    graph.nodes = vec![root, target("join", &["review"])];
    graph.auto_approve_through = 3;
    store.create_swarm(&graph)?;
    let policy = SwarmPolicy {
        require_two_person_r3: true,
        ..Default::default()
    };
    assert_eq!(
        store.update_swarm_policy(&graph.id, &policy, 1, &operator(), NOW)?,
        2
    );
    assert!(
        store
            .start_swarm(&graph.id, &operator(), "start", 1, NOW)
            .is_err()
    );
    let initial = store.start_swarm(&graph.id, &operator(), "start", 2, NOW)?;
    assert!(
        store
            .update_swarm_policy(&graph.id, &policy, 2, &operator(), NOW)
            .is_err()
    );
    let attempt = last(&store, &initial, "review")?;
    assert_eq!(attempt.status, "waiting_approval");
    assert!(
        store
            .claim_swarm_attempt(&initial.id, &claim_for(&initial, &attempt, 2, 0), NOW)
            .is_err()
    );
    let approval = &store.swarm_approvals(&initial.id)?[0];
    let decide = |db: &mut Store, rev, voter: &SwarmActor| {
        db.decide_swarm_approval_scoped(
            &approval.id,
            rev,
            true,
            voter,
            "reviewed frozen target",
            NOW,
        )
    };
    assert!(decide(&mut store, 2, &operator()).is_err());
    assert!(decide(&mut store, 2, &actor("viewer", CollaborationRole::Viewer)).is_err());
    let first = actor("first", CollaborationRole::Editor);
    let second = actor("second", CollaborationRole::Admin);
    assert!(decide(&mut store, 1, &first).is_err());
    let current = decide(&mut store, 2, &first)?;
    assert_eq!(last(&store, &current, "review")?.status, "waiting_approval");
    assert!(decide(&mut store, 2, &first).is_err());
    let current = decide(&mut store, 2, &second)?;
    assert_eq!(last(&store, &current, "review")?.status, "queued");
    let handoff = SwarmHumanHandoff {
        attempt_id: attempt.id.clone(),
        expected_run_revision: current.revision,
        expected_policy_revision: 2,
        summary: "Manual review summary".into(),
    };
    let current = store.handoff_swarm_attempt(&current.id, &handoff, &operator(), NOW)?;
    assert_eq!(last(&store, &current, "review")?.status, "waiting_evidence");
    assert!(
        store
            .override_swarm_evaluation(&attempt.id, "missing", 2, &second, "allow fixture", NOW)
            .is_err()
    );
    let verdict = SwarmEvaluationInput {
        rubric: "quality".into(),
        score: Some(0),
        passed: false,
        blocking: true,
        reason: Some("needs override".into()),
    };
    assert!(
        store
            .record_swarm_evaluation(&attempt.id, 2, &operator(), &verdict, NOW)
            .is_err()
    );
    store.record_swarm_evaluation(&attempt.id, 2, &first, &verdict, NOW)?;
    for (rubric, passed, blocking) in [
        ("correctness", false, true),
        ("performance", true, true),
        ("style", false, false),
    ] {
        store.record_swarm_evaluation(
            &attempt.id,
            2,
            &first,
            &SwarmEvaluationInput {
                rubric: rubric.into(),
                passed,
                blocking,
                ..verdict.clone()
            },
            NOW,
        )?;
    }
    let evaluations = store.swarm_evaluations(&current.id)?;
    use pilsner_domain::hub_outcome::{WorkflowKind, WorkflowNotice};
    assert_eq!(
        store.hub_workflow_notices(&current.id, &graph.workspace_id, WorkflowKind::Swarm, NOW)?,
        [
            WorkflowNotice::ReviewNeeded,
            WorkflowNotice::EvaluatorBlocked
        ]
    );
    assert!(
        store
            .hub_workflow_notices(&current.id, "wrong-workspace", WorkflowKind::Swarm, NOW)?
            .is_empty()
    );
    let evaluation = |rubric: &str| {
        evaluations
            .iter()
            .find(|e| e.rubric == rubric)
            .unwrap()
            .id
            .as_str()
    };
    for rubric in ["performance", "style"] {
        assert!(
            store
                .override_swarm_evaluation(
                    &attempt.id,
                    evaluation(rubric),
                    2,
                    &second,
                    "allow fixture",
                    NOW
                )
                .is_err()
        );
    }
    assert!(
        store
            .override_swarm_evaluation(
                &attempt.id,
                evaluation("quality"),
                2,
                &first,
                "allow fixture",
                NOW
            )
            .is_err()
    );
    // A former attempt-wide override must not authorize any evaluation.
    store.0.execute(
        "UPDATE swarm_attempts SET override_actor_id=?1 WHERE id=?2",
        params![second.id, attempt.id],
    )?;
    let old_schedule = load(&store.0, &current.id)?;
    audit(
        &store.0,
        &old_schedule,
        "evaluation.override",
        &second.id,
        json!({"attemptId":attempt.id,"reason":"old broad override"}),
        NOW,
    )?;
    let (artifacts, verdicts) = store.swarm_evidence(&current.id)?;
    assert!(artifacts.is_empty());
    assert!(
        verdicts
            .iter()
            .all(|entry| entry["attemptId"] == attempt.id && entry["overridden"] == false)
    );

    let current = store.override_swarm_evaluation(
        &attempt.id,
        evaluation("quality"),
        2,
        &second,
        "allow fixture",
        NOW,
    )?;
    assert_eq!(last(&store, &current, "review")?.status, "waiting_evidence");
    assert!(last(&store, &current, "join").is_err());
    assert!(
        store
            .override_swarm_evaluation(
                &attempt.id,
                evaluation("quality"),
                2,
                &second,
                "duplicate",
                NOW
            )
            .is_err()
    );
    let input = SwarmArtifactInput {
        kind: "summary".into(),
        title: "Summary".into(),
        content: "Reviewed bytes".into(),
    };
    let current = store.record_swarm_artifact(&attempt.id, 2, &operator(), &input, NOW)?;
    assert_eq!(last(&store, &current, "review")?.status, "waiting_evidence");
    assert!(last(&store, &current, "join").is_err());
    let (artifacts, verdicts) = store.swarm_evidence(&current.id)?;
    assert_eq!(artifacts[0]["attemptId"], attempt.id);
    assert_eq!(artifacts[0]["content"], "Reviewed bytes");
    assert_eq!(artifacts[0]["provenance"], "operator");
    assert!(
        verdicts
            .iter()
            .all(|entry| entry["overridden"] == (entry["rubric"] == "quality"))
    );
    let current = store.override_swarm_evaluation(
        &attempt.id,
        evaluation("correctness"),
        2,
        &second,
        "reviewed second verdict",
        NOW,
    )?;
    assert_eq!(last(&store, &current, "review")?.status, "completed");
    assert_eq!(last(&store, &current, "join")?.status, "queued");
    assert!(
        store
            .hub_workflow_notices(&current.id, &graph.workspace_id, WorkflowKind::Swarm, NOW)?
            .is_empty()
    );
    let artifact = &store.swarm_artifacts(&current.id)?[0];
    assert!(artifact.digest.starts_with("sha256:"));
    assert_eq!(artifact.content.as_deref(), Some("Reviewed bytes"));
    let audited: (String, String, i64, String) = store.0.query_row(
        "SELECT actor_id,json_extract(detail_json,'$.evaluationId'),json_extract(detail_json,'$.policyRevision'),json_extract(detail_json,'$.reason')
         FROM swarm_audit WHERE run_id=?1 AND action='evaluation.override' AND json_extract(detail_json,'$.evaluationId')=?2",
        params![current.id,evaluation("correctness")],
        |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)),
    )?;
    assert_eq!(
        audited,
        (
            second.id,
            evaluation("correctness").to_owned(),
            2,
            "reviewed second verdict".into()
        )
    );
    Ok(())
}

#[test]
fn budget_retry_pause_and_expiry_are_fail_closed() -> Result<()> {
    let (_dir, mut store, mut graph) = before()?;
    let mut a = target("a", &[]);
    a.reserved_cents = 8;
    a.max_attempts = 2;
    let mut b = target("b", &[]);
    b.reserved_cents = 8;
    graph.budget.provider_budget_cents = 10;
    graph.nodes = vec![a, b];
    store.create_swarm(&graph)?;
    let initial = store.start_swarm(&graph.id, &operator(), "start", 1, NOW)?;
    let a = last(&store, &initial, "a")?;
    let b = last(&store, &initial, "b")?;
    store
        .claim_swarm_attempt(&initial.id, &claim_for(&initial, &a, 1, 8), NOW)?
        .unwrap();
    let current = run(&store, &initial.id)?;
    assert!(
        store
            .claim_swarm_attempt(&current.id, &claim_for(&current, &b, 1, 8), NOW)
            .is_err()
    );
    assert!(
        store
            .claim_swarm_attempt(&current.id, &claim_for(&current, &b, 1, 0), NOW)
            .is_err()
    );
    let current = store.control_swarm(
        &current.id,
        SwarmControl::Pause,
        current.revision,
        &operator(),
        NOW,
    )?;
    assert!(
        store
            .validate_swarm_dispatch(&a.id, 1, "fixture-worker", NOW)
            .is_err()
    );
    assert!(
        store
            .claim_swarm_attempt(&current.id, &claim_for(&current, &b, 1, 8), NOW)
            .is_err()
    );
    let current =
        store.finish_swarm_attempt(&a.id, 1, "fixture-worker", &completed(false, 2), NOW)?;
    assert_eq!(current.status, SwarmRunStatus::Paused);
    assert!(store.retryable_swarm_nodes(&current.id)?.is_empty());
    let current = store.control_swarm(
        &current.id,
        SwarmControl::Resume,
        current.revision,
        &operator(),
        NOW,
    )?;
    let retry = SwarmControl::Retry {
        node_id: "a".into(),
    };
    assert_eq!(store.retryable_swarm_nodes(&current.id)?, ["a"]);
    let current = store.control_swarm(
        &current.id,
        retry.clone(),
        current.revision,
        &operator(),
        NOW,
    )?;
    let second = last(&store, &current, "a")?;
    assert!(store.retryable_swarm_nodes(&current.id)?.is_empty());
    assert_ne!(second.id, a.id);
    assert!(
        store
            .finish_swarm_attempt(&a.id, 1, "fixture-worker", &completed(true, 0), NOW)
            .is_err()
    );
    store
        .claim_swarm_attempt(&current.id, &claim_for(&current, &second, 1, 8), NOW)?
        .unwrap();
    let current =
        store.finish_swarm_attempt(&second.id, 1, "fixture-worker", &completed(false, 0), NOW)?;
    assert!(store.retryable_swarm_nodes(&current.id)?.is_empty());
    assert!(
        store
            .control_swarm(&current.id, retry, current.revision, &operator(), NOW)
            .is_err()
    );
    assert_eq!(
        store.recover_swarms(LATER)?[0].status,
        SwarmRunStatus::Failed
    );
    assert_eq!(last(&store, &current, "b")?.status, "canceled");
    Ok(())
}

#[test]
fn admission_refuses_depth_and_unpinned_host_or_workspace_target() -> Result<()> {
    let (_dir, mut store, mut graph) = before()?;
    graph.nodes = vec![target("a", &[]), target("b", &["a"]), target("c", &["b"])];
    graph.budget.max_depth = 2;
    assert!(store.create_swarm(&graph).is_err());
    graph.budget.max_depth = 3;
    graph.nodes[2].topology = SwarmTopology::SelectedHosts;
    graph.nodes[2].host_id = Some("not-trusted".into());
    graph.nodes[1].agent_id = Some("not-in-workspace".into());
    store.create_swarm(&graph)?;
    assert!(
        store
            .start_swarm(&graph.id, &operator(), "start", 1, NOW)
            .is_err()
    );
    assert!(store.swarm_runs(&graph.id)?.is_empty());
    Ok(())
}

#[test]
fn simultaneous_exact_start_replays_have_one_durable_root() -> Result<()> {
    let (dir, mut store, mut graph) = before()?;
    graph.nodes = vec![target("root", &[])];
    store.create_swarm(&graph)?;
    let path = dir.path().join("host.db");
    let barrier = std::sync::Barrier::new(2);
    let run_ids = std::thread::scope(|scope| -> Result<_> {
        let work = || -> Result<String> {
            let mut db = Store::open(&path)?;
            barrier.wait();
            Ok(db
                .start_swarm(&graph.id, &operator(), "stable-request", 1, NOW)?
                .id)
        };
        let first = scope.spawn(work);
        let second = scope.spawn(work);
        Ok((first.join().unwrap()?, second.join().unwrap()?))
    })?;
    assert_eq!(run_ids.0, run_ids.1);
    assert_eq!(store.swarm_runs(&graph.id)?.len(), 1);
    assert_eq!(store.swarm_attempts(&run_ids.0)?.len(), 1);
    Ok(())
}

#[test]
fn emergency_stop_cancels_claims_and_overdraft_never_unlocks_a_dependent() -> Result<()> {
    let (_dir, mut store, mut graph) = before()?;
    let mut root = target("root", &[]);
    root.reserved_cents = 5;
    graph.nodes = vec![root, target("child", &["root"])];
    store.create_swarm(&graph)?;
    let current = store.start_swarm(&graph.id, &operator(), "budget-run", 1, NOW)?;
    let root = last(&store, &current, "root")?;
    store
        .claim_swarm_attempt(&current.id, &claim_for(&current, &root, 1, 5), NOW)?
        .unwrap();
    let current =
        store.finish_swarm_attempt(&root.id, 1, "fixture-worker", &completed(true, 6), NOW)?;
    assert_eq!(current.status, SwarmRunStatus::Failed);
    assert_eq!(current.spent_cents, 6);
    assert!(last(&store, &current, "child").is_err());
    let current = store.start_swarm(&graph.id, &operator(), "cancel-run", 1, NOW)?;
    let root = last(&store, &current, "root")?;
    store
        .claim_swarm_attempt(&current.id, &claim_for(&current, &root, 1, 5), NOW)?
        .unwrap();
    let current = run(&store, &current.id)?;
    let current = store.control_swarm(
        &current.id,
        SwarmControl::Cancel,
        current.revision,
        &operator(),
        NOW,
    )?;
    assert_eq!(current.active_children, 0);
    assert_eq!(current.status, SwarmRunStatus::Canceled);
    assert!(
        store
            .validate_swarm_dispatch(&root.id, 1, "fixture-worker", NOW)
            .is_err()
    );
    assert_eq!(
        store
            .read_swarm_dispatch_claim(&root.id, 1, "fixture-worker")?
            .attempt
            .status,
        "canceled"
    );
    assert!(
        store
            .finish_swarm_attempt(&root.id, 1, "fixture-worker", &completed(true, 0), NOW)
            .is_err()
    );
    Ok(())
}

#[test]
fn paired_agent_claim_requires_an_exact_remote_run_and_survives_restart() -> Result<()> {
    let (dir, mut store, mut graph) = before()?;
    let mut remote = target("remote", &[]);
    remote.agent_id = Some("absent-local-agent".into());
    remote.host_id = Some("destination".into());
    remote.provider = Some("codex".into());
    remote.topology = SwarmTopology::PairedHosts;
    remote.risk_class = SwarmRiskClass::R2;
    remote.reserved_cents = 12;
    remote.paired_agent = Some(PairedAgent {
        workspace_id: "destination-workspace".into(),
        registration_id: "pinned-registration".into(),
        swarm_id: "destination-offer".into(),
        binding: "ab".repeat(32),
    });
    graph.nodes = vec![remote.clone(), target("join", &["remote"])];
    for invalid in [
        SwarmNode {
            prompt: Some("local prompt is forbidden".into()),
            ..remote.clone()
        },
        SwarmNode {
            reserved_cents: 0,
            ..remote.clone()
        },
        SwarmNode {
            max_attempts: 2,
            ..remote.clone()
        },
        SwarmNode {
            risk_class: SwarmRiskClass::R1,
            ..remote.clone()
        },
        SwarmNode {
            topology: SwarmTopology::Local,
            ..remote.clone()
        },
        SwarmNode {
            kind: SwarmNodeKind::Terminal,
            ..remote.clone()
        },
    ] {
        assert!(invalid.validate_paired_agent().is_err());
    }
    store.create_swarm(&graph)?;
    assert_eq!(store.swarm_definition(&graph.id)?.nodes[0], remote);
    let policy = SwarmPolicy {
        host_allowlist: vec!["destination".into()],
        provider_allowlist: vec!["codex".into()],
        ..Default::default()
    };
    store.update_swarm_policy(&graph.id, &policy, 1, &operator(), NOW)?;
    let run = store.start_swarm(&graph.id, &operator(), "request", 2, NOW)?;
    let attempt = last(&store, &run, "remote")?;
    let mut claim = claim_for(&run, &attempt, 2, 12);
    claim.worker_id = "swarmworker_fixture".into();
    store
        .claim_swarm_attempt(&run.id, &claim, NOW)?
        .context("expected held reservation")?;
    assert!(last(&store, &run, "join").is_err());
    assert!(
        store
            .finish_swarm_attempt(&attempt.id, 2, &claim.worker_id, &completed(true, 0), NOW)
            .is_err()
    );
    store.observe_paired_agent(
        &attempt.id,
        &claim.worker_id,
        Some("remote-run"),
        PairedAgentStage::Review,
    )?;
    store.observe_paired_agent(
        &attempt.id,
        &claim.worker_id,
        None,
        PairedAgentStage::Unconfirmed,
    )?;

    drop(store);
    let mut store = Store::open(&dir.path().join("host.db"))?;
    store.recover_swarms(NOW)?;
    store.recover_swarm_workers(NOW)?;
    assert!(store.pending_paired_measurements()?.is_empty());
    let pending = store.pending_paired_agents()?;
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].0.attempt.id, attempt.id);
    assert_eq!(pending[0].0.reserved_cents, 12);
    assert_eq!(
        store
            .paired_agent_pin(&attempt.id, &claim.worker_id)?
            .as_deref(),
        Some("remote-run")
    );
    for (remote, spent_cents) in [
        (None, 0),
        (Some("different-run"), 0),
        (Some("remote-run"), 13),
    ] {
        assert!(
            store
                .settle_paired_agent(
                    &attempt.id,
                    2,
                    &claim.worker_id,
                    remote,
                    PairedAgentOutcome::Completed { spent_cents },
                    NOW
                )
                .is_err()
        );
    }
    assert!(last(&store, &run, "join").is_err());
    let updated = store.settle_paired_agent(
        &attempt.id,
        2,
        &claim.worker_id,
        Some("remote-run"),
        PairedAgentOutcome::Completed { spent_cents: 7 },
        NOW,
    )?;
    assert_eq!(updated.spent_cents, 7);
    assert_eq!(last(&store, &run, "join")?.status, "queued");
    assert_eq!(
        store.paired_agent_states(&run.id)?,
        vec![json!({
            "attemptId":attempt.id,"stage":"completed"
        })]
    );
    assert!(store.paired_measurement_states(&run.id)?.is_empty());
    assert!(store.pending_paired_agents()?.is_empty());
    assert!(
        store
            .settle_paired_agent(
                &attempt.id,
                2,
                &claim.worker_id,
                Some("remote-run"),
                PairedAgentOutcome::Completed { spent_cents: 7 },
                NOW
            )
            .is_err()
    );

    let canceled = store.control_swarm(
        &run.id,
        SwarmControl::Cancel,
        updated.revision,
        &operator(),
        NOW,
    )?;
    assert_eq!(
        canceled.spent_cents, 7,
        "settled work must not be charged again"
    );

    for (key, observed, finish, expected) in [
        ("preflight-refused", false, NOW, 0),
        ("launch-uncertain", true, NOW, 12),
        (
            "preflight-outlasted-deadline",
            false,
            "2026-12-30T00:00:00Z",
            0,
        ),
    ] {
        let run = store.start_swarm(&graph.id, &operator(), key, 2, NOW)?;
        let attempt = last(&store, &run, "remote")?;
        let mut claim = claim_for(&run, &attempt, 2, 12);
        claim.worker_id = format!("swarmworker_{key}");
        store
            .claim_swarm_attempt(&run.id, &claim, NOW)?
            .context("expected held reservation")?;
        assert!(
            store
                .settle_paired_agent(
                    &attempt.id,
                    2,
                    "wrong-worker",
                    None,
                    PairedAgentOutcome::NotSent,
                    NOW
                )
                .is_err()
        );
        let outcome = if observed {
            store.observe_paired_agent(
                &attempt.id,
                &claim.worker_id,
                None,
                PairedAgentStage::Unconfirmed,
            )?;
            assert!(
                store
                    .settle_paired_agent(
                        &attempt.id,
                        2,
                        &claim.worker_id,
                        None,
                        PairedAgentOutcome::NotSent,
                        NOW
                    )
                    .is_err()
            );
            PairedAgentOutcome::Unconfirmed
        } else {
            PairedAgentOutcome::NotSent
        };
        let settled =
            store.settle_paired_agent(&attempt.id, 2, &claim.worker_id, None, outcome, finish)?;
        assert_eq!(settled.spent_cents, expected, "{key}");
        assert_eq!(settled.status, SwarmRunStatus::Failed, "{key}");
        assert_eq!(settled.active_children, 0, "{key}");
        assert_eq!(
            store.paired_agent_states(&run.id)?[0]["stage"],
            if observed { "unconfirmed" } else { "failed" }
        );
        assert!(last(&store, &run, "join").is_err());
        assert!(store.pending_paired_agents()?.is_empty());
        assert!(
            store
                .settle_paired_agent(&attempt.id, 2, &claim.worker_id, None, outcome, finish)
                .is_err()
        );
    }

    for (key, pinned) in [
        ("cancel-pinned", Some("known-remote")),
        ("cancel-without-pin", None),
    ] {
        let run = store.start_swarm(&graph.id, &operator(), key, 2, NOW)?;
        let attempt = last(&store, &run, "remote")?;
        let mut claim = claim_for(&run, &attempt, 2, 12);
        claim.worker_id = format!("swarmworker_{key}");
        store
            .claim_swarm_attempt(&run.id, &claim, NOW)?
            .context("expected held reservation")?;
        if let Some(pinned) = pinned {
            store.observe_paired_agent(
                &attempt.id,
                &claim.worker_id,
                Some(pinned),
                PairedAgentStage::Running,
            )?;
            assert!(
                store
                    .settle_paired_agent(
                        &attempt.id,
                        2,
                        &claim.worker_id,
                        None,
                        PairedAgentOutcome::NotSent,
                        NOW
                    )
                    .is_err()
            );
        }
        let running = store.swarm_run(&run.id)?;
        let stopped = store.control_swarm(
            &run.id,
            SwarmControl::Cancel,
            running.revision,
            &operator(),
            NOW,
        )?;
        assert_eq!(stopped.spent_cents, 12);
        assert_eq!(store.pending_agent_stops()?.len(), 1);
        assert!(store.pending_measurement_stops()?.is_empty());
        assert!(
            store
                .settle_paired_agent(
                    &attempt.id,
                    2,
                    &claim.worker_id,
                    Some("known-remote"),
                    PairedAgentOutcome::Completed { spent_cents: 5 },
                    NOW
                )
                .is_err()
        );
        assert!(last(&store, &run, "join").is_err());
        if pinned.is_some() {
            for remote in [None, Some("other-remote")] {
                assert!(
                    store
                        .observe_paired_agent(
                            &attempt.id,
                            &claim.worker_id,
                            remote,
                            PairedAgentStage::Canceled
                        )
                        .is_err()
                );
            }
        }
        store.observe_paired_agent(
            &attempt.id,
            &claim.worker_id,
            pinned,
            PairedAgentStage::Canceled,
        )?;
        assert!(store.pending_agent_stops()?.is_empty());
        assert_eq!(store.swarm_run(&run.id)?.spent_cents, 12);
        assert_eq!(store.paired_agent_states(&run.id)?[0]["stage"], "canceled");
    }

    let run = store.start_swarm(&graph.id, &operator(), "expired-source", 2, NOW)?;
    let attempt = last(&store, &run, "remote")?;
    let claim = claim_for(&run, &attempt, 2, 12);
    store
        .claim_swarm_attempt(&run.id, &claim, NOW)?
        .context("expected held reservation")?;
    let expired = "2026-12-30T00:00:00Z";
    store.recover_swarms(expired)?;
    store.expire_paired_stops(expired)?;
    store.recover_swarms(expired)?;
    assert!(store.pending_paired_agents()?.is_empty());
    assert!(store.pending_agent_stops()?.is_empty());
    assert_eq!(store.swarm_run(&run.id)?.spent_cents, 12);
    assert_eq!(
        store.paired_agent_states(&run.id)?[0]["stage"],
        "stopUnconfirmed"
    );
    Ok(())
}

#[test]
fn paired_agent_destination_binds_owner_offer_tombstones_and_deadline() -> Result<()> {
    use pilsner_domain::collaboration::{CollaborationSubjectKind, WorkspaceMembership};

    let (_dir, mut store, mut graph) = before()?;
    graph.owner_id = "local-owner".into();
    let mut node = target("local-step", &[]);
    node.agent_id = Some("local-fixture-agent".into());
    node.provider = Some("codex".into());
    node.reserved_cents = 23;
    node.prompt = Some("Destination owner supplied this fixture prompt.".into());
    graph.nodes = vec![node];
    store.0.execute(
        "INSERT INTO agents(id,workspace_id,provider,title,status,background) VALUES('local-fixture-agent',?1,'codex','Fixture','idle',0)",
        [&graph.workspace_id],
    )?;
    store.create_swarm(&graph)?;
    let grant = WorkspaceMembership {
        id: "fixture-membership".into(),
        subject_id: "fixture-device".into(),
        subject_kind: CollaborationSubjectKind::Device,
        workspace_id: graph.workspace_id.clone(),
        role: CollaborationRole::Editor,
        revision: 1,
        created_at: NOW.into(),
        updated_at: NOW.into(),
        expires_at: None,
        revoked: false,
    };
    store.upsert_collaboration_membership(&grant, "local-owner")?;
    let owner = actor("local-owner", CollaborationRole::Admin);
    let mut policy = SwarmPolicy {
        provider_allowlist: vec!["codex".into()],
        allow_paired_run_creation: true,
        ..Default::default()
    };
    let rev = store.update_swarm_policy(&graph.id, &policy, 1, &owner, NOW)?;
    let mut request = PairedAgentRequest {
        workspace_id: graph.workspace_id.clone(),
        swarm_id: graph.id.clone(),
        device_id: grant.subject_id.clone(),
        membership_id: grant.id.clone(),
        membership_revision: 1,
        source_host_id: "remote-host".into(),
        source_run_id: "source-run".into(),
        source_attempt_id: "source-attempt".into(),
        source_worker_id: "source-worker".into(),
        request_id: "exact-request".into(),
        binding: "ab".repeat(32),
        expected_definition_digest: Store::swarm_definition_digest(&graph)?,
        expected_policy_revision: rev,
        deadline_epoch: epoch(&store.0, NOW)? + 60,
        reserved_cents: 23,
    };
    assert!(store.start_paired_agent_request(&request, NOW).is_err());
    policy.allow_paired_agent_requests = true;
    assert!(
        store
            .update_swarm_policy(
                &graph.id,
                &policy,
                rev,
                &actor("independent-admin", CollaborationRole::Admin),
                NOW
            )
            .is_err()
    );
    request.expected_policy_revision =
        store.update_swarm_policy(&graph.id, &policy, rev, &owner, NOW)?;
    assert_eq!(
        store.paired_agent_candidates(&grant.subject_id, 1)?,
        vec![graph.id.clone()]
    );
    let changed = PairedAgentRequest {
        membership_revision: 2,
        ..request.clone()
    };
    assert!(store.start_paired_agent_request(&changed, NOW).is_err());
    let changed = PairedAgentRequest {
        expected_definition_digest: "cd".repeat(32),
        ..request.clone()
    };
    assert!(store.start_paired_agent_request(&changed, NOW).is_err());

    let canceled = PairedAgentRequest {
        request_id: "never-started".into(),
        ..request.clone()
    };
    store.cancel_unstarted_paired_agent_request(&canceled, NOW)?;
    store.cancel_unstarted_paired_agent_request(&canceled, NOW)?;
    assert!(store.start_paired_agent_request(&canceled, NOW).is_err());
    assert!(
        store
            .paired_agent_request(&graph.id, &grant.subject_id, &canceled.request_id)?
            .unwrap()
            .run_id
            .is_none()
    );

    let run = store.start_paired_agent_request(&request, NOW)?;
    assert_eq!(store.start_paired_agent_request(&request, NOW)?.id, run.id);
    assert_eq!(
        store
            .paired_agent_request_for_run(&run.id)?
            .unwrap()
            .request,
        request
    );
    assert_eq!(store.swarm_run_definition(&run.id)?.as_ref(), Some(&graph));
    assert_eq!(load(&store.0, &run.id)?.deadline, request.deadline_epoch);
    assert!(
        store
            .cancel_unstarted_paired_agent_request(&request, NOW)
            .is_err()
    );
    let changed = PairedAgentRequest {
        source_worker_id: "changed-worker".into(),
        ..request.clone()
    };
    assert!(store.start_paired_agent_request(&changed, NOW).is_err());
    let canceled = store.control_swarm(&run.id, SwarmControl::Cancel, run.revision, &owner, NOW)?;
    assert_eq!(canceled.spent_cents, 0, "queued cancellation has no spend");
    assert_eq!(store.start_paired_agent_request(&request, NOW)?.id, run.id);

    for key in ["active-cancel", "active-expiry", "completed"] {
        let request = PairedAgentRequest {
            request_id: key.into(),
            ..request.clone()
        };
        let run = store.start_paired_agent_request(&request, NOW)?;
        let attempt = last(&store, &run, "local-step")?;
        let claim = claim_for(&run, &attempt, request.expected_policy_revision, 23);
        store
            .claim_swarm_attempt(&run.id, &claim, NOW)?
            .context("expected live claim")?;
        let running = store.swarm_run(&run.id)?;
        match key {
            "active-cancel" => {
                let canceled = store.control_swarm(
                    &run.id,
                    SwarmControl::Cancel,
                    running.revision,
                    &owner,
                    NOW,
                )?;
                assert_eq!(canceled.status, SwarmRunStatus::Canceled);
                assert_eq!(canceled.spent_cents, 23);
            }
            "active-expiry" => {
                store.refresh_swarm_deadline(&graph.id, "2026-12-29T00:01:01Z")?;
                let failed = store.swarm_run(&run.id)?;
                assert_eq!(failed.status, SwarmRunStatus::Failed);
                assert_eq!(failed.spent_cents, 23);
            }
            _ => {
                let done = store.finish_swarm_attempt(
                    &attempt.id,
                    request.expected_policy_revision,
                    &claim.worker_id,
                    &completed(true, 9),
                    NOW,
                )?;
                assert_eq!(done.status, SwarmRunStatus::Completed);
                assert_eq!(done.spent_cents, 9);
            }
        }
        let terminal = store.swarm_run(&run.id)?;
        assert!(
            store
                .control_swarm(
                    &run.id,
                    SwarmControl::Cancel,
                    terminal.revision,
                    &owner,
                    NOW
                )
                .is_err()
        );
        let replay = store.start_paired_agent_request(&request, NOW)?;
        assert_eq!(replay.id, terminal.id);
        assert_eq!(replay.spent_cents, terminal.spent_cents);
    }
    assert_eq!(store.swarm_runs(&graph.id)?.len(), 4);
    Ok(())
}

#[test]
fn paired_agent_upgrade_preserves_measurement_receipts_and_marks_the_reader() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("legacy.sqlite");
    crate::schema::host_at_version(&path, 55)?;
    let db = Connection::open(&path)?;
    db.pragma_update(None, "foreign_keys", true)?;
    db.execute_batch(
        "INSERT INTO projects(id,name,root,kind) VALUES('project','Fixture','/fixture','directory');
         INSERT INTO workspaces(id,project_id,name,cwd,kind) VALUES('workspace','project','Fixture','/fixture','local');
         INSERT INTO swarms(id,workspace_id,owner_id,title,budget_json,policy_json,created_at,updated_at)
             VALUES('swarm','workspace','local-owner','Fixture','{}','{}','2026-12-29','2026-12-29');
         INSERT INTO swarm_runs(id,swarm_id,status,revision,created_at)
             VALUES('run','swarm','completed',2,'2026-12-29');
         INSERT INTO swarm_attempts(id,run_id,node_id,attempt,status,worker_id)
             VALUES('attempt','run','measure',1,'completed','worker');
         INSERT INTO swarm_measurement_links(attempt_id,worker_id,remote_run_id,stage,kept_bytes)
             VALUES('attempt','worker','remote-kept','kept',101);",
    )?;
    drop(db);
    let store = Store::open(&path)?;
    assert_eq!(
        store.paired_measurement_states("run")?,
        vec![json!({"attemptId":"attempt","stage":"kept","bytes":101})]
    );
    assert!(store.paired_agent_states("run")?.is_empty());
    assert_eq!(
        store
            .paired_measurement_pin("attempt", "worker")?
            .as_deref(),
        Some("remote-kept")
    );
    let version = store
        .0
        .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))?;
    let min_reader = store
        .0
        .query_row("SELECT min_reader FROM host", [], |r| r.get::<_, i64>(0))?;
    let current = crate::schema::SCHEMA_VERSION;
    assert_eq!((version, min_reader), (current, current));
    assert!(
        store
            .0
            .prepare("PRAGMA foreign_key_check")?
            .query([])?
            .next()?
            .is_none()
    );
    assert!(dir.path().join("backups").read_dir()?.any(|entry| {
        entry.is_ok_and(|item| {
            item.file_name()
                .to_string_lossy()
                .starts_with(&format!("before-v55-to-v{current}-"))
        })
    }));
    Ok(())
}

mod hub_measurement {
    use super::*;
    use pilsner_domain::experiment::{
        ExperimentBudget, ExperimentDecision, ExperimentDecisionRecord, ExperimentDefinition,
        ExperimentEvaluator, ExperimentHostTarget, ExperimentMetricDirection, ExperimentRunStatus,
    };

    const WORKER: &str = "swarmworker_hubfixture";
    const AFTER_BIND: &str = "2026-12-29T00:00:01Z";

    fn receipt(c: char) -> String {
        format!("exprun_schedule_{}", c.to_string().repeat(64))
    }

    fn setup(store: &mut Store, graph: &mut SwarmDefinition) -> Result<()> {
        let host = format!("srv_{}", "a".repeat(32));
        let experiment = store.create_experiment(&ExperimentDefinition {
            id: id("exp"),
            workspace_id: graph.workspace_id.clone(),
            owner_id: "operator".into(),
            title: "Fixture Research".into(),
            objective: "Measure bytes".into(),
            hypothesis: "Measure the source".into(),
            baseline_commit: "a".repeat(40),
            target_host_id: Some(host.clone()),
            topology: ExperimentHostTarget::Local,
            allowed_paths: vec!["src".into()],
            allowed_commands: vec!["pilsner:source-bytes".into()],
            provider_allowlist: vec![],
            budget: ExperimentBudget {
                provider_budget_cents: 0,
                ..Default::default()
            },
            evaluator: ExperimentEvaluator {
                command: "pilsner:source-bytes".into(),
                metric_name: "bytes".into(),
                direction: ExperimentMetricDirection::LowerIsBetter,
                target_value: Some("15".into()),
                tolerance: None,
                version: "v1".into(),
                protected_paths: vec![],
            },
            sweep: None,
            created_at: NOW.into(),
            updated_at: NOW.into(),
        })?;
        graph.auto_approve_through = 1;
        graph.nodes = vec![
            SwarmNode {
                kind: SwarmNodeKind::Experiment,
                risk_class: SwarmRiskClass::R2,
                topology: SwarmTopology::Hub,
                experiment_id: Some(experiment.id),
                host_id: Some(host),
                hub_measurement: Some(HubMeasurement {
                    hub_origin: "https://hub.example.invalid".into(),
                    run_id: id("fixture").trim_start_matches("fixture_").parse()?,
                    workspace_id: graph.workspace_id.clone(),
                    worker_id: id("fixture").trim_start_matches("fixture_").parse()?,
                    schedule_id: format!("sch_{}", "b".repeat(32)),
                    trigger: "verified-source-measurement".into(),
                    revision: 1,
                    expires_ms: (epoch(&store.0, NOW)? + 600) * 1000,
                }),
                ..target("hub", &[])
            },
            target("follow-up", &["hub"]),
        ];
        Ok(())
    }

    fn claim(store: &mut Store, graph: &SwarmDefinition) -> Result<SwarmDispatch> {
        store.create_swarm(graph)?;
        assert_eq!(&store.swarm_definition(&graph.id)?, graph);
        assert!(
            store
                .start_swarm(&graph.id, &operator(), "unlisted", 1, NOW)
                .is_err()
        );
        let mut hosts = vec![graph.nodes[0].host_id.clone().unwrap()];
        let policy = store.update_swarm_policy(
            &graph.id,
            &SwarmPolicy {
                host_allowlist: hosts.clone(),
                ..Default::default()
            },
            1,
            &operator(),
            NOW,
        )?;
        let policy = if graph.nodes[0].is_paired_hub_measurement() {
            assert!(
                store
                    .start_swarm(&graph.id, &operator(), "unlisted-source", policy, NOW)
                    .is_err()
            );
            hosts.push(store.server_id()?);
            store.update_swarm_policy(
                &graph.id,
                &SwarmPolicy {
                    host_allowlist: hosts,
                    ..Default::default()
                },
                policy,
                &operator(),
                NOW,
            )?
        } else {
            policy
        };
        let started = store.start_swarm(&graph.id, &operator(), "hub-run", policy, NOW)?;
        let attempt = last(store, &started, "hub")?;
        assert_eq!(attempt.status, "waiting_approval");
        let mut claim = claim_for(&started, &attempt, policy, 0);
        claim.worker_id = WORKER.into();
        assert!(store.claim_swarm_attempt(&started.id, &claim, NOW).is_err());
        let approval = store.swarm_approvals(&started.id)?.remove(0);
        store.decide_swarm_approval_scoped(
            &approval.id,
            policy,
            true,
            &actor("reviewer", CollaborationRole::Admin),
            "review the fixed Hub offer",
            NOW,
        )?;
        claim.expected_run_revision = run(store, &started.id)?.revision;
        let mut stale = claim.clone();
        stale.expected_run_revision -= 1;
        assert!(store.claim_swarm_attempt(&started.id, &stale, NOW).is_err());
        let grant = SwarmDeviceGrant {
            device_id: "device".into(),
            membership_id: "member".into(),
            membership_revision: 1,
        };
        assert!(
            store
                .claim_swarm_attempt_with_device(&started.id, &claim, NOW, Some(&grant))
                .is_err()
        );
        store
            .claim_swarm_attempt(&started.id, &claim, NOW)?
            .context("missing Hub claim")
    }

    fn measure(
        store: &mut Store,
        dispatch: &SwarmDispatch,
        receipt: &str,
        value: &str,
    ) -> Result<()> {
        let (research, attempt) = store.launch_local_experiment(
            dispatch.node.experiment_id.as_deref().unwrap(),
            receipt,
            &id("expattempt"),
            AFTER_BIND,
        )?;
        let research = store
            .claim_experiment_attempt(&research, &attempt.id)?
            .unwrap();
        assert!(store.finish_experiment_attempt(
            &research,
            &attempt.id,
            1,
            Ok((value, &"a".repeat(64), &"b".repeat(40))),
        )?);
        Ok(())
    }

    fn keep(receipt: &str) -> ExperimentDecisionRecord {
        ExperimentDecisionRecord {
            id: id("decision"),
            run_id: receipt.into(),
            decision: ExperimentDecision::Keep,
            reason: "reviewed measurement".into(),
            actor_id: "reviewer".into(),
            idempotency_key: id("receipt"),
            created_at: AFTER_BIND.into(),
        }
    }

    #[test]
    fn paired_hub_recovery_requires_the_reserved_observed_keep() -> Result<()> {
        let (dir, mut store, mut graph) = before()?;
        setup(&mut store, &mut graph)?;
        let node = &mut graph.nodes[0];
        node.hub_measurement.as_mut().unwrap().workspace_id = "destination-space".into();
        node.experiment_id = Some("remote-experiment".into());
        let paired = PairedMeasurement {
            workspace_id: "destination-space".into(),
            registration_id: "destination-registration".into(),
            binding: "ab".repeat(32),
            managed: false,
        };
        node.paired_measurement = Some(paired.clone());
        for invalid in [
            SwarmNode {
                max_attempts: 2,
                ..node.clone()
            },
            SwarmNode {
                paired_measurement: Some(PairedMeasurement {
                    workspace_id: "wrong-workspace".into(),
                    ..paired
                }),
                ..node.clone()
            },
            SwarmNode {
                topology: SwarmTopology::PairedHosts,
                ..node.clone()
            },
        ] {
            let mut invalid_graph = graph.clone();
            invalid_graph.nodes[0] = invalid;
            assert!(invalid_graph.validate().is_err());
        }
        let task = claim(&mut store, &graph)?;
        let attempt = &task.attempt.id;
        let policy = task.policy_revision;
        let exact = receipt('c');
        let wrong = receipt('d');
        assert!(
            store
                .observe_paired_measurement(attempt, WORKER, Some(&exact), "running")
                .is_err()
        );
        store.bind_swarm_hub_measurement(&task, WORKER, &exact, NOW)?;
        assert!(
            store
                .settle_paired_hub_measurement(attempt, policy, WORKER, &exact, 10, NOW)
                .is_err()
        );
        assert!(
            store
                .observe_paired_measurement(attempt, WORKER, Some(&wrong), "review")
                .is_err()
        );
        drop(store);
        let mut store = Store::open(&dir.path().join("host.db"))?;
        store.recover_swarm_workers(AFTER_BIND)?;
        assert_eq!(store.pending_paired_measurements()?.len(), 1);
        assert_eq!(
            store.paired_hub_measurement_reservation(attempt, WORKER)?,
            Some(exact.clone())
        );
        assert_eq!(store.paired_measurement_pin(attempt, WORKER)?, None);
        store.observe_paired_measurement(attempt, WORKER, Some(&exact), "review")?;
        let started = run(&store, &task.attempt.run_id)?;
        assert_eq!(last(&store, &started, "hub")?.status, "running");
        assert!(last(&store, &started, "follow-up").is_err());
        assert!(
            store
                .settle_paired_hub_measurement(attempt, policy, WORKER, &wrong, 10, AFTER_BIND)
                .is_err()
        );
        let mut generic = completed(true, 0);
        generic.metrics.insert("bytes".into(), 10);
        assert!(
            store
                .finish_swarm_attempt(attempt, policy, WORKER, &generic, AFTER_BIND)
                .is_err()
        );
        store.settle_paired_hub_measurement(attempt, policy, WORKER, &exact, 10, AFTER_BIND)?;
        assert_eq!(last(&store, &started, "hub")?.status, "completed");
        assert_eq!(last(&store, &started, "follow-up")?.status, "queued");
        assert_eq!(
            store.paired_measurement_states(&started.id)?,
            [json!({"attemptId":attempt,"stage":"kept","bytes":10})]
        );
        Ok(())
    }

    #[test]
    fn paired_hub_destination_creates_only_the_exact_new_run_and_requires_keep() -> Result<()> {
        use crate::PairedMeasurementClaim;
        use pilsner_domain::collaboration::{CollaborationSubjectKind, WorkspaceMembership};

        let (dir, mut store, mut graph) = before()?;
        setup(&mut store, &mut graph)?;
        let mut definition = store.experiment(graph.nodes[0].experiment_id.as_deref().unwrap())?;
        definition.id = id("exp");
        definition.owner_id = "local-owner".into();
        definition.target_host_id = Some(store.server_id()?);
        let definition = store.create_experiment(&definition)?;
        let mut grant = WorkspaceMembership {
            id: id("membership"),
            workspace_id: definition.workspace_id.clone(),
            subject_id: "device".into(),
            subject_kind: CollaborationSubjectKind::Device,
            role: CollaborationRole::Editor,
            revision: 1,
            created_at: NOW.into(),
            updated_at: NOW.into(),
            expires_at: None,
            revoked: false,
        };
        store.upsert_collaboration_membership(&grant, "local-owner")?;
        let claim = PairedMeasurementClaim {
            workspace_id: grant.workspace_id.clone(),
            experiment_id: definition.id.clone(),
            binding: "ab".repeat(32),
            source_host_id: "other-host".into(),
            run_id: "source-run".into(),
            attempt_id: "source-attempt".into(),
            worker_id: WORKER.into(),
            deadline_at: LATER.into(),
        };
        let exact = receipt('c');
        let collision = receipt('d');
        let (existing, _) =
            store.launch_local_experiment(&definition.id, &collision, &id("expattempt"), NOW)?;
        store.control_experiment(&existing.id, existing.revision, "cancel", NOW)?;
        assert!(
            store
                .claim_paired_hub_measurement(claim.clone(), &definition, &grant, NOW, &collision)
                .is_err()
        );
        assert!(
            store
                .paired_measurement_receipt_for_run(&collision)?
                .is_none()
        );
        let stale_grant = grant.clone();
        grant.revision += 1;
        store.upsert_collaboration_membership(&grant, "local-owner")?;
        assert!(
            store
                .claim_paired_hub_measurement(claim.clone(), &definition, &stale_grant, NOW, &exact)
                .is_err()
        );
        let canceled = PairedMeasurementClaim {
            attempt_id: "canceled".into(),
            ..claim.clone()
        };
        let start = epoch(&store.0, NOW)? * 1000;
        let end = epoch(&store.0, LATER)? * 1000;
        store.cancel_unclaimed_paired_measurement(&canceled, &grant.subject_id, start, end)?;
        assert!(
            store
                .claim_paired_hub_measurement(canceled, &definition, &grant, NOW, &exact)
                .is_err()
        );
        assert!(store.paired_measurement_receipt(&claim)?.is_none());
        let paired =
            store.claim_paired_hub_measurement(claim.clone(), &definition, &grant, NOW, &exact)?;
        assert_eq!(paired.experiment_run_id, exact);
        let research = store.experiment_run(&exact)?;
        assert!(store.finish_experiment_attempt(
            &research,
            &paired.experiment_attempt_id,
            1,
            Ok(("10", &"b".repeat(64), &definition.baseline_commit)),
        )?);
        assert!(
            store
                .kept_paired_measurement_bytes(&paired, &definition)
                .is_err()
        );
        store.decide_experiment(&keep(&exact))?;
        drop(store);
        let mut store = Store::open(&dir.path().join("host.db"))?;
        let read = store.paired_measurement_receipt(&claim)?.unwrap();
        assert_eq!(read.experiment_run_id, exact);
        assert_eq!(store.kept_paired_measurement_bytes(&read, &definition)?, 10);
        assert!(
            store
                .claim_paired_hub_measurement(claim, &definition, &grant, NOW, &receipt('e'))
                .is_err()
        );
        assert_eq!(store.experiment_runs(&definition.id)?.len(), 2);
        Ok(())
    }

    #[test]
    fn hub_offer_requires_approval_and_the_exact_kept_receipt_after_restart() -> Result<()> {
        let (dir, mut store, mut graph) = before()?;
        setup(&mut store, &mut graph)?;
        let dispatch = claim(&mut store, &graph)?;
        let exact = receipt('c');
        let unrelated = receipt('d');
        assert!(
            store
                .finish_swarm_attempt(
                    &dispatch.attempt.id,
                    dispatch.policy_revision,
                    WORKER,
                    &completed(true, 0),
                    NOW,
                )
                .is_err()
        );

        store.bind_swarm_hub_measurement(&dispatch, WORKER, &exact, NOW)?;
        assert!(
            store
                .bind_swarm_hub_measurement(&dispatch, WORKER, &exact, NOW)
                .is_err()
        );
        measure(&mut store, &dispatch, &unrelated, "10")?;
        store.decide_experiment(&keep(&unrelated))?;
        assert!(
            store
                .linked_experiment_result(&dispatch, &unrelated)
                .is_err()
        );
        store.reconcile_swarm_experiment(&unrelated, AFTER_BIND)?;

        measure(&mut store, &dispatch, &exact, "10")?;
        assert!(store.linked_experiment_result(&dispatch, &exact)?.is_none());
        drop(store);
        let mut store = Store::open(&dir.path().join("host.db"))?;
        store.recover_swarm_workers(AFTER_BIND)?;
        let started = run(&store, &dispatch.attempt.run_id)?;
        assert_eq!(last(&store, &started, "hub")?.status, "running");
        assert!(last(&store, &started, "follow-up").is_err());

        store.decide_experiment(&keep(&exact))?;
        store.reconcile_swarm_experiment(&exact, AFTER_BIND)?;
        assert_eq!(last(&store, &started, "hub")?.status, "completed");
        assert_eq!(last(&store, &started, "follow-up")?.status, "queued");
        Ok(())
    }

    #[test]
    fn hub_binding_refuses_reuse_preexisting_receipts_and_missing_receipt_recovery() -> Result<()> {
        let (dir, mut store, mut graph) = before()?;
        setup(&mut store, &mut graph)?;
        let mut duplicate = graph.nodes[0].clone();
        duplicate.id = "duplicate".into();
        graph.nodes.push(duplicate);
        assert!(graph.validate().is_err());
        graph.nodes.pop();
        let first = claim(&mut store, &graph)?;
        let existed = receipt('e');
        measure(&mut store, &first, &existed, "20")?;
        assert!(store.decide_experiment(&keep(&existed)).is_err());
        assert!(
            store
                .bind_swarm_hub_measurement(&first, WORKER, &existed, NOW)
                .is_err()
        );

        let reserved = receipt('a');
        graph.id = id("swarm");
        let same_offer = claim(&mut store, &graph)?;
        store.bind_swarm_hub_measurement(&first, WORKER, &reserved, NOW)?;
        assert!(
            store
                .bind_swarm_hub_measurement(&same_offer, WORKER, &receipt('f'), NOW)
                .is_err()
        );
        graph.id = id("swarm");
        graph.nodes[0].hub_measurement.as_mut().unwrap().run_id =
            id("fixture").trim_start_matches("fixture_").parse()?;
        let same_receipt = claim(&mut store, &graph)?;
        assert!(
            store
                .bind_swarm_hub_measurement(&same_receipt, WORKER, &reserved, NOW)
                .is_err()
        );

        drop(store);
        let mut store = Store::open(&dir.path().join("host.db"))?;
        store.recover_swarm_workers(AFTER_BIND)?;
        for task in [first, same_offer, same_receipt] {
            let run = run(&store, &task.attempt.run_id)?;
            assert_eq!(run.status, SwarmRunStatus::Failed);
            assert_eq!(last(&store, &run, "hub")?.status, "failed");
            assert!(store.retryable_swarm_nodes(&run.id)?.is_empty());
        }
        assert!(store.experiment_run(&reserved).is_err());
        assert_eq!(
            store.experiment_run(&existed)?.status,
            ExperimentRunStatus::Paused
        );
        Ok(())
    }

    #[test]
    fn hub_cancel_stops_the_linked_research_before_swarm_termination() -> Result<()> {
        let (_, mut store, mut graph) = before()?;
        setup(&mut store, &mut graph)?;
        let task = claim(&mut store, &graph)?;
        let exact = receipt('c');
        store.bind_swarm_hub_measurement(&task, WORKER, &exact, NOW)?;
        measure(&mut store, &task, &exact, "10")?;
        assert_eq!(
            store.experiment_run(&exact)?.status,
            ExperimentRunStatus::Paused
        );
        let live = run(&store, &task.attempt.run_id)?;
        store.control_swarm(
            &live.id,
            SwarmControl::Cancel,
            live.revision,
            &operator(),
            AFTER_BIND,
        )?;
        assert_eq!(
            store.experiment_run(&exact)?.status,
            ExperimentRunStatus::Canceled
        );
        assert!(store.decide_experiment(&keep(&exact)).is_err());
        assert_eq!(
            store
                .start_swarm(
                    &graph.id,
                    &operator(),
                    "hub-run",
                    task.policy_revision,
                    AFTER_BIND
                )?
                .id,
            live.id
        );
        assert!(
            store
                .start_swarm(
                    &graph.id,
                    &operator(),
                    "another-run",
                    task.policy_revision,
                    AFTER_BIND
                )
                .unwrap_err()
                .to_string()
                .contains("already used")
        );
        Ok(())
    }
}
