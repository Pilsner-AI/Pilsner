use crate::{TerminalActivityState, TerminalError, TerminalManager};
use axum::{
    Router,
    body::to_bytes,
    extract::{Request, State},
    http::{StatusCode, header},
    routing::post,
    serve::Listener,
};
use serde::Deserialize;
use std::{
    future::Future,
    io,
    net::{Ipv4Addr, SocketAddr},
    pin::Pin,
    sync::Arc,
    task::{Context, Poll, ready},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::{TcpListener, TcpStream},
    sync::{OwnedSemaphorePermit, Semaphore},
    task::JoinHandle,
    time::Sleep,
};

const IN_FLIGHT: usize = 16;
const BODY_LIMIT: usize = 1024;
const READ_LIMIT: usize = 8192;
const DEADLINE: Duration = Duration::from_secs(5);

pub(crate) struct Server(JoinHandle<()>);

impl Drop for Server {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub(crate) async fn serve() -> Result<(TerminalManager, Server), TerminalError> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let authority = listener.local_addr()?.to_string();
    let manager =
        TerminalManager::with_activity_url(format!("http://{authority}/api/terminal-activity"));
    let app = Router::new()
        .route("/api/terminal-activity", post(report))
        .with_state((manager.clone(), authority));
    let task = tokio::spawn(async move {
        let _ = axum::serve(
            LocalListener(listener, Arc::new(Semaphore::new(IN_FLIGHT))),
            app,
        )
        .await;
    });
    Ok((manager, Server(task)))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Report {
    terminal_id: String,
    token: String,
    state: ReportState,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum ReportState {
    Running,
    Idle,
    NeedsInput,
}

async fn report(
    State((manager, authority)): State<(TerminalManager, String)>,
    request: Request,
) -> ([(header::HeaderName, &'static str); 1], StatusCode) {
    let status = handle_report(manager, &authority, request).await;
    ([(header::CONNECTION, "close")], status)
}

async fn handle_report(manager: TerminalManager, authority: &str, request: Request) -> StatusCode {
    let headers = request.headers();
    if !headers
        .get(header::HOST)
        .is_some_and(|value| value == authority)
    {
        return StatusCode::FORBIDDEN;
    }
    if headers
        .get(header::CONTENT_ENCODING)
        .is_some_and(|value| value != "identity")
    {
        return StatusCode::UNSUPPORTED_MEDIA_TYPE;
    }
    if !headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value
                .split(';')
                .next()
                .is_some_and(|kind| kind.trim().eq_ignore_ascii_case("application/json"))
        })
    {
        return StatusCode::UNSUPPORTED_MEDIA_TYPE;
    }
    let Ok(body) = to_bytes(request.into_body(), BODY_LIMIT).await else {
        return StatusCode::PAYLOAD_TOO_LARGE;
    };
    let Ok(report) = serde_json::from_slice::<Report>(&body) else {
        return StatusCode::BAD_REQUEST;
    };
    if report.terminal_id.is_empty() || report.token.is_empty() {
        return StatusCode::BAD_REQUEST;
    }
    let activity = match report.state {
        ReportState::Running => TerminalActivityState::Working,
        ReportState::Idle => TerminalActivityState::Idle,
        ReportState::NeedsInput => TerminalActivityState::Attention,
    };
    if manager
        .report_activity(&report.terminal_id, &report.token, activity)
        .is_err()
    {
        return StatusCode::FORBIDDEN;
    }
    StatusCode::NO_CONTENT
}

struct LocalListener(TcpListener, Arc<Semaphore>);

impl Listener for LocalListener {
    type Io = BoundedSocket;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            let (stream, peer) = Listener::accept(&mut self.0).await;
            if peer.ip().is_loopback()
                && let Ok(permit) = self.1.clone().try_acquire_owned()
            {
                return (
                    BoundedSocket {
                        stream,
                        deadline: Box::pin(tokio::time::sleep(DEADLINE)),
                        bytes_read: 0,
                        _permit: permit,
                    },
                    peer,
                );
            }
        }
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.0.local_addr()
    }
}

// Bound resources before HTTP parsing, including clients that never finish a header.
struct BoundedSocket {
    stream: TcpStream,
    deadline: Pin<Box<Sleep>>,
    bytes_read: usize,
    _permit: OwnedSemaphorePermit,
}

impl AsyncRead for BoundedSocket {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if self.deadline.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Err(io::ErrorKind::TimedOut.into()));
        }
        let previous = buf.filled().len();
        ready!(Pin::new(&mut self.stream).poll_read(cx, buf))?;
        self.bytes_read += buf.filled().len() - previous;
        if self.bytes_read > READ_LIMIT {
            return Poll::Ready(Err(io::ErrorKind::InvalidData.into()));
        }
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for BoundedSocket {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write(cx, bytes)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}
