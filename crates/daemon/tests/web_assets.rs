//! Exercise the configured static asset fallback over the daemon's HTTP listener.
#[path = "support/daemon_fixture.rs"]
mod daemon_fixture;

use anyhow::{Context, Result};
use daemon_fixture::DaemonFixture;
use pilsner_client::{Auth, Client};
use pilsner_daemon::{init_home, serve};
use std::{fs, path::Path, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};

async fn request(
    listen: &str,
    method: &str,
    path: &str,
    extra_headers: &str,
) -> Result<(String, String, String)> {
    timeout(Duration::from_secs(10), async {
        let mut tcp = TcpStream::connect(listen).await?;
        tcp.write_all(
            format!(
                "{method} {path} HTTP/1.1\r\nHost: {listen}\r\nConnection: close\r\n{extra_headers}\r\n"
            )
            .as_bytes(),
        )
        .await?;
        let mut response = Vec::new();
        tcp.read_to_end(&mut response).await?;
        let response = String::from_utf8(response)?;
        let (head, body) = response
            .split_once("\r\n\r\n")
            .context("missing HTTP response headers")?;
        let (status, headers) = head.split_once("\r\n").context("missing status line")?;
        Ok((
            status.to_owned(),
            headers.to_ascii_lowercase(),
            body.to_owned(),
        ))
    })
    .await
    .with_context(|| format!("{method} {path} timed out"))?
}

async fn stop(home: &Path, daemon: DaemonFixture) -> Result<()> {
    let token = fs::read_to_string(home.join("runtime/local-credential"))?;
    let url = format!("ws://{}/ws", daemon.endpoint.listen);
    let mut owner = Client::connect(&url, Auth::Local(token)).await?;
    daemon.stop(&mut owner).await
}

#[tokio::test]
async fn web_bootstrap_uses_only_the_same_origin_and_trusted_forwarded_scheme() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let web = temp.path().join("web");
    let home = temp.path().join("host");
    init_home(&home)?;
    fs::create_dir_all(&web)?;
    fs::write(
        web.join("index.html"),
        "<html><HEAD><title>App</title></HEAD><body></body></html>",
    )?;
    let daemon = DaemonFixture::start(
        &home,
        serve(home.clone(), Some("127.0.0.1:0".into()), Some(web)),
    )
    .await?;
    let address = &daemon.endpoint.listen;
    for (path, headers, secure) in [
        ("/", "", false),
        ("/index.html", "X-Forwarded-Proto: https\r\n", true),
        (
            "/workspaces/fixture",
            "X-Forwarded-Proto: https\r\nX-Forwarded-Host: other.invalid\r\n",
            true,
        ),
        ("/", "X-Forwarded-Proto: https, http\r\n", false),
        (
            "/",
            "X-Forwarded-Proto: https\r\nX-Forwarded-Proto: http\r\n",
            false,
        ),
    ] {
        let (status, headers, body) = request(address, "GET", path, headers).await?;
        assert_eq!(status, "HTTP/1.1 200 OK");
        assert!(headers.contains("cache-control: private, no-store"));
        assert!(body.contains(&format!("const useTls={secure}||location.protocol")));
        assert_eq!(
            body.matches("__PASEO_INITIAL_DAEMON_CONNECTION__").count(),
            1
        );
        assert!(!body.contains("other.invalid"));
    }
    let (_, _, body) = request(address, "HEAD", "/", "").await?;
    assert!(body.is_empty());
    stop(&home, daemon).await
}

#[tokio::test]
async fn serves_configured_web_assets_and_preserves_daemon_routes() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let web = temp.path().join("web");
    let index = "<html>synthetic Pilsner app</html>";
    let css = ".fixture {color:red}";
    fs::create_dir_all(web.join("assets"))?;
    fs::write(web.join("index.html"), index)?;
    fs::write(web.join("assets/main.css"), css)?;
    fs::write(
        web.join("healthz"),
        "this file should not shadow the health route",
    )?;

    let home = temp.path().join("configured");
    init_home(&home)?;
    let listen = || Some("127.0.0.1:0".into());
    let daemon = DaemonFixture::start(&home, serve(home.clone(), listen(), Some(web))).await?;
    let address = &daemon.endpoint.listen;

    let (status, headers, body) = request(address, "GET", "/assets/main.css", "").await?;
    assert_eq!(status, "HTTP/1.1 200 OK");
    assert!(headers.contains("content-type: text/css"));
    assert_eq!(body, css);

    let (status, headers, body) = request(address, "HEAD", "/assets/main.css", "").await?;
    assert_eq!(status, "HTTP/1.1 200 OK");
    assert!(headers.contains(&format!("content-length: {}", css.len())));
    assert!(body.is_empty());

    let (status, headers, body) =
        request(address, "GET", "/assets/main.css", "Range: bytes=0-7\r\n").await?;
    assert_eq!(status, "HTTP/1.1 206 Partial Content");
    assert!(headers.contains(&format!("content-range: bytes 0-7/{}", css.len())));
    assert_eq!(body, &css[..8]);

    for path in ["/", "/workspaces/fixture"] {
        let (status, headers, body) = request(address, "GET", path, "").await?;
        assert_eq!(status, "HTTP/1.1 200 OK", "{path}");
        assert!(headers.contains("content-type: text/html"), "{path}");
        assert_eq!(body, index, "{path}");
    }

    let (status, _, body) = request(address, "GET", "/healthz", "").await?;
    assert_eq!(status, "HTTP/1.1 200 OK");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&body)?["status"],
        "ok"
    );
    stop(&home, daemon).await?;

    let disabled_home = temp.path().join("disabled");
    init_home(&disabled_home)?;
    let disabled =
        DaemonFixture::start(&disabled_home, serve(disabled_home.clone(), listen(), None)).await?;
    let (status, _, _) = request(&disabled.endpoint.listen, "GET", "/assets/main.css", "").await?;
    assert_eq!(status, "HTTP/1.1 404 Not Found");
    stop(&disabled_home, disabled).await
}
