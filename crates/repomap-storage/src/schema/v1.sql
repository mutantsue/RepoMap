-- RepoMap project index, schema version 1.
-- Specification: docs/data-model.md. Changes require an ADR and a new
-- migration file; this file is never edited after release.

CREATE TABLE meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
) WITHOUT ROWID;

-- Paths are stored as raw OS bytes (identity) plus a lossy display form.
CREATE TABLE paths (
    id      INTEGER PRIMARY KEY,
    raw     BLOB NOT NULL UNIQUE,
    display TEXT NOT NULL
);

-- Snapshot DAG -------------------------------------------------------------

CREATE TABLE snapshots (
    id                INTEGER PRIMARY KEY,
    kind              TEXT NOT NULL CHECK (kind IN ('git_commit', 'worktree', 'local')),
    git_commit_oid    TEXT,
    input_hash        BLOB NOT NULL,
    created_at        INTEGER NOT NULL,
    status            TEXT NOT NULL CHECK (status IN ('staging', 'complete', 'failed', 'cancelled')),
    pinned            INTEGER NOT NULL DEFAULT 0,
    generation        INTEGER NOT NULL,
    config_hash       TEXT NOT NULL,
    parser_versions   TEXT NOT NULL DEFAULT '{}',
    resolver_versions TEXT NOT NULL DEFAULT '{}',
    has_source        INTEGER NOT NULL DEFAULT 1,
    checkout          INTEGER NOT NULL DEFAULT 1,
    label             TEXT
);
CREATE INDEX snapshots_status ON snapshots (status, id);
CREATE INDEX snapshots_commit ON snapshots (git_commit_oid) WHERE git_commit_oid IS NOT NULL;

CREATE TABLE snapshot_parents (
    snapshot_id INTEGER NOT NULL REFERENCES snapshots (id) ON DELETE CASCADE,
    parent_id   INTEGER NOT NULL REFERENCES snapshots (id) ON DELETE CASCADE,
    ordinal     INTEGER NOT NULL,
    PRIMARY KEY (snapshot_id, parent_id)
) WITHOUT ROWID;
CREATE INDEX snapshot_parents_parent ON snapshot_parents (parent_id);

CREATE TABLE worktree_states (
    snapshot_id INTEGER NOT NULL REFERENCES snapshots (id) ON DELETE CASCADE,
    path_id     INTEGER NOT NULL REFERENCES paths (id),
    state       TEXT NOT NULL CHECK (state IN ('staged', 'unstaged', 'untracked', 'deleted')),
    PRIMARY KEY (snapshot_id, path_id, state)
) WITHOUT ROWID;

-- Runs and diagnostics -----------------------------------------------------

CREATE TABLE analysis_runs (
    id             INTEGER PRIMARY KEY,
    snapshot_id    INTEGER REFERENCES snapshots (id) ON DELETE CASCADE,
    kind           TEXT NOT NULL CHECK (kind IN ('full', 'incremental', 'historical')),
    started_at     INTEGER NOT NULL,
    finished_at    INTEGER,
    status         TEXT NOT NULL,
    files_scanned  INTEGER NOT NULL DEFAULT 0,
    files_parsed   INTEGER NOT NULL DEFAULT 0,
    engine_version TEXT NOT NULL,
    config_hash    TEXT NOT NULL
);

CREATE TABLE diagnostics (
    id         INTEGER PRIMARY KEY,
    run_id     INTEGER NOT NULL REFERENCES analysis_runs (id) ON DELETE CASCADE,
    severity   TEXT NOT NULL CHECK (severity IN ('info', 'warning', 'error')),
    code       TEXT NOT NULL,
    path_id    INTEGER REFERENCES paths (id),
    start_byte INTEGER,
    end_byte   INTEGER,
    message    TEXT NOT NULL
);
CREATE INDEX diagnostics_run ON diagnostics (run_id);

-- Entities -----------------------------------------------------------------

CREATE TABLE entities (
    id                INTEGER PRIMARY KEY,
    kind              TEXT NOT NULL CHECK (kind IN ('file', 'module', 'package', 'symbol')),
    language          TEXT,
    first_snapshot_id INTEGER NOT NULL
);

CREATE TABLE entity_versions (
    id                    INTEGER PRIMARY KEY,
    entity_id             INTEGER NOT NULL REFERENCES entities (id) ON DELETE CASCADE,
    key                   TEXT NOT NULL,
    digest                BLOB NOT NULL,
    name                  TEXT NOT NULL,
    qualified_name        TEXT NOT NULL,
    symbol_kind           TEXT,
    path_id               INTEGER REFERENCES paths (id),
    parent_entity_id      INTEGER REFERENCES entities (id),
    start_byte            INTEGER,
    end_byte              INTEGER,
    start_line            INTEGER,
    end_line              INTEGER,
    content_hash          BLOB,
    decl_fingerprint      BLOB,
    body_fingerprint      BLOB,
    interface_fingerprint BLOB,
    analysis_level        INTEGER NOT NULL CHECK (analysis_level BETWEEN 1 AND 5),
    metrics               TEXT
);
CREATE INDEX entity_versions_entity ON entity_versions (entity_id);
CREATE INDEX entity_versions_key ON entity_versions (key);
CREATE INDEX entity_versions_path ON entity_versions (path_id);
CREATE INDEX entity_versions_name ON entity_versions (name);
CREATE INDEX entity_versions_qualified ON entity_versions (qualified_name);

-- Edges --------------------------------------------------------------------

CREATE TABLE edges (
    id            INTEGER PRIMARY KEY,
    kind          TEXT NOT NULL CHECK (kind IN ('CALLS', 'REFERENCES', 'IMPORTS', 'EXPORTS',
                                                'INHERITS', 'IMPLEMENTS', 'CONTAINS', 'DEPENDS_ON')),
    src_entity_id INTEGER NOT NULL REFERENCES entities (id) ON DELETE CASCADE,
    dst_entity_id INTEGER REFERENCES entities (id) ON DELETE CASCADE,
    dst_key       TEXT,
    CHECK (dst_entity_id IS NOT NULL OR dst_key IS NOT NULL)
);
CREATE UNIQUE INDEX edges_identity
    ON edges (kind, src_entity_id, IFNULL(dst_entity_id, -1), IFNULL(dst_key, ''));
CREATE INDEX edges_dst ON edges (dst_entity_id);
CREATE INDEX edges_dst_key ON edges (dst_key) WHERE dst_key IS NOT NULL;

CREATE TABLE edge_versions (
    id              INTEGER PRIMARY KEY,
    edge_id         INTEGER NOT NULL REFERENCES edges (id) ON DELETE CASCADE,
    digest          BLOB NOT NULL,
    resolution      TEXT NOT NULL CHECK (resolution IN ('resolved', 'candidates', 'unresolved', 'external')),
    confidence      TEXT NOT NULL CHECK (confidence IN ('exact', 'high', 'medium', 'low')),
    site_path_id    INTEGER REFERENCES paths (id),
    site_start_byte INTEGER,
    site_end_byte   INTEGER,
    site_line       INTEGER,
    evidence        TEXT NOT NULL DEFAULT '',
    candidate_count INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX edge_versions_edge ON edge_versions (edge_id);

-- Deltas and checkpoints ---------------------------------------------------

CREATE TABLE snapshot_deltas (
    snapshot_id INTEGER NOT NULL REFERENCES snapshots (id) ON DELETE CASCADE,
    parent_id   INTEGER NOT NULL,
    item_kind   TEXT NOT NULL CHECK (item_kind IN ('entity', 'edge')),
    version_id  INTEGER NOT NULL,
    op          TEXT NOT NULL CHECK (op IN ('add', 'remove')),
    PRIMARY KEY (snapshot_id, parent_id, item_kind, version_id)
) WITHOUT ROWID;
CREATE INDEX snapshot_deltas_version ON snapshot_deltas (item_kind, version_id);

CREATE TABLE checkpoints (
    snapshot_id INTEGER PRIMARY KEY REFERENCES snapshots (id) ON DELETE CASCADE,
    created_at  INTEGER NOT NULL,
    item_count  INTEGER NOT NULL
);

CREATE TABLE checkpoint_members (
    snapshot_id INTEGER NOT NULL REFERENCES checkpoints (snapshot_id) ON DELETE CASCADE,
    item_kind   TEXT NOT NULL CHECK (item_kind IN ('entity', 'edge')),
    version_id  INTEGER NOT NULL,
    PRIMARY KEY (snapshot_id, item_kind, version_id)
) WITHOUT ROWID;
CREATE INDEX checkpoint_members_version ON checkpoint_members (item_kind, version_id);

-- History, lineage, invalidation -------------------------------------------

CREATE TABLE lineage_links (
    id                INTEGER PRIMARY KEY,
    from_version_id   INTEGER,
    to_version_id     INTEGER,
    from_snapshot_id  INTEGER NOT NULL,
    to_snapshot_id    INTEGER NOT NULL REFERENCES snapshots (id) ON DELETE CASCADE,
    relation          TEXT NOT NULL CHECK (relation IN ('SAME', 'MODIFIED', 'RENAMED', 'MOVED', 'SPLIT',
                                                        'MERGED', 'ADDED', 'DELETED', 'AMBIGUOUS')),
    confidence        TEXT NOT NULL CHECK (confidence IN ('exact', 'high', 'medium', 'low')),
    algorithm_version INTEGER NOT NULL,
    evidence          TEXT NOT NULL DEFAULT ''
);
CREATE INDEX lineage_links_from ON lineage_links (from_version_id);
CREATE INDEX lineage_links_to ON lineage_links (to_version_id);
CREATE INDEX lineage_links_snapshot ON lineage_links (to_snapshot_id);

CREATE TABLE lineage_candidates (
    link_id              INTEGER NOT NULL REFERENCES lineage_links (id) ON DELETE CASCADE,
    candidate_version_id INTEGER NOT NULL,
    score                REAL NOT NULL,
    PRIMARY KEY (link_id, candidate_version_id)
) WITHOUT ROWID;

CREATE TABLE change_events (
    id             INTEGER PRIMARY KEY,
    snapshot_id    INTEGER NOT NULL REFERENCES snapshots (id) ON DELETE CASCADE,
    parent_id      INTEGER,
    entity_id      INTEGER NOT NULL,
    change         TEXT NOT NULL,
    git_commit_oid TEXT,
    path_id        INTEGER REFERENCES paths (id),
    impact_summary TEXT
);
CREATE INDEX change_events_snapshot ON change_events (snapshot_id);
CREATE INDEX change_events_entity ON change_events (entity_id);

CREATE TABLE resolution_dependencies (
    consumer_version_id INTEGER NOT NULL,
    input_kind          TEXT NOT NULL CHECK (input_kind IN ('name', 'module', 'file', 'config')),
    input_key           TEXT NOT NULL,
    snapshot_id         INTEGER NOT NULL REFERENCES snapshots (id) ON DELETE CASCADE,
    PRIMARY KEY (snapshot_id, input_kind, input_key, consumer_version_id)
) WITHOUT ROWID;

-- Per-file state used for change detection ----------------------------------

CREATE TABLE file_states (
    snapshot_id  INTEGER NOT NULL REFERENCES snapshots (id) ON DELETE CASCADE,
    path_id      INTEGER NOT NULL REFERENCES paths (id),
    size         INTEGER NOT NULL,
    mtime_ns     INTEGER,
    content_hash BLOB NOT NULL,
    PRIMARY KEY (snapshot_id, path_id)
) WITHOUT ROWID;

-- Search -------------------------------------------------------------------

CREATE VIRTUAL TABLE search_docs USING fts5 (
    name, qualified_name, path, kind,
    entity_id UNINDEXED,
    tokenize = 'unicode61 remove_diacritics 2'
);

CREATE TABLE search_state (
    id          INTEGER PRIMARY KEY CHECK (id = 1),
    generation  INTEGER NOT NULL,
    snapshot_id INTEGER
);

-- Parse cache ----------------------------------------------------------------

-- Serialized per-file extraction results keyed by content, so incremental
-- runs do not re-parse unchanged files. Never contains raw source text.
CREATE TABLE parse_cache (
    content_hash      BLOB NOT NULL,
    language          TEXT NOT NULL,
    extractor_version INTEGER NOT NULL,
    data              BLOB NOT NULL,
    PRIMARY KEY (content_hash, language, extractor_version)
) WITHOUT ROWID;
