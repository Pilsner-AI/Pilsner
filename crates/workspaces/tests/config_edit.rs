use anyhow::Context;
use pilsner_workspaces::config_edit::{EditError, Revision, read, write};
use serde_json::json;
use std::{fs, sync::Barrier};

#[test]
fn client_revision_keeps_the_exact_fractional_millisecond() -> anyhow::Result<()> {
    // Browser clients send the shortest decimal that identifies the original f64.
    let token = Revision {
        mtime_ms: 1_797_384_592_169.082_3,
        size: 545,
    };
    let wire = serde_json::to_string(&json!({"expectedRevision": token}))?;
    let parsed: serde_json::Value = serde_json::from_str(&wire)?;
    assert_eq!(
        serde_json::from_value::<Revision>(parsed["expectedRevision"].clone())?,
        token
    );
    Ok(())
}

#[test]
fn raw_config_round_trips_and_migrates_legacy_without_editing_it() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let dir = root.path().canonicalize()?;
    let missing = read(&dir)?;
    assert!(missing.config.is_none() && missing.revision.is_none());

    let original = json!({
        "futureField": {"items": [1, 2]},
        "worktree": {"setup": "touch must-not-run", "teardownTimeoutMs": "legacy", "terminals": 42},
        "scripts": {"preview": {"command": 3, "future": {"mode": true}}},
        "metadataGeneration": {"future": {"x": true}}
    });
    let legacy = dir.join("paseo.json");
    let raw = serde_json::to_vec(&original)?;
    fs::write(&legacy, &raw)?;
    let loaded = read(&dir)?;
    assert_eq!(loaded.config, Some(original.clone()));
    let expected = loaded.revision.context("missing source revision")?;
    assert_eq!(expected.size, raw.len() as u64);
    assert!(expected.mtime_ms > 0.0);
    // Exercise the same JSON echo used by a graphical client.
    let expected: Revision = serde_json::from_str(&serde_json::to_string(&expected)?)?;
    let mut next = original;
    next["futureField"]["extra"] = json!(true);
    let saved = write(&dir, next.clone(), Some(expected))?;
    assert_eq!(saved.config, Some(next.clone()));
    assert_eq!(read(&dir)?.config, Some(next));
    assert_eq!(saved.revision, read(&dir)?.revision);
    assert_eq!(fs::read(&legacy)?, raw);
    assert!(!dir.join("must-not-run").exists());
    assert_eq!(fs::read_dir(&dir)?.count(), 2);
    Ok(())
}

#[test]
fn changed_config_returns_current_wire_revision_and_never_clobbers() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let dir = root.path().canonicalize()?;
    fs::write(dir.join("paseo.json"), r#"{"legacy":true}"#)?;
    let original = read(&dir)?;
    fs::write(dir.join("pilsner.json"), r#"{"native":"different size"}"#)?;
    let current = read(&dir)?;
    let failure = write(&dir, json!({"proposed":true}), original.revision).unwrap_err();
    assert_eq!(
        serde_json::to_value(failure)?,
        json!({
            "code":"stale_project_config","currentRevision":current.revision,
        })
    );
    assert_eq!(read(&dir)?.config, current.config);
    let revision = read(&dir)?.revision;
    fs::remove_file(dir.join("pilsner.json"))?;
    fs::remove_file(dir.join("paseo.json"))?;
    let failure = write(&dir, json!({}), revision).unwrap_err();
    assert_eq!(
        serde_json::to_value(failure)?,
        json!({
            "code":"stale_project_config","currentRevision":null,
        })
    );
    assert_eq!(fs::read_dir(&dir)?.count(), 0);
    Ok(())
}

#[test]
fn concurrent_writers_cannot_reuse_a_revision() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let dir = root.path().canonicalize()?;
    for already_exists in [false, true] {
        if already_exists {
            fs::write(dir.join("pilsner.json"), "{\n  \"writer\": \"prior\"\n}\n")?;
        }
        let expected = read(&dir)?.revision;
        let barrier = Barrier::new(2);
        let outcomes = std::thread::scope(|scope| {
            let threads = ["first", "second"].map(|tag| {
                scope.spawn({
                    let expected = expected.clone();
                    let dir = &dir;
                    let barrier = &barrier;
                    move || {
                        barrier.wait();
                        write(dir, json!({"writer":tag}), expected)
                    }
                })
            });
            threads.map(|handle| handle.join().unwrap())
        });
        assert_eq!(outcomes.iter().filter(|result| result.is_ok()).count(), 1);
        assert_eq!(
            outcomes
                .iter()
                .filter(|result| matches!(result, Err(EditError::StaleProjectConfig { .. })))
                .count(),
            1
        );
        assert_eq!(fs::read_dir(&dir)?.count(), 1);
    }
    Ok(())
}

#[test]
fn malformed_selected_input_and_invalid_proposals_are_not_written() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let dir = root.path().canonicalize()?;
    let native = dir.join("pilsner.json");
    for config in [
        json!([]),
        json!({"worktree":{"setup":[0]}}),
        json!({"worktree":{"servicePorts":{"range":"0-1"}}}),
        json!({"scripts":{"bad":"not an object"}}),
        json!({"large":"x".repeat(256 * 1024)}),
    ] {
        assert!(matches!(
            write(&dir, config, None),
            Err(EditError::InvalidProjectConfig)
        ));
        assert!(!native.exists());
    }
    fs::write(dir.join("paseo.json"), "{}")?;
    for text in ["[", "null", r#"{"worktree":{"teardown":123}}"#] {
        fs::write(&native, text)?;
        assert!(matches!(read(&dir), Err(EditError::InvalidProjectConfig)));
        assert_eq!(fs::read_to_string(&native)?, text);
    }
    fs::write(&native, vec![b' '; 256 * 1024 + 1])?;
    assert!(matches!(read(&dir), Err(EditError::InvalidProjectConfig)));
    Ok(())
}

#[cfg(unix)]
#[test]
fn symlinks_and_special_selected_files_are_refused_without_following() -> anyhow::Result<()> {
    use std::os::unix::fs::symlink;
    let root = tempfile::tempdir()?;
    let base = root.path().canonicalize()?;
    let outside = base.join("outside");
    fs::write(&outside, "{}")?;
    let dir = base.join("project");
    fs::create_dir(&dir)?;
    let native = dir.join("pilsner.json");
    symlink(&outside, &native)?;
    fs::write(dir.join("paseo.json"), "{}")?;
    assert!(matches!(read(&dir), Err(EditError::InvalidProjectConfig)));
    assert!(matches!(
        write(&dir, json!({}), None),
        Err(EditError::InvalidProjectConfig)
    ));
    assert_eq!(fs::read_to_string(&outside)?, "{}");
    fs::remove_file(&native)?;
    fs::create_dir(&native)?;
    assert!(matches!(read(&dir), Err(EditError::InvalidProjectConfig)));
    let alias = base.join("alias");
    symlink(&dir, &alias)?;
    assert!(matches!(read(&alias), Err(EditError::ProjectNotFound)));
    Ok(())
}
