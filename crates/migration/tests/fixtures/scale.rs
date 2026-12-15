use crate::{MigrationOptions, migrate};
use rusqlite::{Connection, OpenFlags, params};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    time::Instant,
};
use tempfile::TempDir;

const SOURCE_SQL: &str = include_str!("source.sql");

const FIRST_YEAR: u32 = 2022;
const YEARS: u32 = 4;
const EVENTS_PER_MONTH: u32 = 500;
const EVENTS: u32 = YEARS * 12 * EVENTS_PER_MONTH;
const QUEUE: u32 = 400;
const PROVIDERS: [(&str, &str, bool); 5] = [
    ("acp_fixture", "synthetic-acp-handle", false),
    ("claude", "6c8cef78-38ba-4bc1-a006-b4787df0fb86", true),
    ("codex", "6c8cef78-38ba-4bc1-a006-b4787df0fb87", true),
    ("opencode", "ses_synthetic_scale", true),
    ("pi", "synthetic-pi-handle", false),
];

fn timestamp(index: u32) -> String {
    let month = index / EVENTS_PER_MONTH;
    let within_month = index % EVENTS_PER_MONTH;
    format!(
        "{:04}-{:02}-{:02}T12:{:02}:00.000Z",
        FIRST_YEAR + month / 12,
        month % 12 + 1,
        within_month / 20 + 1,
        within_month % 20,
    )
}

fn sequence(index: u32) -> (u32, u32) {
    let base = 3 * (index / 2);
    if index.is_multiple_of(2) {
        (base + 1, base + 1)
    } else {
        (base + 2, base + 3)
    }
}

fn timeline_text(provider: &str, index: u32) -> String {
    format!("[{provider} {index}] synthetic timeline")
}

fn queue_text(provider: &str, index: u32) -> String {
    format!("[{provider} {index}] synthetic held prompt")
}

fn queue_id(index: u32) -> String {
    format!("synthetic-message-{index:04}")
}

pub(super) fn fixture(root: &Path) -> MigrationOptions {
    let source = root.join("paseo");
    fs::create_dir(&source).unwrap();
    fs::write(source.join("server-id"), "srv_synthetic_scale\n").unwrap();
    let agents = source.join("agents/scale");
    fs::create_dir_all(&agents).unwrap();
    for (provider, native, _) in PROVIDERS {
        let agent = json!({
            "id": format!("agent_{provider}"),
            "cwd": "/synthetic/scale",
            "provider": provider,
            "lastStatus": "running",
            "resumeOnStartup": true,
            "createdAt": timestamp(0),
            "updatedAt": timestamp(EVENTS - 1),
            "persistence": {
                "provider": provider,
                "sessionId": native,
                "nativeHandle": native,
            },
        });
        fs::write(
            agents.join(format!("agent_{provider}.json")),
            agent.to_string(),
        )
        .unwrap();
    }

    let mut db = Connection::open(source.join("paseo.db")).unwrap();
    db.execute_batch(SOURCE_SQL).unwrap();
    let tx = db.transaction().unwrap();
    {
        let mut item = tx
            .prepare(
                "INSERT INTO timeline_rows VALUES
                 (?1,?2,?3,NULL,?2,NULL,1,?4,?5,?6,NULL,?7)",
            )
            .unwrap();
        let mut chunk = tx
            .prepare("INSERT INTO timeline_text VALUES (?1,?2,?3,?4)")
            .unwrap();
        let mut queued = tx
            .prepare(
                "INSERT INTO agent_message_queue_items VALUES
                 (?1,?2,?3,?4,?5,'[]',NULL,NULL,NULL,0,0,NULL,?6,?7,?8,NULL)",
            )
            .unwrap();

        for (ordinal, (provider, _, _)) in PROVIDERS.into_iter().enumerate() {
            let scope = ordinal as u32 + 1;
            let agent = format!("agent_{provider}");
            let last = sequence(EVENTS - 1).1;
            tx.execute(
                "INSERT INTO timeline_scopes
                 (id,agent_id,subagent_id,epoch,next_seq,min_seq,active_count,active_max_seq_end,retirement_count)
                 VALUES (?1,?2,NULL,'scale',?3,1,?4,?5,0)",
                params![scope, agent, last + 1, EVENTS, last],
            )
            .unwrap();

            for index in 0..EVENTS {
                let (start, end) = sequence(index);
                let content = timeline_text(provider, index);
                let user = index.is_multiple_of(2);
                let kind = if user {
                    "user_message"
                } else {
                    "assistant_message"
                };
                let turn = format!("turn-{}", index / 2);
                let row = json!({
                    "seqStart": start,
                    "seqEnd": end,
                    "item": {"type": kind, "text": if user { content.as_str() } else { "" }},
                    "provider": provider,
                    "turnId": turn,
                    "timestamp": timestamp(index),
                });
                item.execute(params![
                    scope,
                    start,
                    end,
                    turn,
                    user,
                    kind,
                    row.to_string()
                ])
                .unwrap();
                if !user {
                    chunk
                        .execute(params![scope, start, start, json!(content).to_string()])
                        .unwrap();
                    chunk
                        .execute(params![scope, start, end, json!(" / streamed").to_string()])
                        .unwrap();
                }
            }

            tx.execute(
                "INSERT INTO agent_message_queue_recipients VALUES (?1,?2)",
                params![agent, 2 * QUEUE + 1],
            )
            .unwrap();
            for index in 0..QUEUE {
                let attempted = index.is_multiple_of(5);
                let at = timestamp(EVENTS - QUEUE + index);
                queued
                    .execute(params![
                        agent,
                        json!(queue_id(index)).to_string(),
                        2 * index + 1,
                        at,
                        json!(queue_text(provider, index)).to_string(),
                        index.is_multiple_of(2),
                        if attempted { "dispatching" } else { "queued" },
                        attempted.then_some(at.as_str()),
                    ])
                    .unwrap();
            }
        }
    }
    tx.commit().unwrap();
    db.close().unwrap();

    MigrationOptions {
        source_home: source,
        destination: root.join("pilsner.db"),
        dry_run: false,
    }
}

pub(super) fn fingerprint(path: &Path) -> io::Result<[u8; 32]> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let bytes = file.read(&mut buffer)?;
        if bytes == 0 {
            break;
        }
        hasher.update(&buffer[..bytes]);
    }
    Ok(hasher.finalize().into())
}

pub(super) fn source_files(root: &Path) -> BTreeMap<PathBuf, [u8; 32]> {
    fn visit(root: &Path, dir: &Path, files: &mut BTreeMap<PathBuf, [u8; 32]>) {
        for child in fs::read_dir(dir).unwrap() {
            let child = child.unwrap();
            let path = child.path();
            if child.file_type().unwrap().is_dir() {
                visit(root, &path, files);
            } else {
                files.insert(
                    path.strip_prefix(root).unwrap().to_path_buf(),
                    fingerprint(&path).unwrap(),
                );
            }
        }
    }
    let mut files = BTreeMap::new();
    visit(root, root, &mut files);
    files
}

pub(super) fn check_destination(path: &Path) {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let count = |query| db.query_row(query, [], |r| r.get::<_, u32>(0)).unwrap();
    assert_eq!(
        count("SELECT count(*) FROM timeline"),
        PROVIDERS.len() as u32 * EVENTS
    );
    assert_eq!(
        count("SELECT count(*) FROM queue"),
        PROVIDERS.len() as u32 * QUEUE
    );
    assert_eq!(
        count("SELECT count(*) FROM paseo_import_queue_metadata"),
        PROVIDERS.len() as u32 * QUEUE,
    );
    assert_eq!(
        count("SELECT count(*) FROM queue WHERE held IS NOT 1 OR dispatch IS NOT 'imported'"),
        0,
    );
    assert_eq!(
        count("SELECT count(*) FROM agents WHERE status IS NOT 'idle'"),
        0
    );
    assert_eq!(count("SELECT count(*) FROM operations"), 0);

    for (provider, native, can_resume) in PROVIDERS {
        let agent = format!("agent_{provider}");
        let identity = db
            .query_row(
                "SELECT provider,session_id FROM agents WHERE id=?1",
                [&agent],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)),
            )
            .unwrap();
        assert_eq!(
            identity,
            (provider.to_owned(), can_resume.then(|| native.to_owned()))
        );

        let spans: (u32, u32, u32, u32) = db
            .query_row(
                "SELECT count(*), min(seq), max(seq), max(json_extract(data,'$.paseo.seqEnd'))
                 FROM timeline WHERE agent_id=?1",
                [&agent],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        let (last_start, last_end) = sequence(EVENTS - 1);
        assert_eq!(spans, (EVENTS, 1, last_start, last_end));
        for index in [0, EVENTS / 2 - 1, EVENTS - 1] {
            let (start, end) = sequence(index);
            let (kind, at, data): (String, String, String) = db
                .query_row(
                    "SELECT kind, at, data FROM timeline WHERE agent_id=?1 AND seq=?2",
                    params![agent, start],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .unwrap();
            let user = index.is_multiple_of(2);
            let mut text = timeline_text(provider, index);
            if !user {
                text.push_str(" / streamed");
            }
            let expected_kind = if user {
                "user_message"
            } else {
                "assistant_message"
            };
            let value: serde_json::Value = serde_json::from_str(&data).unwrap();
            assert_eq!(at, timestamp(index));
            assert_eq!(kind, expected_kind);
            assert_eq!(value["type"], expected_kind);
            assert_eq!(value["text"], text);
            assert_eq!(value["paseo"]["seqEnd"], end);
            assert_eq!(value["paseo"]["provider"], provider);
            assert_eq!(value["paseo"]["turnId"], format!("turn-{}", index / 2));
        }

        let next: u32 = db
            .query_row(
                "SELECT source_next_seq FROM paseo_import_queue_recipients WHERE recipient_id=?1",
                [&agent],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(next, 2 * QUEUE + 1);
        let mut query = db
            .prepare(
                "SELECT m.source_seq,m.original_id_json,m.original_state,m.original_held,
                    m.dispatch_attempted_at,m.original_text_json,q.prompt
             FROM queue q JOIN paseo_import_queue_metadata m ON m.queue_id=q.id
             WHERE q.agent_id=?1 AND m.recipient_id=?1 ORDER BY q.ordinal",
            )
            .unwrap();
        let mut rows = query.query([&agent]).unwrap();
        for index in 0..QUEUE {
            let row = rows.next().unwrap().unwrap();
            let attempted = index.is_multiple_of(5);
            assert_eq!(row.get::<_, u32>(0).unwrap(), 2 * index + 1);
            assert_eq!(
                row.get::<_, String>(1).unwrap(),
                json!(queue_id(index)).to_string()
            );
            assert_eq!(
                row.get::<_, String>(2).unwrap(),
                if attempted { "dispatching" } else { "queued" }
            );
            assert_eq!(row.get::<_, bool>(3).unwrap(), index.is_multiple_of(2));
            assert_eq!(
                row.get::<_, Option<String>>(4).unwrap(),
                attempted.then(|| timestamp(EVENTS - QUEUE + index))
            );
            assert_eq!(
                row.get::<_, String>(5).unwrap(),
                json!(queue_text(provider, index)).to_string()
            );
            assert_eq!(
                row.get::<_, String>(6).unwrap(),
                queue_text(provider, index)
            );
        }
        assert!(rows.next().unwrap().is_none());
    }
}

#[test]
#[ignore = "large synthetic fixture; run explicitly for migration qualification"]
fn qualifies_multi_year_mixed_provider_import_at_scale() {
    let started = Instant::now();
    let root = TempDir::new().unwrap();
    let mut options = fixture(root.path());
    let source_bytes = fs::metadata(options.source_home.join("paseo.db"))
        .unwrap()
        .len();
    let before = source_files(&options.source_home);
    eprintln!(
        "generated {source_bytes} source SQLite bytes in {:?}",
        started.elapsed()
    );

    options.dry_run = true;
    let start = Instant::now();
    let preview = migrate(&options).unwrap();
    eprintln!("preview: {:?}", start.elapsed());
    assert!(preview.dry_run);
    assert!(!options.destination.exists());
    assert_eq!(source_files(&options.source_home), before);

    options.dry_run = false;
    let start = Instant::now();
    let report = migrate(&options).unwrap();
    eprintln!("import: {:?}", start.elapsed());
    assert!(!report.dry_run && !report.already_imported);
    assert_eq!(report.agents, PROVIDERS.len());
    assert_eq!(report.timeline_items, PROVIDERS.len() * EVENTS as usize);
    assert_eq!(report.queued_held, PROVIDERS.len() * QUEUE as usize);
    assert_eq!(
        report.dispatching_held,
        PROVIDERS.len() * QUEUE as usize / 5
    );
    assert_eq!(
        (report.sessions_resumable, report.sessions_not_resumable),
        (3, 2)
    );
    let mut dry_run_receipt = serde_json::to_value(preview).unwrap();
    dry_run_receipt["dry_run"] = json!(false);
    assert_eq!(dry_run_receipt, serde_json::to_value(&report).unwrap());
    check_destination(&options.destination);
    assert_eq!(source_files(&options.source_home), before);

    let target_hash = fingerprint(&options.destination).unwrap();
    let start = Instant::now();
    let repeat = migrate(&options).unwrap();
    eprintln!("repeat import: {:?}", start.elapsed());
    assert!(repeat.already_imported);
    let mut repeat_receipt = serde_json::to_value(repeat).unwrap();
    repeat_receipt["already_imported"] = json!(false);
    assert_eq!(repeat_receipt, serde_json::to_value(&report).unwrap());
    assert_eq!(fingerprint(&options.destination).unwrap(), target_hash);
    assert_eq!(source_files(&options.source_home), before);
    let target_bytes = fs::metadata(&options.destination).unwrap().len();
    eprintln!(
        "{} timeline rows, {} held prompts, {target_bytes} target SQLite bytes; total {:?}",
        report.timeline_items,
        report.queued_held,
        started.elapsed(),
    );
}
