//! `repomap-bench`: end-to-end measurements on a synthetic repository.
//!
//! Generates a project with [`repomap_bench::Synthetic`], then measures the
//! operations the performance criteria name: cold index, warm no-op update,
//! single-file update, search latency, history growth per snapshot,
//! past-snapshot reconstruction, cancellation latency, and peak memory.
//! The environment is reported alongside the numbers. See
//! `docs/benchmarks.md` for the methodology.

use std::path::Path;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use repomap_bench::{Spec, Synthetic};
use repomap_core::{AppDirs, CancellationToken, Config, ProjectId, SnapshotId};
use repomap_engine::{Engine, ErrorKind, SearchRequest};
use repomap_storage::{ProjectStore, load_graph};
use serde::Serialize;

const USAGE: &str =
    "usage: repomap-bench [--files N] [--seed N] [--updates N] [--queries N] [--json]";

struct Options {
    files: usize,
    seed: u64,
    updates: usize,
    queries: usize,
    json: bool,
}

fn parse() -> Result<Option<Options>> {
    let mut options = Options {
        files: 2_000,
        seed: 1,
        updates: 20,
        queries: 200,
        json: false,
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = |name: &str| -> Result<String> {
            args.next().with_context(|| format!("{name} needs a value"))
        };
        match arg.as_str() {
            "--files" => options.files = value("--files")?.parse()?,
            "--seed" => options.seed = value("--seed")?.parse()?,
            "--updates" => options.updates = value("--updates")?.parse()?,
            "--queries" => options.queries = value("--queries")?.parse()?,
            "--json" => options.json = true,
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(None);
            }
            other => bail!("unexpected argument {other}\n{USAGE}"),
        }
    }
    if options.files < 8 || options.updates == 0 || options.queries == 0 {
        bail!("--files must be at least 8; --updates and --queries at least 1");
    }
    Ok(Some(options))
}

#[derive(Serialize)]
struct Environment {
    os: &'static str,
    arch: &'static str,
    cpu: String,
    threads: usize,
    memory_gib: Option<f64>,
    profile: &'static str,
    storage: &'static str,
}

#[derive(Serialize)]
struct Workload {
    seed: u64,
    files: usize,
    lines: usize,
    languages: std::collections::BTreeMap<&'static str, usize>,
    analysis_level: &'static str,
}

#[derive(Serialize)]
struct Latency {
    p50_ms: f64,
    p95_ms: f64,
    max_ms: f64,
}

#[derive(Serialize)]
struct Results {
    cold_index_ms: f64,
    entities: usize,
    relationships: usize,
    noop_update_ms: f64,
    single_file_update: Latency,
    single_file_update_stages_ms: Stages,
    search: Latency,
    index_bytes_initial: u64,
    index_bytes_after_updates: u64,
    growth_bytes_per_snapshot: u64,
    reconstruct_first_snapshot_ms: f64,
    cancel_latency_ms: f64,
    peak_rss_mib: Option<f64>,
}

#[derive(Serialize)]
struct Report {
    environment: Environment,
    workload: Workload,
    results: Results,
}

fn main() {
    match parse().and_then(|o| o.map(run).transpose()) {
        Ok(_) => {}
        Err(err) => {
            eprintln!("error: {err:#}");
            std::process::exit(1);
        }
    }
}

fn ms(d: Duration) -> f64 {
    (d.as_secs_f64() * 1_000_000.0).round() / 1_000.0
}

fn latency(mut samples: Vec<Duration>) -> Latency {
    samples.sort_unstable();
    let at = |q: f64| {
        let index = ((samples.len() as f64 * q).ceil() as usize).clamp(1, samples.len()) - 1;
        ms(samples[index])
    };
    Latency {
        p50_ms: at(0.50),
        p95_ms: at(0.95),
        max_ms: ms(*samples.last().expect("at least one sample")),
    }
}

fn quiet(_: repomap_engine::Progress) {}

/// Mean time spent in each pipeline stage, from progress callbacks.
#[derive(Serialize, Default, Clone, Copy)]
struct Stages {
    scanning: f64,
    parsing: f64,
    resolving: f64,
    writing: f64,
}

/// Runs `update` and records when each stage started.
fn timed_update(engine: &Engine, root: &Path, config: &Config) -> Result<(Duration, Stages)> {
    use repomap_engine::Progress;
    let marks = std::sync::Mutex::new(Vec::<(usize, Instant)>::new());
    let progress = |p: Progress| {
        let stage = match p {
            Progress::Scanning => 0,
            Progress::Parsing { .. } => 1,
            Progress::Resolving => 2,
            Progress::Writing => 3,
        };
        let mut marks = marks.lock().expect("not poisoned");
        if marks.last().is_none_or(|(s, _)| *s != stage) {
            marks.push((stage, Instant::now()));
        }
    };
    let start = Instant::now();
    engine.update(root, config, &CancellationToken::new(), &progress)?;
    let end = Instant::now();
    let marks = marks.into_inner().expect("not poisoned");
    let mut stages = [0.0; 4];
    for (i, (stage, at)) in marks.iter().enumerate() {
        let next = marks.get(i + 1).map_or(end, |(_, t)| *t);
        stages[*stage] += ms(next - *at);
    }
    let stages = Stages {
        scanning: stages[0],
        parsing: stages[1],
        resolving: stages[2],
        writing: stages[3],
    };
    Ok((end - start, stages))
}

fn engine_in(dir: &Path) -> Engine {
    Engine::with_dirs(AppDirs::new(dir.join("data"), dir.join("config")))
}

fn run(options: Options) -> Result<()> {
    let work = tempfile::tempdir()?;
    let root = work.path().join("project");
    eprintln!("generating {} files (seed {})", options.files, options.seed);
    let mut project = Synthetic::generate(
        &root,
        &Spec {
            files: options.files,
            seed: options.seed,
        },
    )?;
    let root = root.canonicalize()?;
    let config = Config::default();
    let engine = engine_in(work.path());
    let never = CancellationToken::new();

    eprintln!("cold index");
    let start = Instant::now();
    let first = engine.index(&root, &config, &never, &quiet)?;
    let cold = start.elapsed();
    let info = engine.info(&root)?;
    let index_bytes_initial = info.index_bytes;
    let id: ProjectId = info
        .project_id
        .context("project registered by index")?
        .parse()?;
    let (entities, relationships) = {
        let conn = ProjectStore::new(engine.dirs(), id).open_reader()?;
        let graph = load_graph(&conn, SnapshotId::new(first.snapshot))?;
        (graph.entities.len(), graph.edges.len())
    };

    eprintln!("no-op update");
    let start = Instant::now();
    engine.update(&root, &config, &never, &quiet)?;
    let noop = start.elapsed();

    eprintln!("{} single-file updates", options.updates);
    let mut updates = Vec::with_capacity(options.updates);
    let mut totals = Stages::default();
    for _ in 0..options.updates {
        project.edit_body()?;
        let (elapsed, stages) = timed_update(&engine, &root, &config)?;
        updates.push(elapsed);
        totals.scanning += stages.scanning;
        totals.parsing += stages.parsing;
        totals.resolving += stages.resolving;
        totals.writing += stages.writing;
    }
    let index_bytes_after = engine.info(&root)?.index_bytes;
    let published = engine
        .snapshots(&root, false)?
        .len()
        .saturating_sub(1)
        .max(1);
    let growth = index_bytes_after.saturating_sub(index_bytes_initial) / published as u64;

    eprintln!("{} searches", options.queries);
    let mut searches = Vec::with_capacity(options.queries);
    for text in project.search_terms(options.queries) {
        let request = SearchRequest {
            text,
            kinds: Vec::new(),
            limit: 20,
            offset: 0,
        };
        let start = Instant::now();
        engine.search(&root, &request)?;
        searches.push(start.elapsed());
    }

    eprintln!("reconstructing the first snapshot");
    let start = Instant::now();
    {
        let conn = ProjectStore::new(engine.dirs(), id).open_reader()?;
        load_graph(&conn, SnapshotId::new(first.snapshot))?;
    }
    let reconstruct = start.elapsed();

    eprintln!("cancellation");
    let cancel_latency = cancel_latency(&root, &config)?;

    let report = Report {
        environment: environment(),
        workload: Workload {
            seed: options.seed,
            files: project.source_files(),
            lines: project.lines(),
            languages: project.languages(),
            analysis_level: "L3 (module-level resolution)",
        },
        results: Results {
            cold_index_ms: ms(cold),
            entities,
            relationships,
            noop_update_ms: ms(noop),
            single_file_update: latency(updates),
            single_file_update_stages_ms: {
                let n = options.updates as f64;
                let mean = |v: f64| (v / n * 10.0).round() / 10.0;
                Stages {
                    scanning: mean(totals.scanning),
                    parsing: mean(totals.parsing),
                    resolving: mean(totals.resolving),
                    writing: mean(totals.writing),
                }
            },
            search: latency(searches),
            index_bytes_initial,
            index_bytes_after_updates: index_bytes_after,
            growth_bytes_per_snapshot: growth,
            reconstruct_first_snapshot_ms: ms(reconstruct),
            cancel_latency_ms: ms(cancel_latency),
            peak_rss_mib: peak_rss_mib(),
        },
    };
    if options.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_markdown(&report);
    }
    Ok(())
}

/// Starts a cold index in a fresh data directory, cancels it once parsing
/// is under way, and measures how long the call takes to return.
fn cancel_latency(root: &Path, config: &Config) -> Result<Duration> {
    let work = tempfile::tempdir()?;
    let engine = Arc::new(engine_in(work.path()));
    let token = CancellationToken::new();
    let parsing = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let handle = {
        let (engine, token, parsing) = (engine.clone(), token.clone(), parsing.clone());
        let (root, config) = (root.to_path_buf(), config.clone());
        thread::spawn(move || {
            let progress = move |p: repomap_engine::Progress| {
                if matches!(p, repomap_engine::Progress::Parsing { done, .. } if done > 0) {
                    parsing.store(true, std::sync::atomic::Ordering::SeqCst);
                }
            };
            let result = engine.index(&root, &config, &token, &progress);
            (result, Instant::now())
        })
    };
    let deadline = Instant::now() + Duration::from_secs(60);
    while !parsing.load(std::sync::atomic::Ordering::SeqCst) && Instant::now() < deadline {
        if handle.is_finished() {
            break;
        }
        thread::sleep(Duration::from_millis(1));
    }
    let cancelled_at = Instant::now();
    token.cancel();
    let (result, returned_at) = handle.join().expect("index thread does not panic");
    match result {
        Err(err) if err.kind() == ErrorKind::Cancelled => {}
        Err(err) => return Err(err.into()),
        // The project was small enough to finish first; report zero.
        Ok(_) => return Ok(Duration::ZERO),
    }
    Ok(returned_at.saturating_duration_since(cancelled_at))
}

fn environment() -> Environment {
    let cpuinfo = std::fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
    let cpu = cpuinfo
        .lines()
        .find_map(|l| {
            l.strip_prefix("model name")
                .and_then(|r| r.split(':').nth(1))
        })
        .map_or_else(|| "unknown".to_owned(), |s| s.trim().to_owned());
    let memory_gib = std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|m| kib_field(&m, "MemTotal:"))
        .map(|kib| (kib / 1024.0 / 1024.0 * 10.0).round() / 10.0);
    Environment {
        os: std::env::consts::OS,
        arch: std::env::consts::ARCH,
        cpu,
        threads: thread::available_parallelism().map_or(1, usize::from),
        memory_gib,
        profile: if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        },
        storage: "temporary directory (see docs/benchmarks.md for the device)",
    }
}

fn kib_field(text: &str, name: &str) -> Option<f64> {
    text.lines()
        .find_map(|l| l.strip_prefix(name))
        .and_then(|r| r.split_whitespace().next())
        .and_then(|v| v.parse().ok())
}

/// Peak resident set size, where the platform reports it.
fn peak_rss_mib() -> Option<f64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    kib_field(&status, "VmHWM:").map(|kib| (kib / 1024.0 * 10.0).round() / 10.0)
}

fn print_markdown(r: &Report) {
    let e = &r.environment;
    let w = &r.workload;
    let x = &r.results;
    let languages: Vec<String> = w
        .languages
        .iter()
        .map(|(l, n)| format!("{l} {n}"))
        .collect();
    println!("## Environment\n");
    println!("| Item | Value |\n|---|---|");
    println!("| OS / arch | {} / {} |", e.os, e.arch);
    println!("| CPU | {} ({} threads) |", e.cpu, e.threads);
    if let Some(gib) = e.memory_gib {
        println!("| RAM | {gib} GiB |");
    }
    println!("| Build | {} |", e.profile);
    println!("\n## Workload\n");
    println!("| Item | Value |\n|---|---|");
    println!("| Generator seed | {} |", w.seed);
    println!("| Files | {} ({}) |", w.files, languages.join(", "));
    println!("| Lines | {} |", w.lines);
    println!("| Analysis level | {} |", w.analysis_level);
    println!(
        "| Entities / relationships | {} / {} |",
        x.entities, x.relationships
    );
    println!("\n## Results\n");
    println!("| Measurement | Value |\n|---|---|");
    println!("| Cold index (empty cache) | {} ms |", x.cold_index_ms);
    println!("| Warm no-op update | {} ms |", x.noop_update_ms);
    let u = &x.single_file_update;
    println!(
        "| Single-file update p50 / p95 / max | {} / {} / {} ms |",
        u.p50_ms, u.p95_ms, u.max_ms
    );
    let t = &x.single_file_update_stages_ms;
    println!(
        "| Single-file update stages (mean): scan / parse / resolve / write | {} / {} / {} / {} ms |",
        t.scanning, t.parsing, t.resolving, t.writing
    );
    let s = &x.search;
    println!(
        "| Search p50 / p95 / max | {} / {} / {} ms |",
        s.p50_ms, s.p95_ms, s.max_ms
    );
    println!(
        "| Index size initial / after updates | {} / {} KiB |",
        x.index_bytes_initial / 1024,
        x.index_bytes_after_updates / 1024
    );
    println!(
        "| Growth per snapshot | {} KiB |",
        x.growth_bytes_per_snapshot / 1024
    );
    println!(
        "| Reconstruct first snapshot | {} ms |",
        x.reconstruct_first_snapshot_ms
    );
    println!("| Cancellation latency | {} ms |", x.cancel_latency_ms);
    if let Some(mib) = x.peak_rss_mib {
        println!("| Peak RSS | {mib} MiB |");
    }
}
