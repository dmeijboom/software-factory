use std::{path::PathBuf, process::Stdio, sync::Arc, time::Duration};

use axum::{
    Form,
    extract::{Extension, State},
    response::{Html, IntoResponse, Redirect, Response},
};
use maud::html;
use rusqlite::{OptionalExtension, TransactionBehavior};
use serde::Deserialize;
use tokio::process::Command;

use crate::{
    adoption,
    agent_config::{Config, WebConfig},
    git, revisions,
    store::{Error, RunOwner, Store},
};

use super::{
    WebError,
    components::{ButtonStyle, card, review_notice, submit_button},
    review_layout,
};

#[derive(Deserialize)]
pub(super) struct Input {
    pr_url: String,
}

pub(super) async fn form() -> Html<String> {
    page("", None)
}

fn page(url: &str, error: Option<&str>) -> Html<String> {
    review_layout(
        "Adopt GitHub PR",
        html! {
            @if let Some(error) = error {
                (review_notice("Could not adopt this pull request", Some(error), None))
            }
            (card(Some("adopt-card"), Some("adopt-heading"), html! {
                h1 id="adopt-heading" { "Adopt GitHub PR" }
                p { "Review a pinned snapshot of an existing PR without creating a plan or posting to GitHub." }
            }, html! {
                div {
                    form.adopt-form method="post" action="/adopt" {
                        div.field {
                            label.label for="pr-url" { "GitHub pull request URL" }
                            input.input id="pr-url" name="pr_url" type="url" required maxlength="512"
                                placeholder="https://github.com/owner/repo/pull/123" value=(url);
                        }
                        (submit_button("Adopt pull request", ButtonStyle::Primary, None, false))
                    }
                }
            }))
        },
        false,
        "Overview",
    )
}

pub(super) async fn submit(
    State(db): State<Store>,
    config: Option<Extension<WebConfig>>,
    checks: Option<Extension<Arc<Config>>>,
    Form(input): Form<Input>,
) -> Response {
    match adopt(
        db,
        config.map(|Extension(config)| config).unwrap_or_default(),
        checks.map(|Extension(checks)| checks),
        input.pr_url.trim(),
    )
    .await
    {
        Ok(id) => Redirect::to(&format!("/revisions/{id}")).into_response(),
        Err(error @ (Error::Invalid(_) | Error::Conflict(_))) => {
            let status = if matches!(error, Error::Conflict(_)) {
                axum::http::StatusCode::CONFLICT
            } else {
                axum::http::StatusCode::UNPROCESSABLE_ENTITY
            };
            (status, page(&input.pr_url, Some(&error.to_string()))).into_response()
        }
        Err(error) => WebError::from(error).into_response(),
    }
}

#[derive(Deserialize)]
struct Pull {
    title: String,
    user: Option<PullAuthor>,
    body: Option<String>,
    head: Head,
    base: Base,
}

#[derive(Deserialize)]
struct PullAuthor {
    login: String,
}

#[derive(Deserialize)]
struct Head {
    sha: String,
    #[serde(rename = "ref")]
    branch: String,
}

#[derive(Deserialize)]
struct Base {
    sha: String,
    #[serde(rename = "ref")]
    branch: String,
    repo: Repository,
}

#[derive(Deserialize)]
struct Repository {
    full_name: String,
    private: bool,
    visibility: Option<String>,
}

async fn run(command: &mut Command, failure: &'static str) -> Result<Vec<u8>, Error> {
    let output = tokio::time::timeout(
        Duration::from_secs(60),
        command
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output(),
    )
    .await
    .map_err(|_| Error::Invalid("Fetching the PR snapshot timed out. Try again."))?
    .map_err(|_| Error::Invalid(failure))?;
    if !output.status.success() {
        return Err(Error::Invalid(failure));
    }
    Ok(output.stdout)
}

async fn adopt(
    db: Store,
    config: WebConfig,
    checks: Option<Arc<Config>>,
    url: &str,
) -> Result<i64, Error> {
    let (slug, number) = adoption::pull(url)
        .filter(|_| url.len() <= 512)
        .ok_or(Error::Invalid(
            "Use a GitHub pull request URL: https://github.com/owner/repo/pull/123.",
        ))?;
    let repo = format!("https://github.com/{slug}");
    let pr_url = format!("{repo}/pull/{number}");
    let failure = "Could not read the PR from GitHub. Check the URL and GitHub CLI credentials on the Factory host.";
    let data = run(
        Command::new("gh").env("GH_PROMPT_DISABLED", "1").args([
            "api",
            "--hostname",
            "github.com",
            &format!("repos/{slug}/pulls/{number}"),
        ]),
        failure,
    )
    .await?;
    let pull: Pull = serde_json::from_slice(&data).map_err(|_| Error::Invalid(failure))?;
    if !pull.base.repo.full_name.eq_ignore_ascii_case(&slug) {
        return Err(Error::Invalid(
            "Use the PR URL for the repository’s current name.",
        ));
    }
    let restricted = pull.base.repo.private
        || pull
            .base
            .repo
            .visibility
            .as_deref()
            .is_some_and(|visibility| visibility != "public");
    if restricted && !config.allows_private_repo(&slug) {
        return Err(Error::Invalid(
            "This private repository is not enabled for web adoption on the Factory host.",
        ));
    }
    let target_ref = format!("refs/heads/{}", pull.base.branch);
    let pr_ref = format!("refs/pull/{number}/head:refs/software-factory/pulls/{number}/head");
    run(
        Command::new("git").args(["check-ref-format", &target_ref]),
        "Invalid PR target branch.",
    )
    .await?;

    let lookup = pr_url.clone();
    let previous = db
        .run(move |conn| {
            let ticket: Option<String> = conn
                .query_row(
                    "SELECT ticket_id FROM changes WHERE pr_url = ?1",
                    [&lookup],
                    |row| row.get(0),
                )
                .optional()?;
            ticket
                .map(|id| {
                    revisions::latest_status(conn, &id)
                        .map(|status| status.map(|value| (id, value)))
                })
                .transpose()
                .map(Option::flatten)
        })
        .await?;
    if let Some((ticket_id, status)) = &previous {
        if status.head_sha == pull.head.sha
            && status.target_sha == pull.base.sha
            && status.target_ref == target_ref
        {
            let id = status.revision_id;
            let root = status.worktree_root.clone();
            let ticket_id = ticket_id.clone();
            db.run(move |conn| {
                adoption::validate_source_branch(&pull.head.branch)?;
                let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
                if revisions::latest_id(&tx, &ticket_id)? != Some(id) {
                    return Err(Error::Conflict("The review changed while syncing. Try again."));
                }
                tx.execute(
                    "UPDATE revisions SET source_branch = ?1 WHERE id = ?2 AND source_branch IS NOT ?1",
                    rusqlite::params![pull.head.branch, id],
                )?;
                if let Some(author) = pull.user {
                    adoption::backfill_author(&tx, id, &author.login)?;
                }
                if let Some(config) = checks {
                    crate::check_worker::enqueue(&tx, &config, RunOwner::Revision(id), &root)?;
                }
                tx.commit()?;
                Ok(())
            }).await?;
            return Ok(id);
        }
    }
    let root = match &previous {
        Some((_, status)) => PathBuf::from(&status.worktree_root),
        None => {
            let dir = db.adoption_dir().join(&slug);
            let failure = "Could not prepare Factory’s GitHub snapshot checkout.";
            tokio::fs::create_dir_all(&dir)
                .await
                .map_err(|_| Error::Invalid(failure))?;
            let dir = tokio::fs::canonicalize(dir)
                .await
                .map_err(|_| Error::Invalid(failure))?;
            if !dir.join(".git/config").is_file() {
                run(
                    Command::new("git")
                        .current_dir(&dir)
                        .args(["init", "--quiet", "--template="]),
                    failure,
                )
                .await?;
            }
            run(
                Command::new("git").current_dir(&dir).args([
                    "config",
                    "--local",
                    "remote.origin.url",
                    &repo,
                ]),
                failure,
            )
            .await?;
            dir
        }
    };
    let root = root
        .to_str()
        .ok_or(Error::Invalid(
            "The Git snapshot checkout path must be UTF-8.",
        ))?
        .to_owned();
    git::RequesterWorktree::SubmittedRoot.validate(&root)?;
    if git::common_dir(root.as_ref())
        .and_then(|dir| git::github_origin(&dir))
        .as_deref()
        != Some(&slug)
    {
        return Err(Error::Invalid(
            "The stored Git checkout no longer matches the PR repository.",
        ));
    }
    let mut fetch = Command::new("git");
    fetch
        .current_dir(&root)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GH_PROMPT_DISABLED", "1")
        .args([
            "-c",
            "credential.helper=",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "protocol.allow=never",
            "-c",
            "protocol.https.allow=always",
        ]);
    if restricted {
        fetch.args([
            "-c",
            "credential.https://github.com.helper=!gh auth git-credential",
        ]);
    }
    fetch.args([
        "fetch",
        "--no-tags",
        "--no-recurse-submodules",
        "--no-auto-maintenance",
        "--no-write-fetch-head",
        "--refmap=",
        "--",
        &repo,
        &target_ref,
        &format!("+{pr_ref}"),
    ]);
    run(
        &mut fetch,
        "Could not fetch the PR head and base branch from GitHub.",
    )
    .await?;

    let (ticket_id, expected_revision, kaneo) = match previous {
        Some((id, status)) => (
            id,
            Some(status.revision_id),
            status.adoption.ok_or(Error::NotFound)?.kaneo,
        ),
        None => (format!("{slug}#{number}"), None, Default::default()),
    };
    let body = pull
        .body
        .as_deref()
        .map(str::trim)
        .filter(|body| !body.is_empty())
        .unwrap_or("No description provided.");
    let summary = format!(
        "[GitHub pull request]({pr_url}) · PR description\n\n{}",
        &body[..body.floor_char_boundary(15_500)]
    );
    let input = adoption::Submission {
        ticket_id,
        source: adoption::Source {
            pr_url,
            kaneo,
            title: pull.title,
            author_login: pull.user.map(|author| author.login),
            summary,
        },
        worktree_root: root,
        idempotency_key: format!(
            "web-{}-{}-{}-{}",
            expected_revision.unwrap_or_default(),
            pull.head.sha,
            pull.base.sha,
            pull.base.branch
        ),
        head_sha: pull.head.sha,
        source_branch: Some(pull.head.branch),
        target_sha: pull.base.sha,
        target_branch: pull.base.branch,
        expected_revision,
    };
    db.run(move |conn| {
        adoption::submit(
            conn,
            input,
            git::RequesterWorktree::SubmittedRoot,
            checks.as_deref(),
        )
    })
    .await
    .map(|status| status.revision_id)
}
