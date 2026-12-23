use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    checks, git, revisions,
    store::{self, Error, Kaneo, RunOwner},
};

#[derive(Debug, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
pub struct Source {
    pub pr_url: String,
    pub kaneo: Kaneo,
    /// GitHub PR title.
    pub title: String,
    /// GitHub login of the PR author (not the commit author or submitter).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author_login: Option<String>,
    /// Markdown: what changed, how it fits the ticket, and open issues. Cite PR and ticket sources.
    pub summary: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct Submission {
    pub ticket_id: String,
    pub source: Source,
    /// Canonical Git checkout of the GitHub PR's base repository on the server host.
    pub worktree_root: String,
    /// GitHub's exact PR head SHA. Fetch refs/pull/<number>/head to refs/software-factory/pulls/<number>/head.
    pub head_sha: String,
    /// GitHub's PR head branch name, without the refs/heads/ prefix.
    pub source_branch: Option<String>,
    /// GitHub's exact PR base-branch tip SHA, available in the checkout.
    pub target_sha: String,
    /// GitHub's PR base branch name, without the refs/heads/ prefix.
    pub target_branch: String,
    /// Omit for initial adoption; otherwise use the exact latest revision ID.
    pub expected_revision: Option<i64>,
    /// Reuse only for retries of the same submission.
    pub idempotency_key: String,
}

pub(crate) fn pull(url: &str) -> Option<(String, u64)> {
    let (repo, number) = url
        .strip_prefix("https://github.com/")?
        .split_once("/pull/")?;
    if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let number = number.parse().ok().filter(|n| *n > 0)?;
    Some((git::github_slug(repo)?, number))
}

pub(crate) fn validate_source_branch(branch: &str) -> Result<(), Error> {
    if branch.len() > 4096
        || !std::process::Command::new("git")
            .args(["check-ref-format", &format!("refs/heads/{branch}")])
            .status()
            .is_ok_and(|status| status.success())
    {
        return Err(Error::Invalid("Invalid PR source branch."));
    }
    Ok(())
}

pub fn submit(
    conn: &mut Connection,
    mut input: Submission,
    worktree: git::RequesterWorktree,
    config: Option<&crate::agent_config::Config>,
) -> Result<revisions::Status, Error> {
    let (slug, number) = pull(&input.source.pr_url).ok_or(Error::Invalid(
        "Use a GitHub pull request URL: https://github.com/owner/repo/pull/123.",
    ))?;
    let repo = format!("https://github.com/{slug}");
    input.source.pr_url = format!("{repo}/pull/{number}");
    let kaneo = &input.source.kaneo;
    if [
        Some(&input.ticket_id),
        Some(&input.idempotency_key),
        Some(&input.worktree_root),
        Some(&input.target_branch),
        Some(&input.source.title),
        input.source.author_login.as_ref(),
        kaneo.ticket_key.as_ref(),
        kaneo.title.as_ref(),
        kaneo.url.as_ref(),
        kaneo.board_id.as_ref(),
        kaneo.board_name.as_ref(),
    ]
    .into_iter()
    .flatten()
    .any(|value| {
        value.trim().is_empty() || value.len() > 4096 || value.chars().any(char::is_control)
    }) || kaneo
        .url
        .as_deref()
        .is_some_and(|url| !store::http_url(url))
        || input.source.summary.trim().is_empty()
        || input.source.summary.len() > 16384
        || !git::full_sha(&input.head_sha)
        || !git::full_sha(&input.target_sha)
    {
        return Err(Error::Invalid(
            "Supply valid ticket metadata, a PR title and summary, and full Git head and target SHAs.",
        ));
    }
    if let Some(branch) = &input.source_branch {
        validate_source_branch(branch)?;
    }
    worktree.validate(&input.worktree_root)?;
    let root = &input.worktree_root;
    if git::common_dir(root.as_ref())
        .and_then(|dir| git::github_origin(&dir))
        .as_deref()
        != Some(&slug)
    {
        return Err(Error::Invalid(
            "Use a Git checkout whose origin matches the PR repository.",
        ));
    }
    let target_ref = format!("refs/heads/{}", input.target_branch);
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let existing = tx
        .query_row(
            "SELECT t.id, t.root, c.pr_url FROM tickets t LEFT JOIN changes c ON c.ticket_id = t.id
         WHERE t.id = ?1 OR c.pr_url = ?2",
            params![input.ticket_id, input.source.pr_url],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                ))
            },
        )
        .optional()?;
    if let Some((ticket, saved_root, url)) = existing {
        if ticket != input.ticket_id
            || &saved_root != root
            || url.as_deref() != Some(&input.source.pr_url)
        {
            return Err(Error::Conflict(
                "This ticket or PR is already bound to another workflow, ticket, or checkout.",
            ));
        }
    }
    let retry = tx.query_row(
        "SELECT r.id, (r.number = COALESCE((SELECT prior.number + 1 FROM revisions prior
            WHERE prior.id = ?3 AND prior.change_id = r.change_id), CASE WHEN ?3 IS NULL THEN 1 ELSE 0 END)), r.source_branch
         FROM revisions r JOIN changes c ON c.id = r.change_id WHERE c.ticket_id = ?1 AND r.idempotency_key = ?2",
        params![input.ticket_id, input.idempotency_key, input.expected_revision],
        |row| Ok((row.get::<_, i64>(0)?, row.get::<_, bool>(1)?, row.get::<_, Option<String>>(2)?)),
    ).optional()?;
    if let Some((id, predecessor_matches, source_branch)) = retry {
        let saved = revisions::status(&tx, id)?;
        // Old callers may retry after Sync PR has filled in the author.
        if input.source.author_login.is_none() {
            input.source.author_login = saved
                .adoption
                .as_ref()
                .and_then(|source| source.author_login.clone());
        }
        if predecessor_matches
            && saved.adoption.as_ref() == Some(&input.source)
            && input
                .source_branch
                .as_ref()
                .is_none_or(|branch| source_branch.as_ref() == Some(branch))
            && saved.target_ref == target_ref
            && saved.head_sha == input.head_sha
            && saved.target_sha == input.target_sha
        {
            return Ok(saved);
        }
        return Err(Error::Conflict(
            "This revision idempotency key was already used with a different payload.",
        ));
    }
    if revisions::latest_id(&tx, &input.ticket_id)? != input.expected_revision {
        return Err(Error::Conflict(
            "Revision changed; fetch its status before adopting this snapshot.",
        ));
    }
    let base = git::adopted_base(
        root,
        number,
        &target_ref,
        &input.target_sha,
        &input.head_sha,
    )?;
    if !git::has_revision_changes(root, &base, &input.head_sha).map_err(Error::Invalid)? {
        return Err(Error::Invalid(
            "No changes between the PR merge base and head.",
        ));
    }
    tx.execute(
        "INSERT INTO tickets (id, repo, root) VALUES (?1, ?2, ?3) ON CONFLICT(id) DO NOTHING",
        params![input.ticket_id, repo, root],
    )?;
    tx.execute(
        "INSERT INTO changes (ticket_id, pr_url) VALUES (?1, ?2) ON CONFLICT(ticket_id) DO NOTHING",
        params![input.ticket_id, input.source.pr_url],
    )?;
    let id = tx.query_row(
        "INSERT INTO revisions (change_id, number, idempotency_key, target_branch, target_sha, base_sha, head_sha, adoption_json, source_branch)
         SELECT c.id, COALESCE((SELECT MAX(number) FROM revisions WHERE change_id = c.id), 0) + 1,
                ?2, ?3, ?4, ?5, ?6, ?7, ?8 FROM changes c WHERE c.ticket_id = ?1 RETURNING id",
        params![input.ticket_id, input.idempotency_key, target_ref, input.target_sha, base, input.head_sha, checks::encode(&input.source)?, input.source_branch],
        |row| row.get(0),
    )?;
    git::retain_snapshot(root, &[&input.target_sha, &base, &input.head_sha])?;
    if let Some(config) = config {
        crate::check_worker::enqueue(&tx, config, RunOwner::Revision(id), root)?;
    }
    let status = revisions::status(&tx, id)?;
    tx.commit()?;
    Ok(status)
}

pub(crate) fn backfill_author(conn: &Connection, id: i64, login: &str) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE revisions SET adoption_json = json_set(adoption_json, '$.author_login', ?1)
         WHERE id = ?2 AND adoption_json IS NOT NULL AND json_extract(adoption_json, '$.author_login') IS NULL",
        params![login, id],
    )?;
    Ok(())
}

pub fn directory(conn: &Connection) -> Result<Vec<(String, String, Source)>, Error> {
    let mut statement = conn.prepare(
        "SELECT t.id, t.repo, r.adoption_json FROM changes c JOIN tickets t ON t.id = c.ticket_id
         JOIN revisions r ON r.change_id = c.id AND r.number = (SELECT MAX(number) FROM revisions WHERE change_id = c.id)
         WHERE c.pr_url IS NOT NULL ORDER BY r.id DESC",
    )?;
    Ok(statement
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, checks::decode(row, 2)?))
        })?
        .collect::<rusqlite::Result<_>>()?)
}
