CREATE TABLE agent_runs (
    id INTEGER PRIMARY KEY,
    revision_id INTEGER NOT NULL REFERENCES revisions(id) ON DELETE CASCADE,
    agent TEXT NOT NULL,
    profile_json TEXT NOT NULL,
    git_dir TEXT NOT NULL,
    adr_paths_json TEXT NOT NULL,
    state TEXT NOT NULL DEFAULT 'queued' CHECK (state IN ('queued', 'running', 'completed', 'errored')),
    lease_until INTEGER,
    findings_json TEXT,
    error TEXT,
    UNIQUE (revision_id, agent)
);
CREATE INDEX agent_runs_queue ON agent_runs (state, id);
PRAGMA user_version = 8;
