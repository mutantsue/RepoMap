# Contributing to RepoMap

Thank you for your interest in RepoMap. This guide explains how to set up a
development environment and what we expect from changes.

By participating you agree to follow the [Code of Conduct](CODE_OF_CONDUCT.md).
Security issues must be reported privately as described in
[SECURITY.md](SECURITY.md).

## Development setup

1. Install Rust with [rustup](https://rustup.rs). The toolchain version is pinned
   in `rust-toolchain.toml` and installed automatically.
2. Install a C compiler (`build-essential` on Debian/Ubuntu, Xcode Command Line
   Tools on macOS, MSVC Build Tools on Windows).
3. Build and test:

```bash
cargo build --workspace
```

```bash
cargo test --workspace
```

Optional tools used in CI:

```bash
cargo install cargo-deny --locked
```

## Repository layout

```text
crates/
  repomap-core/      domain model, configuration, scanner, platform paths
  repomap-storage/   SQLite temporal index, migrations, search
  repomap-analysis/  parsers, resolvers, graph, flow, impact, cycles
  repomap-history/   snapshots, Git integration, lineage, diff
  repomap-engine/    application services shared by CLI and desktop
  repomap-cli/       the `repomap` binary
  repomap-desktop/   the `repomap-desktop` binary (egui)
  repomap-bench/     synthetic repositories, benchmarks, stress test (not shipped)
docs/                architecture, data model, CLI contract, roadmap, ADRs
tests/fixtures/      synthetic repositories used by integration tests
tests/golden/        normalized results every platform must reproduce (AT-13)
```

See [docs/architecture.md](docs/architecture.md) for responsibilities and
dependency rules between crates.

## Workflow

1. Open or pick an issue. For larger changes, discuss the design first; changes
   to architecture or the data model need an ADR in `docs/adr/`.
2. Create a branch from `main` named `<type>/<short-topic>`, for example
   `feat/python-resolver` or `fix/symlink-cycle`.
3. Keep commits focused and buildable. Every commit on `main` must pass CI.
4. Open a pull request using the template and link the issue.

### Commit messages

We use [Conventional Commits](https://www.conventionalcommits.org):

```text
<type>(<scope>): <summary in imperative mood>

<body: what and why, wrapped at 72 columns>

Refs: #123
```

Types: `feat`, `fix`, `perf`, `refactor`, `test`, `docs`, `build`, `ci`,
`chore`. Scopes are crate names without the `repomap-` prefix (`core`,
`storage`, `analysis`, `history`, `engine`, `cli`, `desktop`) or `repo`,
`deps`, `release`.

Breaking changes add `!` after the scope and a `BREAKING CHANGE:` footer.

## Quality bar

Before requesting review, run:

```bash
cargo fmt --all
```

```bash
cargo clippy --workspace --all-targets -- -D warnings
```

```bash
cargo test --workspace
```

Expectations:

- **Tests.** New behavior comes with tests. Analysis changes add or update
  fixtures in `tests/fixtures/` and golden outputs. Incremental-analysis
  changes must keep the "incremental equals full analysis" property tests
  green.
- **Golden results.** `crates/repomap-cli/tests/golden.rs` compares the
  normalized results for `tests/fixtures/basic` with
  `tests/golden/basic.txt` on every platform. After an intended change,
  regenerate it with `REPOMAP_BLESS=1 cargo test -p repomap-cli --test
  golden` and review the diff like code.
- **Stress and recovery.** The randomized stress test
  (`crates/repomap-bench/tests/stress.rs`) takes `REPOMAP_STRESS_SEED` and
  `REPOMAP_STRESS_EDITS` to replay a failure or run longer. The recovery test
  kills `repomap index` mid-run and must always find the previous snapshot
  intact.
- **Performance.** Changes to hot paths are measured with `cargo bench -p
  repomap-bench` or `cargo run --release -p repomap-bench`, following
  [docs/benchmarks.md](docs/benchmarks.md).
- **Screenshots.** The images in `docs/images/` are regenerated with
  `repomap-desktop --screenshots docs/images <repository root>
  Engine::index` (under `xvfb-run` on a headless Linux machine) and are
  committed only when the interface changes visibly.
- **No panics on user input.** Malformed source, non-UTF-8 paths, permission
  errors, and broken symlinks are diagnostics, not crashes.
- **Honest output.** Results that are inferred, unresolved, or truncated must be
  labelled as such. Never present a candidate as a certainty.
- **Bounded work.** Traversals and queries take explicit depth, node, path, and
  time limits.
- **Privacy.** Do not log source text or secrets. Do not add network access,
  telemetry, or crates that perform I/O over the network.
- **Paths.** Use `Path`/`PathBuf`; never identify files by lossily converted
  strings.
- **Documentation.** Public items have doc comments. User-visible changes are
  recorded under `Unreleased` in [CHANGELOG.md](CHANGELOG.md).

## Dependencies

New dependencies need a short justification in the pull request. They must
pass `cargo deny check` (licenses, advisories, bans). Prefer crates that are
maintained, widely used, and do not pull in networking or async runtimes.

## Releases

Maintainers tag releases as `vX.Y.Z`. The release workflow runs the full
quality gate, builds platform archives, publishes SHA-256 checksums, and
creates a GitHub Release. Release notes distinguish "builds in CI" from
"verified on real hardware".

## License

By contributing, you agree that your contributions are licensed under the
[MIT License](LICENSE).
