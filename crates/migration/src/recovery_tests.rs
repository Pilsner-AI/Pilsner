use super::*;
use std::{
    io::{self, BufRead, BufReader, Write},
    process::{self, Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

#[path = "../tests/fixtures/scale.rs"]
mod scale;

const EXIT_INTERRUPTED: i32 = 73;
const WORKER_STAGE: &str = "PILSNER_IMPORT_TEST_INTERRUPT";
const WORKER_FIXTURE: &str = "PILSNER_IMPORT_TEST_FIXTURE";
const WORKER_DESTINATION: &str = "PILSNER_IMPORT_TEST_DESTINATION";
const WORKER_PARK: &str = "PILSNER_IMPORT_TEST_PARK";

fn options(root: &Path) -> MigrationOptions {
    MigrationOptions {
        source_home: root.join("paseo"),
        destination: root.join("pilsner.db"),
        dry_run: false,
    }
}

fn fixture(root: &Path) -> MigrationOptions {
    let opts = options(root);
    fs::create_dir(&opts.source_home).unwrap();
    fs::write(opts.source_home.join("server-id"), "srv_interrupted\n").unwrap();
    opts
}

#[test]
fn interrupted_import_worker() {
    let Some(stop) = std::env::var_os(WORKER_STAGE) else {
        return;
    };
    let root = PathBuf::from(std::env::var_os(WORKER_FIXTURE).unwrap());
    let mut opts = options(&root);
    if let Some(path) = std::env::var_os(WORKER_DESTINATION) {
        opts.destination = PathBuf::from(path);
    }
    migrate_with(&opts, |stage| {
        if stop == format!("{stage:?}").as_str() {
            if std::env::var_os(WORKER_PARK).is_some() {
                println!("PILSNER_IMPORT_CHECKPOINT {stage:?}");
                io::stdout().flush().unwrap();
                loop {
                    thread::park();
                }
            }
            // Exit without running the staging or snapshot destructors.
            process::exit(EXIT_INTERRUPTED);
        }
    })
    .unwrap();
    panic!("import did not reach checkpoint {stop:?}");
}

#[test]
fn retries_after_process_exits_during_transaction_and_publication() {
    for (stage, published) in [
        (Stage::BeforeCommit, false),
        (Stage::BeforePublish, false),
        (Stage::Published, true),
    ] {
        let root = tempfile::tempdir().unwrap();
        let opts = fixture(root.path());
        let source_file = opts.source_home.join("server-id");
        let original_source = fs::read(&source_file).unwrap();
        let scratch = root.path().join("scratch");
        fs::create_dir(&scratch).unwrap();
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "recovery_tests::interrupted_import_worker"])
            .env(WORKER_STAGE, format!("{stage:?}"))
            .env(WORKER_FIXTURE, root.path())
            .env("TMPDIR", &scratch)
            .env("TEMP", &scratch)
            .env("TMP", &scratch)
            .output()
            .unwrap();
        assert_eq!(
            child.status.code(),
            Some(EXIT_INTERRUPTED),
            "{stage:?}: {} {}",
            String::from_utf8_lossy(&child.stdout),
            String::from_utf8_lossy(&child.stderr)
        );
        assert_eq!(opts.destination.exists(), published, "{stage:?}");
        ensure_no_sidecars(&opts.destination).unwrap();
        let originally_published = published.then(|| fs::read(&opts.destination).unwrap());
        let abandoned_stage = fs::read_dir(root.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(".pilsner-import-")
            })
            .unwrap();
        assert!(abandoned_stage.is_dir());

        let first_retry = migrate(&opts).unwrap();
        assert_eq!(first_retry.already_imported, published);
        let imported = fs::read(&opts.destination).unwrap();
        if let Some(originally_published) = originally_published {
            assert_eq!(imported, originally_published);
        }
        let final_retry = migrate(&opts).unwrap();
        assert!(final_retry.already_imported);
        assert_eq!(first_retry.source_snapshot, final_retry.source_snapshot);
        assert_eq!(fs::read(&opts.destination).unwrap(), imported);
        assert_eq!(fs::read(&source_file).unwrap(), original_source);
        assert_eq!(fs::read_dir(&opts.source_home).unwrap().count(), 1);
        assert_eq!(
            report(&opts.destination).unwrap()["source_snapshot"],
            final_retry.source_snapshot
        );
        assert!(abandoned_stage.is_dir());
    }
}

#[test]
fn publication_does_not_replace_a_destination_created_after_staging() {
    let root = tempfile::tempdir().unwrap();
    let opts = fixture(root.path());
    let mut original = None;
    let result = migrate_with(&opts, |stage| {
        if stage == Stage::BeforePublish {
            let db = Connection::open(&opts.destination).unwrap();
            db.execute_batch("CREATE TABLE keep(data); INSERT INTO keep VALUES ('already here');")
                .unwrap();
            drop(db);
            original = Some(fs::read(&opts.destination).unwrap());
        }
    });
    assert!(result.unwrap_err().to_string().contains("exact snapshot"));
    assert_eq!(fs::read(&opts.destination).unwrap(), original.unwrap());
}

fn kill_at_checkpoint(opts: &MigrationOptions, scratch: &Path, stage: Stage) {
    let root = opts.source_home.parent().unwrap();
    let marker = format!("PILSNER_IMPORT_CHECKPOINT {stage:?}");
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "recovery_tests::interrupted_import_worker",
            "--nocapture",
        ])
        .env(WORKER_STAGE, format!("{stage:?}"))
        .env(WORKER_FIXTURE, root)
        .env(WORKER_PARK, "1")
        .env(WORKER_DESTINATION, &opts.destination)
        .env("TMPDIR", scratch)
        .env("TEMP", scratch)
        .env("TMP", scratch)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let stdout = child.stdout.take().unwrap();
    let (ready, received) = mpsc::sync_channel(1);
    let reader = thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            if line.is_ok_and(|line| line == marker) {
                let _ = ready.send(());
                break;
            }
        }
    });
    let reached = received.recv_timeout(Duration::from_secs(120));
    let killed = child.kill();
    let status = child.wait().unwrap();
    reader.join().unwrap();
    reached.unwrap_or_else(|error| panic!("worker did not reach {stage:?}: {error}; {status}"));
    killed.unwrap();
    assert!(!status.success(), "{stage:?}: {status}");
}

fn abandoned_dirs(dir: &Path, prefix: &str) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap())
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(prefix))
        .map(|entry| {
            assert!(entry.file_type().unwrap().is_dir());
            entry.path()
        })
        .collect()
}

#[test]
#[ignore = "large synthetic fixture; run explicitly for interruption qualification"]
fn recovers_multi_year_import_after_forced_interruption() {
    let root = tempfile::tempdir().unwrap();
    let template = scale::fixture(root.path());
    let source = scale::source_files(&template.source_home);
    let mut source_snapshot = None;
    for (stage, published) in [
        (Stage::BeforeCommit, false),
        (Stage::BeforePublish, false),
        (Stage::Published, true),
    ] {
        let run = tempfile::tempdir_in(root.path()).unwrap();
        let opts = MigrationOptions {
            destination: run.path().join("pilsner.db"),
            ..template.clone()
        };
        let scratch = run.path().join("scratch");
        fs::create_dir(&scratch).unwrap();

        let started = Instant::now();
        kill_at_checkpoint(&opts, &scratch, stage);
        assert_eq!(scale::source_files(&opts.source_home), source, "{stage:?}");
        assert_eq!(opts.destination.exists(), published, "{stage:?}");
        ensure_no_sidecars(&opts.destination).unwrap();
        let originally_published = published.then(|| {
            scale::check_destination(&opts.destination);
            scale::fingerprint(&opts.destination).unwrap()
        });

        let stages = abandoned_dirs(run.path(), ".pilsner-import-");
        let snapshots = abandoned_dirs(&scratch, "pilsner-paseo-");
        assert_eq!(stages.len(), 1, "{stage:?}");
        assert_eq!(snapshots.len(), 1, "{stage:?}");
        assert_eq!(scale::source_files(&snapshots[0]), source, "{stage:?}");

        // Retry with the abandoned artifacts on disk. A pre-publication kill
        // must import afresh; a post-publication kill must reuse the receipt.
        let retry = migrate(&opts).unwrap();
        assert_eq!(retry.already_imported, published, "{stage:?}");
        assert_eq!(retry.timeline_items, 120_000);
        assert_eq!(retry.queued_held, 2_000);
        assert_eq!(retry.dispatching_held, 400);
        assert_eq!(
            source_snapshot.get_or_insert_with(|| retry.source_snapshot.clone()),
            &retry.source_snapshot
        );
        if !published {
            scale::check_destination(&opts.destination);
        }
        let hash = scale::fingerprint(&opts.destination).unwrap();
        if let Some(before) = originally_published {
            assert_eq!(hash, before, "{stage:?}");
        }
        assert_eq!(abandoned_dirs(run.path(), ".pilsner-import-"), stages);
        assert_eq!(abandoned_dirs(&scratch, "pilsner-paseo-"), snapshots);

        // Only remove artifacts belonging to the terminated, synthetic worker.
        for path in stages.into_iter().chain(snapshots) {
            fs::remove_dir_all(path).unwrap();
        }
        let repeated = migrate(&opts).unwrap();
        assert!(repeated.already_imported);
        assert_eq!(repeated.source_snapshot, retry.source_snapshot);
        assert_eq!(scale::fingerprint(&opts.destination).unwrap(), hash);
        ensure_no_sidecars(&opts.destination).unwrap();
        assert!(abandoned_dirs(run.path(), ".pilsner-import-").is_empty());
        assert!(abandoned_dirs(&scratch, "pilsner-paseo-").is_empty());
        assert_eq!(scale::source_files(&opts.source_home), source, "{stage:?}");
        eprintln!(
            "{stage:?}: killed, recovered and verified in {:?}",
            started.elapsed()
        );
    }
}
