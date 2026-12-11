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
        if !std::path::Path::new(root).is_absolute() {
            return Err(Error::Invalid(
                "Git worktree root must be an absolute path.",
            ));
        }
        let git = || {
            let mut command = Command::new("git");
            if matches!(self, Self::SubmittedRoot) {
                command.current_dir(root);
            }
            command
        };
        let read = |key| {
            let output = git().args(["config", "--get", key]).output().ok()?;
            if !output.status.success() {
                return None;
            }
            let value = String::from_utf8(output.stdout).ok()?;
            let value = value.trim();
            (!value.is_empty() && value.len() <= 320 && !value.chars().any(char::is_control))
                .then(|| value.to_owned())
        };
        let output = git()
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
}

pub struct Repository {
    pub name: String,
    pub github_url: Option<String>,
    pub github_checkout: bool,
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
    let is_slug = |s: &str| {
        !matches!(s, "" | "." | "..")
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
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
