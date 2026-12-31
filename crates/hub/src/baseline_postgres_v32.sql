-- Hub PostgreSQL schema 32 for new databases; legacy upgrades remain separate.


CREATE TABLE audit (
    sequence bigint NOT NULL,
    org text NOT NULL,
    action text NOT NULL,
    subject text NOT NULL,
    time_ms bigint NOT NULL
);

ALTER TABLE audit ALTER COLUMN sequence ADD GENERATED ALWAYS AS IDENTITY (
    SEQUENCE NAME audit_sequence_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1
);

CREATE TABLE cli_authorizations (
    id text NOT NULL,
    device_verifier text NOT NULL,
    user_verifier text NOT NULL,
    source_verifier text NOT NULL,
    expires_ms bigint NOT NULL,
    next_poll_ms bigint NOT NULL,
    interval_s bigint NOT NULL,
    state text NOT NULL,
    org text,
    authorizer text,
    scopes text,
    CONSTRAINT cli_authorizations_state_check CHECK ((state = ANY (ARRAY['pending'::text, 'approved'::text, 'denied'::text, 'disclosed'::text])))
);

CREATE TABLE cli_delegations (
    child text NOT NULL,
    parent text NOT NULL
);

CREATE TABLE event_replays (
    original text NOT NULL,
    replay text NOT NULL
);

CREATE TABLE execution_attachments (
    id text NOT NULL,
    receipt text NOT NULL,
    source_id text NOT NULL,
    provider text NOT NULL,
    connection text NOT NULL,
    filename text NOT NULL,
    content_type text,
    byte_size bigint,
    locator text NOT NULL,
    CONSTRAINT execution_attachments_byte_size_check CHECK (((byte_size >= 0) AND (byte_size <= 8388608))),
    CONSTRAINT execution_attachments_provider_check CHECK ((provider = ANY (ARRAY['discord'::text, 'slack'::text])))
);

CREATE TABLE hub_collaboration_audit (
    id text NOT NULL,
    org text NOT NULL,
    workspace text NOT NULL,
    actor_id text NOT NULL,
    action text NOT NULL,
    revision bigint NOT NULL,
    at_ms bigint NOT NULL,
    subject_id text,
    CONSTRAINT hub_collaboration_audit_revision_check CHECK ((revision > 0))
);

CREATE TABLE hub_collaboration_invites (
    id text NOT NULL,
    org text NOT NULL,
    workspace text NOT NULL,
    invited_by text NOT NULL,
    role text NOT NULL,
    token_digest bytea NOT NULL,
    revision bigint NOT NULL,
    created_ms bigint NOT NULL,
    expires_ms bigint NOT NULL,
    accepted_ms bigint,
    revoked_ms bigint,
    CONSTRAINT hub_collaboration_invites_revision_check CHECK ((revision > 0)),
    CONSTRAINT hub_collaboration_invites_role_check CHECK ((role = ANY (ARRAY['viewer'::text, 'participant'::text, 'editor'::text, 'admin'::text, 'agent'::text])))
);

CREATE TABLE hub_collaboration_memberships (
    id text NOT NULL,
    org text NOT NULL,
    workspace text NOT NULL,
    subject_id text NOT NULL,
    subject_kind text NOT NULL,
    role text NOT NULL,
    revision bigint NOT NULL,
    created_ms bigint NOT NULL,
    updated_ms bigint NOT NULL,
    expires_ms bigint,
    revoked_ms bigint,
    CONSTRAINT hub_collaboration_memberships_revision_check CHECK ((revision > 0)),
    CONSTRAINT hub_collaboration_memberships_role_check CHECK ((role = ANY (ARRAY['viewer'::text, 'participant'::text, 'editor'::text, 'admin'::text, 'agent'::text]))),
    CONSTRAINT hub_collaboration_memberships_subject_kind_check CHECK ((subject_kind = ANY (ARRAY['person'::text, 'agent'::text, 'device'::text])))
);

CREATE TABLE organization_keys (
    id text NOT NULL,
    org text NOT NULL,
    verifier bytea NOT NULL,
    scopes text NOT NULL,
    created_ms bigint NOT NULL,
    revoked_ms bigint
);

CREATE TABLE organizations (
    id text NOT NULL,
    title text NOT NULL,
    created_ms bigint NOT NULL
);

CREATE TABLE project_revisions (
    org text NOT NULL,
    project text NOT NULL,
    version bigint NOT NULL,
    runtime_name text NOT NULL,
    workflow text NOT NULL,
    environment text NOT NULL,
    daemon text NOT NULL,
    workspace text NOT NULL,
    cwd text NOT NULL,
    provider text NOT NULL
);

CREATE TABLE project_run_routing (
    run_id text NOT NULL,
    environment text NOT NULL,
    agent text NOT NULL
);

CREATE TABLE project_run_sequences (
    run_id text NOT NULL,
    step_count bigint NOT NULL,
    "position" bigint NOT NULL,
    deadline_ms bigint NOT NULL,
    prompt_bytes bigint DEFAULT 0 NOT NULL,
    resolved_inputs text,
    value_sources text,
    final_values text,
    CONSTRAINT project_run_sequences_check CHECK ((("position" >= 0) AND ("position" < step_count))),
    CONSTRAINT project_run_sequences_prompt_bytes_check CHECK (((prompt_bytes >= 0) AND (prompt_bytes <= 524288))),
    CONSTRAINT project_run_sequences_step_count_check CHECK (((step_count >= 1) AND (step_count <= 16)))
);

CREATE TABLE project_run_steps (
    job_id text NOT NULL,
    run_id text NOT NULL,
    "position" bigint NOT NULL,
    step_name text NOT NULL,
    worker text NOT NULL,
    workspace text NOT NULL,
    binding text NOT NULL,
    spec text NOT NULL,
    state text NOT NULL,
    completion text,
    output_schema text,
    output_json text,
    deferred_prompt text,
    condition_source text,
    execution_verifier bytea,
    execution_deadline_ms bigint,
    capability_session_id text,
    capability_scope text,
    CONSTRAINT project_run_steps_capability_scope_check CHECK ((capability_scope = ANY (ARRAY['execution'::text, 'session'::text]))),
    CONSTRAINT project_run_steps_position_check CHECK ((("position" >= 0) AND ("position" <= 15))),
    CONSTRAINT project_run_steps_state_check CHECK ((state = ANY (ARRAY['waiting'::text, 'active'::text, 'succeeded'::text, 'failed'::text, 'timed_out'::text, 'interrupted'::text, 'skipped'::text])))
);

CREATE TABLE project_run_workflows (
    run_id text NOT NULL,
    org text NOT NULL,
    project text NOT NULL,
    version bigint NOT NULL,
    workflow text NOT NULL
);

CREATE TABLE project_sequences (
    org text NOT NULL,
    project text NOT NULL,
    version bigint NOT NULL,
    workflow text NOT NULL,
    compiled text NOT NULL
);

CREATE TABLE project_step_candidates (
    job_id text NOT NULL,
    environment text NOT NULL,
    worker text NOT NULL,
    workspace text NOT NULL
);

CREATE TABLE project_worker_presence (
    worker text NOT NULL,
    last_poll_ms bigint NOT NULL
);

CREATE TABLE project_workflow_routing (
    org text NOT NULL,
    project text NOT NULL,
    version bigint NOT NULL,
    workflow text NOT NULL,
    compiled text NOT NULL
);

CREATE TABLE project_workflows (
    org text NOT NULL,
    project text NOT NULL,
    version bigint NOT NULL,
    workflow text NOT NULL,
    environment text NOT NULL,
    daemon text NOT NULL,
    workspace text NOT NULL,
    cwd text NOT NULL,
    provider text NOT NULL,
    compiled text NOT NULL
);

CREATE TABLE receipts (
    id text NOT NULL,
    org text NOT NULL,
    source text NOT NULL,
    route text NOT NULL,
    delivery_key text NOT NULL,
    received_ms bigint NOT NULL,
    request text NOT NULL,
    disposition text
);

CREATE TABLE reply_outbox (
    run_id text NOT NULL,
    org text NOT NULL,
    connection text NOT NULL,
    service text NOT NULL,
    target text NOT NULL,
    state text NOT NULL,
    attempts bigint DEFAULT 0 NOT NULL,
    due_ms bigint NOT NULL,
    generation text,
    CONSTRAINT reply_outbox_state_check CHECK ((state = ANY (ARRAY['waiting'::text, 'ready'::text, 'sending'::text, 'sent'::text, 'failed'::text, 'uncertain'::text])))
);

CREATE TABLE run_idle (
    run_id text NOT NULL,
    timeout_ms bigint NOT NULL,
    idle_until_ms bigint,
    last_sequence bigint,
    CONSTRAINT run_idle_last_sequence_check CHECK ((last_sequence >= 0)),
    CONSTRAINT run_idle_timeout_ms_check CHECK (((timeout_ms >= 1) AND (timeout_ms <= 86400000)))
);

CREATE TABLE runs (
    id text NOT NULL,
    org text NOT NULL,
    receipt text NOT NULL,
    trigger_name text NOT NULL,
    trigger_revision bigint NOT NULL,
    workspace text NOT NULL,
    agent text NOT NULL,
    prompt text NOT NULL,
    state text NOT NULL,
    created_ms bigint NOT NULL,
    deadline_ms bigint NOT NULL,
    worker text,
    lease_verifier bytea,
    lease_until_ms bigint,
    attempts bigint DEFAULT 0 NOT NULL,
    status_changed_ms bigint NOT NULL,
    details text,
    continue_session boolean DEFAULT false NOT NULL,
    resume_agent_id text,
    local_agent_id text,
    session_available boolean DEFAULT false NOT NULL,
    run_order bigint NOT NULL,
    conversation_key text,
    experiment_schedule text,
    swarm_schedule text,
    CONSTRAINT runs_state_check CHECK ((state = ANY (ARRAY['queued'::text, 'leased'::text, 'running'::text, 'succeeded'::text, 'failed'::text, 'interrupted'::text, 'timed_out'::text, 'rejected'::text])))
);

CREATE TABLE signed_deliveries (
    org text NOT NULL,
    connection text NOT NULL,
    fingerprint bytea NOT NULL,
    receipt text NOT NULL
);

CREATE TABLE trigger_chat_posts (
    id text NOT NULL,
    run_id text NOT NULL,
    request_id text NOT NULL,
    connection text NOT NULL,
    service text NOT NULL,
    channel text NOT NULL,
    context text NOT NULL,
    body text NOT NULL,
    state text NOT NULL,
    attempts bigint DEFAULT 0 NOT NULL,
    due_ms bigint NOT NULL,
    generation text,
    CONSTRAINT trigger_chat_posts_service_check CHECK ((service = ANY (ARRAY['slack'::text, 'discord'::text]))),
    CONSTRAINT trigger_chat_posts_state_check CHECK ((state = ANY (ARRAY['ready'::text, 'sending'::text, 'sent'::text, 'failed'::text, 'uncertain'::text])))
);

CREATE TABLE trigger_implicit_replies (
    run_id text NOT NULL
);

CREATE TABLE trigger_outputs (
    run_id text NOT NULL,
    connection text NOT NULL,
    service text,
    target text,
    maximum bigint,
    required boolean NOT NULL,
    capability_root text,
    finished boolean DEFAULT false NOT NULL,
    CONSTRAINT trigger_outputs_check CHECK (((service IS NULL) = (target IS NULL))),
    CONSTRAINT trigger_outputs_maximum_check CHECK ((maximum >= 0))
);

CREATE TABLE trigger_replies (
    id text NOT NULL,
    run_id text NOT NULL,
    request_id text NOT NULL,
    body text NOT NULL,
    state text NOT NULL,
    attempts bigint DEFAULT 0 NOT NULL,
    due_ms bigint NOT NULL,
    generation text,
    CONSTRAINT trigger_replies_state_check CHECK ((state = ANY (ARRAY['ready'::text, 'sending'::text, 'sent'::text, 'failed'::text, 'uncertain'::text])))
);

CREATE TABLE trigger_revisions (
    org text NOT NULL,
    name text NOT NULL,
    version bigint NOT NULL,
    authored text NOT NULL,
    compiled text NOT NULL,
    created_ms bigint NOT NULL
);

CREATE TABLE trigger_session_targets (
    run_id text NOT NULL,
    server_id text NOT NULL
);

CREATE TABLE trigger_steers (
    run_id text NOT NULL,
    parent text NOT NULL
);

CREATE TABLE triggers (
    org text NOT NULL,
    name text NOT NULL,
    active_revision bigint NOT NULL,
    enabled boolean NOT NULL,
    webhook_verifier bytea,
    schedule_interval_ms bigint,
    next_schedule_ms bigint,
    public_id text NOT NULL
);

CREATE TABLE worker_enrollments (
    verifier text NOT NULL,
    issuer text NOT NULL,
    expires_ms bigint NOT NULL
);

CREATE TABLE worker_grant_revisions (
    worker text NOT NULL,
    revision bigint NOT NULL,
    CONSTRAINT worker_grant_revisions_revision_check CHECK ((revision > 0))
);

CREATE TABLE workers (
    id text NOT NULL,
    org text NOT NULL,
    name text NOT NULL,
    verifier bytea NOT NULL,
    workspaces text NOT NULL,
    created_ms bigint NOT NULL,
    last_seen_ms bigint,
    revoked_ms bigint
);

CREATE TABLE workflow_notices (
    run_id text NOT NULL,
    kind text NOT NULL,
    delivery_id text NOT NULL,
    state text NOT NULL,
    due_ms bigint NOT NULL,
    generation text,
    attempts bigint DEFAULT 0 NOT NULL,
    CONSTRAINT workflow_notices_kind_check CHECK ((kind = ANY (ARRAY['review_needed'::text, 'budget_exhausted'::text, 'evaluator_blocked'::text]))),
    CONSTRAINT workflow_notices_state_check CHECK ((state = ANY (ARRAY['ready'::text, 'sending'::text, 'sent'::text, 'failed'::text, 'uncertain'::text])))
);

CREATE TABLE workflow_outcomes (
    run_id text NOT NULL,
    local_run_id text NOT NULL,
    kind text NOT NULL,
    expires_ms bigint NOT NULL,
    outcome text,
    reported_ms bigint,
    delivery_id text NOT NULL,
    delivery_state text,
    due_ms bigint,
    generation text,
    attempts bigint DEFAULT 0 NOT NULL,
    CONSTRAINT workflow_outcomes_delivery_state_check CHECK ((delivery_state = ANY (ARRAY['ready'::text, 'sending'::text, 'sent'::text, 'failed'::text, 'uncertain'::text]))),
    CONSTRAINT workflow_outcomes_kind_check CHECK ((kind = ANY (ARRAY['research'::text, 'swarm'::text]))),
    CONSTRAINT workflow_outcomes_outcome_check CHECK ((outcome = ANY (ARRAY['completed'::text, 'discarded'::text, 'failed'::text, 'canceled'::text])))
);

ALTER TABLE ONLY audit
    ADD CONSTRAINT audit_pkey PRIMARY KEY (sequence);

ALTER TABLE ONLY cli_authorizations
    ADD CONSTRAINT cli_authorizations_device_verifier_key UNIQUE (device_verifier);

ALTER TABLE ONLY cli_authorizations
    ADD CONSTRAINT cli_authorizations_pkey PRIMARY KEY (id);

ALTER TABLE ONLY cli_authorizations
    ADD CONSTRAINT cli_authorizations_user_verifier_key UNIQUE (user_verifier);

ALTER TABLE ONLY cli_delegations
    ADD CONSTRAINT cli_delegations_pkey PRIMARY KEY (child);

ALTER TABLE ONLY event_replays
    ADD CONSTRAINT event_replays_pkey PRIMARY KEY (original);

ALTER TABLE ONLY event_replays
    ADD CONSTRAINT event_replays_replay_key UNIQUE (replay);

ALTER TABLE ONLY execution_attachments
    ADD CONSTRAINT execution_attachments_pkey PRIMARY KEY (id);

ALTER TABLE ONLY execution_attachments
    ADD CONSTRAINT execution_attachments_receipt_provider_source_id_key UNIQUE (receipt, provider, source_id);

ALTER TABLE ONLY hub_collaboration_audit
    ADD CONSTRAINT hub_collaboration_audit_pkey PRIMARY KEY (id);

ALTER TABLE ONLY hub_collaboration_invites
    ADD CONSTRAINT hub_collaboration_invites_pkey PRIMARY KEY (id);

ALTER TABLE ONLY hub_collaboration_invites
    ADD CONSTRAINT hub_collaboration_invites_token_digest_key UNIQUE (token_digest);

ALTER TABLE ONLY hub_collaboration_memberships
    ADD CONSTRAINT hub_collaboration_memberships_org_workspace_subject_id_key UNIQUE (org, workspace, subject_id);

ALTER TABLE ONLY hub_collaboration_memberships
    ADD CONSTRAINT hub_collaboration_memberships_pkey PRIMARY KEY (id);

ALTER TABLE ONLY organization_keys
    ADD CONSTRAINT organization_keys_pkey PRIMARY KEY (id);

ALTER TABLE ONLY organization_keys
    ADD CONSTRAINT organization_keys_verifier_key UNIQUE (verifier);

ALTER TABLE ONLY organizations
    ADD CONSTRAINT organizations_pkey PRIMARY KEY (id);

ALTER TABLE ONLY project_revisions
    ADD CONSTRAINT project_revisions_org_runtime_name_version_key UNIQUE (org, runtime_name, version);

ALTER TABLE ONLY project_revisions
    ADD CONSTRAINT project_revisions_pkey PRIMARY KEY (org, project, version);

ALTER TABLE ONLY project_run_routing
    ADD CONSTRAINT project_run_routing_pkey PRIMARY KEY (run_id);

ALTER TABLE ONLY project_run_sequences
    ADD CONSTRAINT project_run_sequences_pkey PRIMARY KEY (run_id);

ALTER TABLE ONLY project_run_steps
    ADD CONSTRAINT project_run_steps_pkey PRIMARY KEY (job_id);

ALTER TABLE ONLY project_run_steps
    ADD CONSTRAINT project_run_steps_run_id_position_key UNIQUE (run_id, "position");

ALTER TABLE ONLY project_run_steps
    ADD CONSTRAINT project_run_steps_run_id_step_name_key UNIQUE (run_id, step_name);

ALTER TABLE ONLY project_run_workflows
    ADD CONSTRAINT project_run_workflows_pkey PRIMARY KEY (run_id);

ALTER TABLE ONLY project_sequences
    ADD CONSTRAINT project_sequences_pkey PRIMARY KEY (org, project, version, workflow);

ALTER TABLE ONLY project_step_candidates
    ADD CONSTRAINT project_step_candidates_pkey PRIMARY KEY (job_id, environment);

ALTER TABLE ONLY project_worker_presence
    ADD CONSTRAINT project_worker_presence_pkey PRIMARY KEY (worker);

ALTER TABLE ONLY project_workflow_routing
    ADD CONSTRAINT project_workflow_routing_pkey PRIMARY KEY (org, project, version, workflow);

ALTER TABLE ONLY project_workflows
    ADD CONSTRAINT project_workflows_pkey PRIMARY KEY (org, project, version, workflow);

ALTER TABLE ONLY receipts
    ADD CONSTRAINT receipts_org_source_route_delivery_key_key UNIQUE (org, source, route, delivery_key);

ALTER TABLE ONLY receipts
    ADD CONSTRAINT receipts_pkey PRIMARY KEY (id);

ALTER TABLE ONLY reply_outbox
    ADD CONSTRAINT reply_outbox_pkey PRIMARY KEY (run_id);

ALTER TABLE ONLY run_idle
    ADD CONSTRAINT run_idle_pkey PRIMARY KEY (run_id);

ALTER TABLE ONLY runs
    ADD CONSTRAINT runs_pkey PRIMARY KEY (id);

ALTER TABLE ONLY runs
    ADD CONSTRAINT runs_receipt_trigger_name_key UNIQUE (receipt, trigger_name);

ALTER TABLE ONLY runs
    ADD CONSTRAINT runs_run_order_key UNIQUE (run_order);

ALTER TABLE ONLY signed_deliveries
    ADD CONSTRAINT signed_deliveries_pkey PRIMARY KEY (org, connection, fingerprint);

ALTER TABLE ONLY trigger_chat_posts
    ADD CONSTRAINT trigger_chat_posts_pkey PRIMARY KEY (id);

ALTER TABLE ONLY trigger_chat_posts
    ADD CONSTRAINT trigger_chat_posts_run_id_request_id_key UNIQUE (run_id, request_id);

ALTER TABLE ONLY trigger_implicit_replies
    ADD CONSTRAINT trigger_implicit_replies_pkey PRIMARY KEY (run_id);

ALTER TABLE ONLY trigger_outputs
    ADD CONSTRAINT trigger_outputs_pkey PRIMARY KEY (run_id);

ALTER TABLE ONLY trigger_replies
    ADD CONSTRAINT trigger_replies_pkey PRIMARY KEY (id);

ALTER TABLE ONLY trigger_replies
    ADD CONSTRAINT trigger_replies_run_id_request_id_key UNIQUE (run_id, request_id);

ALTER TABLE ONLY trigger_revisions
    ADD CONSTRAINT trigger_revisions_pkey PRIMARY KEY (org, name, version);

ALTER TABLE ONLY trigger_session_targets
    ADD CONSTRAINT trigger_session_targets_pkey PRIMARY KEY (run_id);

ALTER TABLE ONLY trigger_steers
    ADD CONSTRAINT trigger_steers_pkey PRIMARY KEY (run_id);

ALTER TABLE ONLY triggers
    ADD CONSTRAINT triggers_pkey PRIMARY KEY (org, name);

ALTER TABLE ONLY worker_enrollments
    ADD CONSTRAINT worker_enrollments_pkey PRIMARY KEY (verifier);

ALTER TABLE ONLY worker_grant_revisions
    ADD CONSTRAINT worker_grant_revisions_pkey PRIMARY KEY (worker);

ALTER TABLE ONLY workers
    ADD CONSTRAINT workers_org_name_key UNIQUE (org, name);

ALTER TABLE ONLY workers
    ADD CONSTRAINT workers_pkey PRIMARY KEY (id);

ALTER TABLE ONLY workers
    ADD CONSTRAINT workers_verifier_key UNIQUE (verifier);

ALTER TABLE ONLY workflow_notices
    ADD CONSTRAINT workflow_notices_delivery_id_key UNIQUE (delivery_id);

ALTER TABLE ONLY workflow_notices
    ADD CONSTRAINT workflow_notices_pkey PRIMARY KEY (run_id, kind);

ALTER TABLE ONLY workflow_outcomes
    ADD CONSTRAINT workflow_outcomes_delivery_id_key UNIQUE (delivery_id);

ALTER TABLE ONLY workflow_outcomes
    ADD CONSTRAINT workflow_outcomes_pkey PRIMARY KEY (run_id);

CREATE INDEX audit_org ON audit USING btree (org, sequence DESC);

CREATE INDEX cli_authorizations_expiry ON cli_authorizations USING btree (expires_ms);

CREATE INDEX cli_delegations_parent ON cli_delegations USING btree (parent);

CREATE INDEX hub_collaboration_audit_scope ON hub_collaboration_audit USING btree (org, workspace, revision);

CREATE INDEX hub_collaboration_invites_scope ON hub_collaboration_invites USING btree (org, workspace, revoked_ms, expires_ms);

CREATE INDEX hub_collaboration_memberships_scope ON hub_collaboration_memberships USING btree (org, workspace, revoked_ms, subject_id);

CREATE INDEX hub_swarm_schedule_jobs ON runs USING btree (org, worker, trigger_name, trigger_revision, swarm_schedule, run_order) WHERE (swarm_schedule IS NOT NULL);

CREATE UNIQUE INDEX project_active_step ON project_run_steps USING btree (run_id) WHERE (state = 'active'::text);

CREATE INDEX project_open_step_grants ON project_run_steps USING btree (worker, workspace, run_id) WHERE (state = ANY (ARRAY['active'::text, 'waiting'::text]));

CREATE INDEX project_step_candidates_by_worker ON project_step_candidates USING btree (worker, workspace, job_id);

CREATE UNIQUE INDEX project_step_capability_sessions ON project_run_steps USING btree (capability_session_id) WHERE (capability_session_id IS NOT NULL);

CREATE INDEX receipts_activity ON receipts USING btree (org, received_ms DESC, id);

CREATE INDEX reply_due ON reply_outbox USING btree (org, connection, service, state, due_ms);

CREATE INDEX run_idle_due ON run_idle USING btree (idle_until_ms) WHERE (idle_until_ms IS NOT NULL);

CREATE INDEX runs_conversation ON runs USING btree (org, trigger_name, trigger_revision, conversation_key, run_order);

CREATE INDEX runs_dispatch ON runs USING btree (org, workspace, state, lease_until_ms, created_ms);

CREATE INDEX runs_inactivity ON runs USING btree (org, state, deadline_ms);

CREATE INDEX runs_receipt ON runs USING btree (receipt);

CREATE INDEX runs_trigger_order ON runs USING btree (org, trigger_name, trigger_revision, run_order);

CREATE INDEX schedules_due ON triggers USING btree (next_schedule_ms) WHERE ((enabled = true) AND (next_schedule_ms IS NOT NULL));

CREATE INDEX trigger_chat_posts_due ON trigger_chat_posts USING btree (service, connection, state, due_ms, id);

CREATE INDEX trigger_replies_due ON trigger_replies USING btree (state, due_ms);

CREATE INDEX trigger_steers_parent ON trigger_steers USING btree (parent);

CREATE UNIQUE INDEX triggers_public_id ON triggers USING btree (public_id);

CREATE INDEX worker_enrollments_expiry ON worker_enrollments USING btree (expires_ms);

CREATE INDEX worker_enrollments_issuer ON worker_enrollments USING btree (issuer);

CREATE INDEX workflow_notice_delivery ON workflow_notices USING btree (state, due_ms, run_id, kind);

CREATE INDEX workflow_outcome_delivery ON workflow_outcomes USING btree (delivery_state, due_ms, run_id);

ALTER TABLE ONLY audit
    ADD CONSTRAINT audit_org_fkey FOREIGN KEY (org) REFERENCES organizations(id);

ALTER TABLE ONLY cli_authorizations
    ADD CONSTRAINT cli_authorizations_authorizer_fkey FOREIGN KEY (authorizer) REFERENCES organization_keys(id);

ALTER TABLE ONLY cli_authorizations
    ADD CONSTRAINT cli_authorizations_org_fkey FOREIGN KEY (org) REFERENCES organizations(id);

ALTER TABLE ONLY cli_delegations
    ADD CONSTRAINT cli_delegations_child_fkey FOREIGN KEY (child) REFERENCES organization_keys(id);

ALTER TABLE ONLY cli_delegations
    ADD CONSTRAINT cli_delegations_parent_fkey FOREIGN KEY (parent) REFERENCES organization_keys(id);

ALTER TABLE ONLY event_replays
    ADD CONSTRAINT event_replays_original_fkey FOREIGN KEY (original) REFERENCES receipts(id);

ALTER TABLE ONLY event_replays
    ADD CONSTRAINT event_replays_replay_fkey FOREIGN KEY (replay) REFERENCES receipts(id);

ALTER TABLE ONLY execution_attachments
    ADD CONSTRAINT execution_attachments_receipt_fkey FOREIGN KEY (receipt) REFERENCES receipts(id) ON DELETE CASCADE;

ALTER TABLE ONLY organization_keys
    ADD CONSTRAINT organization_keys_org_fkey FOREIGN KEY (org) REFERENCES organizations(id);

ALTER TABLE ONLY project_revisions
    ADD CONSTRAINT project_revisions_org_runtime_name_version_fkey FOREIGN KEY (org, runtime_name, version) REFERENCES trigger_revisions(org, name, version);

ALTER TABLE ONLY project_run_routing
    ADD CONSTRAINT project_run_routing_run_id_fkey FOREIGN KEY (run_id) REFERENCES project_run_workflows(run_id) ON DELETE CASCADE;

ALTER TABLE ONLY project_run_sequences
    ADD CONSTRAINT project_run_sequences_run_id_fkey FOREIGN KEY (run_id) REFERENCES project_run_workflows(run_id) ON DELETE CASCADE;

ALTER TABLE ONLY project_run_steps
    ADD CONSTRAINT project_run_steps_run_id_fkey FOREIGN KEY (run_id) REFERENCES project_run_sequences(run_id) ON DELETE CASCADE;

ALTER TABLE ONLY project_run_steps
    ADD CONSTRAINT project_run_steps_worker_fkey FOREIGN KEY (worker) REFERENCES workers(id);

ALTER TABLE ONLY project_run_workflows
    ADD CONSTRAINT project_run_workflows_org_project_version_workflow_fkey FOREIGN KEY (org, project, version, workflow) REFERENCES project_workflows(org, project, version, workflow);

ALTER TABLE ONLY project_run_workflows
    ADD CONSTRAINT project_run_workflows_run_id_fkey FOREIGN KEY (run_id) REFERENCES runs(id) ON DELETE CASCADE;

ALTER TABLE ONLY project_sequences
    ADD CONSTRAINT project_sequences_org_project_version_workflow_fkey FOREIGN KEY (org, project, version, workflow) REFERENCES project_workflows(org, project, version, workflow) ON DELETE CASCADE;

ALTER TABLE ONLY project_step_candidates
    ADD CONSTRAINT project_step_candidates_job_id_fkey FOREIGN KEY (job_id) REFERENCES project_run_steps(job_id) ON DELETE CASCADE;

ALTER TABLE ONLY project_step_candidates
    ADD CONSTRAINT project_step_candidates_worker_fkey FOREIGN KEY (worker) REFERENCES workers(id);

ALTER TABLE ONLY project_worker_presence
    ADD CONSTRAINT project_worker_presence_worker_fkey FOREIGN KEY (worker) REFERENCES workers(id);

ALTER TABLE ONLY project_workflow_routing
    ADD CONSTRAINT project_workflow_routing_org_project_version_workflow_fkey FOREIGN KEY (org, project, version, workflow) REFERENCES project_workflows(org, project, version, workflow);

ALTER TABLE ONLY project_workflows
    ADD CONSTRAINT project_workflows_org_project_version_fkey FOREIGN KEY (org, project, version) REFERENCES project_revisions(org, project, version);

ALTER TABLE ONLY receipts
    ADD CONSTRAINT receipts_org_fkey FOREIGN KEY (org) REFERENCES organizations(id);

ALTER TABLE ONLY reply_outbox
    ADD CONSTRAINT reply_outbox_org_fkey FOREIGN KEY (org) REFERENCES organizations(id);

ALTER TABLE ONLY reply_outbox
    ADD CONSTRAINT reply_outbox_run_id_fkey FOREIGN KEY (run_id) REFERENCES runs(id);

ALTER TABLE ONLY run_idle
    ADD CONSTRAINT run_idle_run_id_fkey FOREIGN KEY (run_id) REFERENCES runs(id) ON DELETE CASCADE;

ALTER TABLE ONLY runs
    ADD CONSTRAINT runs_org_fkey FOREIGN KEY (org) REFERENCES organizations(id);

ALTER TABLE ONLY runs
    ADD CONSTRAINT runs_org_trigger_name_trigger_revision_fkey FOREIGN KEY (org, trigger_name, trigger_revision) REFERENCES trigger_revisions(org, name, version);

ALTER TABLE ONLY runs
    ADD CONSTRAINT runs_receipt_fkey FOREIGN KEY (receipt) REFERENCES receipts(id);

ALTER TABLE ONLY runs
    ADD CONSTRAINT runs_worker_fkey FOREIGN KEY (worker) REFERENCES workers(id);

ALTER TABLE ONLY signed_deliveries
    ADD CONSTRAINT signed_deliveries_org_fkey FOREIGN KEY (org) REFERENCES organizations(id);

ALTER TABLE ONLY signed_deliveries
    ADD CONSTRAINT signed_deliveries_receipt_fkey FOREIGN KEY (receipt) REFERENCES receipts(id);

ALTER TABLE ONLY trigger_chat_posts
    ADD CONSTRAINT trigger_chat_posts_run_id_fkey FOREIGN KEY (run_id) REFERENCES trigger_outputs(run_id);

ALTER TABLE ONLY trigger_implicit_replies
    ADD CONSTRAINT trigger_implicit_replies_run_id_fkey FOREIGN KEY (run_id) REFERENCES trigger_outputs(run_id);

ALTER TABLE ONLY trigger_outputs
    ADD CONSTRAINT trigger_outputs_capability_root_fkey FOREIGN KEY (capability_root) REFERENCES runs(id);

ALTER TABLE ONLY trigger_outputs
    ADD CONSTRAINT trigger_outputs_run_id_fkey FOREIGN KEY (run_id) REFERENCES runs(id);

ALTER TABLE ONLY trigger_replies
    ADD CONSTRAINT trigger_replies_run_id_fkey FOREIGN KEY (run_id) REFERENCES trigger_outputs(run_id);

ALTER TABLE ONLY trigger_revisions
    ADD CONSTRAINT trigger_revisions_org_name_fkey FOREIGN KEY (org, name) REFERENCES triggers(org, name);

ALTER TABLE ONLY trigger_session_targets
    ADD CONSTRAINT trigger_session_targets_run_id_fkey FOREIGN KEY (run_id) REFERENCES runs(id);

ALTER TABLE ONLY trigger_steers
    ADD CONSTRAINT trigger_steers_parent_fkey FOREIGN KEY (parent) REFERENCES runs(id);

ALTER TABLE ONLY trigger_steers
    ADD CONSTRAINT trigger_steers_run_id_fkey FOREIGN KEY (run_id) REFERENCES runs(id);

ALTER TABLE ONLY triggers
    ADD CONSTRAINT triggers_org_fkey FOREIGN KEY (org) REFERENCES organizations(id);

ALTER TABLE ONLY worker_enrollments
    ADD CONSTRAINT worker_enrollments_issuer_fkey FOREIGN KEY (issuer) REFERENCES organization_keys(id);

ALTER TABLE ONLY worker_grant_revisions
    ADD CONSTRAINT worker_grant_revisions_worker_fkey FOREIGN KEY (worker) REFERENCES workers(id);

ALTER TABLE ONLY workers
    ADD CONSTRAINT workers_org_fkey FOREIGN KEY (org) REFERENCES organizations(id);

ALTER TABLE ONLY workflow_notices
    ADD CONSTRAINT workflow_notices_run_id_fkey FOREIGN KEY (run_id) REFERENCES workflow_outcomes(run_id);

ALTER TABLE ONLY workflow_outcomes
    ADD CONSTRAINT workflow_outcomes_run_id_fkey FOREIGN KEY (run_id) REFERENCES runs(id);
