CREATE TABLE run_provenance (
    id INTEGER PRIMARY KEY,
    plan_version_id INTEGER UNIQUE REFERENCES versions(id) ON DELETE CASCADE,
    revision_id INTEGER UNIQUE REFERENCES revisions(id) ON DELETE CASCADE,
    requester_name TEXT,
    requester_email TEXT,
    agent_name TEXT,
    agent_version TEXT,
    agent_model TEXT,
    agent_session_id TEXT,
    agent_reasoning TEXT,
    mcp_client_name TEXT,
    mcp_client_version TEXT,
    CHECK ((plan_version_id IS NULL) != (revision_id IS NULL))
);

INSERT INTO run_provenance (
    plan_version_id, requester_name, requester_email, agent_name, agent_version,
    agent_model, agent_session_id, agent_reasoning, mcp_client_name, mcp_client_version
)
SELECT id, requester_name, requester_email, agent_name, agent_version,
       agent_model, agent_session_id, agent_reasoning, mcp_client_name, mcp_client_version
FROM versions
WHERE COALESCE(requester_name, requester_email, agent_name, agent_version, agent_model,
               agent_session_id, agent_reasoning, mcp_client_name, mcp_client_version) IS NOT NULL;

ALTER TABLE versions DROP COLUMN requester_name;
ALTER TABLE versions DROP COLUMN requester_email;
ALTER TABLE versions DROP COLUMN agent_name;
ALTER TABLE versions DROP COLUMN agent_version;
ALTER TABLE versions DROP COLUMN agent_model;
ALTER TABLE versions DROP COLUMN agent_session_id;
ALTER TABLE versions DROP COLUMN agent_reasoning;
ALTER TABLE versions DROP COLUMN mcp_client_name;
ALTER TABLE versions DROP COLUMN mcp_client_version;
PRAGMA user_version = 7;
