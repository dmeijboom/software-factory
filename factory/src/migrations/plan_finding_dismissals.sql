CREATE TABLE plan_finding_dismissals (
    ticket_id TEXT NOT NULL REFERENCES tickets(id),
    fingerprint TEXT NOT NULL,
    version_id INTEGER NOT NULL REFERENCES versions(id),
    reviewer TEXT NOT NULL,
    dismissed_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    PRIMARY KEY (ticket_id, fingerprint)
);
PRAGMA user_version = 30;
