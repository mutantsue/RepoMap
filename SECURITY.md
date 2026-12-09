# Security Policy

RepoMap reads source code that is often private and commercially sensitive.
Security and privacy are product requirements, not afterthoughts.

## Supported versions

Security fixes are released for the latest minor version of the current
major version.

| Version | Supported |
|---|---|
| latest `1.x` release | yes |
| older `1.x` minor releases | no; upgrade to the latest `1.x` |
| `0.x` development builds | no |
| `main` branch | best effort |

Release archives are built by `.github/workflows/release.yml` from the
tagged commit and published with SHA-256 checksums; verify them before
running the binaries (see [docs/platforms.md](docs/platforms.md#installing-a-release)).

## Reporting a vulnerability

**Do not open a public issue for security problems.**

Report vulnerabilities privately through GitHub's
[private vulnerability reporting](https://github.com/mutantsue/RepoMap/security/advisories/new).

Please include:

- the RepoMap version (`repomap --version`) and operating system,
- a description of the issue and its impact,
- steps or a minimal repository that reproduces it,
- whether the issue is already public.

What to expect:

| Step | Target |
|---|---|
| Acknowledgement | within 3 business days |
| Initial assessment | within 10 business days |
| Fix or mitigation plan | depends on severity; critical issues are prioritized |
| Public disclosure | coordinated with the reporter after a fix is released |

Reporters are credited in the advisory unless they prefer otherwise.

## Security model

### What RepoMap guarantees by design

| Area | Guarantee |
|---|---|
| Source access | Project files are opened read-only. RepoMap never writes, moves, or deletes source files. |
| Code execution | RepoMap never runs repository code, build scripts, package managers, Git hooks, or macros. The only program it starts is the external editor, and only when the user asks (`repomap open`, **Open in editor**): the configured command (or `VISUAL`/`EDITOR`, or the system opener) is run directly with an argument list, never through a shell, and only for files inside the project (absolute paths, `..`, and links that leave the project are refused). |
| Network | No network access by default. Networking crates are banned in the dependency policy ([`deny.toml`](deny.toml)), and Git support is built without transport features. |
| Desktop app | The desktop app uses the same engine and read-only guarantees as the CLI. The only inter-process communication is the system file dialog (on Linux, the XDG desktop portal over the local session D-Bus); no network is involved. Preferences (theme, scale, external editor command, recent project paths) are stored in `desktop.json` in the configuration directory. |
| Telemetry | None. There is no opt-out because there is nothing to opt out of. |
| Symlinks | Symlinks are not followed by default. When enabled, links that resolve outside the project root are rejected, and link cycles are detected. |
| Secrets | Common secret files (`.env*`, `*.pem`, `*.key`, and similar) are excluded from scanning by default. |
| Logs | Logs contain paths, counts, and error kinds. They never contain source text or credentials. |
| Project directory | RepoMap writes nothing into the project unless you explicitly create a `repomap.toml`. |
| AI context | Context bundles are generated locally, can be previewed (`--preview`) before any code is shown, and never transmitted. Every included text passes a secret scanner (private keys, cloud and VCS tokens, JWTs, URL credentials, assigned passwords and keys); matches are replaced with `[REDACTED:<kind>]` and listed. Source is only read from disk when it still matches the analyzed snapshot. |

### Data RepoMap stores

The index database lives in the per-user application data directory
(see the README). It contains file paths, symbol names, source ranges,
fingerprints, relationships, search tokens, and history metadata. Treat it with
the same care as the source code itself.

- Past source text that is not available from Git objects is **not** stored
  unless you opt in (`history.retain_source = true`).
- `repomap cache clear` deletes the index files. It cannot guarantee physical
  erasure on SSDs or copy-on-write file systems. Use full-disk encryption if
  this matters to you.
- Do not commit index databases or analysis results of private code to public
  repositories.

### Out of scope

- Vulnerabilities that require an attacker who can already modify your user
  account's files or the RepoMap binary.
- Resource exhaustion caused by deliberately pathological repositories, unless
  it bypasses the documented limits (file size, depth, node, path, and time
  budgets). Reports of limit bypasses are in scope.
- Findings in third-party dependencies that do not affect RepoMap; please
  report those upstream.

## Hardening practices

- `cargo-deny` checks advisories, licenses, banned crates, and sources in CI.
- Dependency updates are proposed weekly by Dependabot and reviewed manually.
- Release artifacts are published with SHA-256 checksums. Code signing for
  Windows and macOS will be added when certificates are available; until then
  this is stated in the release notes.
- Security tests (AT-15) run the analyzer with the network disabled and verify
  that sources are unchanged, links cannot escape the project, and secrets are
  excluded.
