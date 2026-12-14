use std::{io::Read, ops::Range, path::Path, process::Stdio};

use super::{MAX_FILE_BYTES, MAX_FILE_LINES, ReviewPreview, full_sha, snapshot_git};

pub(crate) enum Diff {
    Unchanged,
    Changed(Vec<Vec<[Option<Line>; 2]>>),
}

pub(crate) struct Line {
    pub number: usize,
    pub text: String,
    pub changes: Vec<Range<usize>>,
}

#[derive(serde::Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum Report {
    Unchanged {
        language: String,
    },
    Changed {
        language: String,
        chunks: Vec<Vec<Row>>,
    },
}

#[derive(serde::Deserialize)]
struct Row {
    lhs: Option<ChangedLine>,
    rhs: Option<ChangedLine>,
}

#[derive(serde::Deserialize)]
struct ChangedLine {
    line_number: usize,
    changes: Vec<Span>,
}

#[derive(serde::Deserialize)]
struct Span {
    start: usize,
    end: usize,
    content: String,
}

impl ChangedLine {
    fn resolve(self, lines: &[&str]) -> Option<Line> {
        let text = *lines.get(self.line_number)?;
        let mut end = 0;
        let mut changes = Vec::new();
        for span in self.changes {
            let range = span.start..span.end;
            if span.start < end || text.get(range.clone())? != span.content {
                return None;
            }
            end = span.end;
            changes.push(range);
        }
        Some(Line {
            number: self.line_number + 1,
            text: text.to_owned(),
            changes,
        })
    }
}

pub(super) fn populate(root: &str, preview: &mut ReviewPreview) {
    let mut budget = 2 * 1024 * 1024;
    for (slot, (name, old, new)) in preview
        .files
        .iter_mut()
        .filter_map(|file| {
            if file.notice.is_some() {
                return None;
            }
            Some((&mut file.semantic, inputs(&file.text)?))
        })
        .take(32)
    {
        *slot = compare_blobs(root, name, old, new, &mut budget);
    }
}

fn inputs(patch: &str) -> Option<(&str, &str, &str)> {
    let mut lines = patch.lines();
    lines.next()?;
    let (ids, mode) = lines.next()?.strip_prefix("index ")?.split_once(' ')?;
    if !matches!(mode, "100644" | "100755") {
        return None;
    }
    let (old, new) = ids.split_once("..")?;
    let path = lines.next()?.strip_prefix("--- a/")?.trim_end_matches('\t');
    let new_path = lines.next()?.strip_prefix("+++ b/")?.trim_end_matches('\t');
    if !full_sha(old) || !full_sha(new) || path != new_path || !lines.next()?.starts_with("@@ ") {
        return None;
    }
    Some((Path::new(path).file_name()?.to_str()?, old, new))
}

fn read_blob(root: &str, id: &str, budget: &mut usize) -> Option<String> {
    let limit = MAX_FILE_BYTES.min(*budget);
    if limit == 0 {
        return None;
    }
    let mut child = snapshot_git(root)
        .args(["cat-file", "blob", id])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut bytes = Vec::new();
    let read = child
        .stdout
        .take()?
        .take((limit + 1) as u64)
        .read_to_end(&mut bytes);
    if read.is_err() || bytes.len() > limit {
        let _ = child.kill();
    }
    let status = child.wait().ok()?;
    *budget = budget.saturating_sub(bytes.len());
    if read.is_err() || bytes.len() > limit || !status.success() {
        return None;
    }
    let text = String::from_utf8(bytes).ok()?;
    (text.lines().take(MAX_FILE_LINES + 1).count() <= MAX_FILE_LINES).then_some(text)
}

fn compare_blobs(root: &str, name: &str, old: &str, new: &str, budget: &mut usize) -> Option<Diff> {
    let old = read_blob(root, old, budget)?;
    let new = read_blob(root, new, budget)?;
    compare(name, &old, &new)
}

fn compare(name: &str, old: &str, new: &str) -> Option<Diff> {
    let scratch = tempfile::tempdir().ok()?;
    let before = scratch.path().join("before");
    let after = scratch.path().join("after");
    std::fs::create_dir(&before).ok()?;
    std::fs::create_dir(&after).ok()?;
    let before = before.join(name);
    let after = after.join(name);
    std::fs::write(&before, old).ok()?;
    std::fs::write(&after, new).ok()?;
    let output = std::process::Command::new("difft")
        .env("DFT_UNSTABLE", "yes")
        .args(["--display", "json", "--graph-limit", "300000", "--"])
        .args([before, after])
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let report = serde_json::from_slice(&output.stdout).ok()?;
    match report {
        Report::Unchanged { language } if !language.starts_with("Text") => Some(Diff::Unchanged),
        Report::Changed { language, chunks }
            if !language.starts_with("Text") && !chunks.is_empty() =>
        {
            let old = old.lines().collect::<Vec<_>>();
            let new = new.lines().collect::<Vec<_>>();
            let chunks = chunks
                .into_iter()
                .map(|chunk| {
                    chunk
                        .into_iter()
                        .map(|row| {
                            let lhs = match row.lhs {
                                Some(line) => Some(line.resolve(&old)?),
                                None => None,
                            };
                            let rhs = match row.rhs {
                                Some(line) => Some(line.resolve(&new)?),
                                None => None,
                            };
                            Some([lhs, rhs])
                        })
                        .collect::<Option<Vec<_>>>()
                })
                .collect::<Option<Vec<_>>>()?;
            Some(Diff::Changed(chunks))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highlights_syntax_changes_and_ignores_formatting() {
        if std::process::Command::new("difft")
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        let old = "fn f() {\n\tprintln!(\"hé😀\");\n}\n";
        let formatted = "fn f() { println!(\"hé😀\"); }\n";
        assert!(matches!(
            compare("test.rs", old, formatted),
            Some(Diff::Unchanged)
        ));
        let changed = "fn f() {\n\tprintln!(\"hè🙃\");\n}\n";
        let Some(Diff::Changed(chunks)) = compare("test.rs", old, changed) else {
            panic!("expected a structural change");
        };
        let line = chunks[0][0][1].as_ref().expect("changed line");
        assert_eq!(line.number, 2);
        assert_eq!(&line.text[line.changes[0].clone()], "\"hè🙃\"");
        assert!(compare("test.txt", old, changed).is_none());
    }
}
