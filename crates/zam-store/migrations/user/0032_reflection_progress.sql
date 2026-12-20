-- Save only validated intermediate edits. A final review and a private
-- working draft never coexist. The schedule owns both through its lifetime.
ALTER TABLE reflection_jobs ADD COLUMN completed INTEGER NOT NULL DEFAULT 0
    CHECK(completed >= 0 AND completed < iterations);
ALTER TABLE reflection_jobs ADD COLUMN working_plan TEXT
    CHECK((working_plan IS NULL AND completed = 0)
       OR (working_plan IS NOT NULL AND completed > 0 AND plan IS NULL
           AND base_rev IS NOT NULL AND mode IN ('local', 'review')
           AND length(CAST(working_plan AS BLOB)) BETWEEN 1 AND 131072));

CREATE TRIGGER reflection_discard_draft AFTER UPDATE OF current_rev ON nodes
WHEN NEW.current_rev <> OLD.current_rev
BEGIN
    UPDATE reflection_jobs SET completed = 0, working_plan = NULL
    WHERE node_id = NEW.id AND completed > 0;
END;
