use std::{
    env,
    ffi::OsString,
    fs, io,
    os::unix::{fs::MetadataExt, process::CommandExt},
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};

use crate::{git, head, uncredentialed_command, workspace};

fn valid_origin(origin: &str) -> bool {
    origin
        .strip_prefix("https://github.com/")
        .and_then(|path| path.split_once('/'))
        .is_some_and(|(owner, repo)| {
            [owner, repo].into_iter().all(|part| {
                !part.is_empty()
                    && !matches!(part, "." | "..")
                    && part
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
            })
        })
}

fn config_isolated_git() -> Command {
    let mut command = uncredentialed_command("git");
    command
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1");
    command
}

fn github_git(token: Option<&str>) -> Command {
    let mut command = config_isolated_git();
    command
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_TRACE_REDACT", "1")
        .args([
            "-c",
            "credential.helper=",
            "-c",
            "http.followRedirects=false",
        ]);
    if let Some(token) = token.filter(|token| !token.is_empty()) {
        command
            .env(
                "FACTORY_GITHUB_AUTHORIZATION",
                format!(
                    "Authorization: Basic {}",
                    STANDARD.encode(format!("x-access-token:{token}"))
                ),
            )
            .arg("--config-env=http.https://github.com/.extraHeader=FACTORY_GITHUB_AUTHORIZATION");
    }
    command
}

fn claim_checkout(workspace: &Path, workspaces: &Path) -> Result<()> {
    let uid = rustix::process::geteuid().as_raw();
    ensure!(
        fs::metadata(workspace)?.uid() == uid && fs::metadata(workspaces)?.uid() == uid,
        "New checkouts require a Fabro-owned $FABRO_HOME/workspaces/<run-id> directory"
    );
    let mut marker = workspace.as_os_str().to_os_string();
    marker.push(".checkout-started");
    match fs::create_dir(PathBuf::from(marker)) {
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => anyhow::bail!(
            "Checkout was already attempted for this run but its Git workspace is missing. Start a new run to recreate it."
        ),
        result => Ok(result?),
    }
}

pub(super) fn launch(program: OsString, args: Vec<OsString>) -> Result<()> {
    let origin = env::var("FACTORY_GIT_URL").context("FACTORY_GIT_URL is required")?;
    let commit = env::var("FACTORY_GIT_SHA").context("FACTORY_GIT_SHA is required")?;
    ensure!(
        valid_origin(&origin)
            && commit.len() == 40
            && commit
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
        "Set FACTORY_GIT_URL to a GitHub HTTPS repository and FACTORY_GIT_SHA to its exact commit"
    );
    let (cwd, workspaces) = workspace()?;
    match fs::symlink_metadata(cwd.join(".git")) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            claim_checkout(&cwd, &workspaces)?;
            let token = env::var("GITHUB_TOKEN").ok();
            ensure!(
                github_git(token.as_deref())
                    .args(["clone", "--quiet", "--no-checkout", "--", &origin, "."])
                    .status()?
                    .success(),
                "Could not clone the pinned GitHub repository"
            );
            if !uncredentialed_command("git")
                .args(["cat-file", "-e", &format!("{commit}^{{commit}}")])
                .stderr(std::process::Stdio::null())
                .status()?
                .success()
            {
                ensure!(
                    github_git(token.as_deref())
                        .args(["fetch", "--quiet", "--no-tags", "origin", &commit])
                        .status()?
                        .success(),
                    "Could not fetch the pinned GitHub commit"
                );
            }
            ensure!(
                config_isolated_git()
                    .args([
                        "-c",
                        "core.hooksPath=/dev/null",
                        "checkout",
                        "--quiet",
                        "--detach",
                        &commit
                    ])
                    .status()?
                    .success(),
                "Could not check out the pinned GitHub commit"
            );
        }
        result => {
            result?;
        }
    }

    let matches = || -> Result<bool> {
        let actual_origin = git(&["config", "--local", "--get", "remote.origin.url"])?;
        Ok(git(&["rev-parse", "--show-toplevel"])?
            == cwd.to_str().context("Invalid workspace path")?
            && actual_origin.strip_suffix(".git").unwrap_or(&actual_origin)
                == origin.strip_suffix(".git").unwrap_or(&origin)
            && head()? == commit)
    };
    ensure!(
        matches().unwrap_or(false),
        "Existing Fabro workspace does not match the requested repository and pinned commit; it was not changed"
    );

    Err(uncredentialed_command(program)
        .env_remove("FACTORY_GITHUB_AUTHORIZATION")
        .env("INITIAL_AGENT_MODE", "workspace-write")
        .args(args)
        .exec())
    .context("Could not start the Fabro agent")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allows_only_clean_github_repository_urls() {
        for (origin, valid) in [
            ("https://github.com/owner/example.git", true),
            ("https://github.com/owner/example", true),
            ("https://github.com/owner/example/extra", false),
            ("https://github.com/owner/example?option=value", false),
            ("https://github.com/owner/..", false),
            ("https://github.com//example", false),
            ("https://github.com@other.example/owner/example", false),
        ] {
            assert_eq!(valid_origin(origin), valid, "{origin}");
        }
    }

    #[test]
    fn retry_cannot_reclaim_a_lost_workspace() -> Result<()> {
        let home = tempfile::tempdir()?;
        let workspace = home.path().join("run");
        fs::create_dir(&workspace)?;
        claim_checkout(&workspace, home.path())?;
        fs::remove_dir(&workspace)?;
        fs::create_dir(&workspace)?;
        let error = claim_checkout(&workspace, home.path()).unwrap_err();
        assert!(error.to_string().contains("already attempted"));
        Ok(())
    }
}
