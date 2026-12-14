CREATE TABLE proposals_new (
  id TEXT PRIMARY KEY,
  space_id TEXT NOT NULL,
  type TEXT NOT NULL,
  status TEXT NOT NULL DEFAULT 'proposed'
         CHECK (status IN ('proposed','accepted','declined','withdrawn','stale','skipped')),
  targets TEXT NOT NULL DEFAULT '[]',
  payload TEXT NOT NULL DEFAULT '{}',
  reason TEXT,
  basis TEXT NOT NULL DEFAULT '[]',
  dedup_key TEXT,
  author_kind TEXT NOT NULL CHECK (author_kind IN ('agent','model','human')),
  author TEXT,
  work_id TEXT,
  session_id TEXT,
  created_at TEXT NOT NULL,
  decided_at TEXT,
  decided_by TEXT,
  decision_note TEXT,
  result_ref TEXT);
INSERT INTO proposals_new (
  id, space_id, type, status, targets, payload, reason, basis, dedup_key,
  author_kind, author, work_id, session_id, created_at, decided_at, decided_by,
  decision_note, result_ref)
SELECT id, space_id, type, status, targets, payload, reason, basis, dedup_key,
       author_kind, author, work_id, session_id, created_at, decided_at, decided_by,
       decision_note, result_ref
FROM proposals;
DROP TABLE proposals;
ALTER TABLE proposals_new RENAME TO proposals;
CREATE INDEX proposals_open ON proposals(space_id, type, status);
CREATE INDEX proposals_dedup ON proposals(dedup_key);

CREATE TABLE team_sources (
  target_kind  TEXT NOT NULL CHECK (target_kind IN ('entry', 'node')),
  target_id    TEXT NOT NULL,
  source_owner TEXT NOT NULL,
  source_space TEXT NOT NULL,
  source_kind  TEXT NOT NULL CHECK (source_kind IN ('entry', 'node')),
  source_id    TEXT NOT NULL,
  source_rev   INTEGER NOT NULL,
  content_hash TEXT NOT NULL,
  files_hash   TEXT,
  files_bytes  INTEGER NOT NULL DEFAULT 0,
  proposal     TEXT NOT NULL,
  review       TEXT,
  proposer     TEXT NOT NULL,
  confirmed_by TEXT NOT NULL,
  published_at TEXT NOT NULL,
  returned_at  TEXT,
  PRIMARY KEY (target_kind, target_id)
);
CREATE INDEX team_sources_source ON team_sources(source_owner, source_id);

CREATE TABLE team_review_files (
  proposal    TEXT NOT NULL,
  blob_sha256 TEXT NOT NULL REFERENCES blobs (sha256),
  filename    TEXT NOT NULL,
  mime        TEXT NOT NULL,
  size        INTEGER NOT NULL,
  created_at  TEXT NOT NULL,
  PRIMARY KEY (proposal, blob_sha256, filename)
);
CREATE INDEX team_review_files_blob ON team_review_files (blob_sha256);

ALTER TABLE blob_extract ADD COLUMN scan_pages TEXT NOT NULL DEFAULT '[]';
ALTER TABLE attachment_docs ADD COLUMN ocr_state TEXT
    CHECK (ocr_state IN ('pending','running','done','partial','failed','unavailable'));
ALTER TABLE attachment_docs ADD COLUMN ocr_error TEXT;

CREATE TABLE blob_ocr_pages (
  blob_sha256 TEXT NOT NULL,
  ocr_fp      TEXT NOT NULL,
  page        INTEGER NOT NULL,
  state       TEXT NOT NULL CHECK (state IN ('done','empty','failed')),
  reason      TEXT,
  attempts    INTEGER NOT NULL DEFAULT 0,
  glyphs      BLOB,
  confidence  REAL,
  angle       INTEGER NOT NULL DEFAULT 0,
  ms          INTEGER,
  created_at  TEXT NOT NULL,
  PRIMARY KEY (blob_sha256, ocr_fp, page)
);
CREATE INDEX blob_ocr_pages_blob ON blob_ocr_pages (blob_sha256);

CREATE TABLE recognize_jobs (
  id            TEXT PRIMARY KEY,
  space         TEXT NOT NULL,
  node          TEXT NOT NULL,
  created_by    TEXT NOT NULL,
  author_kind   TEXT NOT NULL CHECK (author_kind IN ('agent','model','human')),
  filename      TEXT NOT NULL,
  kind          TEXT NOT NULL,
  sha256        TEXT NOT NULL,
  size          INTEGER NOT NULL,
  source        TEXT NOT NULL CHECK (source IN ('blob','job_dir')),
  keep_original INTEGER NOT NULL DEFAULT 0,
  append        INTEGER NOT NULL DEFAULT 0,
  pages_total   INTEGER NOT NULL DEFAULT 0,
  pages_done    INTEGER NOT NULL DEFAULT 0,
  pages_failed  INTEGER NOT NULL DEFAULT 0,
  state         TEXT NOT NULL CHECK (state IN
    ('queued','running','ready','inserted','taken','failed','too_large','cancelled','expired')),
  reason        TEXT,
  rev_inserted  INTEGER,
  created_at    TEXT NOT NULL,
  updated_at    TEXT NOT NULL,
  expires_at    TEXT
);
CREATE INDEX recognize_jobs_node_state ON recognize_jobs (node, state);

DELETE FROM blob_extract WHERE ocr_needed = 1;
UPDATE attachment_docs
SET extract_state = 'pending', extract_error = NULL, ocr_state = NULL, ocr_error = NULL
WHERE deleted_at IS NULL AND ocr_needed = 1
  AND EXISTS (SELECT 1 FROM blobs b WHERE b.sha256 = attachment_docs.blob_sha256);
INSERT INTO index_jobs (target_kind, target_id, rev, op, state, attempts, priority, not_before,
                        enqueued_at, updated_at)
SELECT 'attachment', d.id, 0, 'upsert', 'queued', 0, 0,
       strftime('%Y-%m-%dT%H:%M:%S', 'now') || '.000000Z',
       strftime('%Y-%m-%dT%H:%M:%S', 'now') || '.000000Z',
       strftime('%Y-%m-%dT%H:%M:%S', 'now') || '.000000Z'
FROM attachment_docs d
WHERE d.extract_state = 'pending' AND d.deleted_at IS NULL AND d.ocr_needed = 1
  AND NOT EXISTS (
    SELECT 1 FROM index_jobs j
    WHERE j.target_kind = 'attachment' AND j.target_id = d.id
      AND j.state IN ('queued', 'running')
  );
