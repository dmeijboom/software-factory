CREATE TABLE workflow_runs (
    ticket_id TEXT PRIMARY KEY NOT NULL REFERENCES tickets(id),
    base_sha TEXT NOT NULL,
    policy TEXT NOT NULL CHECK (json_valid(policy)),
    progress TEXT,
    continuations INTEGER NOT NULL DEFAULT 0,
    unchanged INTEGER NOT NULL DEFAULT 0,
    blocker TEXT
);
ALTER TABLE versions ADD COLUMN automatic_revisions INTEGER NOT NULL DEFAULT 0;
ALTER TABLE versions ADD COLUMN automatic_rework INTEGER NOT NULL DEFAULT 0;

CREATE TABLE revisions_new (
    id INTEGER PRIMARY KEY,
    change_id INTEGER NOT NULL REFERENCES changes(id),
    number INTEGER NOT NULL CHECK (number > 0),
    plan_version_id INTEGER REFERENCES versions(id),
    idempotency_key TEXT NOT NULL,
    target_branch TEXT NOT NULL,
    target_sha TEXT NOT NULL,
    base_sha TEXT NOT NULL,
    head_sha TEXT NOT NULL,
    source_branch TEXT,
    submitted_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    state TEXT NOT NULL DEFAULT 'pending',
    feedback TEXT,
    reviewed_by TEXT,
    decided_at TEXT,
    verification_json TEXT CHECK (verification_json IS NULL OR json_valid(verification_json)),
    adoption_json TEXT CHECK (adoption_json IS NULL OR json_valid(adoption_json)),
    workflow_ticket_id TEXT REFERENCES workflow_runs(ticket_id),
    title TEXT,
    fixing_until INTEGER,
    revision_limit_reached INTEGER NOT NULL DEFAULT 0,
    automatic_revisions INTEGER NOT NULL DEFAULT 0,
    automatic_rework INTEGER NOT NULL DEFAULT 0,
    CHECK ((plan_version_id IS NOT NULL) + (adoption_json IS NOT NULL) + (workflow_ticket_id IS NOT NULL) = 1),
    UNIQUE (change_id, number),
    UNIQUE (change_id, idempotency_key),
    CHECK (
        (state = 'pending' AND feedback IS NULL AND reviewed_by IS NULL AND decided_at IS NULL) OR
        (state = 'approved' AND feedback IS NULL AND reviewed_by IS NOT NULL AND decided_at IS NOT NULL) OR
        (state = 'changes_requested' AND feedback IS NOT NULL AND reviewed_by IS NOT NULL AND decided_at IS NOT NULL)
    )
);

INSERT INTO revisions_new (id, change_id, number, plan_version_id, idempotency_key, target_branch,
    target_sha, base_sha, head_sha, source_branch, submitted_at, state, feedback, reviewed_by, decided_at,
    verification_json, adoption_json, title, fixing_until, revision_limit_reached)
SELECT id, change_id, number, plan_version_id, idempotency_key, target_branch,
    target_sha, base_sha, head_sha, source_branch, submitted_at, state, feedback, reviewed_by, decided_at,
    verification_json, adoption_json, title, fixing_until, revision_limit_reached
FROM revisions;
DROP TABLE revisions;
ALTER TABLE revisions_new RENAME TO revisions;
PRAGMA user_version = 18;
