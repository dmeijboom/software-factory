ALTER TABLE checks RENAME TO old_checks;
CREATE TABLE checks (
    id INTEGER PRIMARY KEY,
    plan_version_id INTEGER REFERENCES versions(id) ON DELETE CASCADE,
    revision_id INTEGER REFERENCES revisions(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('submitted', 'agent')),
    name TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('queued', 'running', 'passed', 'failed', 'skipped', 'errored', 'duplicate')),
    details TEXT,
    findings_json TEXT,
    error TEXT,
    profile_json TEXT,
    git_dir TEXT,
    adr_paths_json TEXT,
    lease_until INTEGER,
    adr_references_json TEXT,
    CHECK ((plan_version_id IS NULL) <> (revision_id IS NULL)),
    CHECK (kind <> 'submitted' OR status IN ('passed', 'failed', 'skipped')),
    CHECK ((kind = 'agent') = (profile_json IS NOT NULL AND git_dir IS NOT NULL AND adr_paths_json IS NOT NULL))
);
INSERT INTO checks SELECT * FROM old_checks;
DROP TABLE old_checks;
CREATE INDEX checks_plan ON checks (plan_version_id);
CREATE INDEX checks_revision ON checks (revision_id);
CREATE INDEX checks_queue ON checks (status, id) WHERE kind = 'agent';
CREATE UNIQUE INDEX checks_plan_agent ON checks (plan_version_id, name) WHERE kind = 'agent';
CREATE UNIQUE INDEX checks_revision_agent ON checks (revision_id, name) WHERE kind = 'agent';

CREATE TRIGGER command_room_checks_finished AFTER UPDATE OF status ON checks
WHEN NEW.kind = 'agent' AND OLD.status IN ('queued', 'running') AND NEW.status NOT IN ('queued', 'running')
AND NOT EXISTS (SELECT 1 FROM checks WHERE kind = 'agent' AND status IN ('queued', 'running')
    AND ((NEW.plan_version_id IS NOT NULL AND plan_version_id = NEW.plan_version_id)
        OR (NEW.revision_id IS NOT NULL AND revision_id = NEW.revision_id))) BEGIN
    INSERT INTO command_room_activity (ticket_id, plan_id, revision_id, label)
        SELECT c.ticket_id, r.plan_version_id, r.id, 'Code checks finished'
        FROM revisions r JOIN changes c ON c.id = r.change_id WHERE r.id = NEW.revision_id
        UNION ALL SELECT ticket_id, id, NULL, 'Plan checks finished' FROM versions WHERE id = NEW.plan_version_id;
END;

PRAGMA user_version = 24;
