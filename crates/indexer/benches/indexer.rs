use anyhow::Result;
use pilsner_indexer::Indexer;
use serde_json::json;
use std::{
    fs,
    hint::black_box,
    path::PathBuf,
    time::{Duration, Instant},
};

const MESSAGES: usize = 100_000;
const FILES: usize = 20_000;
const RUNS: usize = 100;

fn main() -> Result<()> {
    let fixture = tempfile::tempdir()?;
    let root = fixture.path().canonicalize()?;
    for group in 0..(FILES / 100) {
        let directory = root.join(format!("component-{group:03}"));
        fs::create_dir(&directory)?;
        for row in 0..100 {
            let id = group * 100 + row;
            fs::write(
                directory.join(format!("module-{id:06}.rs")),
                format!(
                    "pub fn task_{id:06}() {{ /* feature group_{group:03} row_{row:03} */ }}\n"
                ),
            )?;
        }
    }

    let index = Indexer::new()?;
    let started = Instant::now();
    index.register_workspace("bench", &root)?;
    let scan = started.elapsed();
    assert_eq!(index.stats("bench")?.text_files, FILES);

    let started = Instant::now();
    for id in 0..MESSAGES {
        let group = id % 1000;
        let segment = id / 1000;
        index.index_conversation("bench",&format!("thread_{group:04}"),&format!("msg_{id:07}"),
            &format!("fixture pipeline component_{group:04} segment_{segment:03} checkpoint message_{id:07}"))?;
    }
    let ingest = started.elapsed();
    assert_eq!(index.stats("bench")?.messages, MESSAGES);
    let postings = (0..RUNS)
        .map(|i| {
            let start = Instant::now();
            let q = format!(
                "component_{:04} segment_{:03}",
                (i * 71) % 1000,
                (i * 31) % 100
            );
            let hits = black_box(index.search_conversations("bench", &q, 10).unwrap());
            assert_eq!(hits.len(), 1);
            start.elapsed()
        })
        .collect::<Vec<_>>();
    let content = (0..RUNS)
        .map(|i| {
            let start = Instant::now();
            let q = format!("group_{:03} row_{:03}", (i * 71) % 200, (i * 31) % 100);
            let hits = black_box(index.search("bench", &q, 10).unwrap());
            assert_eq!(hits.len(), 1);
            start.elapsed()
        })
        .collect::<Vec<_>>();
    let path_query = (0..RUNS)
        .map(|i| {
            let id = i * 179;
            let start = Instant::now();
            let q = format!("module-{id:06}");
            let hits = black_box(index.quick_open("bench", &q, 10).unwrap());
            assert_eq!(
                hits[0].path,
                format!("component-{:03}/module-{id:06}.rs", id / 100)
            );
            start.elapsed()
        })
        .collect::<Vec<_>>();

    let delta_path = PathBuf::from("component-000/module-000000.rs");
    fs::write(
        root.join(&delta_path),
        "pub fn sentinel_incremental_revision() {}",
    )?;
    let started = Instant::now();
    index.apply_fs_delta("bench", &[delta_path])?;
    let one_delta = started.elapsed();
    assert_eq!(
        index
            .search("bench", "sentinel_incremental_revision", 2)?
            .len(),
        1
    );

    println!(
        "{}",
        json!({
            "records":{"conversation_messages":MESSAGES,"repository_files":FILES},
            "initial_repository_scan_ms":ms(scan),"conversation_ingest_ms":ms(ingest),
            "workspace_delta_us":one_delta.as_secs_f64()*1_000_000.0,
            "conversation_search_ms":latency(postings),"repository_search_ms":latency(content),
            "quick_open_ms":latency(path_query)
        })
    );
    Ok(())
}

fn latency(mut times: Vec<Duration>) -> serde_json::Value {
    times.sort_unstable();
    json!({"p50":ms(times[times.len()/2]),"p95":ms(times[times.len()*95/100])})
}

fn ms(time: Duration) -> f64 {
    time.as_secs_f64() * 1_000.0
}
