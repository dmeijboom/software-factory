CREATE TABLE review_issues (
    id INTEGER PRIMARY KEY,
    change_id INTEGER NOT NULL REFERENCES changes(id) ON DELETE CASCADE,
    fingerprint TEXT NOT NULL,
    UNIQUE (change_id, fingerprint)
);
CREATE TABLE review_issue_occurrences (
    id INTEGER PRIMARY KEY,
    cause_id INTEGER NOT NULL REFERENCES review_issues(id) ON DELETE CASCADE,
    opened_revision INTEGER NOT NULL REFERENCES revisions(id),
    verified_revision INTEGER REFERENCES revisions(id),
    budget INTEGER NOT NULL,
    UNIQUE (cause_id, opened_revision)
);
CREATE TABLE review_issue_reports (
    revision_id INTEGER NOT NULL REFERENCES revisions(id) ON DELETE CASCADE,
    group_id INTEGER NOT NULL,
    occurrence_id INTEGER NOT NULL REFERENCES review_issue_occurrences(id),
    classification TEXT NOT NULL CHECK(classification IN ('new', 'known', 'recurring', 'ambiguous')),
    source_checks TEXT NOT NULL,
    title TEXT NOT NULL,
    PRIMARY KEY (revision_id, group_id),
    UNIQUE (revision_id, occurrence_id)
);
CREATE TABLE review_issue_attempts (
    revision_id INTEGER NOT NULL REFERENCES revisions(id) ON DELETE CASCADE,
    occurrence_id INTEGER NOT NULL REFERENCES review_issue_occurrences(id),
    PRIMARY KEY (revision_id, occurrence_id)
);
CREATE TABLE review_issue_decisions (
    revision_id INTEGER NOT NULL REFERENCES revisions(id) ON DELETE CASCADE,
    occurrence_id INTEGER NOT NULL REFERENCES review_issue_occurrences(id),
    decision TEXT NOT NULL CHECK(decision IN ('requested', 'accepted')),
    budget INTEGER NOT NULL,
    PRIMARY KEY (revision_id, occurrence_id)
);
CREATE TABLE review_issue_rounds (
    revision_id INTEGER PRIMARY KEY REFERENCES revisions(id) ON DELETE CASCADE,
    introduced INTEGER NOT NULL,
    actionable INTEGER NOT NULL,
    verified INTEGER NOT NULL,
    churn_paused INTEGER NOT NULL CHECK(churn_paused IN (0, 1))
);
CREATE INDEX review_issue_reports_occurrence ON review_issue_reports(occurrence_id, revision_id);
CREATE INDEX review_issue_decisions_occurrence ON review_issue_decisions(occurrence_id, revision_id);
CREATE INDEX review_issue_attempts_occurrence ON review_issue_attempts(occurrence_id, revision_id);
UPDATE revisions SET revision_limit_reached = 0;
PRAGMA user_version = 27;
