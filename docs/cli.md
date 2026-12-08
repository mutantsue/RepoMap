# CLI Contract

The `repomap` binary is the scripting and CI interface to RepoMap. This
document is the design contract; each command is confirmed by contract tests
(`crates/repomap-cli/tests/`) when it is implemented. Commands not yet
implemented are listed in the [roadmap](roadmap.md).

## Commands

| Command | Purpose | Milestone |
|---|---|---|
| `repomap scan <path>` | Scan files and report what would be analyzed (no index written). | v0.1 |
| `repomap info <path>` | Show project, index, and snapshot status. | v0.1 |
| `repomap doctor` | Check environment, data directories, and build capabilities. | v0.1 |
| `repomap cache clear <path>` | Delete index data for a project. Never touches sources. | v0.1 |
| `repomap index <path>` | Full analysis; publishes a snapshot. | v0.2 |
| `repomap graph <path> [--depth N] [--level symbol\|file\|module\|package]` | Print a bounded dependency graph. | v0.2 |
| `repomap snapshot list <path>` | List snapshots (DAG, kind, status, pinned). | v0.2 |
| `repomap snapshot pin\|unpin <path> <id>` | Protect a snapshot from retention. | v0.3 (available) |
| `repomap snapshot gc <path> [--dry-run]` | Apply the retention policy now. | v0.3 (available) |
| `repomap update <path>` | Incremental analysis of changes since the last snapshot. | v0.3 (available) |
| `repomap diff <path> --from <rev> --to <rev>` | File, symbol, and edge diff between snapshots. | v0.3 (available) |
| `repomap history <path> --symbol <name\|id>` | Lineage, past names/locations, and commits for a symbol. | v0.3 (available) |
| `repomap impact <path> --file <path> \| --symbol <name>` | Direct and indirect impact with evidence paths and related tests. | v0.4 (available) |
| `repomap cycles <path> [--level ...]` | Dependency cycles (SCC groups). | v0.4 (available) |
| `repomap flow <path> --symbol <s> --direction callees\|callers [--depth N]` | Static flow from or to a symbol. | v0.4 (available) |
| `repomap flow <path> --from-symbol <a> --to-symbol <b> [--top-k K]` | Bounded path search between symbols. | v0.4 (available) |
| `repomap flow-diff <path> --from <rev> --to <rev> --symbol <s>` | Compare flows between snapshots. | v0.4 (available) |
| `repomap search <path> --query <q> [--kind ...] [--code]` | Search files, paths, symbols, and code. | v0.4 (available) |
| `repomap context <path> --symbol <s> [--include-history] [--include-flow] [--budget N]` | Build an AI context bundle. | v0.4 (available) |
| `repomap watch <path> [--no-initial-update]` | Watch for changes and update incrementally. | v0.6 (available) |
| `repomap metrics <path> [--rev <rev>] [--compare <rev>] [--scope <dir>]` | Code health metrics, change frequency, and hotspots. | v0.6 (available) |
| `repomap export <path> --to markdown\|json\|mermaid\|csv\|dot\|graphml [--what graph\|functions\|files]` | Export graphs and metric tables as documents. | v0.6 (available) |
| `repomap open <path> --file <path> [--line N] \| --symbol <s>` | Open a file or symbol in the external editor at its line. | v0.6 (available) |

### `index`

Scans, parses (in parallel on `analysis.threads` workers), resolves, and
publishes a snapshot. Inside a Git work tree the snapshot is a `git_commit`
snapshot when the project's files match `HEAD`, and a `worktree` snapshot
recording staged, unstaged, untracked, and deleted paths when they do not;
without Git it is `local`. Its parents form a DAG: the snapshot of the same
commit if one exists, otherwise the snapshots of the parent commits (both
parents of a merge), the analyzed `HEAD` for a work tree, or the previous
current snapshot. Unchanged entities and edges reuse their stored versions,
so re-indexing an unchanged project adds nothing. The report lists the
snapshot kind and commit, files, entity and edge changes
(`+added -removed =unchanged`), resolution totals, and lineage against the
first parent (modified, renamed, moved, split, merged, ambiguous). Between
two commits, Git's rename detection is used as lineage evidence. Renamed and
moved entities keep their ids when the match is confident. Progress goes to
stderr only when it is a terminal. Ctrl+C (or `--timeout`) discards the run;
the previous snapshot stays current.

`--rev <REV>` analyzes a past commit from Git objects without touching the
working tree. Committed files go through the same exclusion, secret, size,
and binary rules (ignore files do not apply to committed content). The
snapshot is marked as analyzed on demand: it never becomes the current
snapshot or replaces the search index. Entity identities carry over from
the analyzed parent commits, or else from the current snapshot.

### `update`

Publishes a new snapshot from what changed since the current one. Files whose
size and modification time match the previous snapshot (and were not
modified within two seconds of it) reuse their cached extraction; other files
are re-read and only re-parsed when their content hash differs. A changed
file whose surface (declaration names, kinds, export flags, imports) is
unchanged is re-resolved alone; otherwise every file whose recorded
resolution dependencies mention it, or a name it added or removed, is
re-resolved too. Edges of all other files carry over. Added or deleted files,
configuration, manifest, or lockfile changes, and new analysis rules
re-resolve every file without re-parsing unchanged ones. The result always
equals a full `index`. Without a previous snapshot, `update` behaves like
`index`.

### `graph`

Lifts symbol-level relationships of the current snapshot to the chosen level:

| `--level` | Node | Example id |
|---|---|---|
| `symbol` | one declaration, plus one node per file for imports | `src/auth.rs#AuthService::login` |
| `file` (default) | one file | `src/auth.rs` |
| `module` | one directory (`.` is the root) | `crates/core/src` |
| `package` | one top-level directory | `crates` |

Edges carry a count per relationship kind and how many are only candidates.
Containment and edges within one node are omitted. Unresolved and external
references are counted, not drawn; `--external` adds imported external
packages as nodes. `--focus <node>` (an id or path prefix) keeps the nodes
within `--depth` hops (default `graph.default_depth`). Beyond `--max-nodes`
(default `graph.max_visible_nodes`) the best-connected nodes are kept, the
result is marked `truncated`, and the exit code is 3.

### `snapshot list`

Lists complete snapshots, newest first, with kind, status, parents, and flags
(`P` pinned, `C` has a checkpoint, `D` analyzed on demand from Git objects).
`--all` includes staging, failed, and cancelled snapshots.

### `snapshot pin`, `snapshot unpin`

`snapshot pin <path> snap:<id>` protects a snapshot from retention and gives
it a checkpoint, so it stays cheap to reconstruct. `snapshot unpin` asks for
confirmation; without a terminal it needs `--yes`.

### `snapshot gc`

Retention also runs after every `index` and `update`; `snapshot gc` applies
it on demand. A snapshot is kept when it was created within
`history.retention_days`, is among the newest `history.max_local_snapshots`,
is pinned, or is current. If the database still exceeds
`storage.max_cache_size_mb`, the oldest remaining unprotected snapshots go
too. With `history.enabled = false`, only the current and pinned snapshots
are kept. Removing a snapshot re-links its children to its parents (or
gives them a checkpoint), so every remaining snapshot stays reconstructible.
`--dry-run` performs the same work in a transaction that is rolled back and
reports exactly what would happen. After removals the database is compacted.

### `diff`

`repomap diff <path> [--from <rev>] [--to <rev>] [--parents]` compares two
snapshots. `--to` defaults to `WORKTREE` (which runs an incremental update
first); `--from` defaults to `HEAD` in a Git repository, otherwise to the
target's first parent. With `--parents`, the target is compared with each of
its parents, one diff per parent (useful for merge commits).

The report lists:

- files added, removed, modified, renamed, or moved, with changed line
  ranges when both versions of the source are available (from Git objects or
  from disk when the content hash still matches); otherwise the file is
  marked `source not available` and only structural changes are reported,
- symbols with `signature_changed` / `body_changed` flags, previous names and
  locations for renames and moves, and the changed lines inside each symbol,
- relationships (imports, calls, inheritance, ...) that appeared or
  disappeared, identified by kind, source, and target.

Identity follows lineage: a renamed or moved symbol is reported once as
`renamed`/`moved`, not as a removal plus an addition.

### `history`

`repomap history <path> --symbol <name|id:N>` follows a symbol through the
snapshot DAG along first parents. It reports every name and path the symbol
has had, one entry per snapshot where it was added, changed, renamed, moved,
or removed (with the commit and summary when the snapshot came from Git), and
related lineage events such as splits and merges.

### `impact`

`repomap impact <path> --file <path> | --symbol <name|id:N> [--depth N]
[--max-nodes N] [--kind calls,imports,...] [--no-previous]` lists what
depends on the target in the current snapshot. A file or class counts as
changed together with everything it contains. Dependents are found by
following relationships backwards (calls, references, imports, exports,
inheritance, implementation; `--kind` narrows this), breadth first, up to
`--depth` edges (default 4) and `--max-nodes` entities (default 5000).

- **Direct** entries depend on the target itself, **indirect** ones through
  other entities. Each comes with an evidence path (every hop with its
  relationship, location, and confidence), the weakest confidence along the
  path, and whether a candidate (name-based, ambiguous) resolution was used.
- **Files** aggregates the entries per file.
- **Related tests** are test symbols that depend on the target, plus test
  files named after the target's module (`test_service.py`,
  `service.spec.ts`, `tests/service.rs`) that have no dependency path.
- Imports point at modules, so they appear in file impact, not symbol impact.
- Relationships that existed in the parent snapshot but broke in the current
  one (for example, the target was deleted and its callers are now
  unresolved) are included and marked; `--no-previous` turns this off. A
  deleted target is looked up in the parent snapshot.
- The number of unresolved and external references in affected code is
  reported, since they can hide further impact.

When a limit stops the traversal the result says why and the command exits
with code 3.

### `flow`

`repomap flow <path> --symbol <s> [--direction callees|callers]` traces the
static call flow from a symbol (callees, the default) or to it (callers),
breadth first, up to `--depth` relationships (default 6) and `--max-nodes`
entities (default 2000). `--kind` follows other relationships instead of
calls. Every entity is expanded once, so recursion and cycles terminate; a
relationship back into an entity already shown is printed and marked
`cycle` (it leads to an ancestor) or `shown elsewhere`. The text form is an
indented tree; the JSON form lists `nodes` (with depth), `edges` (oriented
caller to callee), `open_ends`, and the `frontier` of entities left
unexpanded by a limit.

Uncertainty is always labelled, never hidden:

- a **candidate** relationship (`candidate, 1 of N`) points at the best of
  N plausible targets: typical for method calls on receivers of unknown type
  (dynamic dispatch) and for ambiguous names,
- **open ends** are calls that could not be resolved inside the project
  (`unresolved`) or leave it (`external`),
- non-exact confidence is shown per relationship.

`repomap flow <path> --from-symbol <a> --to-symbol <b> [--top-k K]` searches
for up to K (default 5) simple call paths from `a` to `b`, shortest first and
stronger confidence first among paths of equal length. Each path reports its
weakest confidence and whether it relies on candidate resolutions. The
search only expands entities that can still reach `b` within the remaining
depth.

A limit that stops a trace or search is reported and exits with code 3.

### `flow-diff`

`repomap flow-diff <path> --symbol <s> [--from <rev>] [--to <rev>]
[--direction callees|callers]` traces the symbol's flow in both revisions
(defaults as for `diff`) and reports entities that became reachable or
unreachable, relationships added or removed, relationships whose resolution
or confidence changed, and open ends that appeared or disappeared. When the
flow changed, it also lists the symbol's callers in the target revision (up
to two levels), who may observe the difference.

### `search`

`repomap search <path> --query <text> [--kind file,function,...] [--limit N]
[--offset N]` searches the current snapshot's files and symbols by name,
qualified name, path, and identifier words (`service` finds `AuthService`,
`load graph` finds `load_graph`). Every word must match as a prefix; FTS5
operators in the query are treated as plain text. Exact name matches rank
first, then relevance with names weighted above qualified names and paths.
Each result has its kind, qualified name, path, and declaration line. Pages
are selected with `--limit` (default 20) and `--offset`; the total number of
matches is always reported.

If the search index does not describe the current snapshot (after a crash or
an upgrade), it is rebuilt first. When another process holds the writer
lock, the old results are returned with a `search-index-stale` warning and
the result is marked truncated.

`--code` searches the text of the files the current snapshot analyzed
instead, line by line, case-insensitively unless the query contains capital
letters. Files that changed on disk since the snapshot are skipped and
reported, so matches always describe the snapshot; `--limit` bounds the
number of matching lines.

### `context`

`repomap context <path> --symbol <s> | --file <path> [--budget N]
[--include-flow] [--include-history] [--no-tests] [--depth N] [--preview]
[--style markdown|text|mermaid]` assembles a bundle for pasting into any AI
tool. Candidates are collected and ranked by relevance:

| Section | Relevance |
|---|---|
| Overview | always included |
| Target source | highest; shortened rather than dropped if it alone exceeds the budget |
| Call flow summary (`--include-flow`) | high |
| Declaration containing the target (for methods) | high |
| Callees, callers | by distance (`--depth`, default 2) and confidence; candidate resolutions rank lower |
| History (`--include-history`) | medium |
| Related tests (unless `--no-tests` or `context.include_tests = false`) | by distance; files named after the target's module rank lowest |

Sections are added in order of relevance while they fit the token budget
(default `context.max_tokens`); everything else is listed under **Omitted**
with the reason (`budget`, `source-unavailable`, or `changed-since-snapshot`)
and its estimated size. Tokens are estimated as one per four characters.
Source text is read from disk only when its hash still matches the snapshot.
Every piece of text passes the secret scanner first; replaced values are
listed under **Redacted** and reported as a `secrets-redacted` warning.

`--preview` reports the same plan (sections, reasons, token estimates,
omissions, redactions) without any code. The text form is Markdown by
default; `--style text` drops the fences, and `--style mermaid` prints only
the local call-flow diagram. `--format json` returns the bundle with every
section and omission.

### `watch`

`repomap watch <path> [--no-initial-update]` brings the index up to date
(indexing the project if needed; skip with `--no-initial-update`), then
waits for file changes and runs an incremental update after each burst. It
runs until interrupted (`Ctrl+C`, or `--timeout`), which exits with code 0.

- **Filtering.** Changes under excluded paths (`scan.exclude`), files
  ignored by the root's `.gitignore`/`.repomapignore`, secret files, and Git
  internals other than `HEAD` and refs never trigger an update. Reads and
  access-time changes are ignored, so an update never triggers the next.
- **Debounce.** Events are coalesced until the tree has been quiet for
  `watch.debounce_ms` (default 400), or for at most `watch.max_wait_ms`
  (default 5000) after the first event of a burst.
- **Missed events.** The event paths only decide *whether* to update; each
  update rescans the tree against the previous snapshot. When the system
  reports dropped events (queue overflow), a rescan runs regardless.
- **Configuration.** Editing `repomap.toml` (or the `--config` file) reloads
  the configuration. An invalid file is reported on stderr and the previous
  configuration stays in use; a valid one applies from the next update,
  with the same safe invalidation as `update`.
- **Locking.** If another process holds the project's write lock, the
  update is retried after two seconds.

Each update publishes a snapshot, so retention (`history.*`) applies as
usual. Text output prints one line per event on stdout (problems go to
stderr). With `--format json`, every event is a complete envelope on its own
line (JSON Lines) with `data.event` set to `started`, `changed`, `updated`
(with the update's `report`), `config_reloaded`, `config_rejected`, or
`failed`.

### `metrics`

`repomap metrics <path> [--rev <rev>] [--compare <rev>] [--scope <dir>]
[--limit N] [--history N] [--include-candidates]` measures the current
snapshot (or `--rev`) and lists, `--limit` rows each (default 20): the most
complex functions, the largest functions, the files with the highest total
complexity, and hotspots.

- **Per function or method:** lines, cyclomatic complexity (`1 +` branch
  points: `if`/`else if`, loops, each extra `match`/`switch` arm, `catch`,
  conditional expressions, `&&`/`||`/`??`), deepest nesting of control
  structures (an `else if` chain is one level), fan-in (distinct callers) and
  fan-out (distinct callees in the project). Nested functions and classes are
  measured on their own; closures and lambdas count toward the function that
  contains them.
- **Flags:** `large` (more than `metrics.large_function_lines` lines,
  default 60), `complex` (complexity of at least `metrics.complex_function`,
  default 10), `deep` (nesting of at least `metrics.deep_nesting`, default
  4).
- **Per file:** lines, measured functions, total and highest complexity,
  fan-in and fan-out in files (resolved relationships only, unless
  `--include-candidates`).
- **Change frequency and hotspots:** with Git, the newest
  `metrics.history_commits` commits (default 500; `--history N` overrides,
  0 turns it off) reachable from the measured revision are read; each
  non-merge commit counts once for every project file it changed against its
  first parent. A hotspot scores `changes × total complexity`, so only files
  with measured functions have one. Renames are not followed: history before
  a move counts toward the old path.
- **Comparison:** `--compare <rev>` (a branch, tag, commit, or `snap:<id>`;
  analyzed from Git objects first when needed) reports the base's totals and
  the functions whose complexity changed, largest change first.

Metrics are stored with every symbol version, so any snapshot can be measured
without parsing again. Snapshots made by versions before 0.6 have no
complexity; their functions are counted as `unmeasured` and left out of
comparisons (run `update` to measure the current one).

### `export`

`repomap export <path> --to <format> [--what graph|functions|files]` writes a
document to stdout, or to a file with the global `--output <file>`. Formats:
`markdown`, `json`, `mermaid`, `csv`, `dot`, and `graphml`.

- **`--what graph`** (default) exports the same bounded graph as `graph`:
  `--level` (default `file`), `--focus`, `--depth`, `--max-nodes`,
  `--external`, and `--kind` work as they do there. Mermaid writes a
  `flowchart`; Markdown embeds that chart followed by node and relationship
  tables; CSV lists one relationship per row; DOT and GraphML keep node
  kinds, symbol counts, relationship kinds, and weights as attributes.
  Relationships made only of unresolved candidates are dashed (Mermaid
  `-.->`, DOT `style=dashed`) or carry `candidate=true`. When the node limit
  cut the graph, a warning is printed and the exit code is `2`.
- **`--what functions`** and **`--what files`** export the complete function
  and file tables of `metrics` (no row limit; `--scope` narrows to a
  directory) as `markdown`, `csv`, or `json`. CSV columns:
  - functions: `path,line,function,kind,lines,complexity,nesting,fan_in,fan_out,flags`
  - files: `path,language,lines,functions,complexity,max_complexity,fan_in,fan_out,changes,last_change,hotspot`

CSV uses CRLF line endings and RFC 4180 quoting. With `--format json` the
envelope's `data` holds the format, the subject, the snapshot, item and edge
counts, `truncated`, and the document in `content`. The desktop app also
exports the graph as SVG and PNG (**Project → Export…**, `Ctrl+Shift+E`).

### `open`

`repomap open <path> --file <path> [--line N]` or `repomap open <path>
--symbol <s>` starts the external editor at the file and line (a symbol opens
at its declaration). Files must be inside the project: absolute paths, `..`,
and symbolic links that leave the project are refused. The editor is chosen
from, in order: `--editor`, `editor.command` in the configuration, `VISUAL`,
`EDITOR`, and the system opener (`xdg-open`, `open`, or `explorer`), which
cannot jump to a line.

A command may use `{file}`, `{line}`, and `{column}` placeholders, for
example `editor.command = "myeditor --line {line} {file}"`. Without
placeholders, the line syntax of well-known editors is added automatically:
`code`/`codium`/`cursor` (`--goto file:line:column`), `subl`, `zed`, `hx`
(`file:line`), JetBrains IDEs (`--line N file`), `vim`, `nvim`, `nano`,
`emacs` (`+N file`), `mate`, `kate` (`-l N`), and Notepad++ (`-nN`). The
command is split like a shell would split words, but no shell runs it.
`--dry-run` prints the program and arguments without starting anything.

### `cycles`

`repomap cycles <path> [--level symbol|file|module|package] [--kind ...]
[--include-candidates]` projects the current snapshot onto files, modules
(directories), or packages (top-level directories) and reports strongly
connected groups, largest first. Each group lists its nodes, the edges
between them with their underlying relationship counts, a shortest example
cycle, and its lightest edges as a hint for where to break it. Candidate
resolutions are ignored unless `--include-candidates` is given, because
ambiguous name matches create cycles that do not exist.

### Revisions

`<rev>` accepts:

- `WORKTREE` — the current working state (staged + unstaged + untracked),
- `HEAD`, `HEAD~N`, branch names, tags, and commit OIDs (resolved via Git),
- `snap:<id>` — an explicit snapshot id.

The default comparison base is `HEAD`. If a revision has never been analyzed,
RepoMap analyzes it from Git objects on demand and says so.

### Symbol arguments

Symbols may be given by name, qualified name, or `id:<entity_id>`. When a name
matches several symbols (including in past snapshots), the command fails with
exit code 2 and lists candidates with ids and paths.

## Global options

| Option | Meaning |
|---|---|
| `--format text\|json` | Output format (default `text`; `export` and `context` add their own formats). |
| `--output <file>` | Write data to a file instead of stdout. |
| `--depth <N>` | Traversal depth limit. |
| `--threads <N>` | Worker threads (0 = automatic). |
| `--memory-limit <MB>` | Memory budget target for queues and caches. |
| `--timeout <secs>` | Time budget; results are marked truncated when exceeded. |
| `--config <file>` | Additional configuration file. |
| `--no-cache` | Ignore the existing index for this run. |
| `-q, --quiet` / `-v, --verbose` | Diagnostic verbosity on stderr. |

## Output

- **stdout** carries data only. **stderr** carries progress and diagnostics.
- Progress indicators are shown only when stderr is a terminal.
- Commands never prompt, except destructive operations (`cache clear`,
  unpinning) when stdin is a terminal and `--yes` was not given. In
  non-interactive use those operations fail with exit code 2 unless `--yes`
  is passed.

### JSON envelope

```json
{
  "schema_version": 1,
  "command": "impact",
  "repomap_version": "0.4.0",
  "snapshot": { "id": 42, "kind": "worktree", "git_commit": "a1b2c3..." },
  "data": { },
  "truncated": false,
  "diagnostics": [
    { "severity": "warning", "code": "unresolved-import", "path": "src/a.ts", "message": "..." }
  ]
}
```

`schema_version` is incremented on breaking changes to any command's `data`
shape. Additive fields do not bump it. Streaming commands (`watch`) write
one compact envelope per line instead of one pretty-printed document.

## Exit codes

| Code | Meaning |
|---|---|
| 0 | Success |
| 1 | Runtime error (I/O, database, Git) |
| 2 | Usage error (invalid arguments, ambiguous symbol, unknown revision) |
| 3 | Completed with truncated or partial results |
| 4 | Project is locked by another writer |
| 5 | Project has not been indexed yet |
| 130 | Cancelled (Ctrl+C) |
