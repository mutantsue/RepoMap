# Temporal Data Model

This document specifies how RepoMap stores code structure over time. It
implements PRD §6 and is the reference for `repomap-storage` migrations.
Changes to this model require an ADR.

## Concepts

| Concept | Definition |
|---|---|
| Project | A local root directory. Identified by a random 128-bit `project_id` created on first index and stored with the canonical root path. |
| Snapshot | An immutable, logically complete view of the project's analysis at one input state. Identified by `snapshot_id`. |
| Entity | A logical thing with a stable identity across snapshots: file, module, package, or symbol. Identified by `entity_id`. |
| Entity version | The state of an entity in one or more snapshots (name, path, range, fingerprints). Identified by `version_id`. |
| Edge | A logical relationship (`CALLS`, `IMPORTS`, ...) between a source entity and a target entity or an unresolved target key. |
| Edge version | The state of an edge (evidence, confidence, resolution) in one or more snapshots. |
| Delta | The set of entity and edge versions added or removed by a snapshot relative to one parent. |
| Checkpoint | A materialized membership set for a snapshot, used to reconstruct nearby snapshots quickly. |
| Lineage link | A mapping from a version in an earlier snapshot to a version in a later one, with relation, evidence, and confidence. |

**Identity rules**

- File paths and line numbers are never identities. A rename keeps the
  `entity_id` only when lineage mapping is confident; otherwise the old entity
  is `DELETED`, a new one is `ADDED`, and an `AMBIGUOUS` link keeps the
  candidates.
- A copied file is never recorded as a move (AT-04).

## Snapshot kinds

| Kind | Input identity | Notes |
|---|---|---|
| `git_commit` | commit OID | Analyzed from Git objects (current checkout or on demand). |
| `worktree` | HEAD OID + hash of staged, unstaged, and untracked state | Local working state of a Git project. Records which files were staged / unstaged / untracked. |
| `local` | hash of the scanned file set | Projects without Git. |

Snapshots taken from the checkout (`checkout = 1`) compete for "current";
commits analyzed on demand (`checkout = 0`) never become current and never
replace the search index. SHA-1 and SHA-256 repositories are supported.

A snapshot also records the configuration hash, parser versions, resolver
versions, and its completion status (`staging`, `complete`, `failed`,
`cancelled`). Only `complete` snapshots are visible to queries.

Commits that were never analyzed are analyzed on request from Git objects and
are never displayed as if they had been analyzed before.

Branches are handled as a DAG: a merge snapshot has one row per parent in
`snapshot_parents`, with a delta per parent. Branch state is never inferred
from timestamps alone.

## Tables (schema v2)

The authoritative DDL is `crates/repomap-storage/src/schema/v1.sql` plus the
migrations after it (`v2.sql`: search documents with identifier words and
lines).

Types are SQLite affinities. `id` columns are `INTEGER PRIMARY KEY` unless
stated. Blob hashes are 32-byte BLAKE3.

### Project and runs

```sql
meta(key TEXT PRIMARY KEY, value TEXT NOT NULL)
  -- schema_version, created_with, project_id

analysis_runs(id, snapshot_id, kind TEXT,            -- full | incremental | historical
              started_at INTEGER, finished_at INTEGER,
              status TEXT, files_scanned INTEGER, files_parsed INTEGER,
              engine_version TEXT, config_hash BLOB)

diagnostics(id, run_id, severity TEXT, code TEXT,
            path_id INTEGER NULL, start_byte INTEGER NULL, end_byte INTEGER NULL,
            message TEXT)                            -- never contains source text
```

### Snapshot DAG

```sql
snapshots(id, kind TEXT, git_commit_oid BLOB NULL, input_hash BLOB NOT NULL,
          created_at INTEGER, status TEXT, pinned INTEGER DEFAULT 0,
          generation INTEGER NOT NULL,               -- search/index generation
          config_hash BLOB, parser_versions TEXT, resolver_versions TEXT,
          has_source INTEGER NOT NULL,               -- source text available for diff?
          checkout INTEGER NOT NULL,                 -- 1 = from the checkout, 0 = on demand
          label TEXT NULL)                           -- optional user label

snapshot_parents(snapshot_id, parent_id, ordinal INTEGER,
                 PRIMARY KEY (snapshot_id, parent_id))

worktree_states(snapshot_id, path_id, state TEXT)    -- staged | unstaged | untracked | deleted
```

### Paths

```sql
paths(id, raw BLOB NOT NULL UNIQUE,                  -- OS path bytes, relative to root
      display TEXT NOT NULL)                         -- lossy UTF-8 for display only
```

### Entities

```sql
entities(id, kind TEXT NOT NULL,                     -- file | module | package | symbol
         language TEXT NULL, first_snapshot_id INTEGER)

entity_versions(id, entity_id,
                key TEXT,                            -- identity key: file:<path> | sym:<path>#<qualified name>
                digest BLOB,                         -- hash of every column below; equal digest = reuse version
                name TEXT, qualified_name TEXT,
                symbol_kind TEXT NULL,               -- function | method | class | struct | ...
                path_id INTEGER NULL, parent_entity_id INTEGER NULL,
                start_byte INTEGER, end_byte INTEGER,
                start_line INTEGER, end_line INTEGER,
                content_hash BLOB NULL,              -- files: raw content
                decl_fingerprint BLOB NULL,          -- signature / declaration
                body_fingerprint BLOB NULL,          -- normalized AST of body
                interface_fingerprint BLOB NULL,     -- public surface (files/modules)
                analysis_level INTEGER,              -- 1..5
                metrics TEXT NULL)                   -- JSON: lines; complexity, nesting (functions)
```

### Edges

```sql
edges(id, kind TEXT NOT NULL,                        -- CALLS | REFERENCES | IMPORTS | EXPORTS |
                                                     -- INHERITS | IMPLEMENTS | CONTAINS | DEPENDS_ON
      src_entity_id INTEGER NOT NULL,
      dst_entity_id INTEGER NULL,                    -- NULL when unresolved
      dst_key TEXT NULL)                             -- unresolved target (name / module path)

edge_versions(id, edge_id,
              digest BLOB,                           -- hash of every column below
              resolution TEXT,                       -- resolved | candidates | unresolved | external
              confidence TEXT,                       -- exact | high | medium | low
              site_path_id INTEGER, site_start_byte INTEGER, site_end_byte INTEGER,
              site_line INTEGER,
              evidence TEXT,                         -- rule id + compact JSON
              candidate_count INTEGER DEFAULT 0)
```

### Deltas and checkpoints

```sql
snapshot_deltas(snapshot_id, parent_id, item_kind TEXT,   -- entity | edge
                version_id INTEGER, op TEXT,              -- add | remove
                PRIMARY KEY (snapshot_id, parent_id, item_kind, version_id))

checkpoints(snapshot_id PRIMARY KEY, created_at INTEGER, item_count INTEGER)

checkpoint_members(snapshot_id, item_kind TEXT, version_id INTEGER,
                   PRIMARY KEY (snapshot_id, item_kind, version_id)) WITHOUT ROWID
```

### History, lineage, invalidation

```sql
lineage_links(id, from_version_id, to_version_id NULL,
              from_snapshot_id, to_snapshot_id,
              relation TEXT,       -- SAME | MODIFIED | RENAMED | MOVED | SPLIT | MERGED |
                                   -- ADDED | DELETED | AMBIGUOUS
              confidence TEXT, algorithm_version INTEGER,
              evidence TEXT)       -- matched signals: path, name, git-rename, hashes, neighbours

lineage_candidates(link_id, candidate_version_id, score REAL)

change_events(id, snapshot_id, parent_id, entity_id, change TEXT,
              git_commit_oid BLOB NULL, path_id INTEGER NULL,
              impact_summary TEXT NULL)
```

Lineage runs on every snapshot that has a parent, before the write. The
cascade goes from the strongest evidence to the weakest:

1. Same identity key: `SAME` (not stored) or `MODIFIED`.
2. Files with identical content: one candidate is `RENAMED` (same directory)
   or `MOVED`; several are `AMBIGUOUS` with a candidate list. A file that
   still exists at its old path is never matched again, so a copy is
   `ADDED`, never a move.
3. Files sharing declaration bodies: several old files landing mostly in one
   new file are `MERGED`; a unique best match sharing at least half of the
   declarations is a rename or move (medium); declarations spread over
   several new files make a `SPLIT` with candidates.
4. Symbols: follow their file's move (high); an identical body elsewhere
   (high; `AMBIGUOUS` if several); a unique same qualified name in another
   file (medium).
5. Anything left is `DELETED` or `ADDED`.

Only high and exact renames and moves keep the `entity_id`. Medium links,
splits, merges, and ambiguous mappings are recorded with their evidence but
start new entities, so uncertain lineage never merges two histories.

```sql
resolution_dependencies(consumer_version_id, input_kind TEXT,  -- name | module | file | config
                        input_key TEXT, snapshot_id)
```

### File states

```sql
file_states(snapshot_id, path_id, size INTEGER, mtime_ns INTEGER NULL,
            content_hash BLOB,
            PRIMARY KEY (snapshot_id, path_id)) WITHOUT ROWID
```

Metadata and content hash of every file in a snapshot, used by change
detection (size and mtime narrow candidates, the hash confirms).

### Parse cache

```sql
parse_cache(content_hash BLOB, language TEXT, extractor_version INTEGER,
            data BLOB,                               -- serialized extraction, no source text
            PRIMARY KEY (content_hash, language, extractor_version)) WITHOUT ROWID
```

Lets incremental runs skip parsing unchanged files. Entries whose content no
snapshot's `file_states` references are pruned during cleanup.

### Search

```sql
search_docs USING fts5(name, qualified_name, path, kind, terms,
                       entity_id UNINDEXED, line UNINDEXED,
                       tokenize='unicode61 remove_diacritics 2')
search_state(generation INTEGER, snapshot_id INTEGER)
```

One document per entity of the current snapshot. `terms` holds the words of
the qualified name split at case and digit boundaries (`AuthService` →
`auth service`), so partial words find camel-case names. The documents are
replaced in the same transaction that publishes a snapshot, and
`search_state` records the generation they describe. A reader that finds a
different generation (after a crash or a schema upgrade) rebuilds the
documents when the writer lock is free, or serves the old ones labelled as
stale (AT-10). User text is never passed to FTS5 as syntax: every word
becomes a quoted prefix term.

## Reconstruction

To materialize snapshot `S`:

1. Find the nearest checkpoint `C` that is an ancestor of `S` in the DAG
   (breadth-first over `snapshot_parents`, preferring first parents).
2. Load `checkpoint_members(C)`.
3. Replay deltas along the path `C -> ... -> S`, applying `add` and `remove`.
   For merge snapshots, the delta stored against the chosen parent on the path
   is used; per-parent deltas allow diffing against any parent (AT-06).

Checkpoints are created every `history.checkpoint_interval` snapshots (default
candidate: 20) and always for pinned snapshots, so reconstruction cost stays
bounded. The current snapshot is always a checkpoint so that present-state
queries do not replay deltas.

## Retention and garbage collection

- Defaults (candidates, confirmed by benchmarks): keep snapshots from the
  last 30 days and the newest 100, within a 4 GB cache budget. Retention runs
  after every published snapshot and on `snapshot gc`.
- The current snapshot and pinned snapshots are never removed; unpinning
  asks for confirmation (AT-16). Pinning materializes a checkpoint.
- Removing a snapshot keeps every remaining snapshot reconstructible: each
  child is re-linked to the removed snapshot's parents with a freshly
  computed delta (merge parents are de-duplicated), and a child left without
  parents receives a checkpoint.
- Entity and edge versions no longer referenced by any delta, checkpoint, or
  lineage link are deleted, then unreferenced edges and entities.
- A new snapshot drops its first parent's checkpoint only when it becomes
  current; commits analyzed on demand never take the current snapshot's
  checkpoint away.
- Past source text without Git objects is not stored by default
  (`history.retain_source = false`). When only metadata exists, diffs say
  "source not available" (AT-11).

## Concurrency

- WAL mode, `synchronous = NORMAL`, `foreign_keys = ON`.
- A single writer per project (OS file lock). A run first commits a
  `staging` snapshot row as a crash marker, then writes versions, deltas, the
  checkpoint, dependencies, file states, search documents, and the switch to
  `complete` in one transaction. Cancellation or an error rolls that
  transaction back; a cancelled marker is deleted and a failed one is marked
  `failed`. Markers left by a crash are removed, with orphaned versions, when
  the next writer starts.
- An entity keeps its `entity_id` while its identity key stays the same, and
  across renames and moves that lineage maps with high or exact confidence.
  A key that disappears and later comes back gets its earlier `entity_id`
  again, so a symbol that is deleted and restored keeps one history. A
  version is reused when its digest matches the parent's version, so deltas
  contain only changes.
- Readers open read transactions and pin their snapshot id for the duration of
  a query.

## Versioning

- `meta.schema_version` is checked on open. Older schemas are migrated forward
  in a transaction, also when the first access is a read (the reader takes
  the writer lock briefly); newer schemas are refused with a clear error.
- Each extractor and resolver has its own version number. Changing one marks
  affected entities for re-analysis instead of mixing outputs silently.
