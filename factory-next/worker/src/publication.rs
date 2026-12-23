use std::env;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{Run, atomic, checkout, dirty, git, head, read_review_input, review::State, sha};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct PullRequest {
    schema_version: u32,
    number: u64,
    url: String,
    branch: String,
    base_branch: String,
    head: String,
}

impl PullRequest {
    fn validate(&self, origin: &str, run_id: &str, reference: &str, approved: &str) -> Result<()> {
        let origin = origin.strip_suffix(".git").unwrap_or(origin);
        let branch = reference.strip_prefix("refs/heads/");
        let known_ref = branch.is_some_and(|name| !name.is_empty())
            || reference
                .strip_prefix("refs/tags/")
                .is_some_and(|name| !name.is_empty())
            || sha(reference);
        ensure!(
            self.schema_version == 1
                && self.number > 0
                && self
                    .url
                    .eq_ignore_ascii_case(&format!("{origin}/pull/{}", self.number))
                && self.branch == format!("factory/{}", run_id.to_ascii_lowercase())
                && self.head == approved
                && !self.base_branch.is_empty()
                && self.base_branch != self.branch
                && known_ref
                && branch.is_none_or(|name| name == self.base_branch),
            "PR receipt does not match the approved commit, repository, or branches"
        );
        Ok(())
    }
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    Green,
    Review,
    Blocked,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct CiReport {
    schema_version: u32,
    pr_number: u64,
    approved_head: String,
    head: String,
    outcome: Outcome,
    summary: String,
}

impl CiReport {
    fn validate(&self, pr: &PullRequest, approved: &str) -> Result<()> {
        ensure!(
            self.schema_version == 1
                && self.pr_number == pr.number
                && self.approved_head == approved
                && sha(&self.head)
                && !self.summary.trim().is_empty()
                && self.summary.len() <= 4000,
            "CI result does not match the published PR and approved commit"
        );
        Ok(())
    }
}

pub(super) fn route(run: &Run, mut state: State) -> Result<Value> {
    let approved = state
        .approved_head
        .as_deref()
        .context("Publication requires an approved commit")?;
    ensure!(
        approved == state.head,
        "CI must start from the approved worktree"
    );
    let origin = env::var("FACTORY_GIT_URL").context("FACTORY_GIT_URL is required")?;
    ensure!(
        checkout::valid_origin(&origin),
        "Invalid pinned GitHub origin"
    );
    let reference = env::var("FACTORY_GIT_REF").context("FACTORY_GIT_REF is required")?;
    let id = run
        .cwd
        .file_name()
        .and_then(|value| value.to_str())
        .context("Invalid workspace ID")?;
    let dir = run.evidence()?;
    let mut pr: PullRequest =
        read_review_input(&dir.join("pr.json")).context("No valid PR receipt")?;
    pr.validate(&origin, id, &reference, approved)?;
    let report: CiReport = read_review_input(&dir.join("ci.json")).context("No valid CI result")?;
    report.validate(&pr, approved)?;
    ensure!(
        !matches!(report.outcome, Outcome::Blocked),
        "PR CI is blocked: {}",
        report.summary
    );

    let token = env::var("GITHUB_TOKEN")
        .context("Fabro's GitHub App token is required to verify the PR head")?;
    ensure!(
        checkout::github_git(Some(&token))
            .args([
                "fetch",
                "--quiet",
                "--no-tags",
                "--no-recurse-submodules",
                "--",
                &origin,
                &format!("refs/heads/{}", pr.branch)
            ])
            .status()?
            .success(),
        "Could not fetch the Factory PR branch"
    );
    let remote_head = git(&["rev-parse", "--verify", "FETCH_HEAD^{commit}"])?;
    ensure!(
        remote_head == report.head,
        "The PR head moved after the CI report; do not act on stale checks"
    );
    let repair_count: u32 =
        git(&["rev-list", "--count", &format!("{approved}..{remote_head}")])?.parse()?;
    ensure!(
        git(&["merge-base", approved, &remote_head])? == approved
            && git(&[
                "rev-list",
                "--merges",
                &format!("{approved}..{remote_head}")
            ])?
            .is_empty()
            && repair_count <= 3,
        "The PR head is not a linear continuation of the approved commit within the three-fix budget"
    );
    if matches!(report.outcome, Outcome::Green) {
        return Ok(
            json!({"ci_route":"green", "response.ci":format!("{} — checks passed for {}", pr.url, remote_head)}),
        );
    }

    ensure!(
        git(&[
            "ls-tree",
            "--name-only",
            &remote_head,
            "--",
            "review-evidence"
        ])?
        .is_empty(),
        "PR must not track review artifacts"
    );
    ensure!(
        checkout::config_isolated_git()
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "checkout",
                "--quiet",
                "--detach",
                &remote_head
            ])
            .status()?
            .success()
            && head()? == remote_head
            && !dirty()?,
        "Could not prepare the published PR head for another implementation and review pass"
    );
    pr.head = remote_head.clone();
    atomic(&dir.join("pr.json"), &pr)?;
    atomic(&run.root.join("ci.json"), &report)?;
    state.head = remote_head;
    state.reviewed_head = None;
    state.approved_head = None;
    state.automatic = false;
    atomic(&run.state_path(), &state)?;
    Ok(json!({"ci_route":"review", "response.ci":report.summary}))
}

pub(super) fn feedback(run: &Run) -> Result<Value> {
    let report: CiReport = read_review_input(&run.root.join("ci.json"))?;
    Ok(json!({"pr_number": report.pr_number, "head": report.head, "summary": report.summary}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn receipt_cannot_redirect_publication_to_another_repository_or_branch() {
        let mut pr = PullRequest {
            schema_version: 1,
            number: 12,
            url: "https://github.com/owner/repo/pull/12".into(),
            branch: "factory/01test".into(),
            base_branch: "beta".into(),
            head: "approved".into(),
        };
        let validate = |pr: &PullRequest| {
            pr.validate(
                "https://github.com/owner/repo.git",
                "01TEST",
                "refs/heads/beta",
                "approved",
            )
        };
        assert!(validate(&pr).is_ok());
        pr.base_branch = "main".into();
        assert!(validate(&pr).is_err());
        pr.base_branch = "beta".into();
        pr.url = "https://github.com/another/repo/pull/12".into();
        assert!(validate(&pr).is_err());
    }
}
