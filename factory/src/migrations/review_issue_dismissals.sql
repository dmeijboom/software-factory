CREATE TABLE review_issue_dismissals (
    issue_id INTEGER PRIMARY KEY REFERENCES review_issues(id) ON DELETE CASCADE,
    revision_id INTEGER NOT NULL REFERENCES revisions(id),
    reviewer TEXT NOT NULL,
    dismissed_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);
PRAGMA user_version = 28;
