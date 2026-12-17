#![cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]

use pilsner_workspace_bridge::download::inspect;
use std::{fs, os::unix::fs::symlink};
use tokio::io::AsyncReadExt;

#[tokio::test]
async fn inspects_normalized_file_names_and_streams_past_preview_limit() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let cwd = root.to_str().unwrap();
    let roots = [root.clone()];
    fs::create_dir(root.join("nested"))?;
    let size = 9 * 1024 * 1024;
    {
        use std::io::{Seek, SeekFrom, Write};
        let mut file = fs::File::create(root.join("nested/blob"))?;
        file.write_all(b"\0DATA")?;
        file.seek(SeekFrom::Start(size - 1))?;
        file.write_all(b"!")?;
    }
    let download = inspect(&roots, &[], cwd, "./nested//blob").await?;
    assert_eq!(download.path, "nested/blob");
    assert_eq!(download.file_name, "blob");
    assert_eq!(download.mime_type, "application/octet-stream");
    assert_eq!(download.size, size);
    let mut file = download.reopen(&roots, &[]).await?;
    let mut start = [0; 5];
    file.read_exact(&mut start).await?;
    assert_eq!(&start, b"\0DATA");
    assert_eq!(
        tokio::io::copy(&mut file, &mut tokio::io::sink()).await?,
        size - 5
    );

    fs::write(root.join("readme"), b"plain text")?;
    fs::write(root.join("example.PDF"), b"%PDF")?;
    assert_eq!(
        inspect(&roots, &[], cwd, "readme").await?.mime_type,
        "text/plain"
    );
    assert_eq!(
        inspect(&roots, &[], cwd, "example.PDF").await?.mime_type,
        "application/pdf"
    );
    Ok(())
}

#[tokio::test]
async fn denies_escapes_reserved_entries_aliases_and_special_nodes() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let cwd = root.to_str().unwrap();
    let roots = [root.clone()];
    fs::create_dir(root.join("dir"))?;
    fs::create_dir(root.join(".git"))?;
    fs::write(root.join(".git/config"), b"private")?;
    fs::write(root.join("plain"), b"normal")?;
    symlink("plain", root.join("leaf-link"))?;
    symlink("dir", root.join("dir-link"))?;
    fs::write(root.join("dir/child"), b"ordinary")?;
    fs::hard_link(root.join("plain"), root.join("hard"))?;
    let socket = std::os::unix::net::UnixListener::bind(root.join("socket"))?;
    for path in [
        ".",
        "../elsewhere",
        "/etc/hosts",
        "dir",
        ".git/config",
        "leaf-link",
        "dir-link/child",
        "plain",
        "hard",
        "socket",
    ] {
        assert!(inspect(&roots, &[], cwd, path).await.is_err(), "{path}");
    }
    drop(socket);
    assert!(
        inspect(&roots, &[root.join("dir")], cwd, "dir/child")
            .await
            .is_err()
    );
    assert!(
        inspect(&roots, &["dir".into()], cwd, "dir/child")
            .await
            .is_err()
    );
    assert!(inspect(&[], &[], cwd, "dir/child").await.is_err());
    let alias = root.join("root-alias");
    symlink(&root, &alias)?;
    assert!(
        inspect(
            std::slice::from_ref(&alias),
            &[],
            alias.to_str().unwrap(),
            "dir/child"
        )
        .await
        .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn redemption_rechecks_grants_and_refuses_edits_and_replacements() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let cwd = root.to_str().unwrap();
    let roots = [root.clone()];
    let target = root.join("file.txt");
    fs::write(&target, b"old")?;
    let ticket = inspect(&roots, &[], cwd, "file.txt").await?;
    assert!(ticket.reopen(&[], &[]).await.is_err());
    assert!(
        ticket
            .reopen(&roots, std::slice::from_ref(&target))
            .await
            .is_err()
    );

    fs::write(&target, b"new")?;
    assert!(ticket.reopen(&roots, &[]).await.is_err());

    let ticket = inspect(&roots, &[], cwd, "file.txt").await?;
    fs::write(root.join("replacement"), b"new")?;
    fs::rename(root.join("replacement"), &target)?;
    assert!(ticket.reopen(&roots, &[]).await.is_err());

    let ticket = inspect(&roots, &[], cwd, "file.txt").await?;
    fs::hard_link(&target, root.join("alias"))?;
    assert!(ticket.reopen(&roots, &[]).await.is_err());
    fs::remove_file(root.join("alias"))?;

    let ticket = inspect(&roots, &[], cwd, "file.txt").await?;
    fs::rename(&target, root.join("old"))?;
    symlink("old", &target)?;
    assert!(ticket.reopen(&roots, &[]).await.is_err());
    Ok(())
}
