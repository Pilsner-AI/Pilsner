-- Hub SQLite schema 32 for new databases; legacy upgrades remain separate.

CREATE TABLE organizations (
    id TEXT PRIMARY KEY, title TEXT NOT NULL, created_ms INTEGER NOT NULL
) STRICT;

CREATE TABLE organization_keys (
    id TEXT PRIMARY KEY, org TEXT NOT NULL REFERENCES organizations(id),
    verifier BLOB NOT NULL UNIQUE, scopes TEXT NOT NULL, created_ms INTEGER NOT NULL, revoked_ms INTEGER
) STRICT;

CREATE TABLE workers (
    id TEXT PRIMARY KEY, org TEXT NOT NULL REFERENCES organizations(id),
    name TEXT NOT NULL, verifier BLOB NOT NULL UNIQUE, workspaces TEXT NOT NULL,
    created_ms INTEGER NOT NULL, last_seen_ms INTEGER, revoked_ms INTEGER,
    UNIQUE(org, name)
) STRICT;

CREATE TABLE triggers (
    org TEXT NOT NULL REFERENCES organizations(id), name TEXT NOT NULL,
    active_revision INTEGER NOT NULL, enabled INTEGER NOT NULL, webhook_verifier BLOB,
    schedule_interval_ms INTEGER, next_schedule_ms INTEGER, public_id TEXT,
    PRIMARY KEY (org, name)
) STRICT;

CREATE TABLE trigger_revisions (
    org TEXT NOT NULL, name TEXT NOT NULL, version INTEGER NOT NULL, authored TEXT NOT NULL,
    compiled TEXT NOT NULL, created_ms INTEGER NOT NULL,
    PRIMARY KEY (org, name, version), FOREIGN KEY (org, name) REFERENCES triggers(org, name)
) STRICT;

CREATE TABLE receipts (
    id TEXT PRIMARY KEY, org TEXT NOT NULL REFERENCES organizations(id), source TEXT NOT NULL,
    route TEXT NOT NULL, delivery_key TEXT NOT NULL, received_ms INTEGER NOT NULL,
    request TEXT NOT NULL, disposition TEXT,
    UNIQUE(org, source, route, delivery_key)
) STRICT;

CREATE TABLE signed_deliveries (
    org TEXT NOT NULL REFERENCES organizations(id), connection TEXT NOT NULL,
    fingerprint BLOB NOT NULL, receipt TEXT NOT NULL REFERENCES receipts(id),
    PRIMARY KEY(org, connection, fingerprint)
) STRICT;

CREATE TABLE runs (
    id TEXT PRIMARY KEY, org TEXT NOT NULL REFERENCES organizations(id), receipt TEXT NOT NULL REFERENCES receipts(id),
    trigger_name TEXT NOT NULL, trigger_revision INTEGER NOT NULL, workspace TEXT NOT NULL, agent TEXT NOT NULL,
    prompt TEXT NOT NULL, state TEXT NOT NULL, created_ms INTEGER NOT NULL, deadline_ms INTEGER NOT NULL,
    worker TEXT REFERENCES workers(id), lease_verifier BLOB, lease_until_ms INTEGER,
    attempts INTEGER NOT NULL DEFAULT 0, status_changed_ms INTEGER NOT NULL, details TEXT, continue_session INTEGER NOT NULL DEFAULT 0, resume_agent_id TEXT, local_agent_id TEXT, session_available INTEGER NOT NULL DEFAULT 0, run_order INTEGER NOT NULL DEFAULT 0, conversation_key TEXT, experiment_schedule TEXT, swarm_schedule TEXT,
    UNIQUE(receipt, trigger_name),
    FOREIGN KEY (org, trigger_name, trigger_revision) REFERENCES trigger_revisions(org, name, version),
    CHECK (state IN ('queued','leased','running','succeeded','failed','interrupted','timed_out','rejected'))
) STRICT;

CREATE INDEX runs_inactivity ON runs(org, state, deadline_ms);

CREATE INDEX runs_dispatch ON runs(org, workspace, state, lease_until_ms, created_ms);

CREATE INDEX runs_receipt ON runs(receipt);

CREATE INDEX receipts_activity ON receipts(org, received_ms DESC, id);

CREATE INDEX schedules_due ON triggers(next_schedule_ms) WHERE enabled = 1 AND next_schedule_ms IS NOT NULL;

CREATE TABLE audit (
    sequence INTEGER PRIMARY KEY, org TEXT NOT NULL REFERENCES organizations(id), action TEXT NOT NULL,
    subject TEXT NOT NULL, time_ms INTEGER NOT NULL
) STRICT;

CREATE INDEX audit_org ON audit(org, sequence DESC);

CREATE UNIQUE INDEX runs_order ON runs(run_order);

CREATE INDEX runs_trigger_order ON runs(org, trigger_name, trigger_revision, run_order);

CREATE TABLE reply_outbox (
    run_id TEXT PRIMARY KEY REFERENCES runs(id),
    org TEXT NOT NULL REFERENCES organizations(id),
    connection TEXT NOT NULL,
    service TEXT NOT NULL,
    target TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('waiting','ready','sending','sent','failed','uncertain')),
    attempts BIGINT NOT NULL DEFAULT 0,
    due_ms BIGINT NOT NULL,
    generation TEXT
);

CREATE INDEX reply_due ON reply_outbox(org, connection, service, state, due_ms);

CREATE TABLE event_replays (
    original TEXT PRIMARY KEY REFERENCES receipts(id),
    replay TEXT NOT NULL UNIQUE REFERENCES receipts(id)
);

CREATE UNIQUE INDEX triggers_public_id ON triggers(public_id);

CREATE TABLE project_revisions (
    org TEXT NOT NULL,
    project TEXT NOT NULL,
    version BIGINT NOT NULL,
    runtime_name TEXT NOT NULL,
    workflow TEXT NOT NULL,
    environment TEXT NOT NULL,
    daemon TEXT NOT NULL,
    workspace TEXT NOT NULL,
    cwd TEXT NOT NULL,
    provider TEXT NOT NULL,
    PRIMARY KEY(org, project, version),
    UNIQUE(org, runtime_name, version),
    FOREIGN KEY(org, runtime_name, version) REFERENCES trigger_revisions(org, name, version)
);

CREATE TABLE project_worker_presence (
    worker TEXT PRIMARY KEY REFERENCES workers(id),
    last_poll_ms BIGINT NOT NULL
);

CREATE TABLE cli_authorizations (
    id TEXT PRIMARY KEY,
    device_verifier TEXT NOT NULL UNIQUE,
    user_verifier TEXT NOT NULL UNIQUE,
    source_verifier TEXT NOT NULL,
    expires_ms BIGINT NOT NULL,
    next_poll_ms BIGINT NOT NULL,
    interval_s BIGINT NOT NULL,
    state TEXT NOT NULL CHECK(state IN ('pending','approved','denied','disclosed')),
    org TEXT REFERENCES organizations(id),
    authorizer TEXT REFERENCES organization_keys(id),
    scopes TEXT
);

CREATE INDEX cli_authorizations_expiry ON cli_authorizations(expires_ms);

CREATE TABLE cli_delegations (
    child TEXT PRIMARY KEY REFERENCES organization_keys(id),
    parent TEXT NOT NULL REFERENCES organization_keys(id)
);

CREATE INDEX cli_delegations_parent ON cli_delegations(parent);

CREATE TABLE worker_enrollments (
    verifier TEXT PRIMARY KEY NOT NULL,
    issuer TEXT NOT NULL REFERENCES organization_keys(id),
    expires_ms BIGINT NOT NULL
);

CREATE INDEX worker_enrollments_expiry ON worker_enrollments(expires_ms);

CREATE INDEX worker_enrollments_issuer ON worker_enrollments(issuer);

CREATE TABLE worker_grant_revisions (
    worker TEXT PRIMARY KEY REFERENCES workers(id),
    revision BIGINT NOT NULL CHECK(revision > 0)
);

CREATE TABLE run_idle (
    run_id TEXT PRIMARY KEY REFERENCES runs(id) ON DELETE CASCADE,
    timeout_ms BIGINT NOT NULL CHECK (timeout_ms BETWEEN 1 AND 86400000),
    idle_until_ms BIGINT,
    last_sequence BIGINT CHECK (last_sequence >= 0)
);

CREATE INDEX run_idle_due ON run_idle(idle_until_ms)
    WHERE idle_until_ms IS NOT NULL;

CREATE TABLE project_workflows (
    org TEXT NOT NULL,
    project TEXT NOT NULL,
    version BIGINT NOT NULL,
    workflow TEXT NOT NULL,
    environment TEXT NOT NULL,
    daemon TEXT NOT NULL,
    workspace TEXT NOT NULL,
    cwd TEXT NOT NULL,
    provider TEXT NOT NULL,
    compiled TEXT NOT NULL,
    PRIMARY KEY(org,project,version,workflow),
    FOREIGN KEY(org,project,version) REFERENCES project_revisions(org,project,version)
);

CREATE TABLE project_run_workflows (
    run_id TEXT PRIMARY KEY REFERENCES runs(id) ON DELETE CASCADE,
    org TEXT NOT NULL,
    project TEXT NOT NULL,
    version BIGINT NOT NULL,
    workflow TEXT NOT NULL,
    FOREIGN KEY(org,project,version,workflow)
        REFERENCES project_workflows(org,project,version,workflow)
);

CREATE TABLE project_workflow_routing (
    org TEXT NOT NULL,
    project TEXT NOT NULL,
    version BIGINT NOT NULL,
    workflow TEXT NOT NULL,
    compiled TEXT NOT NULL,
    PRIMARY KEY(org,project,version,workflow),
    FOREIGN KEY(org,project,version,workflow)
        REFERENCES project_workflows(org,project,version,workflow)
);

CREATE TABLE project_run_routing (
    run_id TEXT PRIMARY KEY REFERENCES project_run_workflows(run_id) ON DELETE CASCADE,
    environment TEXT NOT NULL,
    agent TEXT NOT NULL
);

CREATE TABLE project_sequences (
    org TEXT NOT NULL, project TEXT NOT NULL, version BIGINT NOT NULL, workflow TEXT NOT NULL,
    compiled TEXT NOT NULL,
    PRIMARY KEY(org,project,version,workflow),
    FOREIGN KEY(org,project,version,workflow)
        REFERENCES project_workflows(org,project,version,workflow) ON DELETE CASCADE
);

CREATE TABLE project_run_sequences (
    run_id TEXT PRIMARY KEY REFERENCES project_run_workflows(run_id) ON DELETE CASCADE,
    step_count BIGINT NOT NULL CHECK(step_count BETWEEN 1 AND 16),
    position BIGINT NOT NULL CHECK(position >= 0 AND position < step_count),
    deadline_ms BIGINT NOT NULL
, prompt_bytes BIGINT NOT NULL DEFAULT 0
    CHECK(prompt_bytes BETWEEN 0 AND 524288), resolved_inputs TEXT, value_sources TEXT, final_values TEXT);

CREATE TABLE project_run_steps (
    job_id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES project_run_sequences(run_id) ON DELETE CASCADE,
    position BIGINT NOT NULL CHECK(position BETWEEN 0 AND 15),
    step_name TEXT NOT NULL,
    worker TEXT NOT NULL REFERENCES workers(id),
    workspace TEXT NOT NULL,
    binding TEXT NOT NULL,
    spec TEXT NOT NULL,
    state TEXT NOT NULL CHECK(state IN ('waiting','active','succeeded','failed','timed_out','interrupted','skipped')),
    completion TEXT, output_schema TEXT, output_json TEXT, deferred_prompt TEXT, condition_source TEXT, execution_verifier BYTEA, execution_deadline_ms BIGINT, capability_session_id TEXT, capability_scope TEXT CHECK(capability_scope IN ('execution','session')),
    UNIQUE(run_id,position),
    UNIQUE(run_id,step_name)
);

CREATE INDEX project_open_step_grants ON project_run_steps(worker,workspace,run_id)
    WHERE state IN ('active','waiting');

CREATE UNIQUE INDEX project_active_step ON project_run_steps(run_id)
    WHERE state='active';

CREATE TABLE project_step_candidates (
    job_id TEXT NOT NULL REFERENCES project_run_steps(job_id) ON DELETE CASCADE,
    environment TEXT NOT NULL,
    worker TEXT NOT NULL REFERENCES workers(id),
    workspace TEXT NOT NULL,
    PRIMARY KEY(job_id, environment)
);

CREATE INDEX project_step_candidates_by_worker ON project_step_candidates(worker,workspace,job_id);

CREATE UNIQUE INDEX project_step_capability_sessions ON project_run_steps(capability_session_id)
    WHERE capability_session_id IS NOT NULL;

CREATE TABLE execution_attachments (
    id TEXT PRIMARY KEY,
    receipt TEXT NOT NULL REFERENCES receipts(id) ON DELETE CASCADE,
    source_id TEXT NOT NULL,
    provider TEXT NOT NULL CHECK(provider IN ('discord','slack')),
    connection TEXT NOT NULL,
    filename TEXT NOT NULL,
    content_type TEXT,
    byte_size BIGINT CHECK(byte_size BETWEEN 0 AND 8388608),
    locator TEXT NOT NULL,
    UNIQUE(receipt,provider,source_id)
);

CREATE INDEX runs_conversation ON runs(org,trigger_name,trigger_revision,conversation_key,run_order);

CREATE TABLE trigger_outputs (
    run_id TEXT PRIMARY KEY REFERENCES runs(id),
    connection TEXT NOT NULL,
    service TEXT,
    target TEXT,
    maximum BIGINT CHECK (maximum >= 0),
    required BOOLEAN NOT NULL,
    capability_root TEXT REFERENCES runs(id),
    finished BOOLEAN NOT NULL DEFAULT FALSE,
    CHECK ((service IS NULL) = (target IS NULL))
);

CREATE TABLE trigger_replies (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES trigger_outputs(run_id),
    request_id TEXT NOT NULL,
    body TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('ready','sending','sent','failed','uncertain')),
    attempts BIGINT NOT NULL DEFAULT 0,
    due_ms BIGINT NOT NULL,
    generation TEXT,
    UNIQUE(run_id, request_id)
);

CREATE INDEX trigger_replies_due ON trigger_replies(state, due_ms);

CREATE TABLE trigger_steers (
    run_id TEXT PRIMARY KEY REFERENCES runs(id),
    parent TEXT NOT NULL REFERENCES runs(id)
);

CREATE INDEX trigger_steers_parent ON trigger_steers(parent);

CREATE TABLE trigger_implicit_replies (
    run_id TEXT PRIMARY KEY REFERENCES trigger_outputs(run_id)
);

CREATE TABLE trigger_session_targets (
    run_id TEXT PRIMARY KEY REFERENCES runs(id),
    server_id TEXT NOT NULL
);

CREATE TABLE trigger_chat_posts (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES trigger_outputs(run_id),
    request_id TEXT NOT NULL,
    connection TEXT NOT NULL,
    service TEXT NOT NULL CHECK (service IN ('slack','discord')),
    channel TEXT NOT NULL,
    context TEXT NOT NULL,
    body TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('ready','sending','sent','failed','uncertain')),
    attempts BIGINT NOT NULL DEFAULT 0,
    due_ms BIGINT NOT NULL,
    generation TEXT,
    UNIQUE(run_id, request_id)
);

CREATE INDEX trigger_chat_posts_due ON trigger_chat_posts(service, connection, state, due_ms, id);

CREATE TABLE hub_collaboration_memberships (
    id TEXT PRIMARY KEY,
    org TEXT NOT NULL,
    workspace TEXT NOT NULL,
    subject_id TEXT NOT NULL,
    subject_kind TEXT NOT NULL CHECK(subject_kind IN ('person','agent','device')),
    role TEXT NOT NULL CHECK(role IN ('viewer','participant','editor','admin','agent')),
    revision INTEGER NOT NULL CHECK(revision > 0),
    created_ms INTEGER NOT NULL,
    updated_ms INTEGER NOT NULL,
    expires_ms INTEGER,
    revoked_ms INTEGER,
    UNIQUE(org, workspace, subject_id)
) STRICT;

CREATE TABLE hub_collaboration_invites (
    id TEXT PRIMARY KEY,
    org TEXT NOT NULL,
    workspace TEXT NOT NULL,
    invited_by TEXT NOT NULL,
    role TEXT NOT NULL CHECK(role IN ('viewer','participant','editor','admin','agent')),
    token_digest BLOB NOT NULL UNIQUE,
    revision INTEGER NOT NULL CHECK(revision > 0),
    created_ms INTEGER NOT NULL,
    expires_ms INTEGER NOT NULL,
    accepted_ms INTEGER,
    revoked_ms INTEGER
) STRICT;

CREATE TABLE hub_collaboration_audit (
    id TEXT PRIMARY KEY,
    org TEXT NOT NULL,
    workspace TEXT NOT NULL,
    actor_id TEXT NOT NULL,
    action TEXT NOT NULL,
    revision INTEGER NOT NULL CHECK(revision > 0),
    at_ms INTEGER NOT NULL,
    subject_id TEXT
) STRICT;

CREATE INDEX hub_collaboration_memberships_scope ON hub_collaboration_memberships(org, workspace, revoked_ms, subject_id);

CREATE INDEX hub_collaboration_invites_scope ON hub_collaboration_invites(org, workspace, revoked_ms, expires_ms);

CREATE INDEX hub_collaboration_audit_scope ON hub_collaboration_audit(org, workspace, revision);

CREATE INDEX hub_swarm_schedule_jobs ON runs(org,worker,trigger_name,trigger_revision,swarm_schedule,run_order)
    WHERE swarm_schedule IS NOT NULL;

CREATE TABLE workflow_outcomes (
    run_id TEXT PRIMARY KEY REFERENCES runs(id),
    local_run_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('research','swarm')),
    expires_ms BIGINT NOT NULL,
    outcome TEXT CHECK (outcome IN ('completed','discarded','failed','canceled')),
    reported_ms BIGINT,
    delivery_id TEXT NOT NULL UNIQUE,
    delivery_state TEXT CHECK (delivery_state IN ('ready','sending','sent','failed','uncertain')),
    due_ms BIGINT,
    generation TEXT,
    attempts BIGINT NOT NULL DEFAULT 0
);

CREATE INDEX workflow_outcome_delivery ON workflow_outcomes(delivery_state,due_ms,run_id);

CREATE TABLE workflow_notices (
    run_id TEXT NOT NULL REFERENCES workflow_outcomes(run_id),
    kind TEXT NOT NULL CHECK (kind IN ('review_needed','budget_exhausted','evaluator_blocked')),
    delivery_id TEXT NOT NULL UNIQUE,
    state TEXT NOT NULL CHECK (state IN ('ready','sending','sent','failed','uncertain')),
    due_ms BIGINT NOT NULL,
    generation TEXT,
    attempts BIGINT NOT NULL DEFAULT 0,
    PRIMARY KEY(run_id,kind)
);

CREATE INDEX workflow_notice_delivery ON workflow_notices(state,due_ms,run_id,kind);

PRAGMA user_version=32;
