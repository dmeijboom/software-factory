ALTER TABLE versions ADD COLUMN mcp_client_name TEXT;
ALTER TABLE versions ADD COLUMN mcp_client_version TEXT;
PRAGMA user_version = 5;
