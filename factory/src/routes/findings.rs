use maud::{Markup, html};
use serde::Deserialize;

#[derive(Deserialize)]
pub(super) struct Finding {
    title: String,
    severity: String,
    evidence: String,
    path: Option<String>,
    line: Option<u32>,
    adr: Option<String>,
    disposition: Option<String>,
}

pub(super) fn render_findings(findings: &[Finding]) -> Markup {
    html! {
        @if !findings.is_empty() {
            ul {
                @for finding in findings {
                    li {
                        strong { (&finding.title) } " · " (&finding.severity)
                        @if finding.disposition.as_deref() == Some("follow_up") { " · Follow-up" }
                        @if let Some(path) = finding.path.as_deref().or(finding.adr.as_deref()) {
                            " · " code { (path) @if let Some(line) = finding.line { ":" (line) } }
                        }
                        p.review-evidence { (&finding.evidence) }
                    }
                }
            }
        }
    }
}
