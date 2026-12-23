use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
};

use axum::{extract::Query, response::Html};
use maud::{Markup, html};

use super::{
    Path, State, WebError,
    changes::Comparison,
    commit_chip,
    components::{ButtonStyle, button_link, submit_button},
    review_layout,
};
use crate::{
    git::review_files::{self, File},
    revisions,
    store::{Error, Store},
};

#[derive(Default, serde::Deserialize)]
#[serde(default)]
pub(super) struct BrowseQuery {
    comparison: Comparison,
    file: Option<usize>,
}

pub(super) async fn browse(
    State(db): State<Store>,
    Path(id): Path<i64>,
    Query(query): Query<BrowseQuery>,
) -> Result<Html<String>, WebError> {
    let (files, truncated, index, source, sha, incremental) = db
        .run(move |conn| {
            let revision = revisions::get(conn, id)?;
            let previous = revision
                .previous(id)
                .filter(|_| query.comparison == Comparison::Previous);
            let incremental = previous.is_some();
            let base = previous.map_or(revision.base_sha.as_str(), |entry| &entry.head_sha);
            let (files, truncated) = review_files::list(&revision.root, base, &revision.head_sha)
                .map_err(Error::Conflict)?;
            let index = query.file.unwrap_or_default();
            if query.file.is_some() && index >= files.len() {
                return Err(Error::NotFound);
            }
            let selected = files.get(index);
            let source = selected.map(|file| file.source(&revision.root));
            let sha = if selected.is_some_and(|file| file.status == 'D') {
                base.to_owned()
            } else {
                revision.head_sha
            };
            Ok((files, truncated, index, source, sha, incremental))
        })
        .await?;
    let range = if incremental { "previous" } else { "all" };
    let browse_url = format!("/revisions/{id}/files?comparison={range}");
    let changes_url = format!("/revisions/{id}?tab=changes&comparison={range}");
    let mut tree = Directory::default();
    for (i, file) in files.iter().enumerate() {
        tree.insert(&file.path, i, i == index);
    }
    Ok(review_layout(
        "Browse files",
        html! {
            header.file-browser-heading {
                div {
                    h1 { "Browse files" }
                    p.review-meta {
                        @if incremental { "Changes since the last revision" } @else { "All changes against the recorded base" }
                    }
                }
                (button_link("← Back to Changes", &changes_url, None))
            }
            @if truncated {
                p.review-meta role="status" { "Only the first batch of changed files is shown. Download the patch from Changes for the complete list." }
            }
            @if let (Some(file), Some(source)) = (files.get(index), source) {
                div.file-browser {
                    nav.file-browser-tree aria-label="Changed files" {
                        h2 { "Changed files" span.review-meta { (files.len()) } }
                        (tree.render(&files, index, &browse_url))
                    }
                    section.file-browser-view aria-labelledby="file-heading" {
                        header {
                            h2 id="file-heading" { code { (&file.path) } }
                            div.file-browser-snapshot.review-meta {
                                @if file.status == 'D' { "Deleted · comparison base" } @else { "Submitted revision" }
                                (commit_chip(&sha))
                            }
                        }
                        @match source {
                            Ok(source) => (code_view(&source, &file.path)),
                            Err(message) => p.file-browser-message.review-meta { (message) },
                        }
                    }
                }
            } @else {
                p.review-meta { "No files changed in this comparison." }
            }
        },
        false,
        "Code review",
    ))
}

#[derive(Default)]
struct Directory<'a> {
    children: BTreeMap<&'a str, Directory<'a>>,
    files: BTreeSet<(&'a str, usize)>,
    active: bool,
}

impl<'a> Directory<'a> {
    fn insert(&mut self, path: &'a str, index: usize, active: bool) {
        let mut parts = path.splitn(64, '/').peekable();
        let mut dir = self;
        while let Some(part) = parts.next() {
            if parts.peek().is_some() {
                dir = dir.children.entry(part).or_default();
                dir.active |= active;
            } else {
                dir.files.insert((part, index));
            }
        }
    }

    fn render(&self, files: &[File], index: usize, url: &str) -> Markup {
        html! {
            ul {
                @for (name, dir) in &self.children {
                    li {
                        details open[dir.active] {
                            summary title=(name) { span { (name) } }
                            (dir.render(files, index, url))
                        }
                    }
                }
                @for (name, i) in &self.files {
                    li {
                        a href=(format!("{url}&file={i}")) aria-current=[(*i == index).then_some("page")] title=(&files[*i].path) {
                            span { (name) }
                            @let status = files[*i].status;
                            small aria-label=(match status { 'A' => "Added", 'D' => "Deleted", 'T' => "Type changed", _ => "Modified" }) { (status) }
                        }
                    }
                }
            }
        }
    }
}

fn code_view(source: &str, path: &str) -> Markup {
    let lines = source.lines().count().max(1);
    let mut numbers = String::new();
    let highlight = lines <= 10_000;
    if highlight {
        for number in 1..=lines {
            let _ = writeln!(numbers, "{number}");
        }
    }
    html! {
        form.file-browser-search role="search" aria-label="Find in file" hidden {
            label.visually-hidden for="file-browser-search" { "Find in file" }
            input.input id="file-browser-search" type="search" placeholder="Find in file…" autocomplete="off" spellcheck="false" maxlength="256";
            div.file-browser-search-actions {
                (submit_button("Previous", ButtonStyle::CompactOutline, None, true))
                (submit_button("Next", ButtonStyle::CompactOutline, None, true))
            }
            output.review-meta aria-live="polite" {}
        }
        div.file-browser-code tabindex="0" role="region" aria-label="File contents" {
            @if !numbers.is_empty() {
                pre.file-browser-lines aria-hidden="true" { (numbers) }
            }
            pre { code data-highlight-path=[highlight.then_some(path)] { (source) } }
        }
        script src="/assets/review-files.js" defer {}
        @if !highlight {
            p.file-browser-message.review-meta { "Syntax highlighting is disabled for large files." }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn displays_escaped_source_and_leaves_syntax_highlighting_off_for_very_long_files() {
        let small = code_view("<script>\n\n</script>\n", "example.html").into_string();
        assert!(small.contains("&lt;script&gt;\n\n&lt;/script&gt;"));
        assert!(small.contains(">1\n2\n3\n</pre>"));
        assert!(small.contains("/assets/review-files.js"));

        let source = "x\n".repeat(10_001);
        let large = code_view(&source, "main.rs").into_string();
        assert!(large.contains(&source));
        assert!(!large.contains("data-highlight-path"));
        assert!(large.contains("Find in file"));
    }

    #[test]
    fn highlights_a_2000_line_file_larger_than_the_old_byte_limit() {
        let source = "const EXAMPLE: &str = \"A realistic line of source code\";\n".repeat(2000);
        assert!(source.len() > 64 * 1024);
        let page = code_view(&source, "main.rs").into_string();
        assert!(page.contains("\n1999\n2000\n</pre>"));
        assert!(page.contains("data-highlight-path=\"main.rs\""));
        assert!(page.contains("/assets/review-files.js"));
    }
}
