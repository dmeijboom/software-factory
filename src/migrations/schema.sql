CREATE TABLE IF NOT EXISTS tickets (
    id TEXT PRIMARY KEY NOT NULL,
    repo TEXT NOT NULL,
    root TEXT NOT NULL,
    change_id TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS versions (
    id INTEGER PRIMARY KEY,
    ticket_id TEXT NOT NULL REFERENCES tickets(id),
    number INTEGER NOT NULL,
    plan TEXT NOT NULL,
    idempotency_key TEXT NOT NULL,
    previous_version INTEGER REFERENCES versions(id),
    state TEXT NOT NULL DEFAULT 'pending',
    feedback TEXT,
    submitted_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    decided_at TEXT,
    UNIQUE (ticket_id, number),
    UNIQUE (ticket_id, idempotency_key),
    CHECK (
        (state = 'pending' AND feedback IS NULL AND decided_at IS NULL) OR
        (state = 'approved' AND feedback IS NULL AND decided_at IS NOT NULL) OR
        (state = 'changes_requested' AND feedback IS NOT NULL AND decided_at IS NOT NULL)
    )
);
