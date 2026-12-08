//! Criterion micro-benchmarks for the core engine operations on a small
//! synthetic project. `repomap-bench` covers large projects end to end;
//! these catch regressions in the hot paths between releases.
//!
//! Run with `cargo bench -p repomap-bench`.
#![allow(clippy::unwrap_used, clippy::expect_used, missing_docs)]

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use repomap_bench::{Spec, Synthetic};
use repomap_core::{AppDirs, CancellationToken, Config};
use repomap_engine::{Engine, SearchRequest};

const FILES: usize = 200;

fn quiet(_: repomap_engine::Progress) {}

fn engine(dir: &std::path::Path) -> Engine {
    Engine::with_dirs(AppDirs::new(dir.join("data"), dir.join("config")))
}

fn benches(c: &mut Criterion) {
    let work = tempfile::tempdir().unwrap();
    let mut project = Synthetic::generate(
        work.path().join("project"),
        &Spec {
            files: FILES,
            seed: 1,
        },
    )
    .unwrap();
    let root = project.root().canonicalize().unwrap();
    let config = Config::default();
    let never = CancellationToken::new();

    let mut group = c.benchmark_group("engine");
    group.sample_size(10);
    group.bench_function("cold_index_200_files", |b| {
        b.iter_batched(
            || tempfile::tempdir().unwrap(),
            |data| {
                engine(data.path())
                    .index(&root, &config, &never, &quiet)
                    .unwrap()
            },
            BatchSize::PerIteration,
        );
    });

    let warm = engine(work.path());
    warm.index(&root, &config, &never, &quiet).unwrap();
    group.bench_function("single_file_update", |b| {
        b.iter_batched(
            || {
                project.edit_body().unwrap();
            },
            |()| warm.update(&root, &config, &never, &quiet).unwrap(),
            BatchSize::PerIteration,
        );
    });
    group.finish();

    let terms = project.search_terms(64);
    let mut next = 0;
    c.bench_function("search", |b| {
        b.iter(|| {
            let request = SearchRequest {
                text: terms[next % terms.len()].clone(),
                kinds: Vec::new(),
                limit: 20,
                offset: 0,
            };
            next += 1;
            warm.search(&root, &request).unwrap()
        });
    });
}

criterion_group!(engine_benches, benches);
criterion_main!(engine_benches);
