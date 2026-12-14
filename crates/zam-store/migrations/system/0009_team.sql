ALTER TABLE users ADD COLUMN kind TEXT NOT NULL DEFAULT 'person'
    CHECK (kind IN ('person', 'team'));
CREATE UNIQUE INDEX users_single_team ON users(kind) WHERE kind = 'team';
CREATE TABLE team_members (
    user_id TEXT PRIMARY KEY REFERENCES users(id),
    role TEXT NOT NULL CHECK (role IN ('none','read','write','moderate')),
    updated_at TEXT NOT NULL,
    updated_by TEXT NOT NULL
);
