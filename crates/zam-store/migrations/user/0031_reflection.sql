-- Opt-in schedules. An agent lease never authorizes a different path, space or revision.
CREATE TABLE reflection_jobs (
    node_id       TEXT PRIMARY KEY REFERENCES nodes(id) ON DELETE CASCADE,
    space_id      TEXT NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
    path          TEXT NOT NULL,
    mode          TEXT NOT NULL CHECK(mode IN ('agent','review','local')),
    period_days   INTEGER NOT NULL CHECK(period_days BETWEEN 1 AND 365),
    iterations    INTEGER NOT NULL CHECK(iterations BETWEEN 1 AND 5),
    token_id      TEXT,
    next_at       TEXT NOT NULL,
    lease         TEXT,
    lease_until   TEXT,
    base_rev      INTEGER,
    plan          TEXT,
    outcome       TEXT NOT NULL DEFAULT 'scheduled',
    last_at       TEXT,
    CHECK((token_id IS NULL) = (mode = 'local')),
    CHECK((lease IS NULL) = (lease_until IS NULL)),
    CHECK(plan IS NULL OR (mode = 'review' AND base_rev IS NOT NULL))
);
CREATE INDEX reflection_due ON reflection_jobs(next_at, node_id);

-- Moving to another folder or to the trash revokes the assignment permanently,
-- including on a later move back to the original path.
CREATE TRIGGER reflection_revoke AFTER UPDATE OF space_id, path, deleted_at ON nodes
WHEN NEW.space_id <> OLD.space_id OR NEW.path <> OLD.path OR NEW.deleted_at IS NOT NULL
BEGIN
    DELETE FROM reflection_jobs WHERE node_id = NEW.id;
END;
