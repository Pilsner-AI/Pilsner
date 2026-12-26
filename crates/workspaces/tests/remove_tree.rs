#![cfg(target_os = "linux")]

use anyhow::Result;
use pilsner_workspaces::remove_tree::trash_directory;
use std::{fs, os::unix::fs::symlink, path::Path};

#[tokio::test]
async fn trashes_only_the_named_directory_with_a_recovery_receipt() -> Result<()> {
    let root = tempfile::tempdir()?;
    let dir = root.path();
    let home = tempfile::tempdir()?;
    fs::create_dir_all(dir.join("parent/target/nested"))?;
    fs::write(dir.join("parent/target/nested/file"), "removed")?;
    fs::write(dir.join("parent/target/file"), "removed")?;
    fs::write(dir.join("parent/sibling"), "keep")?;
    fs::create_dir(dir.join(".pilsner-remove-old"))?;
    fs::write(dir.join(".pilsner-remove-old/recovered"), "keep")?;
    trash_directory(
        dir,
        Path::new("parent/target"),
        &[dir.join("parent/sibling")],
        home.path(),
    )
    .await?;
    assert_eq!(fs::read_dir(dir.join("parent"))?.count(), 1);
    let trash = fs::read_dir(home.path().join("workspace-trash"))?
        .next()
        .unwrap()?
        .path();
    assert_eq!(
        fs::read_to_string(trash.join("tree/nested/file"))?,
        "removed"
    );
    assert_eq!(fs::read_to_string(trash.join("tree/file"))?, "removed");
    let receipt: serde_json::Value =
        serde_json::from_slice(&fs::read(trash.join("original.json"))?)?;
    assert_eq!(
        receipt,
        serde_json::json!({"workspace":dir,"path":"parent/target"})
    );
    assert_eq!(fs::read_to_string(dir.join("parent/sibling"))?, "keep");
    assert_eq!(
        fs::read_to_string(dir.join(".pilsner-remove-old/recovered"))?,
        "keep"
    );
    assert!(
        trash_directory(dir, Path::new("parent/target"), &[], home.path())
            .await
            .is_err()
    );
    assert!(
        trash_directory(dir, Path::new(".pilsner-remove-old"), &[], home.path())
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn refuses_links_git_metadata_protected_paths_and_special_files() -> Result<()> {
    let root = tempfile::tempdir()?;
    let dir = root.path();
    let home = tempfile::tempdir()?;
    let unrelated = tempfile::tempdir()?;
    fs::write(unrelated.path().join("keep"), "protected")?;
    fs::create_dir_all(dir.join("target/child"))?;
    fs::write(dir.join("target/ordinary"), "untouched")?;
    fs::write(dir.join("target/child/file"), "untouched")?;
    for bad in [
        Path::new("."),
        Path::new("../other"),
        dir,
        Path::new("target/ordinary"),
    ] {
        assert!(
            trash_directory(dir, bad, &[], home.path()).await.is_err(),
            "{bad:?}"
        );
    }
    for blocked in [
        dir.to_owned(),
        dir.join("target/child"),
        "./target/child".into(),
    ] {
        assert!(
            trash_directory(dir, Path::new("target"), &[blocked], home.path())
                .await
                .is_err()
        );
    }
    assert!(
        trash_directory(
            dir,
            Path::new("target/child"),
            &["target".into()],
            home.path()
        )
        .await
        .is_err()
    );

    symlink(unrelated.path(), dir.join("shortcut"))?;
    assert!(
        trash_directory(dir, Path::new("shortcut"), &[], home.path())
            .await
            .is_err()
    );
    assert!(
        trash_directory(dir, Path::new("shortcut/child"), &[], home.path())
            .await
            .is_err()
    );
    symlink(dir, unrelated.path().join("root-link"))?;
    assert!(
        trash_directory(
            &unrelated.path().join("root-link"),
            Path::new("target"),
            &[],
            home.path(),
        )
        .await
        .is_err()
    );
    let extra = dir.join("target/child/extra");
    symlink(unrelated.path().join("keep"), &extra)?;
    assert!(
        trash_directory(dir, Path::new("target"), &[], home.path())
            .await
            .is_err()
    );
    fs::remove_file(&extra)?;
    fs::hard_link(unrelated.path().join("keep"), &extra)?;
    assert!(
        trash_directory(dir, Path::new("target"), &[], home.path())
            .await
            .is_err()
    );
    fs::remove_file(&extra)?;
    rustix::fs::mkfifoat(rustix::fs::CWD, &extra, rustix::fs::Mode::RUSR)?;
    assert!(
        trash_directory(dir, Path::new("target"), &[], home.path())
            .await
            .is_err()
    );
    fs::remove_file(extra)?;
    fs::write(dir.join("target/child/.git"), "gitdir: protected")?;
    assert!(
        trash_directory(dir, Path::new("target"), &[], home.path())
            .await
            .is_err()
    );
    assert_eq!(
        fs::read_to_string(unrelated.path().join("keep"))?,
        "protected"
    );
    assert_eq!(
        fs::read_to_string(dir.join("target/ordinary"))?,
        "untouched"
    );
    assert_eq!(fs::read_dir(dir)?.count(), 2);
    Ok(())
}

#[tokio::test]
async fn refuses_excessive_depth_without_erasing_the_tree() -> Result<()> {
    let root = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let deepest = (0..34).fold(root.path().join("target"), |dir, _| dir.join("child"));
    fs::create_dir_all(&deepest)?;
    let result = trash_directory(root.path(), Path::new("target"), &[], home.path()).await;
    assert!(result.unwrap_err().to_string().contains("depth limit"));
    assert!(deepest.is_dir());
    assert_eq!(fs::read_dir(root.path())?.count(), 1);
    Ok(())
}
