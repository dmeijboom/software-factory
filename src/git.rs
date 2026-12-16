pub(crate) mod review_files;
pub(crate) mod semantic;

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

const SNAPSHOT_UNAVAILABLE: &str =
    "The reviewed Git snapshots could not be read from the recorded worktree.";

pub fn plan_diff(previous: &str, current: &str) -> std::io::Result<String> {
    if previous == current {
        return Ok(String::new());
    }
    let scratch = tempfile::tempdir()?;
    std::fs::write(scratch.path().join("previous.md"), previous)?;
    std::fs::write(scratch.path().join("current.md"), current)?;
    let output = Command::new("git")
        .current_dir(scratch.path())
        .args([
            "--no-pager",
            "diff",
            "--no-index",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--text",
            "--unified=3",
            "--",
            "previous.md",
            "current.md",
        ])
        .output()?;
    if !matches!(output.status.code(), Some(0 | 1)) {
        return Err(std::io::Error::other(
            "Git could not compare the plan versions",
        ));
    }
    let diff = String::from_utf8_lossy(&output.stdout);
    Ok(diff
        .split_once("\n@@ ")
        .map_or_else(String::new, |(_, hunks)| format!("@@ {hunks}")))
}

fn revision_diff_command(
    root: &str,
    base: &str,
    head: &str,
    options: &[&str],
) -> Result<Command, &'static str> {
    if ![base, head].into_iter().all(full_sha) {
        return Err("The revision does not have valid Git snapshot IDs.");
    }
    let mut command = snapshot_git(root);
    command
        .args([
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=none",
        ])
        .args(options)
        .args([base, head, "--"]);
    Ok(command)
}

pub fn has_revision_changes(root: &str, base: &str, head: &str) -> Result<bool, &'static str> {
    use std::process::Stdio;
    match revision_diff_command(root, base, head, &["--quiet"])?
        .stderr(Stdio::null())
        .status()
        .map_err(|_| SNAPSHOT_UNAVAILABLE)?
        .code()
    {
        Some(0) => Ok(false),
        Some(1) => Ok(true),
        _ => Err(SNAPSHOT_UNAVAILABLE),
    }
}

#[derive(serde::Serialize)]
pub struct ChangedPath {
    status: String,
    path: String,
}

pub fn changed_paths(
    root: &str,
    base: &str,
    head: &str,
    path_globs: &[String],
) -> Result<(Vec<ChangedPath>, bool), &'static str> {
    let output = revision_diff_command(root, base, head, &["--name-status", "--no-renames", "-z"])?
        .args(path_globs.iter().map(|glob| format!(":(top,glob){glob}")))
        .output()
        .map_err(|_| SNAPSHOT_UNAVAILABLE)?;
    if !output.status.success() {
        return Err(SNAPSHOT_UNAVAILABLE);
    }
    const MAX_PATHS: usize = 256;
    let mut fields = output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|field| !field.is_empty());
    let mut paths = Vec::new();
    while let Some(status) = fields.next() {
        let path = fields.next().ok_or(SNAPSHOT_UNAVAILABLE)?;
        if paths.len() == MAX_PATHS {
            return Ok((paths, true));
        }
        paths.push(ChangedPath {
            status: String::from_utf8_lossy(status).into_owned(),
            path: String::from_utf8_lossy(path).into_owned(),
        });
    }
    Ok((paths, false))
}

const MAX_FILE_BYTES: usize = 512 * 1024;
const MAX_FILE_LINES: usize = 2_000;

#[derive(Default)]
pub struct ReviewPreview {
    pub files: Vec<PreviewFile>,
    pub truncated: bool,
}

pub struct PreviewFile {
    pub(crate) semantic: Option<semantic::Diff>,
    pub text: String,
    pub notice: Option<&'static str>,
    pub added: usize,
    pub removed: usize,
}

#[derive(Default)]
struct PreviewBuffer {
    text: Vec<u8>,
    header_end: Option<usize>,
    lines: usize,
    added: usize,
    removed: usize,
    too_large: bool,
}

impl PreviewBuffer {
    fn push(&mut self, line: &[u8]) {
        if line.starts_with(b"@@ ") && self.header_end.is_none() {
            self.header_end = Some(self.text.len());
        }
        if self.header_end.is_some() {
            self.added += usize::from(line.starts_with(b"+"));
            self.removed += usize::from(line.starts_with(b"-"));
        }
        self.lines += 1;
        self.too_large |=
            self.text.len() + line.len() > MAX_FILE_BYTES || self.lines > MAX_FILE_LINES;
        if !self.too_large {
            self.text.extend_from_slice(line);
        }
    }

    fn finish(mut self, bytes_left: &mut usize, lines_left: &mut usize) -> PreviewFile {
        let notice = if self.too_large {
            Some("This file is too large for the inline preview.")
        } else if std::str::from_utf8(&self.text).is_err() {
            Some("This file’s diff contains non-UTF-8 text.")
        } else if self.text.len() > *bytes_left || self.lines > *lines_left {
            Some("This file’s diff exceeds the remaining inline preview limit.")
        } else {
            *bytes_left -= self.text.len();
            *lines_left -= self.lines;
            None
        };
        if notice.is_some() {
            self.text
                .truncate(self.header_end.unwrap_or(self.text.len()).min(16 * 1024));
        }
        PreviewFile {
            semantic: None,
            text: String::from_utf8_lossy(&self.text).into_owned(),
            notice,
            added: self.added,
            removed: self.removed,
        }
    }
}

fn read_preview(
    mut reader: impl std::io::BufRead,
    (mut bytes_left, mut lines_left): (usize, usize),
) -> std::io::Result<ReviewPreview> {
    use std::io::{BufRead, Read};
    const MAX_FILES: usize = 1_000;
    let mut preview = ReviewPreview::default();
    let mut current = None::<PreviewBuffer>;
    let mut line = Vec::new();
    loop {
        line.clear();
        if (&mut reader)
            .take((MAX_FILE_BYTES + 1) as u64)
            .read_until(b'\n', &mut line)?
            == 0
        {
            break;
        }
        if line.starts_with(b"diff --git ") {
            if let Some(file) = current.take() {
                preview
                    .files
                    .push(file.finish(&mut bytes_left, &mut lines_left));
            }
            if preview.files.len() == MAX_FILES {
                preview.truncated = true;
                break;
            }
            current = Some(PreviewBuffer::default());
        }
        if line.len() > MAX_FILE_BYTES && !line.ends_with(b"\n") {
            reader.skip_until(b'\n')?;
        }
        if let Some(file) = &mut current {
            file.push(&line);
        }
    }
    if let Some(file) = current {
        preview
            .files
            .push(file.finish(&mut bytes_left, &mut lines_left));
    }
    Ok(preview)
}

pub fn review_preview(
    root: &str,
    base: &str,
    head: &str,
    semantic: bool,
) -> Result<ReviewPreview, &'static str> {
    let mut preview = diff_preview(root, base, head, &[], (2 * 1024 * 1024, 8_000))?;
    if semantic {
        semantic::populate(root, &mut preview);
    }
    Ok(preview)
}

pub fn agent_diff(
    root: &str,
    base: &str,
    head: &str,
    path_globs: &[String],
) -> Result<(Vec<String>, bool), &'static str> {
    let preview = diff_preview(root, base, head, path_globs, (64 * 1024, 1_200))?;
    let mut incomplete = preview.truncated;
    let patches = preview
        .files
        .into_iter()
        .filter_map(|file| {
            if file.notice.is_some() || !file.text.lines().any(|line| line.starts_with("@@ ")) {
                incomplete = true;
                None
            } else {
                Some(file.text)
            }
        })
        .collect();
    Ok((patches, incomplete))
}

fn diff_preview(
    root: &str,
    base: &str,
    head: &str,
    path_globs: &[String],
    budget: (usize, usize),
) -> Result<ReviewPreview, &'static str> {
    let mut command = revision_diff_command(
        root,
        base,
        head,
        &[
            "--patch",
            "--full-index",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "--submodule=short",
        ],
    )?;
    command.args(path_globs.iter().map(|glob| format!(":(top,glob){glob}")));
    read_diff(command, budget)
}

fn read_diff(mut command: Command, budget: (usize, usize)) -> Result<ReviewPreview, &'static str> {
    use std::{io::BufReader, process::Stdio};
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| SNAPSHOT_UNAVAILABLE)?;
    let preview = child
        .stdout
        .take()
        .ok_or(SNAPSHOT_UNAVAILABLE)
        .and_then(|stdout| {
            read_preview(BufReader::new(stdout), budget).map_err(|_| SNAPSHOT_UNAVAILABLE)
        });
    let truncated = preview.as_ref().is_ok_and(|preview| preview.truncated);
    if truncated || preview.is_err() {
        let _ = child.kill();
    }
    let status = child.wait().map_err(|_| SNAPSHOT_UNAVAILABLE)?;
    if !truncated && !status.success() {
        return Err(SNAPSHOT_UNAVAILABLE);
    }
    preview
}

/// Return head-side line ranges backed by a bounded patch for this exact path.
pub fn added_review_lines(
    root: &str,
    base: &str,
    head: &str,
    path: &str,
) -> Vec<std::ops::Range<u32>> {
    if path.chars().any(char::is_control)
        || path.split('/').any(|part| matches!(part, "" | "." | ".."))
    {
        return Vec::new();
    }
    let Ok(mut command) = revision_diff_command(
        root,
        base,
        head,
        &[
            "--patch",
            "--no-renames",
            "--unified=0",
            "--inter-hunk-context=0",
            "--dst-prefix=b/",
            "--submodule=short",
        ],
    ) else {
        return Vec::new();
    };
    command.arg(format!(":(top,literal){path}"));
    let Ok(preview) = read_diff(command, (128 * 1024, 2_000)) else {
        return Vec::new();
    };
    let header = format!("+++ b/{path}");
    preview
        .files
        .iter()
        .filter(|file| {
            file.notice.is_none()
                && file
                    .text
                    .lines()
                    .take_while(|line| !line.starts_with("@@ "))
                    .any(|line| line.trim_end_matches('\t') == header)
                && !file
                    .text
                    .lines()
                    .take_while(|line| !line.starts_with("@@ "))
                    .any(|line| {
                        (line.starts_with("index ") && line.ends_with(" 160000"))
                            || line == "new file mode 160000"
                    })
        })
        .flat_map(|file| file.text.lines())
        .filter_map(|line| {
            let (_, range) = line.strip_prefix("@@ -")?.split_once(" +")?;
            let (range, _) = range.split_once(" @@")?;
            let (start, count) = range.split_once(',').unwrap_or((range, "1"));
            let start: u32 = start.parse().ok()?;
            let count: u32 = count.parse().ok()?;
            Some(start..start.checked_add(count)?)
        })
        .collect()
}

pub fn review_patch(root: &str, base: &str, head: &str) -> Result<std::fs::File, &'static str> {
    use std::{io::Seek, process::Stdio};
    let mut file = tempfile::tempfile().map_err(|_| "Could not create a temporary patch.")?;
    let output = file
        .try_clone()
        .map_err(|_| "Could not create a temporary patch.")?;
    let status = revision_diff_command(
        root,
        base,
        head,
        &["--binary", "--src-prefix=a/", "--dst-prefix=b/"],
    )?
    .stdout(output)
    .stderr(Stdio::null())
    .status()
    .map_err(|_| SNAPSHOT_UNAVAILABLE)?;
    if !status.success() {
        return Err(SNAPSHOT_UNAVAILABLE);
    }
    file.rewind()
        .map_err(|_| "Could not read the temporary patch.")?;
    Ok(file)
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

pub fn review_commits(
    root: &str,
    target: &str,
    head: &str,
) -> anyhow::Result<(String, String, String)> {
    use anyhow::{Context, ensure};
    let resolve = |revision: &str, label: &str| -> anyhow::Result<String> {
        let output = snapshot_git(root)
            .args([
                "rev-parse",
                "--verify",
                "--end-of-options",
                &format!("{revision}^{{commit}}"),
            ])
            .output()
            .context("running Git")?;
        let sha = std::str::from_utf8(&output.stdout)?.trim_end();
        ensure!(
            output.status.success() && full_sha(sha),
            "Could not resolve {label} to a Git commit."
        );
        Ok(sha.to_owned())
    };
    let target = resolve(target, "--base")?;
    let head = resolve(head, "--head")?;
    let output = snapshot_git(root)
        .args(["merge-base", "--all", &target, &head])
        .output()
        .context("running Git merge-base")?;
    let base = std::str::from_utf8(&output.stdout)?.trim_end();
    ensure!(
        output.status.success() && full_sha(base),
        "Base and head must share exactly one Git merge base. Fetch more history if the checkout is shallow."
    );
    Ok((base.to_owned(), head, target))
}

pub fn worktree_head(root: &str) -> Result<String, crate::store::Error> {
    snapshot_git(root)
        .args(["rev-parse", "--verify", "HEAD"])
        .output()
        .ok()
        .filter(|result| result.status.success())
        .and_then(|result| String::from_utf8(result.stdout).ok())
        .map(|head| head.trim_end().to_owned())
        .filter(|head| full_sha(head))
        .ok_or(crate::store::Error::Invalid(
            "Could not resolve worktree HEAD.",
        ))
}

pub fn commit_subjects<'a>(
    root: &str,
    heads: impl Iterator<Item = &'a str>,
) -> std::collections::HashMap<String, String> {
    let heads: Vec<_> = heads.filter(|head| full_sha(head)).collect();
    if heads.is_empty() {
        return Default::default();
    }
    let Ok(out) = snapshot_git(root)
        .args([
            "log",
            "--no-walk",
            "--ignore-missing",
            "--no-show-signature",
            "--format=%H%x09%s",
        ])
        .args(heads)
        .arg("--")
        .output()
    else {
        return Default::default();
    };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            let (sha, subject) = line.split_once('\t')?;
            (!subject.trim().is_empty()).then(|| (sha.to_owned(), subject.to_owned()))
        })
        .collect()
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

pub fn adopted_base(
    root: &str,
    number: u64,
    target_ref: &str,
    target: &str,
    head: &str,
) -> Result<String, crate::store::Error> {
    use crate::store::Error;
    let run = |args: &[&str]| {
        snapshot_git(root)
            .args(args)
            .output()
            .map_err(|_| Error::Invalid("Could not read the GitHub PR snapshot."))
    };
    if !run(&["check-ref-format", target_ref])?.status.success() {
        return Err(Error::Invalid("Invalid PR target branch."));
    }
    let pr_ref = format!("refs/software-factory/pulls/{number}/head");
    let pr_head = run(&["rev-parse", "--verify", &format!("{pr_ref}^{{commit}}")])?;
    if !pr_head.status.success() || String::from_utf8_lossy(&pr_head.stdout).trim_end() != head {
        return Err(Error::Conflict(
            "Fetch the PR head and verify it matches the supplied GitHub SHA.",
        ));
    }
    let target_commit = run(&["rev-parse", "--verify", &format!("{target}^{{commit}}")])?;
    if !target_commit.status.success()
        || String::from_utf8_lossy(&target_commit.stdout).trim_end() != target
    {
        return Err(Error::Conflict(
            "Fetch the exact GitHub target commit before adopting the PR.",
        ));
    }
    let ancestors = run(&["merge-base", "--all", target, head])?;
    let base = String::from_utf8_lossy(&ancestors.stdout);
    let base = base.trim_end_matches('\n');
    if !ancestors.status.success() || !full_sha(base) {
        return Err(Error::Conflict(
            "PR target and head must share exactly one Git merge base.",
        ));
    }
    Ok(base.to_owned())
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

pub async fn checkout_review_tree(
    git_dir: &std::path::Path,
    commit: &str,
    workdir: &std::path::Path,
    scratch: &std::path::Path,
) -> Result<(), &'static str> {
    use std::process::Stdio;

    let error = "Could not check out the submitted revision for review.";
    if !full_sha(commit) {
        return Err(error);
    }
    let private_git = scratch.join("checkout.git");
    let objects = git_dir.join("objects");
    let git = || {
        let mut command = tokio::process::Command::new("git");
        command
            .current_dir(workdir)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_ATTR_NOSYSTEM", "1")
            .env("GIT_NO_LAZY_FETCH", "1")
            .args(["--no-pager", "--no-replace-objects", "--git-dir"])
            .arg(&private_git)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        command
    };
    let format = if commit.len() == 64 { "sha256" } else { "sha1" };
    if !git()
        .args([
            "init",
            "--bare",
            "--template=",
            &format!("--object-format={format}"),
        ])
        .status()
        .await
        .map_err(|_| error)?
        .success()
    {
        return Err(error);
    }
    // Use a private index and config; never run hooks or checkout filters from the source repo.
    let checkout = || {
        let mut command = git();
        command
            .env("GIT_OBJECT_DIRECTORY", &objects)
            .arg("--work-tree")
            .arg(workdir)
            .args(["-c", "core.bare=false", "-c", "core.symlinks=false"]);
        command
    };
    if !checkout()
        .args(["read-tree", commit])
        .status()
        .await
        .map_err(|_| error)?
        .success()
        || !checkout()
            .args(["checkout-index", "--all"])
            .status()
            .await
            .map_err(|_| error)?
            .success()
    {
        return Err(error);
    }
    Ok(())
}

pub fn snapshot_adr_paths(root: &str, commit: &str) -> Result<(Vec<String>, bool), &'static str> {
    use std::{
        io::{BufRead, BufReader},
        process::Stdio,
    };
    const MAX_ADRS: usize = 16;
    let error = "Could not discover ADRs in the recorded commit.";
    if !full_sha(commit) {
        return Err(error);
    }
    let mut child = snapshot_git(root)
        .args([
            "ls-tree",
            "-r",
            "-z",
            commit,
            "--",
            "ADR.md",
            "adr",
            "adrs",
            "docs/adr",
            "docs/adrs",
            "docs/architecture/decisions",
            "docs/decisions",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| error)?;
    let records = BufReader::new(child.stdout.take().ok_or(error)?).split(0);
    let mut paths = Vec::new();
    let mut truncated = false;
    let read: Result<(), &str> = (|| {
        for record in records {
            let record = record.map_err(|_| error)?;
            let Ok(entry) = std::str::from_utf8(&record) else {
                continue;
            };
            let (metadata, path) = entry.split_once('\t').ok_or(error)?;
            if !metadata.starts_with("100")
                || !path.to_ascii_lowercase().ends_with(".md")
                || path.len() > 512
                || path.chars().any(char::is_control)
            {
                continue;
            }
            if paths.len() == MAX_ADRS {
                truncated = true;
                break;
            }
            paths.push(path.to_owned());
        }
        Ok(())
    })();
    if truncated || read.is_err() {
        let _ = child.kill();
    }
    let status = child.wait().map_err(|_| error)?;
    read?;
    if !truncated && !status.success() {
        return Err(error);
    }
    Ok((paths, truncated))
}

pub fn snapshot_document(root: &str, commit: &str, path: &str) -> Result<String, &'static str> {
    use std::{io::Read, process::Stdio};
    const MAX: u64 = 32 * 1024;
    let error =
        "A configured ADR could not be read as UTF-8 from the recorded commit (32 KiB limit).";
    if !full_sha(commit) {
        return Err(error);
    }
    let mut child = snapshot_git(root)
        .args(["cat-file", "blob", &format!("{commit}:{path}")])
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
    fn revision_preview_keeps_small_files_after_oversized_and_non_utf8_diffs() -> anyhow::Result<()>
    {
        let mut diff = b"diff --git a/large b/large\n@@ -0,0 +1 @@\n+".to_vec();
        diff.extend(std::iter::repeat_n(b'x', MAX_FILE_BYTES + 10));
        diff.extend(b"\ndiff --git a/non-utf8 b/non-utf8\n@@ -0,0 +1 @@\n+\xff\n");
        for file in 0..3 {
            diff.extend(format!("diff --git a/{file} b/{file}\n@@ -0,0 +1 @@\n+").bytes());
            diff.extend(std::iter::repeat_n(b'y', MAX_FILE_BYTES / 2));
            diff.push(b'\n');
        }
        let preview = read_preview(diff.as_slice(), (2 * 1024 * 1024, 8_000))?;
        assert!(!preview.truncated);
        assert_eq!(preview.files.len(), 5);
        assert_eq!(
            preview.files[0].notice,
            Some("This file is too large for the inline preview.")
        );
        assert_eq!(preview.files[0].added, 1);
        assert!(!preview.files[0].text.contains("@@"));
        assert_eq!(
            preview.files[1].notice,
            Some("This file’s diff contains non-UTF-8 text.")
        );
        for file in &preview.files[2..] {
            assert!(file.notice.is_none());
            assert!(file.text.contains("@@"));
        }
        Ok(())
    }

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
