//! Exercise one physical connection with multiple active terminal slots.
//! The fixture launcher supplies only a disposable loopback host and working directory.
use anyhow::{Context, Result, bail, ensure};
use pilsner_client::{Auth, Client, Incoming, SshTarget};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::Path,
    time::{Duration, Instant},
};
use tokio::time::timeout;
use uuid::Uuid;

const TERMINALS: usize = 10;
const WARMUPS: usize = 3;
const DEADLINE: Duration = Duration::from_secs(30);

async fn rpc(client: &mut Client, mut request: Value, response: &str) -> Result<Value> {
    let id = Uuid::new_v4().to_string();
    request["requestId"] = json!(id);
    client.send_session(request).await?;
    timeout(DEADLINE, async {
        loop {
            let Incoming::Json(mut wire) = client.recv_frame().await? else {
                bail!("unexpected output between terminal rounds");
            };
            let msg = &mut wire["message"];
            if msg["payload"]["requestId"] == id {
                ensure!(
                    msg["type"] == response && msg["payload"]["error"].is_null(),
                    "host rejected {response}"
                );
                return Ok(msg["payload"].take());
            }
        }
    })
    .await
    .context("terminal request timed out")?
}

struct Lane {
    slot: u8,
    id: String,
}

// Startup output is a separate handshake: no terminal echo can satisfy a measured request.
async fn open(client: &mut Client, cwd: &Path, lane: usize, padding: usize) -> Result<Lane> {
    let command = format!(
        "stty -echo -opost || exit 2; IFS= read -r sync || exit; printf 'READY\\n'; \
         while IFS= read -r seq; do printf 'P{lane}:%s:%{padding}s:END\\n' \"$seq\" ''; done"
    );
    let created = rpc(
        client,
        json!({"type":"create_terminal_request","cwd":cwd,
        "command":"/bin/sh","args":["-c",command],"size":{"rows":24,"cols":80}}),
        "create_terminal_response",
    )
    .await?;
    let id = created["terminal"]["id"]
        .as_str()
        .context("missing terminal ID")?
        .to_owned();
    let attached = rpc(
        client,
        json!({"type":"subscribe_terminal_request","terminalId":id,
        "restore":{"mode":"live"}}),
        "subscribe_terminal_response",
    )
    .await?;
    let slot = u8::try_from(attached["slot"].as_u64().context("missing terminal slot")?)?;
    client.send_binary(vec![2, slot, b'\n']).await?;
    timeout(DEADLINE, async {
        let mut buffer = Vec::new();
        loop {
            if let Incoming::Binary(data) = client.recv_frame().await? {
                ensure!(data.starts_with(&[1, slot]), "unexpected startup frame");
                buffer.extend_from_slice(&data[2..]);
                ensure!(buffer.len() < 1024, "excessive startup output");
                if buffer.ends_with(b"READY\n") {
                    return Ok::<(), anyhow::Error>(());
                }
            }
        }
    })
    .await
    .context("terminal startup timed out")??;
    Ok(Lane { slot, id })
}

async fn round(
    client: &mut Client,
    lanes: &[Lane],
    seq: usize,
    padding: usize,
) -> Result<Vec<u64>> {
    let mut pending = HashMap::new();
    let mut times = vec![0; lanes.len()];
    let fill = " ".repeat(padding);
    for index in 0..lanes.len() {
        // Rotate first sender to expose rather than hide positional bias.
        let i = (index + seq) % lanes.len();
        let slot = lanes[i].slot;
        let mut command = vec![2, slot];
        command.extend_from_slice(format!("{seq}\n").as_bytes());
        let answer = format!("P{i}:{seq}:{fill}:END\n");
        ensure!(
            pending
                .insert(slot, (i, answer, 0usize, Instant::now()))
                .is_none(),
            "duplicate terminal slot"
        );
        client.send_binary(command).await?;
    }
    while !pending.is_empty() {
        match client.recv_frame().await? {
            Incoming::Json(wire) => {
                ensure!(
                    !matches!(
                        wire["message"]["type"].as_str(),
                        Some("error" | "rpc_error" | "terminal_exit")
                    ),
                    "host interrupted a terminal"
                );
            }
            Incoming::Binary(frame) => {
                let [1, slot, chunk @ ..] = &frame[..] else {
                    bail!("unexpected terminal opcode")
                };
                let (i, answer, offset, started) = pending
                    .get_mut(slot)
                    .context("late or unknown terminal frame")?;
                let bytes = answer.as_bytes();
                ensure!(
                    !chunk.is_empty() && bytes[*offset..].starts_with(chunk),
                    "slot {slot} returned missing, reordered or corrupt output"
                );
                *offset += chunk.len();
                if *offset == bytes.len() {
                    times[*i] = started.elapsed().as_micros().try_into()?;
                    pending.remove(slot);
                }
            }
        }
    }
    Ok(times)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let root = args.next().context("use benchmarks/terminal_load.py")?;
    let root = Path::new(&root);
    let samples = args
        .next()
        .context("missing sample count")?
        .parse::<usize>()?;
    let padding = args
        .next()
        .context("missing burst size")?
        .parse::<usize>()?;
    ensure!(
        (1..=1000).contains(&samples) && (1..=65536).contains(&padding),
        "invalid load"
    );
    let endpoint: Value =
        serde_json::from_slice(&std::fs::read(root.join("host/runtime/endpoint.json"))?)?;
    let addr: std::net::SocketAddr = endpoint["listen"]
        .as_str()
        .context("missing endpoint")?
        .parse()?;
    ensure!(addr.ip().is_loopback(), "benchmark requires loopback");
    let mut client = match args.next().as_deref() {
        None => {
            let auth = Auth::Local(std::fs::read_to_string(
                root.join("host/runtime/local-credential"),
            )?);
            Client::connect(&format!("ws://{addr}/ws"), auth).await?
        }
        Some("--stdio-fixture") => {
            let peer = SshTarget::parse("ssh://terminal-fixture")?;
            Client::connect_ssh(&peer, &root.join("fixture-ssh")).await?
        }
        _ => bail!("unexpected transport"),
    };
    ensure!(
        client.supports_terminal_frames(),
        "terminal transport unavailable"
    );
    ensure!(
        client.info["serverId"] == endpoint["serverId"],
        "wrong fixture host"
    );
    let mut lanes = Vec::new();
    for n in 0..TERMINALS {
        lanes.push(open(&mut client, &root.join("repo"), n, padding).await?);
    }
    let mut durations = Vec::with_capacity(samples);
    for seq in 0..(samples + WARMUPS) {
        let row = timeout(DEADLINE, round(&mut client, &lanes, seq, padding))
            .await
            .context("output stalled during a terminal round")??;
        if seq >= WARMUPS {
            durations.push(row);
        }
    }
    for lane in lanes {
        rpc(
            &mut client,
            json!({"type":"kill_terminal_request","terminalId":lane.id}),
            "kill_terminal_response",
        )
        .await?;
    }
    client.close().await?;
    let mut sorted = durations.iter().flatten().copied().collect::<Vec<_>>();
    sorted.sort_unstable();
    let quantile = |percent: usize| sorted[(sorted.len() * percent).div_ceil(100) - 1];
    println!(
        "{}",
        json!({"terminals":TERMINALS,"warmups":WARMUPS,"samples":samples,
        "paddingBytes":padding,"latencyUs":durations,"medianUs":quantile(50),
        "p95Us":quantile(95),"p99Us":quantile(99),"maxUs":sorted.last()})
    );
    Ok(())
}
