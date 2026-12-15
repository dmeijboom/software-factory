ALTER TABLE workflow_runs ADD COLUMN started_at TEXT;

CREATE TABLE publication_reports (
    id INTEGER PRIMARY KEY,
    revision_id INTEGER NOT NULL REFERENCES revisions(id) ON DELETE CASCADE,
    pr_url TEXT NOT NULL UNIQUE,
    recorded_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    metrics_json TEXT NOT NULL CHECK (json_valid(metrics_json)),
    profile_json TEXT CHECK (json_valid(profile_json)),
    status TEXT NOT NULL CHECK (status IN ('queued', 'running', 'passed', 'skipped', 'errored')),
    report TEXT,
    error TEXT,
    lease_until INTEGER
);
CREATE INDEX publication_reports_queue ON publication_reports (status, id);
PRAGMA user_version = 22;
