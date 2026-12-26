//! Local owner diagnostics. Avoid collecting prompts, paths or provider identifiers.
use super::*;
use crate::access::{Origin, Principal};
use std::path::Path;

fn process_usage() -> Value {
    let mut result = json!({});
    #[cfg(target_os = "linux")]
    if let Ok(status) = fs::read_to_string("/proc/self/status") {
        for line in status.lines() {
            let Some((name, value)) = line.split_once(':') else {
                continue;
            };
            let Some(count) = value
                .split_whitespace()
                .next()
                .and_then(|s| s.parse::<u64>().ok())
            else {
                continue;
            };
            match name {
                "VmRSS" => result["residentBytes"] = json!(count * 1024),
                "VmHWM" => result["peakResidentBytes"] = json!(count * 1024),
                "Threads" => result["threads"] = json!(count),
                _ => (),
            }
        }
    }
    result["pid"] = json!(std::process::id());
    result
}

fn storage(home: &Path) -> Result<Value> {
    let mut database = Store::diagnostics(&home.join("data/pilsner.db"))?;
    database["walBytes"] = match fs::metadata(home.join("data/pilsner.db-wal")) {
        Ok(info) => json!(info.len()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => json!(0),
        Err(e) => return Err(e.into()),
    };
    Ok(json!({"storage":database, "process":process_usage()}))
}

impl Host {
    async fn terminal_usage(&self) -> Result<Value> {
        let Some(client) = self.existing_worker().await? else {
            return Ok(json!({"state":"absent"}));
        };
        let terminals = client.list().await?;
        let mut result = json!({
            "state":"connected",
            "terminals":terminals.len(),
            "runningTerminals":terminals.iter().filter(|info| info.exit_code.is_none()).count(),
        });
        if client.supports_script_inventory() {
            let scripts = client.script_inventory().await?;
            let running = scripts.values().flatten().filter(|run| run.running);
            result["runningScripts"] = json!(running.clone().count());
            result["runningServices"] = json!(running.filter(|run| run.port.is_some()).count());
        }
        Ok(result)
    }

    pub(super) async fn diagnostics(&self, principal: &Principal) -> Result<Value> {
        ensure!(
            matches!(
                principal.origin,
                Origin::Local | Origin::ManagedLocal | Origin::RecoveryLocal
            ),
            "local owner required"
        );
        let home = self.home.clone();
        let (snapshot, worker) = tokio::join!(
            tokio::task::spawn_blocking(move || storage(&home)),
            tokio::time::timeout(Duration::from_secs(2), self.terminal_usage()),
        );
        let mut result = snapshot??;
        result["terminalWorker"] = match worker {
            Ok(Ok(summary)) => summary,
            _ => json!({"state":"unavailable"}),
        };
        let (workers, permissions) = {
            let workers = self.workers.lock().await;
            let count: usize = workers.values().map(|w| w.pending.count()).sum();
            (workers.len(), count)
        };
        let capacity = self.db.0.max_capacity();
        result["runtime"] = json!({
            "uptimeSeconds":self.started.elapsed().as_secs(),
            "agentWorkers":workers, "pendingPermissions":permissions,
            // The event bus also serves push delivery and transient agent operations.
            "connections":self.presence.connection_count(),
            "bufferedEvents":self.events.len(),
            "databaseQueue":{"depth":capacity-self.db.0.capacity(),"capacity":capacity},
        });
        principal.check(self.policy.as_ref(), "daemon.diagnostics", &Value::Null)?;
        Ok(result)
    }
}
