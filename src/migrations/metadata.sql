ALTER TABLE versions ADD COLUMN ticket_key TEXT;
ALTER TABLE versions ADD COLUMN ticket_title TEXT;
ALTER TABLE versions ADD COLUMN ticket_url TEXT;
ALTER TABLE versions ADD COLUMN board_id TEXT;
ALTER TABLE versions ADD COLUMN board_name TEXT;
ALTER TABLE versions ADD COLUMN submitted_by TEXT;
ALTER TABLE versions ADD COLUMN reviewed_by TEXT;
PRAGMA user_version = 1;
