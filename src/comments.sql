CREATE TABLE revision_comments (
    id INTEGER PRIMARY KEY,
    revision_id INTEGER NOT NULL REFERENCES revisions(id),
    author TEXT NOT NULL,
    body TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);
CREATE INDEX revision_comments_by_revision ON revision_comments(revision_id, id);
PRAGMA user_version = 14;
