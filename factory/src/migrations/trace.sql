ALTER TABLE versions ADD COLUMN requester_name TEXT;
ALTER TABLE versions ADD COLUMN requester_email TEXT;
ALTER TABLE versions ADD COLUMN agent_name TEXT;
ALTER TABLE versions ADD COLUMN agent_version TEXT;
ALTER TABLE versions ADD COLUMN agent_model TEXT;
ALTER TABLE versions ADD COLUMN cancelled_at TEXT;
ALTER TABLE versions ADD COLUMN cancelled_by TEXT;
ALTER TABLE versions ADD COLUMN cancellation_reason TEXT;
PRAGMA user_version = 3;
