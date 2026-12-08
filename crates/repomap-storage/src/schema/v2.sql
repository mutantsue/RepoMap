-- RepoMap index schema, version 2.
--
-- Search documents gain `terms` (identifier words split at case and digit
-- boundaries, so `AuthService` is found by `service`) and the declaration
-- line. The table is rebuilt from the current snapshot on next use: the
-- generation reset below marks the old index as stale.

DROP TABLE search_docs;

CREATE VIRTUAL TABLE search_docs USING fts5 (
    name, qualified_name, path, kind, terms,
    entity_id UNINDEXED,
    line UNINDEXED,
    tokenize = 'unicode61 remove_diacritics 2'
);

UPDATE search_state SET generation = 0, snapshot_id = NULL;
