-- Fresh host baseline at schema 58. Historical upgrades are in schema/legacy.
-- Keep this baseline fixed; future changes go into a migration after version 58.

CREATE TABLE host (id TEXT PRIMARY KEY, min_reader INTEGER NOT NULL, workspace_archive_revision INTEGER NOT NULL DEFAULT 1);

CREATE TABLE projects (
 id TEXT PRIMARY KEY, name TEXT NOT NULL, root TEXT UNIQUE NOT NULL, kind TEXT NOT NULL
, custom_name TEXT, custom_icon_revision TEXT, archived_registration INTEGER NOT NULL DEFAULT 0);

CREATE TABLE workspaces (
 id TEXT PRIMARY KEY, project_id TEXT REFERENCES projects(id),
 name TEXT NOT NULL, cwd TEXT NOT NULL, kind TEXT NOT NULL,
 archived INTEGER NOT NULL DEFAULT 0, background INTEGER NOT NULL DEFAULT 0,
 metadata TEXT NOT NULL DEFAULT '{}'
, archived_at TEXT, agent_archive_revision INTEGER NOT NULL DEFAULT 1);

CREATE INDEX workspaces_by_cwd ON workspaces(cwd,archived);

CREATE TABLE agents (
 id TEXT PRIMARY KEY, workspace_id TEXT NOT NULL REFERENCES workspaces(id),
 provider TEXT NOT NULL, model TEXT, title TEXT NOT NULL, status TEXT NOT NULL,
 session_id TEXT, parent_id TEXT REFERENCES agents(id), background INTEGER NOT NULL,
 archived INTEGER NOT NULL DEFAULT 0,
 created TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
 updated TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
 epoch INTEGER NOT NULL DEFAULT 1
, mode_id TEXT, queue_revision INTEGER NOT NULL DEFAULT 0, last_usage TEXT
    CHECK(last_usage IS NULL OR (json_valid(last_usage) AND json_type(last_usage)='object')), thinking_option_id TEXT, archived_at TEXT, internal INTEGER NOT NULL DEFAULT 0, labels TEXT NOT NULL DEFAULT '{}' CHECK(json_valid(labels)), provider_options TEXT NOT NULL DEFAULT '{}'
    CHECK(json_valid(provider_options) AND json_type(provider_options)='object'), metadata TEXT NOT NULL DEFAULT '{}'
    CHECK(json_valid(metadata) AND json_type(metadata)='object'), attention_reason TEXT
    CHECK (attention_reason IS NULL OR attention_reason IN ('finished','error')), attention_at TEXT
    CHECK ((attention_at IS NULL) = (attention_reason IS NULL)), deferred_finish_at TEXT);

CREATE INDEX agent_directory ON agents(archived,updated);

CREATE INDEX agent_workspace ON agents(workspace_id,archived);

CREATE TABLE timeline (
 agent_id TEXT NOT NULL REFERENCES agents(id), seq INTEGER NOT NULL, kind TEXT NOT NULL,
 data TEXT NOT NULL CHECK(json_valid(data)),
 at TEXT NOT NULL DEFAULT(strftime('%Y-%m-%dT%H:%M:%fZ','now')), retired_by INTEGER,
 PRIMARY KEY(agent_id,seq)
) WITHOUT ROWID;

CREATE TABLE queue (
 ordinal INTEGER PRIMARY KEY, id TEXT UNIQUE NOT NULL, agent_id TEXT NOT NULL REFERENCES agents(id),
 prompt TEXT NOT NULL, held INTEGER NOT NULL DEFAULT 0, dispatch TEXT NOT NULL DEFAULT 'pending'
, client_id TEXT, enqueued_at TEXT, attachments TEXT NOT NULL DEFAULT '[]'
    CHECK(json_valid(attachments) AND json_type(attachments)='array'), sender TEXT
    CHECK(sender IS NULL OR (json_valid(sender) AND json_type(sender)='object'
        AND json_extract(sender,'$.kind') IS 'agent_message'
        AND json_type(sender,'$.agentId') IS 'text')), provider_switch TEXT
    CHECK(provider_switch IS NULL OR (json_valid(provider_switch)
        AND json_type(provider_switch)='object'
        AND json_type(provider_switch,'$.provider') IS 'text')), output_schema TEXT, turn_trigger TEXT CHECK(turn_trigger IS NULL OR json_valid(turn_trigger)));

CREATE INDEX pending ON queue(agent_id,dispatch,ordinal);

CREATE TABLE operations (
 kind TEXT NOT NULL, key TEXT NOT NULL, digest BLOB NOT NULL, resource_id TEXT NOT NULL,
 phase TEXT NOT NULL, PRIMARY KEY(kind,key)
);

CREATE TABLE principals (
 id TEXT PRIMARY KEY, name TEXT NOT NULL, permissions TEXT NOT NULL, revoked INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE credentials (
 digest BLOB PRIMARY KEY, principal_id TEXT NOT NULL REFERENCES principals(id),
 expires INTEGER, one_use INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE schedules (
 id TEXT PRIMARY KEY, config TEXT NOT NULL, enabled INTEGER NOT NULL DEFAULT 0,
 last_run INTEGER, next_run INTEGER
);

CREATE TABLE imports (
 source TEXT PRIMARY KEY, report TEXT NOT NULL, at INTEGER NOT NULL DEFAULT(unixepoch())
);

CREATE TRIGGER queue_admitted AFTER INSERT ON queue WHEN NEW.dispatch='pending' BEGIN
  UPDATE queue SET enqueued_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=NEW.id;
  UPDATE agents SET queue_revision=queue_revision+1 WHERE id=NEW.agent_id;
END;

CREATE TRIGGER queue_mutated AFTER UPDATE OF prompt,held,dispatch,ordinal ON queue
WHEN OLD.dispatch IN ('pending','steering') OR NEW.dispatch IN ('pending','steering') BEGIN
  UPDATE agents SET queue_revision=queue_revision+1 WHERE id=NEW.agent_id;
END;

CREATE TRIGGER queue_retired AFTER DELETE ON queue WHEN OLD.dispatch IN ('pending','steering') BEGIN
  UPDATE agents SET queue_revision=queue_revision+1 WHERE id=OLD.agent_id;
END;

CREATE INDEX active_timeline ON timeline(agent_id,seq) WHERE retired_by IS NULL;

CREATE TABLE rewinds (
    agent_id TEXT NOT NULL REFERENCES agents(id),
    request_key TEXT NOT NULL,
    target INTEGER NOT NULL,
    head INTEGER NOT NULL,
    original_session TEXT NOT NULL,
    turns_before INTEGER NOT NULL,
    turns_removed INTEGER NOT NULL,
    status TEXT NOT NULL CHECK(status IN ('pending','unknown','rejected','confirmed','abandoned')),
    replacement_session TEXT,
    marker INTEGER,
    created_at INTEGER NOT NULL DEFAULT(unixepoch()),
    PRIMARY KEY(agent_id,request_key)
);

CREATE UNIQUE INDEX pending_rewind ON rewinds(agent_id) WHERE status IN ('pending','unknown');

CREATE TRIGGER rewind_blocks_send BEFORE INSERT ON queue
WHEN NEW.dispatch='pending' AND EXISTS(SELECT 1 FROM rewinds WHERE agent_id=NEW.agent_id AND status IN ('pending','unknown'))
BEGIN SELECT RAISE(ABORT,'reconcile the pending conversation rewind before sending another prompt'); END;

CREATE TRIGGER rewind_blocks_agent_archive BEFORE UPDATE OF archived ON agents
WHEN NEW.archived=1 AND EXISTS(SELECT 1 FROM rewinds WHERE agent_id=NEW.id AND status IN ('pending','unknown'))
BEGIN SELECT RAISE(ABORT,'conversation rewind unresolved'); END;

CREATE TRIGGER rewind_blocks_workspace_archive BEFORE UPDATE OF archived ON workspaces
WHEN NEW.archived=1 AND EXISTS(SELECT 1 FROM agents a JOIN rewinds r ON r.agent_id=a.id WHERE a.workspace_id=NEW.id AND r.status IN ('pending','unknown'))
BEGIN SELECT RAISE(ABORT,'conversation rewind unresolved'); END;

CREATE INDEX active_agent_usage ON timeline(agent_id,seq)
    WHERE kind='usage_updated' AND retired_by IS NULL;

CREATE INDEX agent_archives ON agents(workspace_id,archived,archived_at DESC,id);

CREATE INDEX all_agent_archives ON agents(archived,archived_at DESC,id);

CREATE INDEX workspace_archive_order ON workspaces(archived_at DESC,id) WHERE archived=1;

CREATE INDEX workspace_archive_kind ON workspaces(background,archived_at DESC,id) WHERE archived=1;

CREATE INDEX archive_last_prompt ON timeline(agent_id,seq DESC,at)
WHERE retired_by IS NULL AND kind='user_message';

CREATE TRIGGER workspace_archive_changed AFTER UPDATE OF archived ON workspaces
WHEN OLD.archived != NEW.archived BEGIN
    UPDATE host SET workspace_archive_revision=workspace_archive_revision+1;
END;

CREATE TRIGGER agent_archive_changed AFTER UPDATE OF archived ON agents
WHEN OLD.archived != NEW.archived BEGIN
    UPDATE workspaces SET agent_archive_revision=agent_archive_revision+1 WHERE id=NEW.workspace_id;
END;

CREATE TABLE queue_images (
    message_id TEXT PRIMARY KEY REFERENCES queue(id) ON DELETE CASCADE,
    image_count INTEGER NOT NULL CHECK(image_count BETWEEN 1 AND 8),
    images TEXT NOT NULL CHECK(json_valid(images) AND json_type(images)='array'
        AND json_array_length(images)=image_count)
) WITHOUT ROWID;

CREATE INDEX timeline_provider_switch ON timeline(agent_id,seq DESC)
    WHERE retired_by IS NULL AND kind='provider_switch';

CREATE TABLE workspace_labels (
    key TEXT PRIMARY KEY, name TEXT NOT NULL, color TEXT NOT NULL
);

CREATE TABLE workspace_label_events (
    seq INTEGER PRIMARY KEY AUTOINCREMENT, data TEXT NOT NULL CHECK(json_valid(data))
);

CREATE INDEX active_project_workspaces ON workspaces(project_id,id) WHERE archived=0;

CREATE TRIGGER archived_project_renamed AFTER UPDATE OF custom_name ON projects
WHEN OLD.custom_name IS NOT NEW.custom_name AND EXISTS(
    SELECT 1 FROM workspaces WHERE project_id=NEW.id AND archived=1
) BEGIN
    UPDATE host SET workspace_archive_revision=workspace_archive_revision+1;
END;

CREATE TABLE agent_instructions (
    agent_id TEXT PRIMARY KEY REFERENCES agents(id) ON DELETE CASCADE,
    provider TEXT NOT NULL,
    instructions TEXT NOT NULL CHECK(octet_length(instructions) BETWEEN 1 AND 32768)
);

CREATE TABLE scheduled_workspaces (
    workspace_id TEXT PRIMARY KEY REFERENCES workspaces(id) ON DELETE CASCADE,
    source_id TEXT NOT NULL REFERENCES workspaces(id),
    run_key TEXT NOT NULL UNIQUE,
    agent_id TEXT REFERENCES agents(id),
    message_id TEXT,
    archive_on_finish INTEGER NOT NULL CHECK(archive_on_finish IN (0,1)),
    settled INTEGER NOT NULL DEFAULT 0 CHECK(settled IN (0,1)),
    CHECK(workspace_id <> source_id),
    CHECK((agent_id IS NULL) = (message_id IS NULL))
);

CREATE TABLE send_outcomes (
    message_id TEXT PRIMARY KEY,
    agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
    state TEXT NOT NULL CHECK (state IN (
        'queued', 'running', 'completed', 'failed', 'interrupted', 'cancelled', 'withdrawn'
    ))
) WITHOUT ROWID;

CREATE INDEX active_send_outcomes ON send_outcomes(agent_id) WHERE state='running';

CREATE TABLE project_icons (
    project_id TEXT PRIMARY KEY REFERENCES projects(id) ON DELETE CASCADE,
    encoded_image BLOB NOT NULL CHECK(length(encoded_image) BETWEEN 1 AND 524288)
) WITHOUT ROWID;

CREATE INDEX agent_attention_by_workspace ON agents(workspace_id, id)
    WHERE attention_reason IS NOT NULL AND archived=0 AND internal=0;

CREATE TRIGGER agent_attention_on_turn AFTER UPDATE OF status ON agents
    WHEN NEW.attention_reason IS NOT NULL AND NEW.status IN ('running','initializing')
BEGIN
    UPDATE agents SET attention_reason=NULL, attention_at=NULL WHERE id=NEW.id;
END;

CREATE TABLE run_output_turn (
    agent_id TEXT PRIMARY KEY REFERENCES agents(id) ON DELETE CASCADE,
    start_seq INTEGER NOT NULL,
    end_seq INTEGER
) WITHOUT ROWID;

CREATE TABLE agent_environment (
    agent_id TEXT PRIMARY KEY REFERENCES agents(id) ON DELETE CASCADE,
    provider TEXT NOT NULL,
    settings TEXT NOT NULL CHECK(json_valid(settings) AND octet_length(settings) <= 65536)
);

CREATE INDEX historical_session_ids ON timeline(
    CASE kind
        WHEN 'provider_switch' THEN json_extract(data,'$.fromSessionId')
        WHEN 'session_started' THEN json_extract(data,'$.session_id')
    END
) WHERE kind IN ('provider_switch','session_started');

CREATE TABLE forge_operations (
  kind TEXT NOT NULL DEFAULT 'forge' CHECK(kind='forge'),
  key TEXT PRIMARY KEY NOT NULL,
  target TEXT CHECK(target IS NULL OR json_valid(target)),
  created_number INTEGER CHECK(created_number IS NULL OR created_number > 0),
  created_url TEXT,
  CHECK((created_number IS NULL) = (created_url IS NULL)),
  FOREIGN KEY (kind,key) REFERENCES operations(kind,key)
);

CREATE TABLE provider_children (
  id TEXT PRIMARY KEY NOT NULL,
  parent_agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
  parent_subagent_id TEXT,
  position INTEGER NOT NULL CHECK(position BETWEEN 1 AND 64),
  thread_key BLOB UNIQUE NOT NULL CHECK(length(thread_key)=32),
  root_key BLOB NOT NULL CHECK(length(root_key)=32),
  call_id TEXT NOT NULL,
  epoch TEXT NOT NULL,
  status TEXT NOT NULL CHECK(status IN ('running','completed','failed','canceled')),
  depth INTEGER NOT NULL CHECK(depth BETWEEN 1 AND 16),
  next_seq INTEGER NOT NULL DEFAULT 1 CHECK(next_seq>=1),
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')), provider TEXT NOT NULL DEFAULT 'codex'
  CHECK(provider IN ('codex','claude')), description TEXT,
  UNIQUE(parent_agent_id,position),
  UNIQUE(parent_agent_id,root_key,id),
  FOREIGN KEY(parent_agent_id,root_key,parent_subagent_id)
    REFERENCES provider_children(parent_agent_id,root_key,id) ON DELETE CASCADE
);

CREATE TABLE provider_child_items (
  subagent_id TEXT NOT NULL REFERENCES provider_children(id) ON DELETE CASCADE,
  seq INTEGER NOT NULL CHECK(seq>=1),
  item TEXT NOT NULL CHECK(json_valid(item)),
  timestamp TEXT NOT NULL,
  PRIMARY KEY(subagent_id,seq)
) WITHOUT ROWID;

CREATE INDEX agent_live_session ON agents(provider,session_id) WHERE session_id IS NOT NULL;

CREATE TABLE provider_child_turns (
  ordinal INTEGER PRIMARY KEY,
  subagent_id TEXT NOT NULL REFERENCES provider_children(id) ON DELETE CASCADE,
  turn_key BLOB NOT NULL CHECK(length(turn_key)=32),
  UNIQUE(subagent_id,turn_key)
);

CREATE INDEX provider_child_turn_order ON provider_child_turns(subagent_id,ordinal);

CREATE TABLE provider_child_tools (
  subagent_id TEXT NOT NULL REFERENCES provider_children(id) ON DELETE CASCADE,
  item_key BLOB NOT NULL CHECK(length(item_key)=32),
  kind TEXT NOT NULL,
  completed INTEGER NOT NULL CHECK(completed IN (0,1)),
  PRIMARY KEY(subagent_id,item_key)
) WITHOUT ROWID;

CREATE TABLE wire_creations (
    kind TEXT NOT NULL CHECK(kind IN ('workspace','agent')),
    key TEXT NOT NULL CHECK(length(key) BETWEEN 1 AND 512),
    digest BLOB NOT NULL CHECK(length(digest) = 32),
    snapshot TEXT NOT NULL CHECK(json_valid(snapshot)
        AND json_extract(snapshot,'$.kind') = kind
        AND json_extract(snapshot,'$.idempotencyKey') = key
        AND json_type(snapshot,'$.revision') = 'integer'
        AND json_extract(snapshot,'$.phase') IN
            ('accepted','workspace_ready','agent_ready','prompt_started','completed','failed')),
    stage TEXT CHECK(stage IN ('workspace','agent','prompt')),
    PRIMARY KEY(kind,key)
) WITHOUT ROWID;

CREATE INDEX wire_creation_unfinished ON wire_creations(stage) WHERE stage IS NOT NULL;

CREATE INDEX operations_by_resource ON operations(resource_id);

CREATE INDEX wire_creation_agent ON wire_creations(json_extract(snapshot,'$.agentId'));

CREATE INDEX wire_creation_workspace ON wire_creations(json_extract(snapshot,'$.workspaceId'));

CREATE TRIGGER wire_creation_retire_agent AFTER DELETE ON agents BEGIN
    UPDATE wire_creations SET snapshot=json_remove(snapshot,'$.agent')
    WHERE json_extract(snapshot,'$.agentId')=OLD.id;
END;

CREATE TRIGGER wire_creation_retire_workspace AFTER DELETE ON workspaces BEGIN
    UPDATE wire_creations SET snapshot=json_remove(snapshot,'$.workspace','$.agent')
    WHERE json_extract(snapshot,'$.workspaceId')=OLD.id;
END;

CREATE TABLE agent_tool_policy (
    agent_id TEXT PRIMARY KEY REFERENCES agents(id) ON DELETE CASCADE,
    provider TEXT NOT NULL,
    settings TEXT NOT NULL CHECK(json_valid(settings) AND octet_length(settings) <= 196608)
);

CREATE TABLE agent_mcp_servers (
    agent_id TEXT PRIMARY KEY REFERENCES agents(id) ON DELETE CASCADE,
    provider TEXT NOT NULL,
    settings TEXT NOT NULL CHECK(json_valid(settings) AND json_type(settings)='object' AND octet_length(settings) <= 131072)
);

CREATE TABLE mobile_push_registrations (
    owner BLOB PRIMARY KEY NOT NULL CHECK(length(owner)=32),
    fingerprint BLOB NOT NULL UNIQUE CHECK(length(fingerprint)=32),
    sealed BLOB NOT NULL CHECK(length(sealed) BETWEEN 28 AND 512),
    preferences TEXT CHECK(preferences IS NULL OR json_valid(preferences)),
    expires_ms INTEGER NOT NULL
) STRICT;

CREATE TABLE workspace_merge_archives (
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    repository TEXT NOT NULL,
    change_number INTEGER NOT NULL CHECK(change_number > 0),
    head_sha TEXT NOT NULL,
    PRIMARY KEY(workspace_id, repository, change_number, head_sha)
) STRICT;

CREATE TABLE claude_plan_history (
    agent_id TEXT NOT NULL,
    seq INTEGER NOT NULL,
    markdown TEXT NOT NULL CHECK(length(markdown) BETWEEN 1 AND 32768),
    PRIMARY KEY(agent_id,seq),
    FOREIGN KEY(agent_id,seq) REFERENCES timeline(agent_id,seq) ON DELETE CASCADE
) WITHOUT ROWID, STRICT;

CREATE TABLE collaboration_memberships (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    subject_id TEXT NOT NULL,
    subject_kind TEXT NOT NULL CHECK(subject_kind IN ('person','agent','device')),
    role TEXT NOT NULL CHECK(role IN ('viewer','participant','editor','admin','agent')),
    revision INTEGER NOT NULL CHECK(revision > 0),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    expires_at TEXT,
    revoked INTEGER NOT NULL DEFAULT 0 CHECK(revoked IN (0,1)),
    UNIQUE(workspace_id, subject_id)
) STRICT;

CREATE TABLE collaboration_invites (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    invited_by TEXT NOT NULL,
    role TEXT NOT NULL CHECK(role IN ('viewer','participant','editor','admin','agent')),
    token_digest TEXT NOT NULL UNIQUE,
    revision INTEGER NOT NULL CHECK(revision > 0),
    created_at TEXT NOT NULL,
    expires_at TEXT NOT NULL,
    accepted_at TEXT,
    revoked_at TEXT
) STRICT;

CREATE TABLE collaboration_presence (
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    subject_id TEXT NOT NULL,
    role TEXT NOT NULL CHECK(role IN ('viewer','participant','editor','admin','agent')),
    last_seen_ms INTEGER NOT NULL,
    expires_at_ms INTEGER NOT NULL,
    focused_agent_id TEXT,
    PRIMARY KEY(workspace_id, subject_id)
) WITHOUT ROWID, STRICT;

CREATE TABLE collaboration_audit (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    actor_id TEXT NOT NULL,
    action TEXT NOT NULL,
    revision INTEGER NOT NULL CHECK(revision > 0),
    at TEXT NOT NULL,
    subject_id TEXT
) STRICT;

CREATE INDEX collaboration_memberships_workspace
    ON collaboration_memberships(workspace_id, revoked, subject_id);

CREATE INDEX collaboration_invites_workspace
    ON collaboration_invites(workspace_id, revoked_at, expires_at);

CREATE INDEX collaboration_presence_expiry
    ON collaboration_presence(workspace_id, expires_at_ms);

CREATE INDEX collaboration_audit_workspace
    ON collaboration_audit(workspace_id, revision);

CREATE TABLE collaboration_comments (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    author_id TEXT NOT NULL,
    body TEXT NOT NULL,
    anchor_kind TEXT NOT NULL,
    anchor_id TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    deleted INTEGER NOT NULL DEFAULT 0 CHECK(deleted IN (0,1))
) STRICT;

CREATE TABLE collaboration_action_receipts (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    actor_id TEXT NOT NULL,
    agent_id TEXT NOT NULL,
    action TEXT NOT NULL,
    idempotency_key TEXT NOT NULL,
    status TEXT NOT NULL,
    created_at TEXT NOT NULL,
    UNIQUE(workspace_id, idempotency_key)
) STRICT;

CREATE INDEX collaboration_comments_anchor ON collaboration_comments(workspace_id, anchor_kind, anchor_id, created_at);

CREATE INDEX collaboration_action_receipts_workspace ON collaboration_action_receipts(workspace_id, created_at);

CREATE TABLE swarms (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    owner_id TEXT NOT NULL,
    title TEXT NOT NULL,
    budget_json TEXT NOT NULL,
    policy_json TEXT NOT NULL,
    evaluator_required INTEGER NOT NULL DEFAULT 0 CHECK(evaluator_required IN (0,1)),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
) STRICT;

CREATE TABLE swarm_nodes (
    id TEXT NOT NULL,
    swarm_id TEXT NOT NULL REFERENCES swarms(id) ON DELETE CASCADE,
    title TEXT NOT NULL,
    kind TEXT NOT NULL,
    risk_class TEXT NOT NULL,
    depends_on_json TEXT NOT NULL,
    max_attempts INTEGER NOT NULL,
    agent_id TEXT,
    host_id TEXT,
    required_artifacts_json TEXT NOT NULL, topology TEXT NOT NULL DEFAULT 'local', provider TEXT, experiment_id TEXT, prompt TEXT, reserved_cents INTEGER NOT NULL DEFAULT 0, paired_measurement_json TEXT
    CHECK(paired_measurement_json IS NULL OR json_type(paired_measurement_json) = 'object'), paired_agent_json TEXT
    CHECK(paired_agent_json IS NULL OR json_type(paired_agent_json) = 'object'),
    PRIMARY KEY(swarm_id, id)
) STRICT;

CREATE TABLE swarm_runs (
    id TEXT PRIMARY KEY,
    swarm_id TEXT NOT NULL REFERENCES swarms(id) ON DELETE CASCADE,
    status TEXT NOT NULL,
    revision INTEGER NOT NULL,
    started_at TEXT,
    finished_at TEXT,
    spent_seconds INTEGER NOT NULL DEFAULT 0,
    spent_cents INTEGER NOT NULL DEFAULT 0,
    active_children INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL
) STRICT;

CREATE TABLE swarm_artifacts (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES swarm_runs(id) ON DELETE CASCADE,
    node_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    title TEXT NOT NULL,
    digest TEXT NOT NULL,
    provenance TEXT NOT NULL,
    created_at TEXT NOT NULL
, attempt_id TEXT REFERENCES swarm_attempts(id), content TEXT) STRICT;

CREATE TABLE swarm_audit (
    id TEXT PRIMARY KEY,
    swarm_id TEXT NOT NULL,
    run_id TEXT,
    action TEXT NOT NULL,
    actor_id TEXT NOT NULL,
    detail_json TEXT NOT NULL,
    at TEXT NOT NULL
) STRICT;

CREATE INDEX swarm_runs_status ON swarm_runs(swarm_id, status, created_at);

CREATE INDEX swarm_artifacts_run ON swarm_artifacts(run_id, created_at);

CREATE INDEX swarm_audit_scope ON swarm_audit(swarm_id, at);

CREATE TABLE swarm_policies (
    swarm_id TEXT PRIMARY KEY REFERENCES swarms(id) ON DELETE CASCADE,
    policy_json TEXT NOT NULL,
    revision INTEGER NOT NULL DEFAULT 1
) STRICT;

CREATE TABLE swarm_attempts (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES swarm_runs(id) ON DELETE CASCADE,
    node_id TEXT NOT NULL,
    attempt INTEGER NOT NULL,
    status TEXT NOT NULL,
    failure_reason TEXT,
    started_at TEXT,
    finished_at TEXT, worker_id TEXT, reserved_cents INTEGER NOT NULL DEFAULT 0, retryable INTEGER NOT NULL DEFAULT 0, handoff_actor_id TEXT, override_actor_id TEXT,
    UNIQUE(run_id, node_id, attempt)
) STRICT;

CREATE TABLE swarm_approvals (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES swarm_runs(id) ON DELETE CASCADE,
    node_id TEXT NOT NULL,
    risk_class TEXT NOT NULL,
    action TEXT NOT NULL,
    requested_scope TEXT NOT NULL,
    status TEXT NOT NULL,
    actor_id TEXT,
    reason TEXT,
    expires_at TEXT NOT NULL,
    created_at TEXT NOT NULL
, attempt_id TEXT REFERENCES swarm_attempts(id)) STRICT;

CREATE TABLE swarm_evaluations (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES swarm_runs(id) ON DELETE CASCADE,
    node_id TEXT NOT NULL,
    rubric TEXT NOT NULL,
    score INTEGER,
    passed INTEGER NOT NULL CHECK(passed IN (0,1)),
    blocking INTEGER NOT NULL CHECK(blocking IN (0,1)),
    reason TEXT,
    created_at TEXT NOT NULL
, attempt_id TEXT REFERENCES swarm_attempts(id)) STRICT;

CREATE INDEX swarm_attempts_run ON swarm_attempts(run_id, node_id, attempt);

CREATE INDEX swarm_approvals_pending ON swarm_approvals(status, expires_at);

CREATE INDEX swarm_evaluations_run ON swarm_evaluations(run_id, created_at);

CREATE TABLE experiments (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    owner_id TEXT NOT NULL,
    title TEXT NOT NULL,
    objective TEXT NOT NULL,
    hypothesis TEXT NOT NULL,
    baseline_commit TEXT NOT NULL,
    target_host_id TEXT,
    topology TEXT NOT NULL,
    allowed_paths_json TEXT NOT NULL,
    allowed_commands_json TEXT NOT NULL,
    provider_allowlist_json TEXT NOT NULL,
    budget_json TEXT NOT NULL,
    evaluator_json TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
, sweep_json TEXT
    CHECK(sweep_json IS NULL OR json_valid(sweep_json))) STRICT;

CREATE TABLE experiment_runs (
    id TEXT PRIMARY KEY,
    experiment_id TEXT NOT NULL REFERENCES experiments(id) ON DELETE CASCADE,
    status TEXT NOT NULL,
    revision INTEGER NOT NULL DEFAULT 1,
    baseline_commit TEXT NOT NULL,
    started_at TEXT,
    finished_at TEXT,
    spent_seconds INTEGER NOT NULL DEFAULT 0,
    spent_cents INTEGER NOT NULL DEFAULT 0,
    attempt_count INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL
) STRICT;

CREATE TABLE experiment_attempts (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES experiment_runs(id) ON DELETE CASCADE,
    attempt INTEGER NOT NULL,
    status TEXT NOT NULL,
    candidate_revision TEXT,
    metric_value TEXT,
    decision TEXT,
    failure_reason TEXT,
    started_at TEXT,
    finished_at TEXT, sweep_result_json TEXT
    CHECK(sweep_result_json IS NULL OR json_valid(sweep_result_json)),
    UNIQUE(run_id, attempt)
) STRICT;

CREATE TABLE experiment_metrics (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES experiment_runs(id) ON DELETE CASCADE,
    attempt_id TEXT NOT NULL REFERENCES experiment_attempts(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    value TEXT NOT NULL,
    direction TEXT NOT NULL,
    evaluator_version TEXT NOT NULL,
    created_at TEXT NOT NULL
) STRICT;

CREATE TABLE experiment_artifacts (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES experiment_runs(id) ON DELETE CASCADE,
    attempt_id TEXT REFERENCES experiment_attempts(id) ON DELETE SET NULL,
    kind TEXT NOT NULL,
    title TEXT NOT NULL,
    digest TEXT NOT NULL,
    provenance TEXT NOT NULL,
    created_at TEXT NOT NULL
) STRICT;

CREATE TABLE experiment_decisions (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES experiment_runs(id) ON DELETE CASCADE,
    decision TEXT NOT NULL,
    reason TEXT NOT NULL,
    actor_id TEXT NOT NULL,
    idempotency_key TEXT NOT NULL UNIQUE,
    created_at TEXT NOT NULL
) STRICT;

CREATE INDEX experiments_workspace ON experiments(workspace_id, updated_at DESC, id);

CREATE INDEX experiment_runs_experiment ON experiment_runs(experiment_id, created_at DESC, id);

CREATE INDEX experiment_attempts_run ON experiment_attempts(run_id, attempt);

CREATE INDEX experiment_metrics_run ON experiment_metrics(run_id, created_at);

CREATE INDEX experiment_artifacts_run ON experiment_artifacts(run_id, created_at);

CREATE TABLE memory_records (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    scope TEXT NOT NULL,
    scope_id TEXT NOT NULL,
    title TEXT NOT NULL,
    body TEXT NOT NULL,
    source_session_id TEXT,
    source_artifact_id TEXT,
    revision INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    promoted_at TEXT
, citations_json TEXT NOT NULL DEFAULT '[]') STRICT;

CREATE VIRTUAL TABLE memory_fts USING fts5(title, body, content='memory_records', content_rowid='rowid');

CREATE TRIGGER memory_records_ai AFTER INSERT ON memory_records BEGIN INSERT INTO memory_fts(rowid,title,body) VALUES(new.rowid,new.title,new.body); END;

CREATE TRIGGER memory_records_ad AFTER DELETE ON memory_records BEGIN INSERT INTO memory_fts(memory_fts,rowid,title,body) VALUES('delete',old.rowid,old.title,old.body); END;

CREATE TRIGGER memory_records_au AFTER UPDATE ON memory_records BEGIN INSERT INTO memory_fts(memory_fts,rowid,title,body) VALUES('delete',old.rowid,old.title,old.body); INSERT INTO memory_fts(rowid,title,body) VALUES(new.rowid,new.title,new.body); END;

CREATE INDEX memory_workspace ON memory_records(workspace_id, scope, updated_at DESC);

CREATE TABLE agent_graph_messages (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    run_id TEXT,
    sender_id TEXT NOT NULL,
    recipient_id TEXT NOT NULL,
    body TEXT NOT NULL,
    idempotency_key TEXT NOT NULL UNIQUE,
    created_at TEXT NOT NULL,
    delivered_at TEXT
) STRICT;

CREATE INDEX agent_graph_messages_scope ON agent_graph_messages(workspace_id, run_id, created_at, id);

CREATE INDEX agent_graph_messages_recipient ON agent_graph_messages(workspace_id, recipient_id, delivered_at, created_at);

CREATE TABLE "capability_packages" (
    package_key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    version TEXT NOT NULL,
    description TEXT NOT NULL,
    trust TEXT NOT NULL,
    scope TEXT NOT NULL,
    capabilities_json TEXT NOT NULL,
    digest TEXT NOT NULL,
    enabled INTEGER NOT NULL CHECK(enabled IN (0,1)),
    installed_at TEXT NOT NULL,
    workspace_id TEXT REFERENCES workspaces(id) ON DELETE CASCADE,
    signature TEXT,
    signer TEXT,
    UNIQUE(id, version, scope, workspace_id)
) STRICT;

CREATE INDEX capability_packages_enabled ON capability_packages(enabled, id);

CREATE INDEX capability_packages_workspace ON capability_packages(workspace_id, enabled, id);

CREATE UNIQUE INDEX capability_packages_identity ON capability_packages(id, version, scope, COALESCE(workspace_id, ''));

CREATE TABLE capability_package_locks (
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    package_id TEXT NOT NULL,
    version TEXT NOT NULL,
    package_scope TEXT NOT NULL,
    package_workspace_id TEXT,
    digest TEXT NOT NULL,
    source TEXT NOT NULL,
    lock_revision INTEGER NOT NULL CHECK(lock_revision > 0),
    locked_at TEXT NOT NULL,
    PRIMARY KEY(workspace_id, package_id)
) STRICT;

CREATE INDEX capability_package_locks_revision ON capability_package_locks(workspace_id, lock_revision);

CREATE TABLE capability_package_lock_heads (
    workspace_id TEXT PRIMARY KEY REFERENCES workspaces(id) ON DELETE CASCADE,
    revision INTEGER NOT NULL CHECK(revision > 0),
    locked_at TEXT NOT NULL
) STRICT;

CREATE TABLE mobile_push_outbox (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    workspace_id TEXT NOT NULL,
    created_ms INTEGER NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0 CHECK(attempts >= 0),
    next_attempt_ms INTEGER NOT NULL,
    in_flight_until_ms INTEGER,
    last_error TEXT
, resource_id TEXT NOT NULL DEFAULT '', transport TEXT NOT NULL DEFAULT 'socket'
    CHECK(transport IN ('socket','expo')), claim_id TEXT, ticket TEXT, completed_ms INTEGER, outcome TEXT
    CHECK(outcome IN ('handed_off','accepted','suppressed','failed')), requires_receipt INTEGER NOT NULL DEFAULT 0
    CHECK (requires_receipt IN (0, 1) AND (requires_receipt = 0 OR transport = 'socket'))) STRICT;

CREATE INDEX mobile_push_outbox_due ON mobile_push_outbox(next_attempt_ms, in_flight_until_ms);

CREATE TABLE mobile_push_targets (
    event_id TEXT NOT NULL REFERENCES mobile_push_outbox(id) ON DELETE CASCADE,
    owner BLOB NOT NULL CHECK(length(owner)=32),
    fingerprint BLOB NOT NULL CHECK(length(fingerprint)=32),
    PRIMARY KEY(event_id,owner)
) STRICT;

CREATE INDEX mobile_push_targets_device ON mobile_push_targets(owner,fingerprint);

CREATE TRIGGER mobile_push_removed AFTER DELETE ON mobile_push_registrations
BEGIN
    DELETE FROM mobile_push_targets WHERE owner=OLD.owner AND fingerprint=OLD.fingerprint;
END;

CREATE TRIGGER mobile_push_rotated AFTER UPDATE OF fingerprint ON mobile_push_registrations
WHEN OLD.fingerprint != NEW.fingerprint
BEGIN
    DELETE FROM mobile_push_targets WHERE owner=OLD.owner AND fingerprint=OLD.fingerprint;
END;

CREATE TABLE agent_graph_order (
    sequence INTEGER PRIMARY KEY AUTOINCREMENT,
    message_id TEXT NOT NULL UNIQUE REFERENCES agent_graph_messages(id) ON DELETE CASCADE,
    workspace_id TEXT NOT NULL,
    run_id TEXT
) STRICT;

CREATE INDEX agent_graph_order_workspace ON agent_graph_order(workspace_id, sequence);

CREATE INDEX agent_graph_order_run ON agent_graph_order(workspace_id, run_id, sequence);

CREATE TRIGGER agent_graph_order_insert AFTER INSERT ON agent_graph_messages
BEGIN
    INSERT INTO agent_graph_order(message_id,workspace_id,run_id)
        VALUES(NEW.id,NEW.workspace_id,NEW.run_id);
END;

CREATE TABLE capability_package_signers (
    signer TEXT NOT NULL,
    workspace_id TEXT REFERENCES workspaces(id) ON DELETE CASCADE,
    public_key TEXT NOT NULL CHECK(length(public_key)=64)
) STRICT;

CREATE UNIQUE INDEX capability_package_signer_scope
    ON capability_package_signers(signer, COALESCE(workspace_id, ''));

CREATE TABLE swarm_schedules (
    run_id TEXT PRIMARY KEY REFERENCES swarm_runs(id) ON DELETE CASCADE,
    swarm_id TEXT NOT NULL REFERENCES swarms(id) ON DELETE CASCADE,
    actor_id TEXT NOT NULL,
    request_id TEXT NOT NULL,
    policy_revision INTEGER NOT NULL,
    definition_json TEXT NOT NULL,
    policy_json TEXT NOT NULL,
    deadline_epoch INTEGER NOT NULL,
    UNIQUE(swarm_id, actor_id, request_id)
) STRICT;

CREATE TABLE swarm_approval_votes (
    approval_id TEXT NOT NULL REFERENCES swarm_approvals(id) ON DELETE CASCADE,
    actor_id TEXT NOT NULL,
    role TEXT NOT NULL,
    approve INTEGER NOT NULL CHECK(approve IN (0,1)),
    reason TEXT NOT NULL,
    at TEXT NOT NULL,
    PRIMARY KEY(approval_id,actor_id)
) STRICT;

CREATE TABLE swarm_command_receipts (
    swarm_id TEXT NOT NULL REFERENCES swarms(id) ON DELETE CASCADE,
    actor TEXT NOT NULL,
    key TEXT NOT NULL,
    digest TEXT NOT NULL,
    response TEXT NOT NULL,
    PRIMARY KEY(swarm_id,actor,key)
) STRICT;

CREATE UNIQUE INDEX swarm_approval_attempt ON swarm_approvals(attempt_id);

CREATE UNIQUE INDEX swarm_evaluation_attempt_rubric ON swarm_evaluations(attempt_id,rubric);

CREATE UNIQUE INDEX swarm_artifact_attempt_kind ON swarm_artifacts(attempt_id,kind);

CREATE UNIQUE INDEX swarm_one_active_run ON swarm_runs(swarm_id)
    WHERE status IN ('queued','running','paused');

CREATE TRIGGER projectless_workspace_directory BEFORE INSERT ON workspaces
WHEN NEW.project_id IS NULL AND (NEW.kind <> 'directory' OR NEW.background <> 0
  OR json_type(NEW.metadata,'$.projectlessIdentity') IS NOT 'object')
BEGIN
  SELECT RAISE(ABORT, 'projectless workspace must be a foreground directory');
END;

CREATE TRIGGER projectless_workspace_binding BEFORE UPDATE OF project_id,cwd,kind,background ON workspaces
WHEN (OLD.project_id IS NULL OR NEW.project_id IS NULL)
  AND (NEW.project_id IS NOT OLD.project_id OR NEW.cwd <> OLD.cwd
    OR NEW.kind <> OLD.kind OR NEW.background <> OLD.background)
BEGIN
  SELECT RAISE(ABORT, 'projectless workspace binding cannot change');
END;

CREATE TRIGGER projectless_workspace_identity BEFORE UPDATE OF metadata ON workspaces
WHEN OLD.project_id IS NULL
  AND json_extract(NEW.metadata,'$.projectlessIdentity') IS NOT json_extract(OLD.metadata,'$.projectlessIdentity')
BEGIN
  SELECT RAISE(ABORT, 'projectless directory identity cannot change');
END;

CREATE UNIQUE INDEX projectless_workspace_path ON workspaces(cwd) WHERE project_id IS NULL;

CREATE TRIGGER projectless_excludes_new_projects BEFORE INSERT ON projects
WHEN EXISTS (
  SELECT 1 FROM workspaces w WHERE w.project_id IS NULL AND (
    w.cwd=NEW.root OR instr(w.cwd,rtrim(NEW.root,'/')||'/')=1 OR instr(NEW.root,w.cwd||'/')=1
  )
)
BEGIN
  SELECT RAISE(ABORT, 'project overlaps a folder workspace');
END;

CREATE TRIGGER projectless_excludes_new_project_workspaces BEFORE INSERT ON workspaces
WHEN NEW.project_id IS NOT NULL AND EXISTS (
  SELECT 1 FROM workspaces w WHERE w.project_id IS NULL AND (
    w.cwd=NEW.cwd OR instr(w.cwd,rtrim(NEW.cwd,'/')||'/')=1 OR instr(NEW.cwd,w.cwd||'/')=1
  )
)
BEGIN
  SELECT RAISE(ABORT, 'workspace overlaps a folder workspace');
END;

CREATE TABLE paired_measurement_receipts (
    source_host_id TEXT NOT NULL,
    source_run_id TEXT NOT NULL,
    source_attempt_id TEXT NOT NULL,
    source_worker_id TEXT NOT NULL,
    workspace_id TEXT NOT NULL,
    experiment_id TEXT NOT NULL,
    binding TEXT NOT NULL,
    deadline_at TEXT NOT NULL,
    device_id TEXT NOT NULL,
    membership_id TEXT NOT NULL,
    membership_revision INTEGER NOT NULL,
    experiment_run_id TEXT NOT NULL UNIQUE REFERENCES experiment_runs(id) ON DELETE RESTRICT,
    experiment_attempt_id TEXT NOT NULL UNIQUE REFERENCES experiment_attempts(id) ON DELETE RESTRICT,
    PRIMARY KEY(source_host_id,source_run_id,source_attempt_id)
) STRICT;

CREATE TABLE paired_measurement_cancellations (
    device_id TEXT NOT NULL,
    source_host_id TEXT NOT NULL,
    source_run_id TEXT NOT NULL,
    source_attempt_id TEXT NOT NULL,
    binding TEXT NOT NULL,
    workspace_id TEXT NOT NULL,
    experiment_id TEXT NOT NULL,
    source_worker_id TEXT NOT NULL,
    deadline_ms INTEGER NOT NULL,
    PRIMARY KEY(device_id,source_host_id,source_run_id,source_attempt_id)
) STRICT;

CREATE INDEX paired_measurement_cancellation_expiration ON paired_measurement_cancellations(deadline_ms);

CREATE TABLE swarm_measurement_links (
    attempt_id TEXT PRIMARY KEY REFERENCES swarm_attempts(id) ON DELETE CASCADE,
    worker_id TEXT NOT NULL UNIQUE,
    remote_run_id TEXT,
    placement TEXT NOT NULL CHECK(placement IN ('measurement','agent')),
    stage TEXT NOT NULL DEFAULT 'starting' CHECK(stage IN
        ('starting','running','review','unconfirmed','kept','completed','failed','canceling','canceled','stopUnconfirmed')),
    kept_bytes INTEGER CHECK(kept_bytes IS NULL OR (placement='measurement' AND stage='kept' AND kept_bytes>=0)),
    CHECK(stage != 'kept' OR placement='measurement'),
    CHECK(stage != 'completed' OR (placement='agent' AND remote_run_id IS NOT NULL))
) STRICT;

CREATE TABLE paired_agent_requests (
    swarm_id TEXT NOT NULL REFERENCES swarms(id) ON DELETE CASCADE,
    device_id TEXT NOT NULL,
    request_id TEXT NOT NULL,
    deadline_epoch INTEGER NOT NULL,
    request_json TEXT NOT NULL CHECK(json_type(request_json)='object'),
    run_id TEXT UNIQUE REFERENCES swarm_runs(id) ON DELETE CASCADE,
    PRIMARY KEY(swarm_id,device_id,request_id)
) STRICT;

CREATE INDEX paired_agent_request_expiration ON paired_agent_requests(deadline_epoch) WHERE run_id IS NULL;

CREATE UNIQUE INDEX swarm_hub_offer_node ON swarm_audit(swarm_id, json_extract(detail_json,'$.nodeId'))
    WHERE action='hub.measurement.offer';

CREATE UNIQUE INDEX swarm_hub_binding_attempt ON swarm_audit(json_extract(detail_json,'$.attemptId'))
    WHERE action='hub.measurement.bind';

CREATE UNIQUE INDEX swarm_hub_binding_receipt ON swarm_audit(json_extract(detail_json,'$.experimentRunId'))
    WHERE action='hub.measurement.bind';

CREATE UNIQUE INDEX swarm_hub_binding_offer ON swarm_audit(json_extract(detail_json,'$.workerId'), json_extract(detail_json,'$.hubRunId'))
    WHERE action='hub.measurement.bind';

CREATE TABLE managed_research_offers (
    binding TEXT PRIMARY KEY,
    device_id TEXT NOT NULL,
    expires_ms INTEGER NOT NULL,
    offer_json TEXT NOT NULL CHECK(json_valid(offer_json)),
    consumed INTEGER NOT NULL DEFAULT 0 CHECK(consumed IN (0, 1)),
    revoked INTEGER NOT NULL DEFAULT 0 CHECK(revoked IN (0, 1))
);

CREATE INDEX managed_research_offers_device ON managed_research_offers(device_id, expires_ms);

-- Migration 49 ran an empty INSERT SELECT into this AUTOINCREMENT table on
-- fresh hosts. Preserve SQLite's initial sequence row exactly.
INSERT INTO sqlite_sequence(name,seq) VALUES('agent_graph_order',0);
PRAGMA user_version=58;
