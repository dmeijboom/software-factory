CREATE TABLE revision_attachments (
    revision_id INTEGER NOT NULL REFERENCES revisions(id),
    position INTEGER NOT NULL,
    name TEXT NOT NULL,
    media_type TEXT,
    url TEXT,
    data BLOB,
    PRIMARY KEY (revision_id, position),
    UNIQUE (revision_id, name),
    CHECK (
        (media_type IS NULL AND url IS NOT NULL AND data IS NULL) OR
        (media_type IS NOT NULL AND url IS NULL AND data IS NOT NULL)
    )
);
CREATE TABLE plan_comments (
    id INTEGER PRIMARY KEY,
    version_id INTEGER NOT NULL REFERENCES versions(id),
    author TEXT NOT NULL,
    body TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);
CREATE INDEX plan_comments_by_revision ON plan_comments(version_id, id);
PRAGMA user_version = 29;
