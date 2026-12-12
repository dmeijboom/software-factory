ALTER TABLE agent_runs RENAME TO revision_agent_runs;

CREATE TABLE agent_runs (
    id INTEGER PRIMARY KEY,
    plan_version_id INTEGER REFERENCES versions(id) ON DELETE CASCADE,
    revision_id INTEGER REFERENCES revisions(id) ON DELETE CASCADE,
    agent TEXT NOT NULL,
    profile_json TEXT NOT NULL,
    git_dir TEXT NOT NULL,
    adr_paths_json TEXT NOT NULL,
    state TEXT NOT NULL DEFAULT 'queued' CHECK (state IN ('queued', 'running', 'completed', 'errored')),
    lease_until INTEGER,
    findings_json TEXT,
    error TEXT,
    CHECK ((plan_version_id IS NULL) <> (revision_id IS NULL)),
    UNIQUE (plan_version_id, agent),
    UNIQUE (revision_id, agent)
);
INSERT INTO agent_runs (id, revision_id, agent, profile_json, git_dir, adr_paths_json, state, lease_until, findings_json, error)
SELECT id, revision_id, agent, profile_json, git_dir, adr_paths_json, state, lease_until, findings_json, error
FROM revision_agent_runs;
DROP TABLE revision_agent_runs;
CREATE INDEX agent_runs_queue ON agent_runs (state, id);
PRAGMA user_version = 9;
