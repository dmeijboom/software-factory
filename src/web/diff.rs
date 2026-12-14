use crate::git::semantic;
use maud::{Markup, html};

#[derive(Default)]
pub(super) struct Patch<'a> {
    files: Vec<File<'a>>,
    added: usize,
    removed: usize,
    truncated: bool,
}

struct File<'a> {
    name: &'a str,
    notice: Option<&'static str>,
    semantic: Option<&'a semantic::Diff>,
    lines: Vec<Line<'a>>,
    added: usize,
    removed: usize,
}

struct Line<'a> {
    text: &'a str,
    tone: &'static str,
    old: Option<u64>,
    new: Option<u64>,
}

impl<'a> Patch<'a> {
    pub fn parse(text: &'a str) -> Self {
        let mut patch = Self::default();
        let mut numbers = None;
        for text in text.lines() {
            if let Some(header) = text.strip_prefix("diff --git ") {
                let name = header.rsplit_once(" b/").map_or(header, |(_, path)| path);
                patch.files.push(File {
                    name,
                    notice: None,
                    semantic: None,
                    lines: Vec::new(),
                    added: 0,
                    removed: 0,
                });
                numbers = None;
                continue;
            }
            if patch.files.is_empty() {
                patch.files.push(File {
                    name: "Patch",
                    notice: None,
                    semantic: None,
                    lines: Vec::new(),
                    added: 0,
                    removed: 0,
                });
            }
            let Some(file) = patch.files.last_mut() else {
                continue;
            };
            let (tone, old, new) = if text.starts_with("@@ ") {
                numbers = hunk_start(text);
                ("hunk", None, None)
            } else if let Some((old, new)) = &mut numbers {
                match text.as_bytes().first() {
                    Some(b'+') => {
                        file.added += 1;
                        patch.added += 1;
                        let number = *new;
                        *new += 1;
                        ("addition", None, Some(number))
                    }
                    Some(b'-') => {
                        file.removed += 1;
                        patch.removed += 1;
                        let number = *old;
                        *old += 1;
                        ("deletion", Some(number), None)
                    }
                    Some(b' ') => {
                        let line = ("context", Some(*old), Some(*new));
                        *old += 1;
                        *new += 1;
                        line
                    }
                    _ => ("meta", None, None),
                }
            } else {
                if let Some(path) = text
                    .strip_prefix("+++ ")
                    .filter(|p| *p != "/dev/null")
                    .map(|p| p.strip_prefix("b/").unwrap_or(p))
                    .or_else(|| text.strip_prefix("rename to "))
                    .or_else(|| text.strip_prefix("copy to "))
                {
                    let path = path.trim_end_matches('\t');
                    file.name = path;
                }
                ("meta", None, None)
            };
            if tone == "meta"
                && [
                    "index ",
                    "--- ",
                    "+++ ",
                    "old mode ",
                    "new mode ",
                    "new file mode ",
                    "deleted file mode ",
                ]
                .iter()
                .any(|prefix| text.starts_with(prefix))
            {
                continue;
            }
            file.lines.push(Line {
                text,
                tone,
                old,
                new,
            });
        }
        patch
    }

    pub fn from_preview(preview: &'a crate::git::ReviewPreview) -> Self {
        let mut patch = Self {
            truncated: preview.truncated,
            ..Self::default()
        };
        for entry in &preview.files {
            if let Some(mut file) = Self::parse(&entry.text).files.into_iter().next() {
                file.notice = entry.notice;
                file.semantic = entry.semantic.as_ref();
                file.added = entry.added;
                file.removed = entry.removed;
                patch.added += file.added;
                patch.removed += file.removed;
                patch.files.push(file);
            }
        }
        patch
    }

    pub fn summary(&self) -> Markup {
        html! {
            strong.changed-total {
                span { (self.files.len()) @if self.truncated { "+" } " " @if self.files.len() == 1 { "file" } @else { "files" } }
                " changed"
            }
        }
    }

    pub fn file_anchor(&self, path: &str) -> Option<String> {
        self.files
            .iter()
            .position(|file| file.name == path)
            .map(|i| format!("file-{}", i + 1))
    }

    pub fn render_plan(mut self) -> Markup {
        if let Some(file) = self.files.first_mut() {
            file.name = "plan.md";
        }
        self.render(None)
    }

    pub fn render(&self, download: Option<&str>) -> Markup {
        let expand_by_default = self.files.len() <= 5;
        html! {
            @for (i, file) in self.files.iter().enumerate() {
                details.diff-file open[expand_by_default] {
                    summary {
                        span.diff-file-name { (file.name) }
                        span.diff-counts { (counts(file.added, file.removed)) }
                    }
                    div id=(format!("file-{}", i + 1)) {
                        @if let Some(notice) = file.notice {
                            p.diff-notice {
                                (notice)
                                @if let Some(download) = download { " " a href=(download) { "Download the full patch." } }
                            }
                        } @else if let Some(semantic) = file.semantic {
                            (render_semantic(semantic, file.name))
                            details.diff-raw {
                                summary { "Show line diff" }
                                (render_lines(&file.lines, &format!("Line diff for {}", file.name)))
                            }
                        } @else if file.lines.is_empty() {
                            p.diff-notice { "File metadata changed; no text changes." }
                        } @else {
                            (render_lines(&file.lines, &format!("Diff for {}", file.name)))
                        }
                    }
                }
            }
            @if let Some(download) = download.filter(|_| self.truncated) {
                p.review-meta { "More files are available in the " a href=(download) { "full patch" } "." }
            }
        }
    }
}

fn render_semantic(diff: &semantic::Diff, path: &str) -> Markup {
    html! {
        @match diff {
            semantic::Diff::Unchanged => { p.diff-notice { "No syntax changes." } }
            semantic::Diff::Changed(chunks) => {
                pre.diff-lines.diff-semantic tabindex="0" aria-label=(format!("Syntax diff for {path}")) {
                    @for chunk in chunks {
                        span.diff-chunk {
                            @for [old, new] in chunk {
                                @if let Some(line) = old { (render_semantic_line(line, false)) }
                                @if let Some(line) = new { (render_semantic_line(line, true)) }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn render_semantic_line(line: &semantic::Line, added: bool) -> Markup {
    let mut end = 0;
    html! {
        span.diff-line data-tone=(if added { "addition" } else { "deletion" }) {
            span.diff-number aria-hidden="true" { @if !added { (line.number) } }
            span.diff-number aria-hidden="true" { @if added { (line.number) } }
            span.diff-text {
                @for change in &line.changes {
                    @let start = std::mem::replace(&mut end, change.end);
                    (&line.text[start..change.start])
                    mark { (&line.text[change.clone()]) }
                }
                (&line.text[end..])
            }
        }
    }
}

fn render_lines(lines: &[Line<'_>], label: &str) -> Markup {
    html! {
        pre.diff-lines tabindex="0" aria-label=(label) {
            @for line in lines {
                span.diff-line data-tone=(line.tone) {
                    span.diff-number aria-hidden="true" { @if let Some(old) = line.old { (old) } }
                    span.diff-number aria-hidden="true" { @if let Some(new) = line.new { (new) } }
                    span.diff-text { (line.text) }
                }
            }
        }
    }
}

fn counts(added: usize, removed: usize) -> Markup {
    html! {
        span.diff-added aria-label=(format!("{added} additions")) { "+" (added) }
        span.diff-removed aria-label=(format!("{removed} deletions")) { "−" (removed) }
    }
}

fn hunk_start(header: &str) -> Option<(u64, u64)> {
    let mut fields = header.strip_prefix("@@ ")?.split_whitespace();
    let start = |range: &str, sign| range.strip_prefix(sign)?.split(',').next()?.parse().ok();
    Some((start(fields.next()?, '-')?, start(fields.next()?, '+')?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patch_groups_files_and_counts_only_hunk_lines() {
        let patch = Patch::parse(concat!(
            "diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -3,2 +5,2 @@\n context\n-old\n+<new>\n",
            "\\ No newline at end of file\ndiff --git a/b b/b\nBinary files a/b and b/b differ\n",
            "diff --git a/before b/after name\nsimilarity index 100%\nrename from before\nrename to after name\n",
        ));
        assert_eq!((patch.added, patch.removed), (1, 1));
        assert_eq!(patch.files.len(), 3);
        assert_eq!(patch.files[0].lines[2].old, Some(4));
        assert_eq!(patch.files[0].lines[3].new, Some(6));
        assert_eq!(patch.files[2].name, "after name");
        let html = patch.render(Some("/patch")).into_string();
        assert!(html.contains("&lt;new&gt;"));
        assert!(html.contains("Binary files a/b and b/b differ"));
        assert_eq!(patch.file_anchor("after name").as_deref(), Some("file-3"));
        assert!(html.contains("id=\"file-3\""));
        assert!(!html.contains("Changed files"));
        assert_eq!(html.matches("<details class=\"diff-file\"").count(), 3);
        assert!(!html.contains("+++ b/a"));
        assert_eq!(html.matches(" open><summary>").count(), 3);
    }
    #[test]
    fn small_diffs_open_while_larger_diffs_start_collapsed() {
        for (files, expanded) in [(1, 1), (5, 5), (6, 0)] {
            let text = (0..files)
                .map(|i| format!("diff --git a/{i} b/{i}\n@@ -0,0 +1 @@\n+file {i}\n"))
                .collect::<String>();
            let html = Patch::parse(&text).render(Some("/patch")).into_string();
            assert_eq!(html.matches("<details class=\"diff-file\"").count(), files);
            assert_eq!(html.matches(" open><summary>").count(), expanded);
        }
    }
}
