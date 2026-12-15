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

pub(crate) struct Window {
    limit: i64,
    offset: i64,
    cursor: Option<(i64, String)>,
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
    ) -> Result<Self> {
        let invalid = || Fault::Invalid("Invalid activity cursor.".into());
        let cursor = cursor
            .map(|raw| {
                if raw.len() > 56 {
                    return Err(invalid());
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
        Ok(conn.query(
            "SELECT r.id,r.trigger_name,r.trigger_revision,r.workspace,r.state,
            r.created_ms,r.deadline_ms,r.status_changed_ms,r.attempts,
            CASE WHEN ?5 THEN NULL ELSE r.details END,e.source,o.state,o.attempts,w.name FROM runs r
            JOIN receipts e ON r.receipt=e.id LEFT JOIN reply_outbox o ON o.run_id=r.id AND o.org=r.org
            LEFT JOIN workers w ON ?14 AND w.id=r.worker AND w.org=r.org
            WHERE r.org=?1 AND (CAST(?4 AS TEXT) IS NULL OR r.state=?4)
                AND (CAST(?6 AS BIGINT) IS NULL OR r.created_ms<?6 OR (r.created_ms=?6 AND r.id>?7))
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
            ORDER BY r.created_ms DESC,r.id LIMIT ?2 OFFSET ?3",
            params![org,self.limit,self.offset,filters.status,summary,after,id,self.source.as_deref(),self.since,filters.trigger,
                filters.daemon,filters.worker,self.search.as_deref(),self.paged], |row| {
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
        Ok(conn.query(
            "SELECT r.id,r.source,r.received_ms,r.disposition,p.replay FROM receipts r
            LEFT JOIN event_replays p ON p.original=r.id
            WHERE r.org=?1 AND r.disposition IS NOT NULL
                AND (CAST(?4 AS BIGINT) IS NULL OR r.received_ms<?4 OR (r.received_ms=?4 AND r.id>?5))
                AND (CAST(?6 AS TEXT) IS NULL OR r.source LIKE ?6)
                AND (CAST(?7 AS BIGINT) IS NULL OR r.received_ms>=?7)
                AND (CAST(?8 AS TEXT) IS NULL OR r.disposition=?8)
                AND (CAST(?9 AS TEXT) IS NULL OR
                    LOWER(r.id) LIKE LOWER(?9) ESCAPE '!' OR
                    LOWER(r.source) LIKE LOWER(?9) ESCAPE '!' OR
                    LOWER(r.disposition) LIKE LOWER(?9) ESCAPE '!')
            ORDER BY r.received_ms DESC,r.id LIMIT ?2 OFFSET ?3",
            params![org,self.limit,self.offset,after,id,self.source.as_deref(),self.since,reason,self.search.as_deref()],
            |row| Ok(json!({
                "receipt_id":row.get::<String>(0)?,"source":row.get::<String>(1)?,
                "received_ms":row.get::<i64>(2)?,"reason":row.get::<Option<String>>(3)?,
                "replay_receipt_id":row.get::<Option<String>>(4)?
            })),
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
                filters.trigger.is_none()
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
            Some(format!(
                "{}:{}",
                last[stamp].as_i64().ok_or(Fault::Internal)?,
                last[id].as_str().ok_or(Fault::Internal)?
            ))
        } else {
            None
        };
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
