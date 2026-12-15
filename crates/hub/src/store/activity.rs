use super::{Connection, Fault, Result, Store, model, now_ms, params, require_org};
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

// PostgreSQL infers the cursor parameter type from its first comparison.
// Keep both the seek expression and the selected rank aligned with Rust i64.
const STATUS_RANK: &str = "CAST(CASE r.state WHEN 'succeeded' THEN 0 WHEN 'rejected' THEN 1 WHEN 'interrupted' THEN 2 WHEN 'timed_out' THEN 3 WHEN 'failed' THEN 4 WHEN 'running' THEN 5 WHEN 'leased' THEN 6 WHEN 'queued' THEN 7 ELSE 8 END AS BIGINT)";

impl Order {
    fn prefix(self) -> &'static str {
        match (self.0, self.1) {
            (Sort::ReceivedAt, Direction::Desc) => "",
            (Sort::ReceivedAt, Direction::Asc) => "a:",
            (Sort::Status, Direction::Desc) => "sd:",
            (Sort::Status, Direction::Asc) => "sa:",
        }
    }

    fn sql(self, stamp: &'static str, stamp_param: usize, id_param: usize) -> (String, String) {
        let (op, direction) = match self.1 {
            Direction::Desc => ("<", "DESC"),
            Direction::Asc => (">", "ASC"),
        };
        let date =
            format!("{stamp}{op}?{stamp_param} OR ({stamp}=?{stamp_param} AND r.id>?{id_param})");
        let sequence = format!("{stamp} {direction},r.id");
        if self.0 == Sort::Status {
            (
                format!("{STATUS_RANK}{op}?15 OR ({STATUS_RANK}=?15 AND ({date}))"),
                format!("{STATUS_RANK} {direction},{sequence}"),
            )
        } else {
            (date, sequence)
        }
    }
}

pub(crate) struct Window {
    limit: i64,
    offset: i64,
    cursor: Option<(i64, String)>,
    rank: Option<i64>,
    order: Order,
    source: Option<String>,
    since: Option<i64>,
    search: Option<String>,
    paged: bool,
}

#[derive(Default)]
pub(crate) struct Filters<'a> {
    pub status: Option<&'a str>,
    pub trigger: Option<&'a str>,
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
            order: Order::default(),
            source: None,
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
        let cursor = cursor
            .map(|raw| {
                if raw.len() > 64 {
                    return Err(invalid());
                }
                let mut raw = raw.strip_prefix(order.prefix()).ok_or_else(invalid)?;
                if order.0 == Sort::Status {
                    let (value, tail) = raw.split_once(':').ok_or_else(invalid)?;
                    rank = Some(
                        value
                            .parse::<i64>()
                            .ok()
                            .filter(|n| (0..=8).contains(n))
                            .ok_or_else(invalid)?,
                    );
                    raw = tail;
                }
                let (stamp, id) = raw.split_once(':').ok_or_else(invalid)?;
                let stamp = stamp
                    .parse::<i64>()
                    .ok()
                    .filter(|n| *n >= 0)
                    .ok_or_else(invalid)?;
                let id = Uuid::parse_str(id).map_err(|_| invalid())?.to_string();
                Ok((stamp, id))
            })
            .transpose()?;
        let source = match provider {
            None => None,
            Some(
                kind @ ("github" | "discord" | "slack" | "linear" | "schedule" | "webhook"
                | "manual"),
            ) => Some(format!("{kind}.%")),
            _ => return Err(Fault::Invalid("Unknown activity provider.".into())),
        };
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
            order,
            source,
            since: days.map(|days| now_ms().saturating_sub(days * 86_400_000)),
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
        let (seek, order) = self.order.sql("r.created_ms", 6, 7);
        Ok(conn.query(
            &format!("SELECT r.id,r.trigger_name,r.trigger_revision,r.workspace,r.state,
            r.created_ms,r.deadline_ms,r.status_changed_ms,r.attempts,
            CASE WHEN ?5 THEN NULL ELSE r.details END,e.source,o.state,o.attempts,w.name,
            {STATUS_RANK} FROM runs r
            JOIN receipts e ON r.receipt=e.id LEFT JOIN reply_outbox o ON o.run_id=r.id AND o.org=r.org
            LEFT JOIN workers w ON ?14 AND w.id=r.worker AND w.org=r.org
            WHERE r.org=?1 AND (CAST(?4 AS TEXT) IS NULL OR r.state=?4)
                AND (CAST(?6 AS BIGINT) IS NULL OR ({seek}))
                AND (CAST(?15 AS BIGINT) IS NULL OR ?15 BETWEEN 0 AND 8)
                AND (CAST(?8 AS TEXT) IS NULL OR e.source LIKE ?8)
                AND (CAST(?9 AS BIGINT) IS NULL OR r.created_ms>=?9)
                AND (CAST(?10 AS TEXT) IS NULL OR r.trigger_name=?10)
                AND (CAST(?11 AS TEXT) IS NULL OR w.id=?11)
                AND (CAST(?12 AS TEXT) IS NULL OR w.name=?12)
                AND (CAST(?13 AS TEXT) IS NULL OR
                    LOWER(r.id) LIKE LOWER(?13) ESCAPE '!' OR
                    LOWER(e.id) LIKE LOWER(?13) ESCAPE '!' OR
                    LOWER(r.trigger_name) LIKE LOWER(?13) ESCAPE '!' OR
                    LOWER(r.workspace) LIKE LOWER(?13) ESCAPE '!' OR
                    LOWER(r.state) LIKE LOWER(?13) ESCAPE '!' OR
                    LOWER(e.source) LIKE LOWER(?13) ESCAPE '!' OR
                    LOWER(w.name) LIKE LOWER(?13) ESCAPE '!')
            ORDER BY {order} LIMIT ?2 OFFSET ?3"),
            params![org,self.limit,self.offset,filters.status,summary,after,id,self.source.as_deref(),self.since,filters.trigger,
                filters.daemon,filters.worker,self.search.as_deref(),self.paged,self.rank], |row| {
                let mut run = json!({
                    "run_id":row.get::<String>(0)?, "trigger":row.get::<String>(1)?,"revision":row.get::<i64>(2)?,
                    "workspace":row.get::<String>(3)?,"status":row.get::<String>(4)?,"created_ms":row.get::<i64>(5)?,
                    "deadline_ms":row.get::<i64>(6)?,"status_changed_ms":row.get::<i64>(7)?,
                    "attempts":row.get::<i64>(8)?,"source":row.get::<String>(10)?,
                    "reply_state":row.get::<Option<String>>(11)?,"reply_attempts":row.get::<Option<i64>>(12)?
                });
                if !summary {
                    run["details"] = json!(row.get::<Option<String>>(9)?);
                }
                if self.paged {
                    run["worker"] = json!(row.get::<Option<String>>(13)?);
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
        Ok(conn.query(
            &format!(
                "SELECT r.id,r.source,r.received_ms,r.disposition,p.replay FROM receipts r
            LEFT JOIN event_replays p ON p.original=r.id
            WHERE r.org=?1 AND r.disposition IS NOT NULL
                AND (CAST(?4 AS BIGINT) IS NULL OR ({seek}))
                AND (CAST(?6 AS TEXT) IS NULL OR r.source LIKE ?6)
                AND (CAST(?7 AS BIGINT) IS NULL OR r.received_ms>=?7)
                AND (CAST(?8 AS TEXT) IS NULL OR r.disposition=?8)
                AND (CAST(?9 AS TEXT) IS NULL OR
                    LOWER(r.id) LIKE LOWER(?9) ESCAPE '!' OR
                    LOWER(r.source) LIKE LOWER(?9) ESCAPE '!' OR
                    LOWER(r.disposition) LIKE LOWER(?9) ESCAPE '!')
            ORDER BY {order} LIMIT ?2 OFFSET ?3"
            ),
            params![
                org,
                self.limit,
                self.offset,
                after,
                id,
                self.source.as_deref(),
                self.since,
                reason,
                self.search.as_deref()
            ],
            |row| {
                Ok(json!({
                    "receipt_id":row.get::<String>(0)?,"source":row.get::<String>(1)?,
                    "received_ms":row.get::<i64>(2)?,"reason":row.get::<Option<String>>(3)?,
                    "replay_receipt_id":row.get::<Option<String>>(4)?
                }))
            },
        )?)
    }
}

impl Store {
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
                    && filters.status.is_none_or(|s| {
                        matches!(
                            s,
                            "queued"
                                | "leased"
                                | "running"
                                | "succeeded"
                                | "failed"
                                | "interrupted"
                                | "timed_out"
                                | "rejected"
                        )
                    })
            }
            View::Unmatched => {
                window.order.0 == Sort::ReceivedAt
                    && filters.trigger.is_none()
                    && filters.status.is_none()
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
            let rank = if window.order.0 == Sort::Status {
                format!("{}:", last["cursor_rank"].as_i64().ok_or(Fault::Internal)?)
            } else {
                String::new()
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
    use super::search_pattern;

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
}
