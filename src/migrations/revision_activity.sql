ALTER TABLE revisions ADD COLUMN fixing_until INTEGER;
ALTER TABLE revisions ADD COLUMN revision_limit_reached INTEGER NOT NULL DEFAULT 0;
PRAGMA user_version = 17;
