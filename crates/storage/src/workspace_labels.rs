//! Transactional workspace label catalog, assignments and replay journal.
use super::Store;
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde_json::{Value, json};

const JOURNAL: i64 = 256;
const MAX_NAME_BYTES: usize = 4096;
const EMPTY: &str = "label_name_empty: Label name cannot be empty";
const MISSING: &str = "label_not_found: Label not found";
const TAKEN: &str = "label_name_taken: A label with that name already exists";
const WORKSPACE_MISSING: &str = "workspace_not_found: Workspace not found";

type Outcome = (Value, Option<Value>, Vec<String>);

impl Store {
    pub fn workspace_labels(&mut self, request: &Value, generation: &str) -> Result<Outcome> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (response, change, workspaces) = match request["type"].as_str() {
            Some("workspace.label.list.request") => (list(&tx, request, generation)?, None, vec![]),
            Some("workspace.label.assignment.set.request") => assign(&tx, request)?,
            Some("workspace.label.update.request") => update(&tx, request)?,
            Some("workspace.label.delete.request") => delete(&tx, request)?,
            Some("workspace.label.delete.inspect.request") => {
                let key = label_key(&name(request.get("name"))?);
                let count = assignments(&tx, &key)?.len();
                (json!({"affectedWorkspaceCount":count}), None, vec![])
            }
            _ => anyhow::bail!("Unknown workspace label request"),
        };
        let change = change
            .map(|change| publish(&tx, change, generation))
            .transpose()?;
        tx.commit()?;
        Ok((response, change, workspaces))
    }
}

fn assign(db: &Connection, request: &Value) -> Result<Outcome> {
    let id = request["workspaceId"]
        .as_str()
        .filter(|s| !s.is_empty())
        .context(WORKSPACE_MISSING)?;
    let label = &request["label"];
    let requested = name(label.get("name"))?;
    let color = color(&label["color"])?;
    let key = label_key(&requested);
    let assigned = request["assigned"]
        .as_bool()
        .context("Invalid label assignment")?;
    let stored: Option<String> = db.query_row(
        "SELECT json_extract(metadata,'$.labels') FROM workspaces WHERE id=?1 AND archived=0 AND archived_at IS NULL",
        [id],
        |row| row.get(0),
    ).optional()?.context(WORKSPACE_MISSING)?;
    let mut labels = stored_labels(stored)?;
    let existing = definition(db, &key)?;
    let create = existing.is_none() && assigned;
    let label = existing.unwrap_or_else(|| json!({"name":requested,"color":color}));
    let position = labels.iter().position(|label| label_key(label) == key);
    let changed = match (assigned, position) {
        (true, None) => {
            labels.push(
                label["name"]
                    .as_str()
                    .context("Invalid label in catalog")?
                    .to_owned(),
            );
            true
        }
        (false, Some(index)) => {
            labels.remove(index);
            true
        }
        _ => false,
    };
    let mut workspaces = vec![];
    if changed {
        write_assignments(db, id, &labels, &now(db)?)?;
        workspaces.push(id.to_owned());
    }
    if create {
        db.execute(
            "INSERT INTO workspace_labels(key,name,color) VALUES(?1,?2,?3)",
            params![key, requested, color],
        )?;
    }
    Ok((
        json!({"label":label,"workspaceLabels":labels}),
        create.then(|| json!({"kind":"upsert","label":label,"created":true})),
        workspaces,
    ))
}

fn update(db: &Connection, request: &Value) -> Result<Outcome> {
    let key = label_key(&name(request.get("name"))?);
    let target = request.get("newName").map(|v| name(Some(v))).transpose()?;
    let recolor = request.get("color").map(color).transpose()?;
    let old = definition(db, &key)?.context(MISSING)?;
    let old_name = old["name"].as_str().context("Invalid label in catalog")?;
    let old_color = old["color"].as_str().context("Invalid label in catalog")?;
    let next_name = target.as_deref().unwrap_or(old_name);
    let next_key = label_key(next_name);
    let next_color = recolor.unwrap_or(old_color);
    ensure!(
        key == next_key || definition(db, &next_key)?.is_none(),
        TAKEN
    );
    let rename = next_name != old_name;
    if !rename && next_color == old_color {
        return Ok((
            json!({"label":old,"affectedWorkspaceCount":0}),
            None,
            vec![],
        ));
    }
    db.execute(
        "UPDATE workspace_labels SET key=?2,name=?3,color=?4 WHERE key=?1",
        params![key, next_key, next_name, next_color],
    )?;
    let workspaces = if rename {
        rewrite(db, &key, Some(next_name))?
    } else {
        vec![]
    };
    let label = json!({"name":next_name,"color":next_color});
    let mut change = json!({"kind":"upsert","label":label});
    if rename {
        change["previousName"] = json!(old_name);
    }
    Ok((
        json!({"label":label,"affectedWorkspaceCount":workspaces.len()}),
        Some(change),
        workspaces,
    ))
}

fn delete(db: &Connection, request: &Value) -> Result<Outcome> {
    let key = label_key(&name(request.get("name"))?);
    let Some(label) = definition(db, &key)? else {
        return Ok((json!({"affectedWorkspaceCount":0}), None, vec![]));
    };
    let workspaces = rewrite(db, &key, None)?;
    db.execute("DELETE FROM workspace_labels WHERE key=?1", [key])?;
    Ok((
        json!({"affectedWorkspaceCount":workspaces.len()}),
        Some(json!({"kind":"remove","name":label["name"]})),
        workspaces,
    ))
}

fn definition(db: &Connection, key: &str) -> Result<Option<Value>> {
    Ok(db
        .query_row(
            "SELECT name,color FROM workspace_labels WHERE key=?1",
            [key],
            label_row,
        )
        .optional()?)
}

fn label_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    Ok(json!({"name":row.get::<_,String>(0)?,"color":row.get::<_,String>(1)?}))
}

fn assignments(db: &Connection, key: &str) -> Result<Vec<(String, Vec<String>)>> {
    let mut stmt = db.prepare(
        "SELECT id,json_extract(metadata,'$.labels') FROM workspaces
         WHERE json_type(metadata,'$.labels')='array' ORDER BY id",
    )?;
    let mut rows = stmt.query([])?;
    let mut matching = vec![];
    while let Some(row) = rows.next()? {
        let labels = stored_labels(row.get(1)?)?;
        if labels.iter().any(|label| label_key(label) == key) {
            matching.push((row.get(0)?, labels));
        }
    }
    Ok(matching)
}

fn stored_labels(raw: Option<String>) -> Result<Vec<String>> {
    raw.map(|raw| serde_json::from_str(&raw).context("Invalid stored workspace labels"))
        .transpose()
        .map(Option::unwrap_or_default)
}

fn rewrite(db: &Connection, key: &str, target: Option<&str>) -> Result<Vec<String>> {
    let mut ids = vec![];
    let now = now(db)?;
    for (id, labels) in assignments(db, key)? {
        let labels: Vec<_> = labels
            .into_iter()
            .filter_map(|label| {
                if label_key(&label) == key {
                    target.map(str::to_owned)
                } else {
                    Some(label)
                }
            })
            .collect();
        write_assignments(db, &id, &labels, &now)?;
        ids.push(id);
    }
    Ok(ids)
}

fn now(db: &Connection) -> Result<String> {
    Ok(
        db.query_row("SELECT strftime('%Y-%m-%dT%H:%M:%fZ','now')", [], |row| {
            row.get(0)
        })?,
    )
}

fn write_assignments(db: &Connection, id: &str, labels: &[String], now: &str) -> Result<()> {
    if labels.is_empty() {
        db.execute(
            "UPDATE workspaces SET metadata=json_set(json_remove(metadata,'$.labels'),
             '$.updatedAt',?2) WHERE id=?1",
            params![id, now],
        )?;
    } else {
        db.execute(
            "UPDATE workspaces SET metadata=json_set(metadata,'$.labels',json(?2),
             '$.updatedAt',?3) WHERE id=?1",
            params![id, serde_json::to_string(labels)?, now],
        )?;
    }
    Ok(())
}

fn publish(db: &Connection, mut change: Value, generation: &str) -> Result<Value> {
    let seq: i64 = db.query_row(
        "INSERT INTO workspace_label_events(data) VALUES(?1) RETURNING seq",
        [change.to_string()],
        |row| row.get(0),
    )?;
    db.execute(
        "DELETE FROM workspace_label_events WHERE seq<=?1",
        [seq - JOURNAL],
    )?;
    // A creation and a recolor are both upserts on the wire. Only the
    // journal needs to distinguish them when folding subsequent removals.
    change
        .as_object_mut()
        .context("invalid label change")?
        .remove("created");
    change["generation"] = json!(generation);
    change["seq"] = json!(seq);
    Ok(change)
}

fn list(db: &Connection, request: &Value, generation: &str) -> Result<Value> {
    let (head, oldest): (i64, i64) = db.query_row(
        "SELECT coalesce(max(seq),0),coalesce(min(seq),1) FROM workspace_label_events",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let cursor = &request["sync"];
    let after = cursor["afterSeq"].as_i64().filter(|&after| {
        cursor["generation"] == generation && (oldest - 1..=head).contains(&after)
    });
    let (mode, labels, removals) = if let Some(after) = after {
        let (labels, removals) = changes_since(db, after)?;
        ("changes", labels, removals)
    } else {
        let mut stmt = db.prepare("SELECT name,color FROM workspace_labels ORDER BY rowid")?;
        let labels = stmt
            .query_map([], label_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        ("snapshot", labels, vec![])
    };
    Ok(
        json!({"labels":labels,"sync":{"mode":mode,"generation":generation,"headSeq":head,"removals":removals}}),
    )
}

fn changes_since(db: &Connection, after: i64) -> Result<(Vec<Value>, Vec<Value>)> {
    let mut stmt = db.prepare(
        "SELECT seq,data FROM workspace_label_events WHERE seq>?1 ORDER BY seq LIMIT ?2",
    )?;
    let mut rows = stmt.query(params![after, JOURNAL])?;
    // Keep the relative order of replay changes, including updates to existing keys.
    let mut upserts: Vec<(String, Value)> = vec![];
    let mut removals: Vec<(String, Value)> = vec![];
    let mut at_cursor = std::collections::HashMap::new();
    while let Some(row) = rows.next()? {
        let seq: i64 = row.get(0)?;
        let change: Value = serde_json::from_str(row.get_ref(1)?.as_str()?)?;
        let removed = if change["kind"] == "remove" {
            change["name"].as_str()
        } else {
            change["previousName"].as_str()
        };
        if let Some(removed) = removed {
            let key = label_key(removed);
            if let Some(index) = upserts.iter().position(|(k, _)| k == &key) {
                upserts.remove(index);
            }
            if *at_cursor.entry(key.clone()).or_insert(true) {
                set_ordered(&mut removals, key, json!({"name":removed,"seq":seq}));
            }
        }
        if change["kind"] == "upsert" {
            let label = change["label"].clone();
            let key = label_key(
                label["name"]
                    .as_str()
                    .context("Invalid workspace label journal")?,
            );
            at_cursor
                .entry(key.clone())
                .or_insert(change["created"] != true && change.get("previousName").is_none());
            removals.retain(|(k, _)| k != &key);
            set_ordered(&mut upserts, key, label);
        }
    }
    Ok((
        upserts.into_iter().map(|(_, v)| v).collect(),
        removals.into_iter().map(|(_, v)| v).collect(),
    ))
}

fn set_ordered(items: &mut Vec<(String, Value)>, key: String, value: Value) {
    if let Some(existing) = items.iter_mut().find(|(k, _)| k == &key) {
        existing.1 = value;
    } else {
        items.push((key, value));
    }
}

fn name(value: Option<&Value>) -> Result<String> {
    let raw = value.and_then(Value::as_str).context(EMPTY)?;
    ensure!(raw.len() <= MAX_NAME_BYTES, "Label name is too long");
    let normalized = normalize(raw);
    ensure!(!normalized.is_empty(), EMPTY);
    ensure!(!normalized.contains('\0'), "Invalid workspace label name");
    Ok(normalized)
}

fn normalize(name: &str) -> String {
    name.split(|ch: char| ch == '\u{feff}' || (ch != '\u{85}' && ch.is_whitespace()))
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn label_key(name: &str) -> String {
    normalize(name).to_lowercase()
}

fn color(value: &Value) -> Result<&str> {
    value
        .as_str()
        .filter(|color| {
            matches!(
                *color,
                "violet"
                    | "sky"
                    | "emerald"
                    | "orange"
                    | "pink"
                    | "indigo"
                    | "teal"
                    | "red"
                    | "amber"
                    | "blue"
            )
        })
        .context("Invalid workspace label color")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Workspace;

    fn fixture() -> Result<(tempfile::TempDir, Store, String, String)> {
        let temp = tempfile::tempdir()?;
        let mut db = Store::open(&temp.path().join("host.db"))?;
        let cwd = temp.path().to_string_lossy().into_owned();
        let project = db.register(&cwd, "source", false)?;
        let create = |db: &mut Store, name: &str| {
            db.create_workspace(
                name,
                Workspace {
                    id: String::new(),
                    project_id: project.id.clone(),
                    name: name.into(),
                    cwd: cwd.clone(),
                    kind: "directory".into(),
                    archived: false,
                    background: false,
                },
            )
        };
        let live = create(&mut db, "live")?.id;
        let archived = create(&mut db, "old")?.id;
        db.0.execute(
            "UPDATE workspaces SET metadata=json(?2) WHERE id=?1",
            params![live, json!({"branch":"main","updatedAt":"old"}).to_string()],
        )?;
        Ok((temp, db, live, archived))
    }

    fn apply(
        db: &mut Store,
        workspace: &str,
        name: &str,
        color: &str,
        assigned: bool,
    ) -> Result<Outcome> {
        db.workspace_labels(
            &json!({"type":"workspace.label.assignment.set.request","workspaceId":workspace,
            "label":{"name":name,"color":color},"assigned":assigned}),
            "fixture",
        )
    }

    fn request(db: &mut Store, method: &str, fields: Value) -> Result<Outcome> {
        let mut request = fields;
        request["type"] = json!(format!("workspace.label.{method}.request"));
        db.workspace_labels(&request, "fixture")
    }

    fn metadata(db: &Store, workspace: &str) -> Result<Value> {
        let data: String = db.0.query_row(
            "SELECT metadata FROM workspaces WHERE id=?1",
            [workspace],
            |r| r.get(0),
        )?;
        Ok(serde_json::from_str(&data)?)
    }

    #[test]
    fn assigns_using_catalog_identity_and_retains_unrelated_workspace_metadata() -> Result<()> {
        let (_temp, mut db, live, _) = fixture()?;
        let (response, event, changed) =
            apply(&mut db, &live, "  Build \u{a0} Status ", "sky", true)?;
        assert_eq!(response["workspaceLabels"], json!(["Build Status"]));
        assert_eq!(changed.as_slice(), std::slice::from_ref(&live));
        assert_eq!(
            event.unwrap(),
            json!({"kind":"upsert","label":{"name":"Build Status","color":"sky"},"generation":"fixture","seq":1})
        );
        let first = metadata(&db, &live)?;
        assert_eq!(first["branch"], "main");
        assert_ne!(first["updatedAt"], "old");

        let (response, event, changed) = apply(&mut db, &live, "BUILD STATUS", "blue", true)?;
        assert_eq!(
            response["label"],
            json!({"name":"Build Status","color":"sky"})
        );
        assert!(changed.is_empty() && event.is_none());
        assert_eq!(metadata(&db, &live)?, first);
        let (response, event, changed) = apply(&mut db, &live, "build status", "blue", false)?;
        assert_eq!(response["workspaceLabels"], json!([]));
        assert!(event.is_none());
        assert_eq!(changed.as_slice(), std::slice::from_ref(&live));
        assert!(metadata(&db, &live)?.get("labels").is_none());

        let (response, event, changed) = apply(&mut db, &live, "Unused", "pink", false)?;
        assert_eq!(response["label"]["name"], "Unused");
        assert!(event.is_none() && changed.is_empty());
        let (snapshot, _, _) = request(&mut db, "list", json!({}))?;
        assert_eq!(snapshot["labels"].as_array().unwrap().len(), 1);
        assert_eq!(snapshot["sync"]["headSeq"], 1);
        Ok(())
    }

    #[test]
    fn rename_edits_archived_assignments_and_collision_changes_nothing() -> Result<()> {
        let (_temp, mut db, live, archived) = fixture()?;
        apply(&mut db, &live, "Blocked", "violet", true)?;
        apply(&mut db, &archived, "Blocked", "violet", true)?;
        apply(&mut db, &live, "Already here", "teal", true)?;
        db.0.execute("UPDATE workspaces SET archived=1 WHERE id=?1", [&archived])?;
        assert_eq!(
            apply(&mut db, &archived, "Blocked", "sky", false)
                .unwrap_err()
                .to_string(),
            WORKSPACE_MISSING
        );
        assert_eq!(
            request(&mut db, "delete.inspect", json!({"name":"BLOCKED"}))?.0["affectedWorkspaceCount"],
            2
        );
        let before = metadata(&db, &live)?;
        assert_eq!(
            request(
                &mut db,
                "update",
                json!({"name":"Blocked","newName":"already here","color":"red"})
            )
            .unwrap_err()
            .to_string(),
            TAKEN
        );
        assert_eq!(metadata(&db, &live)?, before);
        assert_eq!(request(&mut db, "list", json!({}))?.0["sync"]["headSeq"], 2);
        let (response, event, ids) = request(
            &mut db,
            "update",
            json!({"name":"Blocked","newName":"BLOCKED","color":"red"}),
        )?;
        assert_eq!(response["affectedWorkspaceCount"], 2);
        assert_eq!(ids.len(), 2);
        assert_eq!(event.unwrap()["previousName"], "Blocked");
        assert_eq!(metadata(&db, &archived)?["labels"], json!(["BLOCKED"]));
        assert_eq!(
            metadata(&db, &live)?["labels"],
            json!(["BLOCKED", "Already here"])
        );

        let (response, event, ids) = request(&mut db, "delete", json!({"name":"blocked"}))?;
        assert_eq!(response["affectedWorkspaceCount"], 2);
        assert_eq!(ids.len(), 2);
        assert_eq!(event.unwrap()["name"], "BLOCKED");
        assert!(metadata(&db, &archived)?.get("labels").is_none());
        let (response, event, ids) = request(&mut db, "delete", json!({"name":"blocked"}))?;
        assert_eq!(response["affectedWorkspaceCount"], 0);
        assert!(event.is_none() && ids.is_empty());
        assert_eq!(
            request(&mut db, "update", json!({"name":"blocked","color":"teal"}))
                .unwrap_err()
                .to_string(),
            MISSING
        );
        assert_eq!(
            request(&mut db, "update", json!({"name":" \t "}))
                .unwrap_err()
                .to_string(),
            EMPTY
        );
        Ok(())
    }

    #[test]
    fn journal_failure_rolls_back_the_catalog_and_assignment() -> Result<()> {
        let (_temp, mut db, live, _) = fixture()?;
        let before = metadata(&db, &live)?;
        db.0.execute_batch(
            "CREATE TRIGGER reject_label_event BEFORE INSERT ON workspace_label_events
             BEGIN SELECT RAISE(ABORT,'fixture'); END;",
        )?;
        assert!(apply(&mut db, &live, "Blocked", "violet", true).is_err());
        assert_eq!(metadata(&db, &live)?, before);
        let (snapshot, _, _) = request(&mut db, "list", json!({}))?;
        assert_eq!(snapshot["labels"], json!([]));
        assert_eq!(snapshot["sync"]["headSeq"], 0);
        Ok(())
    }

    #[test]
    fn catching_up_after_recolor_and_delete_does_not_leave_a_stale_label() -> Result<()> {
        let (_temp, mut db, live, _) = fixture()?;
        apply(&mut db, &live, "Existing", "amber", true)?;
        request(&mut db, "update", json!({"name":"Existing","color":"blue"}))?;
        request(&mut db, "delete", json!({"name":"Existing"}))?;
        apply(&mut db, &live, "Temporary", "pink", true)?;
        request(&mut db, "delete", json!({"name":"Temporary"}))?;
        let changes = request(
            &mut db,
            "list",
            json!({"sync":{"generation":"fixture","afterSeq":1}}),
        )?
        .0;
        assert_eq!(changes["labels"], json!([]));
        assert_eq!(
            changes["sync"]["removals"],
            json!([{"name":"Existing","seq":3}])
        );
        Ok(())
    }

    #[test]
    fn journal_replays_rename_and_falls_back_when_generation_or_sequence_is_stale() -> Result<()> {
        let (_temp, mut db, live, _) = fixture()?;
        apply(&mut db, &live, "Old", "amber", true)?;
        request(&mut db, "update", json!({"name":"Old","newName":"New"}))?;
        let changes = request(
            &mut db,
            "list",
            json!({"sync":{"generation":"fixture","afterSeq":1}}),
        )?
        .0;
        assert_eq!(
            changes,
            json!({"labels":[{"name":"New","color":"amber"}],
            "sync":{"mode":"changes","generation":"fixture","headSeq":2,"removals":[{"name":"Old","seq":2}]}})
        );
        for color in ["pink", "blue"]
            .into_iter()
            .cycle()
            .take(JOURNAL as usize + 2)
        {
            request(&mut db, "update", json!({"name":"New","color":color}))?;
        }
        let count: i64 =
            db.0.query_row("SELECT count(*) FROM workspace_label_events", [], |r| {
                r.get(0)
            })?;
        assert_eq!(count, JOURNAL);
        for (generation, after) in [
            ("fixture", 1),
            ("older", JOURNAL + 4),
            ("fixture", i64::MAX),
        ] {
            let snapshot = request(
                &mut db,
                "list",
                json!({"sync":{"generation":generation,"afterSeq":after}}),
            )?
            .0;
            assert_eq!(snapshot["sync"]["mode"], "snapshot");
            assert_eq!(snapshot["sync"]["headSeq"], JOURNAL + 4);
            assert_eq!(snapshot["labels"], json!([{"name":"New","color":"blue"}]));
        }
        Ok(())
    }
}
