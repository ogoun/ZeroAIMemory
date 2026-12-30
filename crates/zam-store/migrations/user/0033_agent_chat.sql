-- Rooms live in the creator's personal database. Only digests of bearer
-- invitations and member handles are stored. Message history has no TTL.
CREATE TABLE agent_chats (
    id TEXT PRIMARY KEY,
    invitation TEXT NOT NULL UNIQUE,
    project TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    last_member INTEGER NOT NULL DEFAULT 0,
    last_seq INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE agent_chat_members (
    room TEXT NOT NULL REFERENCES agent_chats(id) ON DELETE CASCADE,
    member INTEGER NOT NULL,
    handle TEXT NOT NULL UNIQUE,
    token TEXT NOT NULL,
    project TEXT NOT NULL,
    PRIMARY KEY (room, member)
);
CREATE TABLE agent_chat_messages (
    room TEXT NOT NULL REFERENCES agent_chats(id) ON DELETE CASCADE,
    seq INTEGER NOT NULL,
    member INTEGER NOT NULL,
    text TEXT NOT NULL,
    sent_at TEXT NOT NULL,
    client_key TEXT,
    PRIMARY KEY (room, seq),
    UNIQUE (room, member, client_key)
);
