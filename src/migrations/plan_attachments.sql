CREATE TABLE plan_attachments (
    version_id INTEGER NOT NULL REFERENCES versions(id),
    position INTEGER NOT NULL,
    name TEXT NOT NULL,
    media_type TEXT,
    url TEXT,
    data BLOB,
    PRIMARY KEY (version_id, position),
    UNIQUE (version_id, name),
    CHECK (
        (media_type IS NULL AND url IS NOT NULL AND data IS NULL) OR
        (media_type IS NOT NULL AND url IS NULL AND data IS NOT NULL)
    )
);
PRAGMA user_version = 16;
