use std::{env, fs, path::Path};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    adrs, atomic, bounded, checkout, dirty, from_file, git, head,
    review::{self, Report, ReviewCheck},
    sha, stage_workspace, uncredentialed_command,
};

const REPO: &str = "brainpodnl/brainpod";
const ORIGIN: &str = "https://github.com/brainpodnl/brainpod";

#[derive(Deserialize, Serialize)]
struct Review {
    pr: u64,
    base: String,
    head: String,
    checks: Vec<String>,
    incomplete: bool,
}

fn verify_pr(pr: &Value, number: u64, base: &str, head: &str) -> Result<()> {
    ensure!(
        pr["number"] == number
            && pr["state"] == "open"
            && pr["draft"] == false
            && pr["base"]["repo"]["full_name"] == REPO
            && pr["head"]["repo"]["full_name"] == REPO
            && pr["base"]["sha"] == base
            && pr["head"]["sha"] == head,
        "Expected a non-draft brainpodnl/brainpod PR with the exact base and head commits (forks are not enabled)"
    );
    Ok(())
}

fn github(path: &str, token: &str, paginate: bool) -> Result<Value> {
    let mut command = uncredentialed_command("gh");
    command
        .env("GH_TOKEN", token)
        .env("GH_HOST", "github.com")
        .env("GH_PROMPT_DISABLED", "1")
        .args(["api", "--hostname", "github.com"]);
    if paginate {
        command.args(["--paginate", "--slurp"]);
    }
    let data = bounded(command.arg(path), 2 * 1024 * 1024)
        .map_err(|_| anyhow::anyhow!("GitHub review-context request failed: {path}"))?
        .context("GitHub review context exceeded 2 MiB")?;
    Ok(serde_json::from_slice(&data)?)
}

pub(super) fn prepare(checks: &Path, prompts: &Path) -> Result<Value> {
    ensure!(
        env::var("FACTORY_GIT_URL")?.as_str() == ORIGIN,
        "PR review only allows {REPO}"
    );
    let pr: u64 = env::var("FACTORY_PR_NUMBER")?
        .parse()
        .context("Expected a PR number")?;
    let base = env::var("FACTORY_PR_BASE_SHA")?;
    let candidate = env::var("FACTORY_GIT_SHA")?;
    ensure!(
        pr > 0 && [&base, &candidate].iter().all(|s| s.len() == 40 && sha(s)),
        "Expected an exact PR and commit SHAs"
    );
    let token = env::var("GITHUB_TOKEN").context("The Fabro App installation token is required")?;
    let metadata = github(&format!("repos/{REPO}/pulls/{pr}"), &token, false)?;
    verify_pr(&metadata, pr, &base, &candidate)?;
    let comments = github(
        &format!("repos/{REPO}/issues/{pr}/comments?per_page=100"),
        &token,
        true,
    )?;
    let author = metadata["user"]["id"]
        .as_u64()
        .context("Missing PR author")?;
    let decisions: Vec<_> = comments.as_array().context("Missing comment pages")?.iter()
        .flat_map(|page| page.as_array().into_iter().flatten())
        .filter(|comment| comment["user"]["id"] == author || comment["author_association"] == "OWNER")
        .map(|comment| json!({"author":comment["user"]["login"],"body":comment["body"],"url":comment["html_url"]}))
        .collect();
    checkout::prepare()?;
    let (cwd, state) = stage_workspace()?;
    let evidence = cwd.join("review-evidence");
    fs::create_dir(&evidence).context("PR already uses the reserved review-evidence directory")?;
    let merge_base = git(&["merge-base", &base, &candidate])?;
    let (paths, files, incomplete) = review::snapshot(&merge_base, &candidate)?;
    let (adrs, truncated) = adrs(&base)?;
    let checks = ReviewCheck::load(checks, prompts)?;
    let mut selected = Vec::new();
    let mut context = serde_json::Map::new();
    for check in checks.into_iter().filter(|check| {
        check.id != "plan-alignment"
            && (check.always || paths.iter().any(|path| check.matches(path)))
    }) {
        let changed_paths: Vec<_> = paths.iter().filter(|path| check.matches(path)).collect();
        let diff: Vec<_> = files
            .iter()
            .filter(|file| check.matches(&file.path))
            .collect();
        atomic(
            &evidence.join(format!("input-{}.json", check.id)),
            &json!({
                "repo": REPO, "pr": pr, "review_kind": "adopted_pr", "base": merge_base,
                "target_base": base, "head": candidate, "changed_paths": changed_paths, "diff": diff,
                "diff_incomplete": incomplete, "base_adrs": adrs, "adr_refs_truncated": truncated,
                "pr_title": metadata["title"], "pr_description": metadata["body"], "review_decisions": decisions
            }),
        )?;
        context.insert(
            format!("pr_check_{}", check.id.replace('-', "_")),
            json!("yes"),
        );
        selected.push(check.id);
    }
    ensure!(!selected.is_empty(), "No applicable PR review checks");
    atomic(
        &state.join("pr-review.json"),
        &Review {
            pr,
            base,
            head: candidate,
            checks: selected,
            incomplete: incomplete || truncated || paths.is_empty(),
        },
    )?;
    Ok(Value::Object(context))
}

pub(super) fn finish() -> Result<Value> {
    let (cwd, state) = stage_workspace()?;
    let review: Review = from_file(&state.join("pr-review.json"))?;
    ensure!(
        head()? == review.head && !dirty()?,
        "A review agent modified the pinned checkout"
    );
    let evidence = cwd.join("review-evidence");
    ensure!(
        evidence.symlink_metadata()?.file_type().is_dir(),
        "Invalid evidence directory"
    );
    let mut checks = vec![];
    let mut missing_or_invalid = vec![];
    for id in &review.checks {
        let file = evidence.join(format!("result-{id}.json"));
        let result = (|| -> Result<_> {
            let metadata = file.symlink_metadata()?;
            ensure!(
                metadata.is_file() && metadata.len() <= 128 * 1024,
                "Invalid report file"
            );
            from_file::<Report>(&file)?.into_check(id.clone())
        })();
        match result {
            Ok(check) => checks.push(check),
            Err(_) => missing_or_invalid.push(id),
        }
    }
    let verdict = if review.incomplete || !missing_or_invalid.is_empty() {
        "incomplete"
    } else if checks.iter().any(|check| check.status == "findings") {
        "failure"
    } else {
        "success"
    };
    atomic(
        &evidence.join("pr-review.json"),
        &json!({"repo":REPO,"revision":review,"verdict":verdict,"checks":checks,"missing_or_invalid":missing_or_invalid}),
    )?;
    Ok(json!({"pr_review_verdict":verdict}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifies_repository_revision_and_pr_state() {
        let pr = json!({"number":1,"state":"open","draft":false,
            "base":{"repo":{"full_name":REPO},"sha":"old"},
            "head":{"repo":{"full_name":REPO},"sha":"new"}});
        assert!(verify_pr(&pr, 1, "old", "new").is_ok());
        assert!(verify_pr(&pr, 2, "old", "new").is_err());
        assert!(verify_pr(&pr, 1, "old", "stale").is_err());
        for path in ["base", "head"] {
            let mut other = pr.clone();
            other[path]["repo"]["full_name"] = json!("other/brainpod");
            assert!(verify_pr(&other, 1, "old", "new").is_err());
        }
        let mut draft = pr;
        draft["draft"] = json!(true);
        assert!(verify_pr(&draft, 1, "old", "new").is_err());
    }
}
