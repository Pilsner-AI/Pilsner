#![cfg(target_os = "linux")]

use pilsner_workspaces::duplicate::duplicate_directory;
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
};

fn no_stage(dir: &Path) {
    assert!(fs::read_dir(dir).unwrap().all(|entry| {
        !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".pilsner-copy-")
    }));
}

#[tokio::test]
async fn copies_nested_bytes_and_execute_bits_without_replacing_siblings() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let src = root.join("parent/sample.dir");
    fs::create_dir_all(src.join("nested"))?;
    fs::create_dir(src.join("empty"))?;
    let bin = src.join("nested/run");
    fs::write(&bin, [0, 255, 0, 2])?;
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o4751))?;
    fs::write(root.join("parent/sample.dir copy"), "keep")?;
    let duplicate = duplicate_directory(&root, Path::new("parent/sample.dir"), &[]).await?;
    assert_eq!(duplicate, Path::new("parent/sample.dir copy 2"));
    let duplicate = root.join(duplicate);
    assert_eq!(fs::read(duplicate.join("nested/run"))?, [0, 255, 0, 2]);
    assert_eq!(
        fs::metadata(duplicate.join("nested/run"))?
            .permissions()
            .mode()
            & 0o7111,
        0o111
    );
    assert!(duplicate.join("empty").is_dir());
    assert_eq!(
        fs::read_to_string(root.join("parent/sample.dir copy"))?,
        "keep"
    );
    no_stage(&root.join("parent"));
    Ok(())
}

#[tokio::test]
async fn concurrent_copies_publish_to_distinct_names() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    fs::create_dir(root.join("source"))?;
    fs::write(root.join("source/file"), "data")?;
    let (a, b) = tokio::join!(
        duplicate_directory(&root, Path::new("source"), &[]),
        duplicate_directory(&root, Path::new("source"), &[]),
    );
    let mut names = [a?, b?];
    names.sort();
    assert_eq!(
        names,
        [Path::new("source copy"), Path::new("source copy 2")]
    );
    for name in names {
        assert_eq!(fs::read(root.join(name).join("file"))?, b"data");
    }
    no_stage(&root);
    Ok(())
}

#[tokio::test]
async fn rejects_overlapping_protected_paths_and_skips_protected_destinations() -> anyhow::Result<()>
{
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    fs::create_dir_all(root.join("parent/src/child"))?;
    for blocker in [root.join("parent"), "parent/src/child".into()] {
        assert!(
            duplicate_directory(&root, Path::new("parent/src"), &[blocker])
                .await
                .is_err()
        );
    }
    assert!(
        duplicate_directory(&root, Path::new("."), &[])
            .await
            .is_err()
    );
    assert!(
        duplicate_directory(&root, Path::new("parent/../parent"), &[])
            .await
            .is_err()
    );
    let result = duplicate_directory(
        &root,
        Path::new("parent/src"),
        &[root.join("parent/src copy/private")],
    )
    .await?;
    assert_eq!(result, Path::new("parent/src copy 2"));
    assert!(!root.join("parent/src copy").exists());
    no_stage(&root.join("parent"));
    Ok(())
}

#[tokio::test]
async fn rejects_metadata_links_special_nodes_and_oversize_without_leaving_copies()
-> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    fs::create_dir(root.join("source"))?;
    fs::write(root.join("source/ordinary"), "data")?;
    fs::write(root.join("outside"), "private")?;
    symlink(root.join("source"), root.join("alias"))?;
    assert!(
        duplicate_directory(&root, Path::new("alias"), &[])
            .await
            .is_err()
    );
    let src = root.join("source");
    for kind in ["metadata", "symlink", "hardlink", "fifo", "budget"] {
        let entry = src.join(if kind == "metadata" { ".GiT" } else { kind });
        match kind {
            "metadata" => fs::write(&entry, "gitdir: ../../private")?,
            "symlink" => symlink(root.join("outside"), &entry)?,
            "hardlink" => fs::hard_link(root.join("outside"), &entry)?,
            "fifo" => rustix::fs::mknodat(
                rustix::fs::CWD,
                &entry,
                rustix::fs::FileType::Fifo,
                rustix::fs::Mode::RUSR,
                0,
            )?,
            _ => fs::File::create(&entry)?.set_len(129 * 1024 * 1024)?,
        }
        assert!(
            duplicate_directory(&root, Path::new("source"), &[])
                .await
                .is_err(),
            "{kind}"
        );
        assert!(!root.join("source copy").exists(), "{kind}");
        no_stage(&root);
        fs::remove_file(entry)?;
    }
    let mut deep = src.clone();
    for _ in 0..33 {
        deep.push("d");
        fs::create_dir(&deep)?;
    }
    assert!(
        duplicate_directory(&root, Path::new("source"), &[])
            .await
            .is_err()
    );
    assert!(!root.join("source copy").exists());
    no_stage(&root);
    Ok(())
}
