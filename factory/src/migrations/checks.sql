CREATE TABLE checks (
    id INTEGER PRIMARY KEY,
    plan_version_id INTEGER REFERENCES versions(id) ON DELETE CASCADE,
    revision_id INTEGER REFERENCES revisions(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('submitted', 'agent')),
    name TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('queued', 'running', 'passed', 'failed', 'skipped', 'errored')),
    details TEXT,
    findings_json TEXT,
    error TEXT,
    profile_json TEXT,
    git_dir TEXT,
    adr_paths_json TEXT,
    lease_until INTEGER,
    CHECK ((plan_version_id IS NULL) <> (revision_id IS NULL)),
    CHECK (kind <> 'submitted' OR status IN ('passed', 'failed', 'skipped')),
    CHECK ((kind = 'agent') = (profile_json IS NOT NULL AND git_dir IS NOT NULL AND adr_paths_json IS NOT NULL))
);
CREATE INDEX checks_plan ON checks (plan_version_id);
CREATE INDEX checks_revision ON checks (revision_id);
CREATE INDEX checks_queue ON checks (status, id) WHERE kind = 'agent';
CREATE UNIQUE INDEX checks_plan_agent ON checks (plan_version_id, name) WHERE kind = 'agent';
CREATE UNIQUE INDEX checks_revision_agent ON checks (revision_id, name) WHERE kind = 'agent';

INSERT INTO checks (id, plan_version_id, revision_id, kind, name, status, details, findings_json, error, profile_json, git_dir, adr_paths_json, lease_until)
SELECT id, plan_version_id, revision_id, 'agent', agent,
    CASE WHEN state <> 'completed' THEN state
         WHEN COALESCE(json_array_length(findings_json, '$.findings'), json_array_length(findings_json), 0) > 0 THEN 'failed'
         ELSE 'passed' END,
    json_extract(findings_json, '$.summary'),
    CASE json_type(findings_json) WHEN 'array' THEN findings_json ELSE json_extract(findings_json, '$.findings') END,
    error, profile_json, git_dir, adr_paths_json, lease_until
FROM agent_runs;

INSERT INTO checks (revision_id, kind, name, status, details)
SELECT revisions.id, 'submitted', json_extract(entry.value, '$.name'),
    json_extract(entry.value, '$.status'), json_extract(entry.value, '$.details')
FROM revisions, json_each(revisions.checks_json) AS entry
ORDER BY revisions.id, entry.key;

DROP TABLE agent_runs;
ALTER TABLE revisions DROP COLUMN checks_json;
PRAGMA user_version = 10;
