use rusqlite::{Connection, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::store::{Error, RunOwner};

#[derive(Debug, Deserialize, PartialEq, schemars::JsonSchema, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Info,
    Low,
    Medium,
    High,
    Critical,
}

impl Severity {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Info => "Info",
            Self::Low => "Low",
            Self::Medium => "Medium",
            Self::High => "High",
            Self::Critical => "Critical",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, JsonSchema, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Disposition {
    #[default]
    NeedsAction,
    FollowUp,
    Duplicate,
}

impl Disposition {
    pub fn needs_action(&self) -> bool {
        *self == Self::NeedsAction
    }
}

#[derive(Debug, Deserialize, PartialEq, JsonSchema, Serialize)]
pub struct FindingIdentity {
    pub title: String,
    pub path: Option<String>,
}

#[derive(Debug, Deserialize, PartialEq, schemars::JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Finding {
    #[serde(default)]
    pub disposition: Disposition,
    pub severity: Severity,
    pub title: String,
    pub evidence: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change_evidence: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duplicate_of: Option<FindingIdentity>,
    pub path: Option<String>,
    pub line: Option<u32>,
    pub adr: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, JsonSchema, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    #[default]
    Submitted,
    Agent,
}

#[derive(
    Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, JsonSchema, Deserialize, Serialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Queued,
    Running,
    Passed,
    Failed,
    Skipped,
    Duplicate,
    Errored,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Passed => "passed",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
            Self::Duplicate => "duplicate",
            Self::Errored => "errored",
        }
    }

    pub fn pending(self) -> bool {
        matches!(self, Self::Queued | Self::Running)
    }
}

#[derive(Debug, PartialEq, JsonSchema, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Check {
    /// Check name, such as a command or a configured review agent.
    pub name: String,
    #[serde(default)]
    pub kind: Kind,
    pub status: Status,
    /// Short result summary, not raw logs or secrets.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub findings: Vec<Finding>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Check {
    pub fn valid_submission(&self) -> bool {
        self.kind == Kind::Submitted
            && matches!(
                self.status,
                Status::Passed | Status::Failed | Status::Skipped
            )
            && self.model.is_none()
            && self.findings.is_empty()
            && self.error.is_none()
            && !self.name.trim().is_empty()
            && self.name.len() <= 256
            && !self.name.chars().any(char::is_control)
            && self
                .details
                .as_ref()
                .is_none_or(|details| details.len() <= 4096)
    }
}

pub fn cursor(checks: &[Check]) -> String {
    checks
        .iter()
        .map(|check| check.status.as_str())
        .collect::<Vec<_>>()
        .join(",")
}

pub fn save_submitted(
    conn: &Connection,
    owner: RunOwner,
    checks: &[Check],
) -> rusqlite::Result<()> {
    let (plan, revision) = owner.ids();
    let mut statement = conn.prepare("INSERT INTO checks (plan_version_id, revision_id, kind, name, status, details) VALUES (?1, ?2, 'submitted', ?3, ?4, ?5)")?;
    for check in checks {
        statement.execute(params![
            plan,
            revision,
            check.name,
            check.status.as_str(),
            check.details
        ])?;
    }
    Ok(())
}

pub fn list(conn: &Connection, owner: RunOwner) -> rusqlite::Result<Vec<Check>> {
    conn.prepare("SELECT name, kind, status, details, json_extract(profile_json, '$.model'), findings_json, error FROM checks WHERE plan_version_id = ?1 OR revision_id = ?2 ORDER BY kind = 'agent', id")?
        .query_map(owner.ids(), |row| {
            let kind = match row.get_ref(1)?.as_str()? {
                "agent" => Kind::Agent,
                "submitted" => Kind::Submitted,
                _ => return Err(rusqlite::Error::InvalidQuery),
            };
            let status = match row.get_ref(2)?.as_str()? {
                "queued" => Status::Queued,
                "running" => Status::Running,
                "passed" => Status::Passed,
                "failed" => Status::Failed,
                "skipped" => Status::Skipped,
                "duplicate" => Status::Duplicate,
                "errored" => Status::Errored,
                _ => return Err(rusqlite::Error::InvalidQuery),
            };
            Ok(Check {
                name: row.get(0)?, kind, status, details: row.get(3)?, model: row.get(4)?,
                findings: if matches!(row.get_ref(5)?, rusqlite::types::ValueRef::Null) { Vec::new() } else { decode(row, 5)? },
                error: row.get(6)?,
            })
        })?.collect()
}

pub fn encode(value: &impl Serialize) -> Result<String, Error> {
    serde_json::to_string(value)
        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)).into())
}

pub fn decode<T: serde::de::DeserializeOwned>(
    row: &rusqlite::Row<'_>,
    column: usize,
) -> rusqlite::Result<T> {
    serde_json::from_str(row.get_ref(column)?.as_str()?).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            column,
            rusqlite::types::Type::Text,
            Box::new(error),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn consolidates_existing_agent_and_submitted_checks() -> rusqlite::Result<()> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(
            "PRAGMA foreign_keys=ON;
             CREATE TABLE versions (id INTEGER PRIMARY KEY);
             CREATE TABLE revisions (id INTEGER PRIMARY KEY, checks_json TEXT CHECK (json_valid(checks_json)));
             INSERT INTO versions VALUES (1);
             INSERT INTO revisions VALUES (1, '[{\"name\":\"cargo test\",\"status\":\"passed\",\"details\":\"19 tests\"},{\"name\":\"lint\",\"status\":\"skipped\"}]');",
        )?;
        conn.execute_batch(include_str!("migrations/agent_runs.sql"))?;
        conn.execute_batch(include_str!("migrations/plan_agent_runs.sql"))?;
        conn.execute_batch(
            "INSERT INTO agent_runs (plan_version_id, revision_id, agent, profile_json, git_dir, adr_paths_json, state, findings_json, lease_until)
             VALUES (1, NULL, 'plan-review', '{\"model\":\"pi/test\"}', '/repo/.git', '[]', 'completed',
                     '{\"summary\":\"One concern\",\"findings\":[{\"severity\":\"high\",\"title\":\"Issue\",\"evidence\":\"Evidence\"}]}', NULL),
                    (NULL, 1, 'clean-review', '{}', '/repo/.git', '[]', 'completed', '[]', NULL),
                    (NULL, 1, 'running-review', '{}', '/repo/.git', '[]', 'running', NULL, 42);",
        )?;
        conn.execute_batch(include_str!("migrations/checks.sql"))?;
        let plan = list(&conn, RunOwner::Plan(1))?;
        assert_eq!(plan[0].kind, Kind::Agent);
        assert_eq!(plan[0].status, Status::Failed);
        assert_eq!(plan[0].details.as_deref(), Some("One concern"));
        assert_eq!(plan[0].model.as_deref(), Some("pi/test"));
        assert_eq!(plan[0].findings[0].title, "Issue");
        let revision = list(&conn, RunOwner::Revision(1))?;
        assert_eq!(
            revision
                .iter()
                .map(|check| (check.kind, check.status))
                .collect::<Vec<_>>(),
            [
                (Kind::Submitted, Status::Passed),
                (Kind::Submitted, Status::Skipped),
                (Kind::Agent, Status::Passed),
                (Kind::Agent, Status::Running),
            ]
        );
        assert_eq!(revision[0].details.as_deref(), Some("19 tests"));
        assert_eq!(
            conn.query_row(
                "SELECT lease_until FROM checks WHERE status = 'running'",
                [],
                |row| row.get::<_, i64>(0)
            )?,
            42
        );
        assert!(conn.prepare("SELECT * FROM agent_runs").is_err());
        assert!(conn.prepare("SELECT checks_json FROM revisions").is_err());
        assert_eq!(conn.execute("DELETE FROM versions WHERE id = 1", [])?, 1);
        assert!(list(&conn, RunOwner::Plan(1))?.is_empty());
        Ok(())
    }
}
