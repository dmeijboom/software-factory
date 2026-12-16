use std::{
    io::{BufRead, BufReader, Read},
    process::Stdio,
};

use super::{SNAPSHOT_UNAVAILABLE, full_sha, revision_diff_command, snapshot_git};

pub(crate) struct File {
    pub path: String,
    pub status: char,
    mode: String,
    oid: String,
}

pub(crate) fn list(root: &str, base: &str, head: &str) -> Result<(Vec<File>, bool), &'static str> {
    const MAX_FILES: usize = 4096;
    const MAX_OUTPUT: u64 = 8 * 1024 * 1024;
    let mut child = revision_diff_command(
        root,
        base,
        head,
        &["--raw", "--no-abbrev", "--no-renames", "-O/dev/null", "-z"],
    )?
    .stdout(Stdio::piped())
    .stderr(Stdio::null())
    .spawn()
    .map_err(|_| SNAPSHOT_UNAVAILABLE)?;
    let mut fields = BufReader::new(
        child
            .stdout
            .take()
            .ok_or(SNAPSHOT_UNAVAILABLE)?
            .take(MAX_OUTPUT),
    )
    .split(0);
    let result = (|| {
        let mut files = Vec::new();
        let mut consumed = 0;
        while let Some(record) = fields.next() {
            let record = record.map_err(|_| SNAPSHOT_UNAVAILABLE)?;
            if files.len() == MAX_FILES || consumed + record.len() as u64 + 1 >= MAX_OUTPUT {
                return Ok((files, true));
            }
            let path = fields
                .next()
                .ok_or(SNAPSHOT_UNAVAILABLE)?
                .map_err(|_| SNAPSHOT_UNAVAILABLE)?;
            consumed += (record.len() + path.len() + 2) as u64;
            if consumed >= MAX_OUTPUT {
                return Ok((files, true));
            }
            let record = std::str::from_utf8(&record).map_err(|_| SNAPSHOT_UNAVAILABLE)?;
            let mut fields = record.trim_start_matches(':').split_ascii_whitespace();
            let (Some(old_mode), Some(new_mode), Some(old_oid), Some(new_oid), Some(status)) = (
                fields.next(),
                fields.next(),
                fields.next(),
                fields.next(),
                fields.next(),
            ) else {
                return Err(SNAPSHOT_UNAVAILABLE);
            };
            let deleted = status == "D";
            files.push(File {
                path: String::from_utf8_lossy(&path).into_owned(),
                status: status.chars().next().ok_or(SNAPSHOT_UNAVAILABLE)?,
                mode: if deleted { old_mode } else { new_mode }.to_owned(),
                oid: if deleted { old_oid } else { new_oid }.to_owned(),
            });
        }
        Ok((files, false))
    })();
    drop(fields);
    let stopped_early = !matches!(result, Ok((_, false)));
    if stopped_early {
        let _ = child.kill();
    }
    let status = child.wait().map_err(|_| SNAPSHOT_UNAVAILABLE)?;
    if !stopped_early && !status.success() {
        return Err(SNAPSHOT_UNAVAILABLE);
    }
    result
}

impl File {
    pub(crate) fn source(&self, root: &str) -> Result<String, &'static str> {
        const MAX_BYTES: u64 = 512 * 1024;
        if !matches!(self.mode.as_str(), "100644" | "100755") {
            return Err("This entry is not a regular file (for example, a symlink or submodule).");
        }
        if !full_sha(&self.oid) {
            return Err(SNAPSHOT_UNAVAILABLE);
        }
        let mut child = snapshot_git(root)
            .args(["cat-file", "blob", &self.oid])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| SNAPSHOT_UNAVAILABLE)?;
        let mut bytes = Vec::new();
        let read = child
            .stdout
            .take()
            .ok_or(SNAPSHOT_UNAVAILABLE)?
            .take(MAX_BYTES + 1)
            .read_to_end(&mut bytes);
        let oversized = bytes.len() as u64 > MAX_BYTES;
        if oversized || read.is_err() {
            let _ = child.kill();
        }
        let status = child.wait().map_err(|_| SNAPSHOT_UNAVAILABLE)?;
        if oversized {
            return Err("This file exceeds the 512 KiB browser limit.");
        }
        if read.is_err() || !status.success() {
            return Err(SNAPSHOT_UNAVAILABLE);
        }
        let binary = "This file is binary or is not encoded as UTF-8.";
        if bytes.contains(&0) {
            return Err(binary);
        }
        String::from_utf8(bytes).map_err(|_| binary)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::Path};

    #[test]
    fn reads_only_regular_blobs_from_the_compared_snapshots() -> anyhow::Result<()> {
        fn git(root: &Path, args: &[&str]) -> anyhow::Result<String> {
            let output = std::process::Command::new("git")
                .current_dir(root)
                .args(["-c", "user.name=Test", "-c", "user.email=test@example.test"])
                .args(args)
                .output()?;
            anyhow::ensure!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            Ok(String::from_utf8(output.stdout)?.trim().to_owned())
        }

        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let root_str = root
            .to_str()
            .ok_or_else(|| anyhow::anyhow!("non-UTF-8 root"))?;
        git(root, &["init"])?;
        fs::write(root.join("gone.txt"), "deleted in head")?;
        fs::write(root.join("unchanged.txt"), "not listed")?;
        git(root, &["add", "."])?;
        git(root, &["commit", "-m", "base"])?;
        let base = git(root, &["rev-parse", "HEAD"])?;

        fs::remove_file(root.join("gone.txt"))?;
        fs::create_dir(root.join("src"))?;
        fs::write(
            root.join("src/source.rs"),
            "// unchanged context\nconst X: &str = \"<p>\";\n",
        )?;
        fs::write(root.join("data.bin"), [0, 0xff])?;
        fs::write(root.join("large.txt"), vec![b'x'; 512 * 1024 + 1])?;
        std::os::unix::fs::symlink("unchanged.txt", root.join("link.txt"))?;
        git(root, &["add", "."])?;
        git(root, &["commit", "-m", "head"])?;
        let head = git(root, &["rev-parse", "HEAD"])?;
        fs::write(root.join("src/source.rs"), "uncommitted text")?;

        let (files, truncated) = list(root_str, &base, &head).map_err(anyhow::Error::msg)?;
        assert!(!truncated);
        assert_eq!(files.len(), 5);
        for file in files {
            let source = file.source(root_str);
            match file.path.as_str() {
                "src/source.rs" => assert_eq!(
                    source,
                    Ok("// unchanged context\nconst X: &str = \"<p>\";\n".to_owned())
                ),
                "gone.txt" => {
                    assert_eq!(file.status, 'D');
                    assert_eq!(source, Ok("deleted in head".to_owned()));
                }
                "data.bin" => assert!(source.is_err_and(|message| message.contains("binary"))),
                "large.txt" => assert!(source.is_err_and(|message| message.contains("512 KiB"))),
                "link.txt" => assert!(source.is_err_and(|message| message.contains("symlink"))),
                path => panic!("Unexpected path: {path}"),
            }
        }
        Ok(())
    }
}
