ALTER TABLE revisions ADD COLUMN selected_groups_json TEXT;
PRAGMA user_version = 26;
