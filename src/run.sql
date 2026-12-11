ALTER TABLE versions ADD COLUMN agent_session_id TEXT;
ALTER TABLE versions ADD COLUMN agent_reasoning TEXT;
PRAGMA user_version = 4;
