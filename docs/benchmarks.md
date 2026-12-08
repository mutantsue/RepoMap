# Benchmarks

This page covers the performance and robustness measurements behind
acceptance tests AT-13 to AT-15 and the performance criteria in
[requirements.md](requirements.md#performance-targets-to-be-validated-not-measured):
what is measured, how to reproduce it, and the latest published results.
Only synthetic projects are used; no private code is measured or published.

## Reproducing

```bash
cargo run --release -p repomap-bench -- --files 10000
```

```bash
cargo bench -p repomap-bench
```

`repomap-bench` prints Markdown tables (or JSON with `--json`). Options:
`--files N` (default 2,000), `--seed N` (default 1), `--updates N`
single-file updates to time (default 20), and `--queries N` searches to time
(default 200). The *Benchmarks* CI job runs the 10,000-file configuration on
every release tag and on manual dispatch, and appends the tables to the job
summary.

## Workload

`repomap_bench::Synthetic` writes a deterministic polyglot project: the same
seed always produces the same bytes on every platform. Files are spread
evenly across four languages, each in its native layout:

| Language | Layout | Cross-file references |
|---|---|---|
| Python | packages `py/pkgN/` with `__init__.py` | `from pkgN.mI import f` |
| TypeScript | `web/src/gN/mI.ts` | relative `import { f } from "../gN/mI"` |
| Rust | one crate, `rs/src/mI.rs` listed in `lib.rs` | `use crate::mI::f` |
| Go | one module, packages `go/internal/pN/` | package imports and qualified calls |

Every file has 4–8 functions with a loop and a branch (so metrics have work
to do), a class or struct with two methods (one calling the other through
`self`/`this`), and calls into one to three earlier files of the same
language. A file averages about 90 lines.

Edits used by the update measurements and the stress test are equally
deterministic: body edits, added and removed calls, renames that leave
callers stale, new files, and deleted files whose importers are left stale.
Each write advances the file's modification time by one second, so change
detection never depends on the file system's timestamp resolution.

## Measurements

| Measurement | Definition |
|---|---|
| Cold index | `index` into an empty data directory: scan, parse, resolve, metrics, and the snapshot write. The generator has just written the files, so the OS page cache is warm; the RepoMap cache is empty. |
| Warm no-op update | `update` right after the cold index, with nothing changed. |
| Single-file update | One function body edited in one file, then `update`; repeated `--updates` times; p50, p95, and max. |
| Update stages | Mean time per pipeline stage during those updates (scan, parse, resolve, write), taken from the engine's progress callbacks. Resolve includes lineage mapping; write includes the snapshot transaction, parse-cache writes, and retention. |
| Search | Name searches (exact function names, class names, and name prefixes), 20 results per page; `--queries` samples; p50, p95, and max. |
| Index size | On-disk size of the project's index directory, including the SQLite write-ahead log. |
| Growth per snapshot | Index size after the updates minus the size after the cold index, divided by the snapshots published in between. |
| Reconstruct first snapshot | Loading every entity and relationship of the *first* snapshot after all the later ones were published. |
| Cancellation latency | Time from cancelling a cold index (once parsing has reported progress) until the call returns. |
| Peak RSS | Peak resident set size of the whole benchmark process (generator included); reported on Linux. |

Every report states the OS, architecture, CPU, thread count, RAM, build
profile, workload, and analysis level. Results from different machines are
not comparable.

### Criterion micro-benchmarks

`cargo bench -p repomap-bench` times a cold index of a 200-file synthetic
project, a single-file update, and a name search with Criterion's
statistics, to catch regressions in hot paths between releases.

## Robustness suites

These run in CI on every push, alongside the measurements above.

| Suite | Where | What it shows |
|---|---|---|
| Incremental equals full (randomized) | `crates/repomap-bench/tests/stress.rs` | After each of 30 random edits to a 48-file polyglot project, `update` produces exactly the graph a full `index` produces, and re-parses no file it did not need to. `REPOMAP_STRESS_SEED` and `REPOMAP_STRESS_EDITS` replay or lengthen a run. Before publication, six seeds with 80 edits each (480 edits) were run with no divergence. |
| Incremental equals full (targeted) | `crates/repomap-engine/tests/incremental.rs` | Seeded edit sequences per language, including manifest changes that escalate to full re-resolution. |
| Kill during write | `crates/repomap-cli/tests/recovery.rs` | `repomap index` on a 1,200-file project is killed (SIGKILL / `TerminateProcess`) after 0 ms to 2 s. After every kill, earlier snapshots are intact, the current snapshot is complete and searchable, and `update` succeeds. |
| Security (AT-15) | `crates/repomap-cli/tests/security.rs` | 21 commands leave every source file's bytes and modification time unchanged and write nothing into the project; secret files are neither indexed nor searchable; secrets in source are redacted from context bundles; followed symbolic links cannot pull outside files into the index. |
| Network blocked (AT-15) | *Security suite (network blocked)* CI job | The CLI suites above, run inside a Linux network namespace with no interfaces after checking that the network is unreachable. |
| Same results everywhere (AT-13) | `crates/repomap-cli/tests/golden.rs` | Normalized index counts, graphs at three levels, function metrics, and search results for `tests/fixtures/basic` equal `tests/golden/basic.txt` byte for byte on Linux, macOS, and Windows. |
| GUI smoke test (AT-13) | CI *Test* job | `repomap-desktop --smoke-test` opens a window, indexes the fixture, and renders it on Linux (Xvfb) and macOS. See [platforms.md](platforms.md#verifying-the-desktop-app). |

## Results

Measured on 2026-12-08 with `cargo run --release -p repomap-bench -- --files
10000` (seed 1, 20 updates, 200 searches) at the commit that added this page.
The machine was otherwise idle.

### Environment

| Item | Value |
|---|---|
| OS / arch | linux / x86_64 |
| CPU | Intel(R) Xeon(R) Processor @ 2.10GHz (4 threads) |
| RAM | 15.7 GiB |
| Build | release |
| Storage | ext4 on a virtual block device (cloud VM) |

### Workload

| Item | Value |
|---|---|
| Generator seed | 1 |
| Files | 10000 (go 2500, python 2500, rust 2500, typescript 2500) |
| Lines | 910627 |
| Analysis level | L3 (module-level resolution) |
| Entities / relationships | 103031 / 257790 |

### Measurements

| Measurement | Value |
|---|---|
| Cold index (empty cache) | 15398.754 ms |
| Warm no-op update | 14098.269 ms |
| Single-file update p50 / p95 / max | 15144.882 / 16159.682 / 16498.51 ms |
| Single-file update stages (mean): scan / parse / resolve / write | 582.4 / 184.7 / 5198.5 / 9419.9 ms |
| Search p50 / p95 / max | 1.294 / 5.624 / 5.972 ms |
| Index size initial / after updates | 201212 / 395756 KiB |
| Growth per snapshot | 9264 KiB |
| Reconstruct first snapshot | 1961.351 ms |
| Cancellation latency | 5.086 ms |
| Peak RSS | 759.6 MiB |

### Against the targets

| Criterion | Target | Measured (10,000 files) | Status |
|---|---|---|---|
| Search | p95 ≤ 200 ms | 5.6 ms | met |
| Cancellation | reacts within 1 s | 5 ms | met |
| Single-file update | ≤ 1 s for typical changes | p50 15.1 s | **not met** |
| History | growth, past-query cost, reconstruction measured | 9.0 MiB per snapshot; first snapshot rebuilt in 2.0 s | measured |
| Accuracy | incremental ≡ full | no divergence in 480 random edits | met |
| Scale | 100,000 files / 10M LOC / 1M symbols | not measured yet (10,000 files / 0.9M lines / 0.1M symbols here) | open |
| UI | 60 FPS for typical navigation | not measured automatically | open |

### Known limitation: update cost grows with the project

Parsing is incremental (185 ms, almost all of it hashing and cache lookups),
but the resolve and write stages still do work proportional to the whole
project on every update:

- **Resolve (5.2 s):** the resolver indexes every parsed file, the parent
  snapshot's edges are reloaded to carry over unaffected ones, and lineage
  is mapped across all entities rather than only those in changed files.
- **Write (9.4 s):** the current snapshot is always stored as a full
  checkpoint (see [data-model.md](data-model.md)), so each update rewrites
  the membership of every entity and relationship. This is also why each
  snapshot adds about 9 MiB.

Making both stages proportional to the change, by limiting lineage to
changed files and keeping the current snapshot as a delta on top of the
last checkpoint, is the main performance work planned after 1.0. Until
then, `repomap watch` and the desktop app's watch mode batch changes, so an
editing session triggers one update per quiet period rather than one per
save.
