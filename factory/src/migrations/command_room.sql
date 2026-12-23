CREATE TABLE command_room_activity (
    id INTEGER PRIMARY KEY,
    ticket_id TEXT NOT NULL REFERENCES tickets(id) ON DELETE CASCADE,
    plan_id INTEGER REFERENCES versions(id) ON DELETE CASCADE,
    revision_id INTEGER REFERENCES revisions(id) ON DELETE CASCADE,
    label TEXT NOT NULL,
    occurred_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);

INSERT INTO command_room_activity (ticket_id, plan_id, revision_id, label, occurred_at)
SELECT * FROM (
    SELECT ticket_id, id, NULL, 'Plan submitted', submitted_at FROM versions
    UNION ALL SELECT ticket_id, id, NULL,
        CASE state WHEN 'approved' THEN 'Plan approved' ELSE 'Plan changes requested' END, decided_at
        FROM versions WHERE decided_at IS NOT NULL
    UNION ALL SELECT ticket_id, id, NULL, 'Plan cancelled', cancelled_at FROM versions WHERE cancelled_at IS NOT NULL
    UNION ALL SELECT c.ticket_id, r.plan_version_id, r.id, 'Revision submitted', r.submitted_at
        FROM revisions r JOIN changes c ON c.id = r.change_id
    UNION ALL SELECT c.ticket_id, r.plan_version_id, r.id,
        CASE r.state WHEN 'approved' THEN 'Code approved' ELSE 'Code changes requested' END, r.decided_at
        FROM revisions r JOIN changes c ON c.id = r.change_id WHERE r.decided_at IS NOT NULL
) ORDER BY 5;

CREATE TRIGGER command_room_plan_submitted AFTER INSERT ON versions BEGIN
    INSERT INTO command_room_activity (ticket_id, plan_id, label, occurred_at)
        VALUES (NEW.ticket_id, NEW.id, 'Plan submitted', NEW.submitted_at);
END;

CREATE TRIGGER command_room_plan_decided AFTER UPDATE OF state, cancelled_at ON versions
WHEN OLD.state <> NEW.state OR (OLD.cancelled_at IS NULL AND NEW.cancelled_at IS NOT NULL) BEGIN
    INSERT INTO command_room_activity (ticket_id, plan_id, label) VALUES (NEW.ticket_id, NEW.id,
        CASE WHEN NEW.cancelled_at IS NOT NULL THEN 'Plan cancelled'
             WHEN NEW.state = 'approved' THEN 'Plan approved' ELSE 'Plan changes requested' END);
END;

CREATE TRIGGER command_room_revision_submitted AFTER INSERT ON revisions BEGIN
    INSERT INTO command_room_activity (ticket_id, plan_id, revision_id, label, occurred_at)
        SELECT ticket_id, NEW.plan_version_id, NEW.id, 'Revision submitted', NEW.submitted_at
        FROM changes WHERE id = NEW.change_id;
END;

CREATE TRIGGER command_room_revision_decided AFTER UPDATE OF state ON revisions WHEN OLD.state <> NEW.state BEGIN
    INSERT INTO command_room_activity (ticket_id, plan_id, revision_id, label)
        SELECT ticket_id, NEW.plan_version_id, NEW.id,
            CASE NEW.state WHEN 'approved' THEN 'Code approved' ELSE 'Code changes requested' END
        FROM changes WHERE id = NEW.change_id;
END;

CREATE TRIGGER command_room_revision_published AFTER UPDATE OF published_pr_url ON revisions
WHEN OLD.published_pr_url IS NULL AND NEW.published_pr_url IS NOT NULL BEGIN
    INSERT INTO command_room_activity (ticket_id, plan_id, revision_id, label)
        SELECT ticket_id, NEW.plan_version_id, NEW.id, 'PR published' FROM changes WHERE id = NEW.change_id;
END;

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

CREATE TRIGGER command_room_plan_blocker AFTER UPDATE OF blocker ON implementation_runs
WHEN OLD.blocker IS NOT NEW.blocker BEGIN
    INSERT INTO command_room_activity (ticket_id, plan_id, label)
        SELECT ticket_id, id, CASE WHEN NEW.blocker IS NULL THEN 'Implementation resumed' ELSE 'Implementation blocked' END
        FROM versions WHERE id = NEW.plan_version_id;
END;

CREATE TRIGGER command_room_workflow_blocker AFTER UPDATE OF blocker ON workflow_runs
WHEN OLD.blocker IS NOT NEW.blocker BEGIN
    INSERT INTO command_room_activity (ticket_id, label) VALUES (NEW.ticket_id,
        CASE WHEN NEW.blocker IS NULL THEN 'Implementation resumed' ELSE 'Implementation blocked' END);
END;

PRAGMA user_version = 21;
