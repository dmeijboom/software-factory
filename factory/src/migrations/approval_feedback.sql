ALTER TABLE versions ADD COLUMN approval_feedback TEXT CHECK (approval_feedback IS NULL OR state = 'approved');
ALTER TABLE revisions ADD COLUMN approval_feedback TEXT CHECK (approval_feedback IS NULL OR state = 'approved');
PRAGMA user_version = 31;
