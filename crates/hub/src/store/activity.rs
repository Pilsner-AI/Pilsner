use super::{Connection, Fault, Result, Store, model, now_ms, params, require_org};
use crate::database::{OptionalExtension, Param};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum View {
    Runs,
    Unmatched,
}

#[derive(Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Sort {
    #[default]
    ReceivedAt,
    Status,
    Duration,
}

#[derive(Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Direction {
    #[default]
    Desc,
    Asc,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Order(pub Sort, pub Direction);

const PROJECT_REVISION: &str = "LEFT JOIN project_run_workflows p ON p.org=r.org
    AND p.run_id=r.id AND p.version=r.trigger_revision";
const DISPLAY_TRIGGER: &str = "CASE WHEN p.workflow IS NOT NULL THEN p.workflow
    WHEN r.trigger_name LIKE 'project:%' THEN '' ELSE r.trigger_name END";

// PostgreSQL infers the cursor parameter type from its first comparison.
// Keep both the seek expression and the selected rank aligned with Rust i64.
const STATUS_RANK: &str = "CAST(CASE r.state WHEN 'succeeded' THEN 0 WHEN 'rejected' THEN 1 WHEN 'interrupted' THEN 2 WHEN 'timed_out' THEN 3 WHEN 'failed' THEN 4 WHEN 'running' THEN 5 WHEN 'leased' THEN 6 WHEN 'queued' THEN 7 ELSE 8 END AS BIGINT)";

// Terminal rows are immutable, so status_changed_ms is the completion time.
fn duration_sql(as_of: usize) -> String {
    let terminal = "r.state IN ('succeeded','rejected','interrupted','timed_out','failed')";
    let end = format!(
        "CASE WHEN {terminal} AND r.status_changed_ms <= ?{as_of}
                           THEN r.status_changed_ms ELSE ?{as_of} END"
    );
    format!(
        "CAST(CASE WHEN r.created_ms <= 0 OR ({terminal} AND r.status_changed_ms <= 0) THEN NULL
                      WHEN ({end}) < r.created_ms THEN 0
                      ELSE ({end}) - r.created_ms END AS BIGINT)"
    )
}

impl Order {
    fn prefix(self) -> &'static str {
        match (self.0, self.1) {
            (Sort::ReceivedAt, Direction::Desc) => "",
            (Sort::ReceivedAt, Direction::Asc) => "a:",
            (Sort::Status, Direction::Desc) => "sd:",
            (Sort::Status, Direction::Asc) => "sa:",
            (Sort::Duration, Direction::Desc) => "dd:",
            (Sort::Duration, Direction::Asc) => "da:",
        }
    }

    fn sql(self, stamp: &'static str, stamp_param: usize, id_param: usize) -> (String, String) {
        let (op, direction) = match self.1 {
            Direction::Desc => ("<", "DESC"),
            Direction::Asc => (">", "ASC"),
        };
        let (id_op, id_direction) = if self.0 == Sort::Duration {
            (op, direction)
        } else {
            (">", "ASC")
        };
        let date = format!(
            "{stamp}{op}?{stamp_param} OR ({stamp}=?{stamp_param} AND r.id{id_op}?{id_param})"
        );
        let sequence = format!("{stamp} {direction},r.id {id_direction}");
        let key = match self.0 {
            Sort::ReceivedAt => return (date, sequence),
            Sort::Status => STATUS_RANK.to_owned(),
            Sort::Duration => {
                // Missing durations sort last in either direction.
                let missing = self.missing_duration_key();
                format!("COALESCE({}, CAST({missing} AS BIGINT))", duration_sql(14))
            }
        };
        (
            format!("{key}{op}?13 OR ({key}=?13 AND ({date}))"),
            format!("{key} {direction},{sequence}"),
        )
    }

    fn missing_duration_key(self) -> i64 {
        match self.1 {
            Direction::Asc => i64::MAX,
            Direction::Desc => -1,
        }
    }
}

pub(crate) struct Window {
    limit: i64,
    offset: i64,
    cursor: Option<(i64, String)>,
    rank: Option<i64>,
    as_of: i64,
    order: Order,
    providers: Vec<&'static str>,
    since: Option<i64>,
    search: Option<String>,
    paged: bool,
}

#[derive(Default)]
pub(crate) struct Filters<'a> {
    pub statuses: Vec<&'a str>,
    pub trigger: Option<&'a str>,
    pub project: Option<&'a str>,
    pub needs_attention: bool,
    pub reason: Option<&'a str>,
    pub daemon: Option<&'a str>,
    pub worker: Option<&'a str>,
}

#[derive(Serialize)]
pub(crate) struct Page {
    runs: Vec<Value>,
    unmatched: Vec<Value>,
    next_cursor: Option<String>,
}

impl Window {
    pub(super) fn legacy(limit: i64, offset: i64) -> Self {
        Self {
            limit,
            offset,
            cursor: None,
            rank: None,
            as_of: now_ms(),
            order: Order::default(),
            providers: Vec::new(),
            since: None,
            search: None,
            paged: false,
        }
    }

    pub(crate) fn paged(
        limit: i64,
        cursor: Option<&str>,
        provider: Option<&str>,
        range: Option<&str>,
        search: Option<&str>,
        order: Order,
    ) -> Result<Self> {
        let invalid = || Fault::Invalid("Invalid activity cursor.".into());
        let mut rank = None;
        let now = now_ms();
        let mut as_of = now;
        let cursor = cursor
            .map(|raw| {
                if raw.len() > if order.0 == Sort::Duration { 100 } else { 64 } {
                    return Err(invalid());
                }
                let mut raw = raw.strip_prefix(order.prefix()).ok_or_else(invalid)?;
                if order.0 == Sort::Duration {
                    let (clock, tail) = raw.split_once(':').ok_or_else(invalid)?;
                    as_of = clock
                        .parse::<i64>()
                        .ok()
                        .filter(|n| (1..=now).contains(n))
                        .ok_or_else(invalid)?;
                    raw = tail;
                }
                if order.0 != Sort::ReceivedAt {
                    let (value, tail) = raw.split_once(':').ok_or_else(invalid)?;
                    rank = Some(if order.0 == Sort::Duration && value == "missing" {
                        order.missing_duration_key()
                    } else {
                        value
                            .parse::<i64>()
                            .ok()
                            .filter(|n| match order.0 {
                                Sort::Status => (0..=8).contains(n),
                                Sort::Duration => (0..as_of).contains(n),
                                Sort::ReceivedAt => false,
                            })
                            .ok_or_else(invalid)?
                    });
                    raw = tail;
                }
                let (stamp, id) = raw.split_once(':').ok_or_else(invalid)?;
                let stamp = stamp
                    .parse::<i64>()
                    .ok()
                    .filter(|n| order.0 == Sort::Duration || *n >= 0)
                    .ok_or_else(invalid)?;
                let id = Uuid::parse_str(id).map_err(|_| invalid())?.to_string();
                Ok((stamp, id))
            })
            .transpose()?;
        let providers = parse_choices(provider, PROVIDERS, "provider")?;
        let days = match range {
            None | Some("all") => None,
            Some("24h") => Some(1),
            Some("7d") => Some(7),
            Some("30d") => Some(30),
            _ => return Err(Fault::Invalid("Unknown activity range.".into())),
        };
        Ok(Self {
            limit: limit.clamp(1, 100) + 1,
            offset: 0,
            cursor,
            rank,
            as_of,
            order,
            providers,
            since: days.map(|days| as_of.saturating_sub(days * 86_400_000)),
            search: search_pattern(search)?,
            paged: true,
        })
    }

    pub(super) fn runs(
        &self,
        conn: &Connection,
        org: &str,
        filters: &Filters<'_>,
        summary: bool,
    ) -> Result<Vec<Value>> {
        let after = self.cursor.as_ref().map(|(stamp, _)| *stamp);
        let id = self.cursor.as_ref().map(|(_, id)| id.as_str());
        let (seek, order) = self.order.sql("r.created_ms", 5, 6);
        let duration = duration_sql(14);
        let cutoff = if self.order.0 == Sort::Duration {
            "AND r.created_ms<=?14"
        } else {
            ""
        };
        let mut params = params![
            org,
            self.limit,
            self.offset,
            summary,
            after,
            id,
            self.since,
            filters.trigger,
            filters.daemon,
            filters.worker,
            self.search.as_deref(),
            self.paged,
            self.rank,
            self.as_of,
            filters.project,
        ]
        .to_vec();
        let statuses = any_of(
            "r.state",
            "=",
            filters.statuses.iter().copied(),
            &mut params,
        );
        let providers = self.provider_predicate("e.source", &mut params);
        let attention = if filters.needs_attention {
            "AND (r.state IN ('failed','interrupted','timed_out','rejected')
               OR o.state IN ('failed','uncertain')
               OR f.delivery_state IN ('failed','uncertain')
               OR EXISTS(SELECT 1 FROM workflow_notices n WHERE n.run_id=r.id
                   AND (n.state IN ('failed','uncertain') OR (n.kind IN ('review_needed','evaluator_blocked') AND f.outcome IS NULL)
                        OR n.kind='budget_exhausted')))"
        } else {
            ""
        };
        Ok(conn.query(
            &format!("SELECT r.id,{DISPLAY_TRIGGER},r.trigger_revision,r.workspace,r.state,
            r.created_ms,r.deadline_ms,r.status_changed_ms,r.attempts,
            CASE WHEN ?4 THEN NULL ELSE r.details END,e.source,o.state,o.attempts,w.name,
            {STATUS_RANK},{duration},p.project,r.swarm_schedule IS NOT NULL,
            f.delivery_state,f.attempts FROM runs r
            {PROJECT_REVISION}
            JOIN receipts e ON r.receipt=e.id AND e.org=r.org LEFT JOIN reply_outbox o ON o.run_id=r.id AND o.org=r.org
            LEFT JOIN workflow_outcomes f ON f.run_id=r.id
            LEFT JOIN workers w ON ?12 AND w.id=r.worker AND w.org=r.org
            WHERE r.org=?1
                AND (CAST(?5 AS BIGINT) IS NULL OR ({seek}))
                AND (CAST(?13 AS BIGINT) IS NULL OR ?13 >= -1)
                AND (CAST(?7 AS BIGINT) IS NULL OR r.created_ms>=?7)
                AND (CAST(?8 AS TEXT) IS NULL OR {DISPLAY_TRIGGER}=?8)
                AND (CAST(?15 AS TEXT) IS NULL OR p.project=?15)
                AND (CAST(?9 AS TEXT) IS NULL OR w.id=?9)
                AND (CAST(?10 AS TEXT) IS NULL OR w.name=?10)
                AND (CAST(?11 AS TEXT) IS NULL OR
                    LOWER(r.id) LIKE LOWER(?11) ESCAPE '!' OR
                    LOWER(e.id) LIKE LOWER(?11) ESCAPE '!' OR
                    LOWER({DISPLAY_TRIGGER}) LIKE LOWER(?11) ESCAPE '!' OR
                    LOWER(p.project) LIKE LOWER(?11) ESCAPE '!' OR
                    LOWER(r.workspace) LIKE LOWER(?11) ESCAPE '!' OR
                    LOWER(r.state) LIKE LOWER(?11) ESCAPE '!' OR
                    LOWER(e.source) LIKE LOWER(?11) ESCAPE '!' OR
                    LOWER(w.name) LIKE LOWER(?11) ESCAPE '!')
                {cutoff} {statuses} {providers} {attention}
            ORDER BY {order} LIMIT ?2 OFFSET ?3"),
            params, |row| {
                let mut run = json!({
                    "run_id":row.get::<String>(0)?, "trigger":row.get::<String>(1)?,"revision":row.get::<i64>(2)?,
                    "workspace":row.get::<String>(3)?,"status":row.get::<String>(4)?,"created_ms":row.get::<i64>(5)?,
                    "deadline_ms":row.get::<i64>(6)?,"status_changed_ms":row.get::<i64>(7)?,
                    "attempts":row.get::<i64>(8)?,"source":row.get::<String>(10)?,
                    "reply_state":row.get::<Option<String>>(11)?,"reply_attempts":row.get::<Option<i64>>(12)?
                });
                if let Some(project) = row.get::<Option<String>>(16)? {
                    run["project_slug"] = json!(project);
                }
                if row.get::<bool>(17)? {
                    run["swarm_schedule"] = json!(true);
                }
                if let Some(delivery) = row.get::<Option<String>>(18)? {
                    run["outcome_delivery"] = json!({
                        "state": delivery,
                        "attempts": row.get::<i64>(19)?,
                    });
                }
                if !summary {
                    run["details"] = json!(row.get::<Option<String>>(9)?);
                }
                if self.paged {
                    run["worker"] = json!(row.get::<Option<String>>(13)?);
                    run["duration_ms"] = json!(row.get::<Option<i64>>(15)?);
                }
                if self.order.0 == Sort::Status {
                    run["cursor_rank"] = json!(row.get::<i64>(14)?);
                }
                Ok(run)
            },
        )?)
    }

    pub(super) fn unmatched(
        &self,
        conn: &Connection,
        org: &str,
        reason: Option<&str>,
    ) -> Result<Vec<Value>> {
        let after = self.cursor.as_ref().map(|(stamp, _)| *stamp);
        let id = self.cursor.as_ref().map(|(_, id)| id.as_str());
        let (seek, order) = self.order.sql("r.received_ms", 4, 5);
        let mut params = params![
            org,
            self.limit,
            self.offset,
            after,
            id,
            self.since,
            reason,
            self.search.as_deref(),
        ]
        .to_vec();
        let providers = self.provider_predicate("r.source", &mut params);
        Ok(conn.query(
            &format!(
                "SELECT r.id,r.source,r.received_ms,r.disposition,p.replay FROM receipts r
            LEFT JOIN event_replays p ON p.original=r.id
            WHERE r.org=?1 AND r.disposition IS NOT NULL
                AND (CAST(?4 AS BIGINT) IS NULL OR ({seek}))
                AND (CAST(?6 AS BIGINT) IS NULL OR r.received_ms>=?6)
                AND (CAST(?7 AS TEXT) IS NULL OR r.disposition=?7)
                AND (CAST(?8 AS TEXT) IS NULL OR
                    LOWER(r.id) LIKE LOWER(?8) ESCAPE '!' OR
                    LOWER(r.source) LIKE LOWER(?8) ESCAPE '!' OR
                    LOWER(r.disposition) LIKE LOWER(?8) ESCAPE '!')
                {providers}
            ORDER BY {order} LIMIT ?2 OFFSET ?3"
            ),
            params,
            |row| {
                Ok(json!({
                    "receipt_id":row.get::<String>(0)?,"source":row.get::<String>(1)?,
                    "received_ms":row.get::<i64>(2)?,"reason":row.get::<Option<String>>(3)?,
                    "replay_receipt_id":row.get::<Option<String>>(4)?
                }))
            },
        )?)
    }
    fn provider_predicate(&self, column: &str, params: &mut Vec<Param>) -> String {
        any_of(
            column,
            "LIKE",
            self.providers
                .iter()
                .map(|provider| format!("{provider}.%")),
            params,
        )
    }
}

#[derive(Serialize)]
pub(crate) struct RunDetail {
    run_id: String,
    trigger: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    project_slug: Option<String>,
    revision: i64,
    workspace: String,
    status: String,
    source: String,
    created_ms: i64,
    deadline_ms: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    timeout_kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    idle_deadline_ms: Option<i64>,
    status_changed_ms: i64,
    duration_ms: Option<i64>,
    attempts: i64,
    worker: Option<String>,
    reply_state: Option<String>,
    reply_attempts: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reply_reconciliation: Option<ReplyControls>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sequence: Option<RunSequence>,
    #[serde(skip_serializing_if = "Option::is_none")]
    session_url: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    swarm_schedule: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    swarm_run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    workflow_outcome: Option<WorkflowResult>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    workflow_notices: Vec<WorkflowNoticeView>,
}

#[derive(Serialize)]
struct WorkflowNoticeView {
    kind: String,
    delivery: String,
    delivery_id: String,
    attempts: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    reconciliation: Option<ReplyControls>,
}

#[derive(Serialize)]
struct WorkflowResult {
    status: Option<String>,
    delivery: Option<String>,
    expires_ms: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    delivery_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    attempts: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reconciliation: Option<ReplyControls>,
}

#[derive(Serialize)]
struct ReplyControls {
    can_retry: bool,
}

#[derive(Serialize)]
struct RunSequence {
    active_position: Option<i64>,
    steps: Vec<RunStep>,
}

#[derive(Serialize)]
struct RunStep {
    id: String,
    status: String,
}

impl Store {
    pub(crate) fn activity_run(&self, org: &str, auth: &str, id: &str) -> Result<RunDetail> {
        let conn = self.lock()?;
        self.require_scopes(&conn, org, auth, &["activity"])?;
        let id = Uuid::parse_str(id)
            .map_err(|_| Fault::NotFound)?
            .to_string();
        // Keep the parent status and its current step on the same database snapshot.
        let mut rows = conn.query(
            &format!("SELECT r.id,{DISPLAY_TRIGGER},r.trigger_revision,r.workspace,r.state,e.source,
                    r.created_ms,r.deadline_ms,r.status_changed_ms,r.attempts,w.name,o.state,o.attempts,{},p.project,
                    CASE WHEN r.state='timed_out' THEN
                        CASE WHEN r.details='agent idle deadline reached' THEN 'idle' ELSE 'runtime' END
                    END, i.idle_until_ms, s.step_name, s.state,
                    CASE WHEN s.state='active' AND s.position=q.position THEN s.position END,
                    target.server_id,r.local_agent_id,r.swarm_schedule IS NOT NULL,
                    CASE WHEN r.swarm_schedule IS NOT NULL AND r.state='succeeded' THEN r.details END
             FROM runs r {PROJECT_REVISION} JOIN receipts e ON e.id=r.receipt AND e.org=r.org
             LEFT JOIN run_idle i ON i.run_id=r.id
             LEFT JOIN workers w ON w.id=r.worker AND w.org=r.org
             LEFT JOIN trigger_session_targets target ON target.run_id=r.id
               AND w.revoked_ms IS NULL AND (r.state='running' OR r.session_available=TRUE)
               AND r.workspace IN (SELECT value FROM json_each(w.workspaces))
             LEFT JOIN reply_outbox o ON o.run_id=r.id AND o.org=r.org
             LEFT JOIN project_run_sequences q ON q.run_id=r.id
               AND (q.step_count>1 OR q.resolved_inputs IS NOT NULL)
             LEFT JOIN project_run_steps s ON s.run_id=q.run_id
             WHERE r.org=?1 AND r.id=?2 ORDER BY s.position", duration_sql(3)),
            params![org, id, now_ms()],
            |row| {
                let step = match row.get::<Option<String>>(17)? {
                    Some(id) => Some(RunStep { id, status: row.get(18)? }),
                    None => None,
                };
                let server: Option<String> = row.get(20)?;
                let agent: Option<String> = row.get(21)?;
                let session_url = server.zip(agent).map(|(server, agent)|
                    format!("pilsner://h/{server}/agent/{agent}"));
                let swarm_run_id = row.get::<Option<String>>(23)?
                    .and_then(|raw|serde_json::from_str::<Value>(&raw).ok())
                    .and_then(|output|super::swarm_schedule::admitted_run(&output).map(str::to_owned));
                Ok((RunDetail {
                    run_id: row.get(0)?,
                    trigger: row.get(1)?,
                    revision: row.get(2)?,
                    workspace: row.get(3)?,
                    status: row.get(4)?,
                    source: row.get(5)?,
                    created_ms: row.get(6)?,
                    deadline_ms: row.get(7)?,
                    status_changed_ms: row.get(8)?,
                    attempts: row.get(9)?,
                    worker: row.get(10)?,
                    reply_state: row.get(11)?,
                    reply_attempts: row.get(12)?,
                    reply_reconciliation: None,
                    duration_ms: row.get(13)?,
                    project_slug: row.get(14)?,
                    timeout_kind: row.get(15)?,
                    idle_deadline_ms: row.get(16)?,
                    sequence: None,
                    session_url,
                    swarm_schedule: row.get(22)?,
                    swarm_run_id,
                    workflow_outcome: None,
                    workflow_notices: vec![],
                }, step, row.get::<Option<i64>>(19)?))
            },
        )?.into_iter();
        let (mut run, first, active) = rows.next().ok_or(Fault::NotFound)?;
        run.workflow_notices = conn.query(
            "SELECT kind,state,delivery_id,attempts FROM workflow_notices
             WHERE run_id=?1 ORDER BY kind LIMIT 3",
            params![run.run_id],
            |r| {
                Ok(WorkflowNoticeView {
                    kind: r.get(0)?,
                    delivery: r.get(1)?,
                    delivery_id: r.get(2)?,
                    attempts: r.get(3)?,
                    reconciliation: None,
                })
            },
        )?;
        run.workflow_outcome = conn
            .query_row(
                "SELECT outcome,delivery_state,expires_ms,
                 CASE WHEN delivery_state IS NOT NULL THEN delivery_id END,
                 CASE WHEN delivery_state IS NOT NULL THEN attempts END
                 FROM workflow_outcomes WHERE run_id=?1",
                params![run.run_id],
                |r| {
                    Ok(WorkflowResult {
                        status: r.get(0)?,
                        delivery: r.get(1)?,
                        expires_ms: r.get(2)?,
                        delivery_id: r.get(3)?,
                        attempts: r.get(4)?,
                        reconciliation: None,
                    })
                },
            )
            .optional()?;
        if run.reply_state.as_deref() == Some("uncertain") {
            match self.require_scopes(&conn, org, auth, &["dispatch"]) {
                Ok(()) => {
                    run.reply_reconciliation = run.reply_attempts.map(|attempts| ReplyControls {
                        can_retry: attempts < crate::replies::ATTEMPTS,
                    })
                }
                Err(Fault::Forbidden) => (),
                Err(error) => return Err(error),
            }
        }
        if let Some(outcome) = &mut run.workflow_outcome
            && outcome.delivery.as_deref() == Some("uncertain")
        {
            match self.require_scopes(&conn, org, auth, &["dispatch"]) {
                Ok(()) => {
                    outcome.reconciliation = Some(ReplyControls {
                        can_retry: outcome
                            .attempts
                            .is_some_and(|n| n < crate::replies::ATTEMPTS)
                            && now_ms() < outcome.expires_ms
                            && super::notification_allowed(&conn, &run.run_id, None)?,
                    });
                }
                Err(Fault::Forbidden) => (),
                Err(error) => return Err(error),
            }
        }
        if run
            .workflow_notices
            .iter()
            .any(|notice| notice.delivery == "uncertain")
            && let Some(outcome) = &run.workflow_outcome
        {
            match self.require_scopes(&conn, org, auth, &["dispatch"]) {
                Ok(()) => {
                    let now = now_ms();
                    for notice in &mut run.workflow_notices {
                        if notice.delivery == "uncertain" {
                            notice.reconciliation = Some(ReplyControls {
                                can_retry: super::workflow_notices::retry_allowed(
                                    &conn,
                                    &run.run_id,
                                    &notice.kind,
                                    notice.attempts,
                                    outcome.expires_ms,
                                    outcome.status.is_some(),
                                    now,
                                )?,
                            });
                        }
                    }
                }
                Err(Fault::Forbidden) => (),
                Err(error) => return Err(error),
            }
        }
        if let Some(first) = first {
            let mut sequence = RunSequence {
                active_position: active,
                steps: vec![first],
            };
            for (_, step, active) in rows {
                sequence.steps.push(step.ok_or(Fault::Internal)?);
                sequence.active_position = sequence.active_position.or(active);
            }
            run.sequence = Some(sequence);
        }
        Ok(run)
    }

    pub(crate) fn activity_page(
        &self,
        org: &str,
        view: View,
        window: Window,
        filters: Filters<'_>,
    ) -> Result<Page> {
        let valid = match view {
            View::Runs => {
                filters.reason.is_none()
                    && (filters.daemon.is_none() || filters.worker.is_none())
                    && filters
                        .daemon
                        .is_none_or(|id| id.len() == 36 && Uuid::parse_str(id).is_ok())
                    && filters.worker.is_none_or(model::valid_slug)
                    && filters.trigger.is_none_or(model::valid_slug)
                    && filters.project.is_none_or(model::valid_slug)
            }
            View::Unmatched => {
                window.order.0 == Sort::ReceivedAt
                    && filters.trigger.is_none()
                    && filters.project.is_none()
                    && filters.statuses.is_empty()
                    && !filters.needs_attention
                    && filters.worker.is_none()
                    && filters.daemon.is_none()
                    && filters.reason.is_none_or(|r| {
                        matches!(r, "no_trigger_for_source" | "trigger_filters_rejected")
                    })
            }
        };
        if !valid {
            return Err(Fault::Invalid(
                "Invalid filters for this activity view.".into(),
            ));
        }
        let conn = self.lock()?;
        require_org(&conn, org)?;
        let (mut rows, stamp, id) = match view {
            View::Runs => (
                window.runs(&conn, org, &filters, true)?,
                "created_ms",
                "run_id",
            ),
            View::Unmatched => (
                window.unmatched(&conn, org, filters.reason)?,
                "received_ms",
                "receipt_id",
            ),
        };
        let next_cursor = if rows.len() == window.limit as usize {
            rows.pop();
            let last = rows.last().ok_or(Fault::Internal)?;
            let rank = match window.order.0 {
                Sort::Status => {
                    format!("{}:", last["cursor_rank"].as_i64().ok_or(Fault::Internal)?)
                }
                Sort::Duration => format!(
                    "{}:{}:",
                    window.as_of,
                    last["duration_ms"]
                        .as_i64()
                        .map_or_else(|| "missing".to_owned(), |n| n.to_string())
                ),
                Sort::ReceivedAt => String::new(),
            };
            Some(format!(
                "{}{rank}{}:{}",
                window.order.prefix(),
                last[stamp].as_i64().ok_or(Fault::Internal)?,
                last[id].as_str().ok_or(Fault::Internal)?
            ))
        } else {
            None
        };
        if window.order.0 == Sort::Status {
            for row in &mut rows {
                if let Some(fields) = row.as_object_mut() {
                    fields.remove("cursor_rank");
                }
            }
        }
        let (runs, unmatched) = match view {
            View::Runs => (rows, Vec::new()),
            View::Unmatched => (Vec::new(), rows),
        };
        Ok(Page {
            runs,
            unmatched,
            next_cursor,
        })
    }
}

const PROVIDERS: &[&str] = &[
    "github", "discord", "slack", "linear", "telegram", "whatsapp", "signal", "schedule",
    "webhook", "manual",
];
const STATUSES: &[&str] = &[
    "queued",
    "leased",
    "running",
    "succeeded",
    "failed",
    "interrupted",
    "timed_out",
    "rejected",
];

pub(crate) fn statuses(raw: Option<&str>) -> Result<Vec<&'static str>> {
    parse_choices(raw, STATUSES, "status")
}

fn parse_choices(
    raw: Option<&str>,
    allowed: &[&'static str],
    label: &str,
) -> Result<Vec<&'static str>> {
    let Some(raw) = raw else {
        return Ok(Vec::new());
    };
    let invalid = || Fault::Invalid(format!("Invalid activity {label} selection."));
    if raw.len() > 256 || raw.chars().any(char::is_control) {
        return Err(invalid());
    }
    let mut choices = Vec::new();
    for part in raw.split(',').map(str::trim) {
        let choice = allowed
            .iter()
            .copied()
            .find(|value| *value == part)
            .ok_or_else(invalid)?;
        if !choices.contains(&choice) {
            choices.push(choice);
        }
    }
    Ok(choices)
}

// Column and operator come from the query; every filter value is a bound parameter.
fn any_of(
    column: &str,
    op: &str,
    choices: impl IntoIterator<Item = impl AsRef<str>>,
    params: &mut Vec<Param>,
) -> String {
    let clauses: Vec<_> = choices
        .into_iter()
        .map(|value| {
            params.push(Param::new(&value.as_ref()));
            format!("{column} {op} ?{}", params.len())
        })
        .collect();
    if clauses.is_empty() {
        String::new()
    } else {
        format!("AND ({})", clauses.join(" OR "))
    }
}

fn search_pattern(search: Option<&str>) -> Result<Option<String>> {
    let Some(search) = search else {
        return Ok(None);
    };
    if search.len() > 120 || search.chars().any(char::is_control) {
        return Err(Fault::Invalid(
            "Activity search must be at most 120 bytes without control characters.".into(),
        ));
    }
    let search = search.trim();
    if search.is_empty() {
        return Ok(None);
    }
    let mut pattern = String::from("%");
    for c in search.chars() {
        if matches!(c, '%' | '_' | '!') {
            pattern.push('!');
        }
        pattern.push(c);
    }
    pattern.push('%');
    Ok(Some(pattern))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        model::Event,
        store::{Report, ReportContext},
    };

    #[test]
    fn search_escapes_pattern_syntax_and_rejects_excess_input() {
        assert_eq!(
            search_pattern(Some("  a_%!  ")).unwrap().as_deref(),
            Some("%a!_!%!!%")
        );
        assert_eq!(search_pattern(Some("   ")).unwrap(), None);
        assert!(search_pattern(Some(&"a".repeat(121))).is_err());
        assert!(search_pattern(Some("a\nb")).is_err());
    }

    fn session_target(store: Store) {
        store.create_org("demo", "Demo").unwrap();
        store.create_org("other", "Other").unwrap();
        let activity = store.issue_key("demo", vec!["activity".into()]).unwrap();
        let foreign = store.issue_key("other", vec!["activity".into()]).unwrap();
        let worker = store
            .enroll("demo", "test", ["fixture".into()].into())
            .unwrap();
        store.save_trigger("demo","session",
            "name: session\non: {manual.run: {}}\nrun:\n  target: {workspace: fixture}\n  agent: {provider: codex}\n  prompt: fixture\n",
            Some(0)).unwrap();
        let event = Event::manual(None, String::new(), Default::default());
        let run = store
            .ingest("demo", Some("session"), "one", event)
            .unwrap()
            .run_ids
            .remove(0);
        let job = store
            .claim(&worker.id, &worker.token, now_ms())
            .unwrap()
            .unwrap();
        let server = "srv_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let agent = "agt_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let report = Report {
            lease_token: job.lease_token,
            status: "running".into(),
            output: None,
            agent_id: Some(agent.into()),
            session_available: false,
        };
        store
            .report_with_projects(
                &worker.id,
                &run,
                &worker.token,
                report.clone(),
                now_ms(),
                ReportContext {
                    session_server: Some(server),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(store.activity_run("demo", &foreign.token, &run).is_err());
        let detail = || store.activity_run("demo", &activity.token, &run).unwrap();
        assert_eq!(
            detail().session_url,
            Some(format!("pilsner://h/{server}/agent/{agent}"))
        );
        assert!(matches!(
            store.report_with_projects(
                &worker.id,
                &run,
                &worker.token,
                report,
                now_ms(),
                ReportContext {
                    session_server: Some("srv_cccccccccccccccccccccccccccccccc"),
                    ..Default::default()
                }
            ),
            Err(Fault::Conflict(_))
        ));
        store.revoke_worker("demo", &worker.id).unwrap();
        assert!(detail().session_url.is_none());
    }

    #[test]
    fn sqlite_trigger_session_target_is_activity_scoped() {
        let dir = tempfile::tempdir().unwrap();
        session_target(
            Store::open(
                &dir.path().join("session.sqlite"),
                "fixture-session-bootstrap",
            )
            .unwrap(),
        )
    }

    #[test]
    #[ignore = "requires an isolated PostgreSQL database and PILSNER_TEST_POSTGRES_URL"]
    fn postgres_trigger_session_target_is_activity_scoped() {
        let dsn = std::env::var("PILSNER_TEST_POSTGRES_URL").unwrap();
        session_target(Store::open_postgres(&dsn, "fixture-session-bootstrap").unwrap())
    }
}
