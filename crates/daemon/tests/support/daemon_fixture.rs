use anyhow::{Context, Result, bail, ensure};
use pilsner_client::Client;
use pilsner_daemon::{Endpoint, read_endpoint};
use serde_json::json;
use std::{future::Future, io::ErrorKind, path::Path, time::Duration};
use tokio::{
    task::JoinHandle,
    time::{sleep, timeout},
};

// Startup migrations and shutdown checkpoints can stall on shared test disks.
const START_TIMEOUT: Duration = Duration::from_secs(120);
const STOP_TIMEOUT: Duration = Duration::from_secs(120);
const ENDPOINT_RETRY: Duration = Duration::from_millis(25);

pub(crate) struct DaemonFixture {
    pub(crate) endpoint: Endpoint,
    worker: Worker,
}

struct Worker(JoinHandle<Result<()>>);

impl Drop for Worker {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl DaemonFixture {
    pub(crate) async fn start(
        home: &Path,
        run: impl Future<Output = Result<()>> + Send + 'static,
    ) -> Result<Self> {
        let endpoint_path = home.join("runtime/endpoint.json");
        ensure!(
            !endpoint_path.try_exists()?,
            "fixture endpoint already exists: {}",
            endpoint_path.display()
        );
        let mut worker = Worker(tokio::spawn(run));
        let endpoint = timeout(START_TIMEOUT, async {
            loop {
                tokio::select! {
                    biased;
                    finished = &mut worker.0 => {
                        finished
                            .context("daemon fixture task failed before readiness")?
                            .context("daemon fixture failed before readiness")?;
                        bail!("daemon fixture stopped before readiness");
                    }
                    _ = sleep(ENDPOINT_RETRY) => {
                        match read_endpoint(home) {
                            Ok(endpoint) => return Ok(endpoint),
                            Err(error) if error.downcast_ref::<std::io::Error>()
                                .is_some_and(|source| source.kind() == ErrorKind::NotFound) => {}
                            Err(error) => return Err(error).with_context(|| {
                                format!("read daemon fixture endpoint {}", endpoint_path.display())
                            }),
                        }
                    }
                }
            }
        })
        .await
        .with_context(|| {
            format!(
                "daemon fixture did not publish {} within {START_TIMEOUT:?}",
                endpoint_path.display()
            )
        })??;
        Ok(Self { endpoint, worker })
    }

    pub(crate) async fn stop(mut self, client: &mut Client) -> Result<()> {
        timeout(STOP_TIMEOUT, async {
            client
                .request("daemon.stop", json!({}))
                .await
                .context("request daemon fixture shutdown")?;
            (&mut self.worker.0)
                .await
                .context("join daemon fixture task")?
                .context("daemon fixture failed during shutdown")
        })
        .await
        .with_context(|| {
            format!(
                "daemon fixture at {} did not shut down within {STOP_TIMEOUT:?}",
                self.endpoint.listen
            )
        })?
    }
}
