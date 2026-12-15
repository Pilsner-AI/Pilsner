use super::*;
use std::process::{self, Command};

const EXIT_INTERRUPTED: i32 = 73;
const WORKER_STAGE: &str = "PILSNER_IMPORT_TEST_INTERRUPT";
const WORKER_FIXTURE: &str = "PILSNER_IMPORT_TEST_FIXTURE";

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
    migrate_with(&options(&root), |stage| {
        if stop == format!("{stage:?}").as_str() {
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
