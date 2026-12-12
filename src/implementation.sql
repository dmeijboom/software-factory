CREATE TABLE implementation_runs (
    plan_version_id INTEGER PRIMARY KEY REFERENCES versions(id) ON DELETE CASCADE,
    progress TEXT,
    continuations INTEGER NOT NULL DEFAULT 0,
    unchanged INTEGER NOT NULL DEFAULT 0,
    blocker TEXT
);
PRAGMA user_version = 11;
