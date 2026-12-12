use std::process::Command;

pub fn reviewer_name() -> Option<String> {
    let output = Command::new("git")
        .args(["config", "--get", "user.name"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let name = String::from_utf8(output.stdout).ok()?;
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 120 || name.chars().any(char::is_control) {
        return None;
    }
    Some(name.to_owned())
}

#[derive(Clone, Copy)]
pub enum RequesterWorktree {
    LaunchDirectory,
    SubmittedRoot,
}

impl RequesterWorktree {
    pub fn identity(self, root: &str) -> Result<crate::store::GitIdentity, crate::store::Error> {
        use crate::store::Error;
        self.validate(root)?;
        let read = |key| {
            let output = Command::new("git")
                .current_dir(root)
                .args(["config", "--get", key])
                .output()
                .ok()?;
            if !output.status.success() {
                return None;
            }
            let value = String::from_utf8_lossy(&output.stdout);
            let value = value.trim();
            (!value.is_empty() && value.len() <= 320 && !value.chars().any(char::is_control))
                .then(|| value.to_owned())
        };
        let name = read("user.name").ok_or(Error::Invalid(
            "Set Git user.name in the submitting worktree.",
        ))?;
        let email = read("user.email")
            .filter(|email| !email.chars().any(char::is_whitespace) && email.contains('@'))
            .ok_or(Error::Invalid(
                "Set Git user.email in the submitting worktree.",
            ))?;
        Ok(crate::store::GitIdentity { name, email })
    }

    pub fn validate(self, root: &str) -> Result<(), crate::store::Error> {
        use crate::store::Error;
        if !std::path::Path::new(root).is_absolute() {
            return Err(Error::Invalid(
                "Git worktree root must be an absolute path.",
            ));
        }
        let mut git = Command::new("git");
        if matches!(self, Self::SubmittedRoot) {
            git.current_dir(root);
        }
        let output = git
            .args(["rev-parse", "--show-toplevel"])
            .output()
            .map_err(|_| Error::Invalid("Could not read the submitting Git worktree."))?;
        if !output.status.success() || String::from_utf8_lossy(&output.stdout).trim_end() != root {
            return Err(Error::Invalid(match self {
                Self::LaunchDirectory => {
                    "The stdio MCP server must run in the submitting Git worktree."
                }
                Self::SubmittedRoot => {
                    "Use the canonical Git worktree root on the MCP server host."
                }
            }));
        }
        Ok(())
    }
}

pub struct Repository {
    pub name: String,
    pub github_url: Option<String>,
    pub github_checkout: bool,
}

pub fn github_slug(value: &str) -> Option<String> {
    let (owner, repo) = value.split_once('/')?;
    (is_slug(owner) && is_slug(repo)).then(|| value.to_ascii_lowercase())
}

fn is_slug(value: &str) -> bool {
    !matches!(value, "" | "." | "..")
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

pub fn github_origin(git_dir: &std::path::Path) -> Option<String> {
    let output = Command::new("git")
        .args(["config", "--no-includes", "--null", "--file"])
        .arg(git_dir.join("config"))
        .args(["--get-all", "remote.origin.url"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let url = std::str::from_utf8(&output.stdout)
        .ok()?
        .strip_suffix('\0')?;
    if url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return None;
    }
    repository(url)
        .github_url
        .and_then(|url| github_slug(url.strip_prefix("https://github.com/")?))
}

pub fn repository(value: &str) -> Repository {
    let local = value.starts_with(['/', '.']) || value.starts_with("file://");
    let remote = if local {
        None
    } else if let Some((scheme, rest)) = value.split_once("://") {
        rest.split_once('/').map(|(authority, path)| {
            let host = authority
                .rsplit('@')
                .next()
                .unwrap_or_default()
                .split(':')
                .next()
                .unwrap_or_default();
            (
                matches!(scheme, "http" | "https" | "ssh" | "git")
                    && host.eq_ignore_ascii_case("github.com"),
                path,
            )
        })
    } else {
        value.split_once(':').map(|(authority, path)| {
            let host = authority.rsplit('@').next().unwrap_or_default();
            (host.eq_ignore_ascii_case("github.com"), path)
        })
    };
    let path = remote.map_or(value, |(_, path)| path);
    let path = path.trim_end_matches('/').trim_end_matches(".git");
    let mut parts = path.rsplit('/');
    let repo = parts.next().unwrap_or_default();
    let org = parts.next().unwrap_or_default();
    let parent = parts.next();
    if is_slug(org)
        && is_slug(repo)
        && (remote.is_some() || !local && parent.is_none() || local && parent == Some("github.com"))
    {
        let name = format!("{org}/{repo}");
        let github_url = remote
            .filter(|(github, _)| *github && parent.is_none())
            .map(|_| format!("https://github.com/{name}"));
        let github_checkout = github_url.is_some() || local && parent == Some("github.com");
        return Repository {
            name,
            github_url,
            github_checkout,
        };
    }
    Repository {
        name: if repo.is_empty() || repo.contains([':', '@', '?', '#']) {
            "Local repository".to_owned()
        } else {
            repo.to_owned()
        },
        github_url: None,
        github_checkout: false,
    }
}

pub fn full_sha(sha: &str) -> bool {
    matches!(sha.len(), 40 | 64) && sha.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub fn review_diff(root: &str, base: &str, head: &str) -> Result<String, &'static str> {
    use std::{io::Read, process::Stdio};

    const MAX_DIFF: u64 = 512 * 1024;
    if ![base, head].into_iter().all(full_sha) {
        return Err("The revision does not have valid Git snapshot IDs.");
    }
    let unavailable = "The reviewed Git snapshots could not be read from the recorded worktree.";
    let mut child = Command::new("git")
        .current_dir(root)
        .env("GIT_NO_LAZY_FETCH", "1")
        .args([
            "--no-pager",
            "--no-replace-objects",
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--patch",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "--ignore-submodules=none",
            base,
            head,
            "--",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| unavailable)?;
    let mut bytes = Vec::new();
    let read = child.stdout.take().ok_or(unavailable).and_then(|stdout| {
        stdout
            .take(MAX_DIFF + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| unavailable)
    });
    if read.is_err() || bytes.len() as u64 > MAX_DIFF {
        let _ = child.kill();
    }
    let status = child.wait().map_err(|_| unavailable)?;
    read?;
    if bytes.len() as u64 > MAX_DIFF {
        return Err("The diff is larger than 512 KiB and cannot be reviewed here.");
    }
    if !status.success() {
        return Err(unavailable);
    }
    String::from_utf8(bytes)
        .map_err(|_| "The diff contains text that cannot be displayed as UTF-8.")
}

pub struct Snapshot {
    pub target: String,
    pub base: String,
    pub source: Option<String>,
}

fn snapshot_git(root: &str) -> Command {
    let mut command = Command::new("git");
    command
        .current_dir(root)
        .env("GIT_NO_LAZY_FETCH", "1")
        .args(["--no-pager", "--no-replace-objects"]);
    command
}

pub fn snapshot(
    root: &str,
    plan_base: &str,
    head: &str,
    target_ref: &str,
) -> Result<Snapshot, crate::store::Error> {
    use crate::store::Error;
    if !(target_ref.starts_with("refs/heads/") || target_ref.starts_with("refs/remotes/")) {
        return Err(Error::Invalid(
            "Use a full local or remote-tracking target branch ref.",
        ));
    }
    let run = |args: &[&str]| {
        snapshot_git(root)
            .args(args)
            .output()
            .map_err(|_| Error::Invalid("Could not run Git in the approved worktree."))
    };
    let read = |args: &[&str], message| {
        let out = run(args)?;
        if !out.status.success() {
            return Err(Error::Invalid(message));
        }
        String::from_utf8(out.stdout)
            .map(|s| s.trim_end_matches('\n').to_owned())
            .map_err(|_| Error::Invalid(message))
    };
    let actual_head = read(
        &["rev-parse", "--verify", "HEAD"],
        "Could not resolve worktree HEAD.",
    )?;
    if actual_head != head {
        return Err(Error::Conflict(
            "Submitted head does not match the approved worktree’s current Git HEAD.",
        ));
    }
    if !read(
        &[
            "-c",
            "core.fsmonitor=false",
            "--no-optional-locks",
            "status",
            "--porcelain",
            "--untracked-files=all",
            "--ignore-submodules=none",
        ],
        "Could not check the Git worktree status.",
    )?
    .is_empty()
    {
        return Err(Error::Conflict(
            "Commit the changes and leave the Git worktree clean before submitting.",
        ));
    }
    if !run(&["merge-base", "--is-ancestor", plan_base, head])?
        .status
        .success()
    {
        return Err(Error::Conflict(
            "The revision does not descend from the approved plan base.",
        ));
    }
    if !run(&["check-ref-format", target_ref])?.status.success() {
        return Err(Error::Invalid("Invalid target branch ref."));
    }
    let target = read(
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{target_ref}^{{commit}}"),
        ],
        "Could not resolve the local target branch ref.",
    )?;
    let base = read(
        &["merge-base", "--all", &target, head],
        "Target and head must share a Git ancestor.",
    )?;
    if !full_sha(&base) {
        return Err(Error::Conflict(
            "Target and head must have exactly one Git merge base.",
        ));
    }
    let source = run(&["symbolic-ref", "--quiet", "--short", "HEAD"])?;
    let source = match source.status.code() {
        Some(0) => Some(
            String::from_utf8(source.stdout)
                .map_err(|_| Error::Invalid("Could not read the source branch."))?
                .trim_end_matches('\n')
                .to_owned(),
        ),
        Some(1) => None,
        _ => return Err(Error::Invalid("Could not read the source branch.")),
    };
    Ok(Snapshot {
        target,
        base,
        source,
    })
}

pub fn retain_snapshot(root: &str, shas: &[&str]) -> Result<(), crate::store::Error> {
    use crate::store::Error;
    use std::{collections::BTreeSet, io::Write, process::Stdio};

    // Content-addressed refs are safe to reuse, including after a database rollback.
    let mut updates = String::new();
    for sha in shas.iter().copied().collect::<BTreeSet<_>>() {
        updates.push_str(&format!(
            "option no-deref\nupdate refs/software-factory/snapshots/{sha} {sha}\n"
        ));
    }
    let unavailable =
        Error::Invalid("Could not retain the Git review snapshot in the approved repository.");
    let mut child = snapshot_git(root)
        .args(["-c", "core.hooksPath=/dev/null", "update-ref", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| unavailable)?;
    let write = child
        .stdin
        .take()
        .map(|mut stdin| stdin.write_all(updates.as_bytes()));
    let status = child.wait();
    if !write.is_some_and(|result| result.is_ok()) || !status.is_ok_and(|status| status.success()) {
        return Err(Error::Invalid(
            "Could not retain the Git review snapshot in the approved repository.",
        ));
    }
    Ok(())
}

pub fn common_dir(root: &std::path::Path) -> Option<std::path::PathBuf> {
    let output = Command::new("git")
        .current_dir(root)
        .args(["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let path = std::str::from_utf8(&output.stdout)
        .ok()?
        .strip_suffix('\n')?;
    std::path::Path::new(path).canonicalize().ok()
}

pub fn target_document(root: &str, target: &str, path: &str) -> Result<String, &'static str> {
    use std::{io::Read, process::Stdio};
    const MAX: u64 = 32 * 1024;
    let error =
        "A configured ADR could not be read as UTF-8 from the target commit (32 KiB limit).";
    if !full_sha(target) {
        return Err(error);
    }
    let mut child = snapshot_git(root)
        .args(["cat-file", "blob", &format!("{target}:{path}")])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| error)?;
    let mut bytes = Vec::new();
    let read = child
        .stdout
        .take()
        .ok_or(error)?
        .take(MAX + 1)
        .read_to_end(&mut bytes);
    if read.is_err() || bytes.len() as u64 > MAX {
        let _ = child.kill();
    }
    if !child.wait().map_err(|_| error)?.success() || read.is_err() || bytes.len() as u64 > MAX {
        return Err(error);
    }
    String::from_utf8(bytes).map_err(|_| error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn github_origin_requires_one_github_remote() -> anyhow::Result<()> {
        let git_dir = tempfile::tempdir()?;
        let config = git_dir.path().join("config");
        for (urls, expected) in [
            ("url = git@github.com:Owner/Repo.git", Some("owner/repo")),
            (
                "url = https://github.com/owner/repo.git",
                Some("owner/repo"),
            ),
            ("url = https://github.com.evil.example/owner/repo.git", None),
            ("url = /work/github.com/owner/repo.git", None),
            (
                "url = git@github.com:owner/repo.git\nurl = git@github.com:owner/other.git",
                None,
            ),
            ("", None),
        ] {
            std::fs::write(&config, format!("[remote \"origin\"]\n{urls}\n"))?;
            assert_eq!(github_origin(git_dir.path()).as_deref(), expected, "{urls}");
        }
        Ok(())
    }
}
