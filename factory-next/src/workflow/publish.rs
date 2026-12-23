use std::{env, path::Path, process::Command};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Run, git, review::State};

fn github_repo(url: &str) -> Option<&str> {
    let repo = url
        .strip_prefix("https://github.com/")
        .or_else(|| url.strip_prefix("git@github.com:"))
        .or_else(|| url.strip_prefix("ssh://git@github.com/"))?;
    let repo = repo.strip_suffix(".git").unwrap_or(repo);
    let (owner, name) = repo.split_once('/')?;
    let valid = |part: &str| {
        !matches!(part, "" | "." | "..")
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    };
    (valid(owner) && valid(name)).then_some(repo)
}

pub(super) fn configure_agent(cmd: &mut Command, gh: &Path) -> Result<()> {
    let token = env::var("GITHUB_TOKEN").context("Fabro did not provide a GitHub App token")?;
    ensure!(
        token.starts_with("ghs_"),
        "PR publication requires a GitHub App installation token"
    );
    let path = env::join_paths(
        std::iter::once(
            gh.parent()
                .context("missing gh binary directory")?
                .to_path_buf(),
        )
        .chain(env::split_paths(&env::var_os("PATH").unwrap_or_default())),
    )?;
    cmd.env("PATH", path)
        .env("GH_TOKEN", token)
        .env("GH_HOST", "github.com")
        .env("GH_PROMPT_DISABLED", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .envs([
            ("GIT_CONFIG_COUNT", "2"),
            ("GIT_CONFIG_KEY_0", "credential.helper"),
            ("GIT_CONFIG_VALUE_0", ""),
            ("GIT_CONFIG_KEY_1", "credential.https://github.com.helper"),
            ("GIT_CONFIG_VALUE_1", "!gh auth git-credential"),
        ]);
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PullRequest {
    url: String,
    state: String,
    head_ref_oid: String,
    head_ref_name: String,
    is_cross_repository: bool,
}

impl PullRequest {
    fn verify(&self, repo: &str, branch: &str, head: &str) -> Result<()> {
        ensure!(
            self.state == "OPEN"
                && !self.is_cross_repository
                && self.head_ref_name == branch
                && self.head_ref_oid == head,
            "GitHub did not report an open PR for the exact approved revision"
        );
        ensure!(
            self.url
                .strip_prefix("https://github.com/")
                .and_then(|path| path.split_once("/pull/"))
                .is_some_and(|(path, number)| path.eq_ignore_ascii_case(repo)
                    && !number.is_empty()
                    && number.bytes().all(|b| b.is_ascii_digit())),
            "GitHub returned an unexpected PR URL"
        );
        Ok(())
    }
}

pub(super) fn run(run: &Run, state: &State, plan: &str, prompt: &str) -> Result<Value> {
    let origin = git(&["remote", "get-url", "origin"])?;
    let repo = github_repo(&origin).context("PR publication requires a github.com origin")?;
    let branch = format!("factory-next/{}", run.opts.key);
    let input = format!(
        "{prompt}\n\nApproved publication data:\n{}",
        json!({
            "repository": repo,
            "push_url": format!("https://github.com/{repo}.git"),
            "branch": branch,
            "approved_commit": state.head,
            "approved_plan": plan,
            "verification": state.verification,
        })
    );
    run.call(Some(&run.cwd), true, &input, None, crate::MAX_PLAN)?;

    let gh = run
        .opts
        .gh
        .as_deref()
        .context("missing --gh for PR publication")?;
    let mut command = Command::new(gh);
    configure_agent(&mut command, gh)?;
    let result = command
        .args([
            "pr",
            "view",
            &branch,
            "--repo",
            repo,
            "--json",
            "url,state,headRefOid,headRefName,isCrossRepository",
        ])
        .output()
        .context("check the agent's pull request with gh")?;
    ensure!(
        result.status.success(),
        "The agent did not leave a verifiable PR for {repo}:{branch}"
    );
    let pr: PullRequest = serde_json::from_slice(&result.stdout)?;
    pr.verify(repo, &branch, &state.head)?;
    Ok(json!({"response.publish": format!("Pull request: {}", pr.url), "pull_request_url": pr.url}))
}

#[cfg(test)]
mod tests {
    use super::{PullRequest, github_repo};

    #[test]
    fn publication_accepts_only_github_repository_urls() {
        assert_eq!(github_repo("git@github.com:org/repo.git"), Some("org/repo"));
        assert_eq!(github_repo("https://github.com/org/repo"), Some("org/repo"));
        for url in [
            "https://github.com.evil/org/repo",
            "https://github.com/org/repo/other",
            "https://github.com/org/..",
            "https://user@github.com/org/repo",
        ] {
            assert_eq!(github_repo(url), None, "{url}");
        }
    }

    #[test]
    fn agent_must_leave_an_open_pr_for_the_approved_commit() {
        let mut pr = PullRequest {
            url: "https://github.com/org/repo/pull/42".into(),
            state: "OPEN".into(),
            head_ref_oid: "approved".into(),
            head_ref_name: "factory-next/test".into(),
            is_cross_repository: false,
        };
        assert!(
            pr.verify("org/repo", "factory-next/test", "approved")
                .is_ok()
        );
        assert!(
            pr.verify("org/repo", "factory-next/test", "different")
                .is_err()
        );
        assert!(pr.verify("org/repo", "other", "approved").is_err());
        pr.state = "MERGED".into();
        assert!(
            pr.verify("org/repo", "factory-next/test", "approved")
                .is_err()
        );
    }
}
