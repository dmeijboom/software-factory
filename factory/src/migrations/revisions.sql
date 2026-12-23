CREATE TABLE changes (
    id INTEGER PRIMARY KEY,
    ticket_id TEXT NOT NULL UNIQUE REFERENCES tickets(id),
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);

CREATE TABLE revisions (
    id INTEGER PRIMARY KEY,
    change_id INTEGER NOT NULL REFERENCES changes(id),
    number INTEGER NOT NULL CHECK (number > 0),
    plan_version_id INTEGER NOT NULL REFERENCES versions(id),
    idempotency_key TEXT NOT NULL,
    target_branch TEXT NOT NULL,
    target_sha TEXT NOT NULL,
    base_sha TEXT NOT NULL,
    head_sha TEXT NOT NULL,
    source_branch TEXT,
    checks_json TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(checks_json)),
    submitted_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    state TEXT NOT NULL DEFAULT 'pending',
    feedback TEXT,
    reviewed_by TEXT,
    decided_at TEXT,
    UNIQUE (change_id, number),
    UNIQUE (change_id, idempotency_key),
    CHECK (
        (state = 'pending' AND feedback IS NULL AND reviewed_by IS NULL AND decided_at IS NULL) OR
        (state = 'approved' AND feedback IS NULL AND reviewed_by IS NOT NULL AND decided_at IS NOT NULL) OR
        (state = 'changes_requested' AND feedback IS NOT NULL AND reviewed_by IS NOT NULL AND decided_at IS NOT NULL)
    )
);

PRAGMA user_version = 6;
