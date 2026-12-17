#![cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]

use pilsner_workspace_bridge::download::{inspect, open_transfer};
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

#[tokio::test]
async fn transfer_rewinds_and_hashes_the_full_utf8_stream() -> anyhow::Result<()> {
    use sha2::{Digest, Sha256};

    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let roots = std::slice::from_ref(&root);
    let cwd = root.to_str().unwrap();
    let mut data = vec![b'a'; 64 * 1024 - 3];
    data.extend_from_slice("\u{1f642} crosses the read boundary\n".as_bytes());
    fs::create_dir(root.join("nested"))?;
    fs::write(root.join("nested/note"), &data)?;
    let mut transfer = open_transfer(roots, &[], cwd, "./nested//note", data.len() as u64).await?;
    assert_eq!(transfer.path, "nested/note");
    assert_eq!(transfer.file_name, "note");
    assert_eq!(transfer.size, data.len() as u64);
    assert_eq!(transfer.mime_type, "text/plain");
    assert!(transfer.is_text);
    assert!(chrono::DateTime::parse_from_rfc3339(&transfer.modified_at).is_ok());
    assert_eq!(
        transfer.revision,
        format!(
            "sha256:{}",
            base16ct::lower::encode_string(&Sha256::digest(&data))
        )
    );
    let mut read = Vec::new();
    transfer.file.read_to_end(&mut read).await?;
    assert_eq!(read, data);

    let error = open_transfer(roots, &[], cwd, "nested/note", data.len() as u64 - 1)
        .await
        .err()
        .expect("oversized transfer must fail");
    assert_eq!(error.to_string(), "File is too large to display");
    Ok(())
}

#[tokio::test]
async fn transfer_checks_the_tail_for_invalid_utf8_and_nuls_and_rejects_aliases()
-> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let roots = std::slice::from_ref(&root);
    let cwd = root.to_str().unwrap();
    let mut data = vec![b'a'; 128 * 1024];
    for suffix in [&[0][..], &[0xff][..], &[0xf0, 0x9f][..]] {
        data.extend_from_slice(suffix);
        fs::write(root.join("no-extension"), &data)?;
        let transfer = open_transfer(roots, &[], cwd, "no-extension", data.len() as u64).await?;
        assert!(!transfer.is_text, "{suffix:?}");
        assert_eq!(transfer.mime_type, "application/octet-stream");
        data.truncate(data.len() - suffix.len());
    }
    symlink("no-extension", root.join("alias"))?;
    assert!(
        open_transfer(roots, &[], cwd, "alias", 1024 * 1024)
            .await
            .is_err()
    );
    assert!(
        open_transfer(
            roots,
            &[root.join("no-extension")],
            cwd,
            "no-extension",
            1024 * 1024
        )
        .await
        .is_err()
    );

    fs::File::create(root.join("oversized"))?.set_len(64 * 1024 * 1024 + 1)?;
    let error = open_transfer(roots, &[], cwd, "oversized", u64::MAX)
        .await
        .err()
        .expect("hard transfer ceiling");
    assert_eq!(error.to_string(), "File is too large to display");
    Ok(())
}
