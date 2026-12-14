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
                                @if let Some(merged) = old.as_ref().zip(new.as_ref()).and_then(|(old, new)| inline_edit(old, new)) {
                                    (merged)
                                } @else {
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
}

// Split snake_case at underscores so unchanged name segments remain context.
fn tokens(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut previous = 0;
    for (i, c) in text.char_indices() {
        let kind = if c.is_alphanumeric() {
            1
        } else if c.is_whitespace() {
            2
        } else {
            0
        };
        if i > 0 && (kind == 0 || kind != previous) {
            parts.push(&text[start..i]);
            start = i;
        }
        previous = kind;
    }
    if start < text.len() {
        parts.push(&text[start..]);
    }
    parts
}

fn inline_edit(old: &semantic::Line, new: &semantic::Line) -> Option<Markup> {
    let a = tokens(&old.text);
    let b = tokens(&new.text);
    let prefix = a.iter().zip(&b).take_while(|(a, b)| a == b).count();
    let suffix = a[prefix..]
        .iter()
        .rev()
        .zip(b[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let start = a[..prefix].iter().map(|s| s.len()).sum::<usize>();
    let end = old.text.len() - a[a.len() - suffix..].iter().map(|s| s.len()).sum::<usize>();
    let (a, b) = (&a[prefix..a.len() - suffix], &b[prefix..b.len() - suffix]);
    // Bound the token alignment work for generated/minified lines; retain the two-row fallback.
    let width = b.len() + 1;
    let cells = (a.len() + 1).checked_mul(width)?;
    if cells > 16_384 {
        return None;
    }
    let mut lcs = vec![0u16; cells];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            lcs[i * width + j] = if a[i] == b[j] {
                1 + lcs[(i + 1) * width + j + 1]
            } else {
                lcs[(i + 1) * width + j].max(lcs[i * width + j + 1])
            };
        }
    }
    let mut pieces = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < a.len() || j < b.len() {
        if i < a.len() && j < b.len() && a[i] == b[j] {
            pieces.push(html! { (a[i]) });
            i += 1;
            j += 1;
        } else {
            let (left, right) = (i, j);
            while (i < a.len() || j < b.len()) && !(i < a.len() && j < b.len() && a[i] == b[j]) {
                if j == b.len()
                    || (i < a.len() && lcs[(i + 1) * width + j] >= lcs[i * width + j + 1])
                {
                    i += 1;
                } else {
                    j += 1;
                }
            }
            pieces.push(html! { @if left<i { del { (a[left..i].concat()) } } @if right<j { ins { (b[right..j].concat()) } } });
        }
    }
    Some(html! {
        span.diff-line {
            span.diff-number aria-hidden="true" { (old.number) } span.diff-number aria-hidden="true" { (new.number) }
            span.diff-text { (&old.text[..start]) @for piece in pieces { (piece) } (&old.text[end..]) }
        }
    })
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
    fn paired_edits_share_context_once() {
        let line = |text: &str| semantic::Line {
            number: 7,
            text: text.into(),
            changes: vec![],
        };
        let html = inline_edit(
            &line("set(old, café, low);"),
            &line("set(new, café, high);"),
        )
        .unwrap()
        .into_string();
        assert!(
            html.contains(
                "set(<del>old</del><ins>new</ins>, café, <del>low</del><ins>high</ins>);"
            )
        );
        assert_eq!(html.matches("class=\"diff-line\"").count(), 1);
    }
    #[test]
    fn snake_case_edits_preserve_unchanged_segments() {
        let line = |text: &str| semantic::Line {
            number: 1,
            text: text.into(),
            changes: vec![],
        };
        for (old, new, expected) in [
            (
                "load(cert, key)",
                "load(origin_cert, origin_key)",
                "load(<ins>origin_</ins>cert, <ins>origin_</ins>key)",
            ),
            ("origin_cert", "cert", "<del>origin_</del>cert"),
            ("cert", "cert_path", "cert<ins>_path</ins>"),
        ] {
            let html = inline_edit(&line(old), &line(new)).unwrap().into_string();
            assert!(
                html.contains(&format!("<span class=\"diff-text\">{expected}</span>")),
                "{html}"
            );
        }
    }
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
