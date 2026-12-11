ALTER TABLE tickets DROP COLUMN change_id;
ALTER TABLE versions ADD COLUMN git_commit TEXT;
ALTER TABLE versions ADD COLUMN git_branch TEXT;
PRAGMA user_version = 2;
