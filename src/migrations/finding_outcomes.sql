CREATE TABLE finding_outcomes (
    revision_id INTEGER NOT NULL REFERENCES revisions(id) ON DELETE CASCADE,
    check_id INTEGER NOT NULL REFERENCES checks(id) ON DELETE CASCADE,
    finding_index INTEGER NOT NULL,
    outcome TEXT NOT NULL CHECK(outcome IN ('verified', 'accepted', 'deferred')),
    note TEXT NOT NULL,
    follow_up_url TEXT,
    reviewer TEXT NOT NULL,
    PRIMARY KEY (revision_id, check_id, finding_index)
);
PRAGMA user_version = 25;
