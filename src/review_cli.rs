use std::{
    collections::BTreeMap,
    fmt::Write as _,
    io::{Read, Write as _},
    path::{Path, PathBuf},
};

use anyhow::{Context, ensure};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    agent_config::{Config, FactoryConfig},
    check_worker,
    checks::{self, Check, FindingGroup, Severity, Status},
    git,
};

#[derive(clap::Parser)]
#[command(about = "Review a Git revision locally with Pi agents; no server or database required")]
struct StandaloneArgs {
    /// Override the trusted config at ~/.config/software-factory/factory.toml.
    #[arg(long, env = "AGENTS_CONFIG")]
    config: Option<PathBuf>,
    #[command(flatten)]
    review: Args,
}

pub async fn run_standalone() -> anyhow::Result<()> {
    use clap::Parser as _;
    let args = StandaloneArgs::parse();
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let config = FactoryConfig::discover(args.config.as_deref(), home.as_deref())?;
    run(args.review, config.agents).await
}

#[derive(clap::Args)]
pub struct Args {
    /// Target branch, tag or commit. Review starts at its merge base with --head.
    #[arg(long)]
    base: String,
    /// Branch, tag or commit to review.
    #[arg(long, default_value = "HEAD")]
    head: String,
    /// Repository to review (defaults to the current directory).
    #[arg(long, default_value = ".")]
    repo: PathBuf,
    #[arg(long, value_enum, default_value = "markdown")]
    format: Format,
    /// Also write the structured JSON report to this file, including on agent errors.
    #[arg(long)]
    json_report: Option<PathBuf>,
    /// Independently recheck findings from a prior structured review report.
    #[arg(long)]
    previous_report: Option<PathBuf>,
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum Format {
    Json,
    Markdown,
    GithubActions,
}

#[derive(Serialize)]
struct Report {
    base: String,
    head: String,
    target: String,
    checks: Vec<Check>,
    groups: Vec<FindingGroup>,
    #[serde(skip_serializing_if = "Option::is_none")]
    follow_up: Option<FollowUp>,
}

#[derive(Deserialize)]
struct PreviousReport {
    head: String,
    checks: Vec<Check>,
    groups: Vec<PreviousGroup>,
}

#[derive(Serialize, Deserialize)]
struct PreviousGroup {
    id: usize,
    root_cause: String,
    reports: Vec<PreviousFinding>,
}

#[derive(Serialize, Deserialize)]
struct PreviousFinding {
    finding: checks::Finding,
}

#[derive(Serialize)]
struct FollowUp {
    previous_head: String,
    omitted: usize,
    findings: Vec<RecheckedFinding>,
}

#[derive(Serialize)]
struct RecheckedFinding {
    id: usize,
    title: String,
    status: RecheckStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    evidence: Option<RecheckEvidence>,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum RecheckStatus {
    StillPresent,
    Resolved,
    NotVerified,
}

impl RecheckStatus {
    fn label(self) -> &'static str {
        match self {
            Self::StillPresent => "Still present",
            Self::Resolved => "Resolved",
            Self::NotVerified => "Not verified",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Verdict {
    id: usize,
    status: RecheckStatus,
    evidence: Option<RecheckEvidence>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RecheckEvidence {
    path: String,
    line: usize,
    quote: String,
    explanation: String,
}

fn completed(checks: &[Check]) -> bool {
    checks
        .iter()
        .any(|check| matches!(check.status, Status::Passed | Status::Failed))
        && checks
            .iter()
            .all(|check| check.status != Status::Errored && !check.status.pending())
}

fn read_previous(path: &Path, head: &str) -> Option<PreviousReport> {
    const MAX: u64 = 512 * 1024;
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(MAX + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX {
        return None;
    }
    let report: PreviousReport = serde_json::from_slice(&bytes).ok()?;
    let valid_head = report.head.len() == head.len()
        && report.head != head
        && report
            .head
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    let mut ids = std::collections::BTreeSet::new();
    if !valid_head
        || !report.groups.iter().all(|group| {
            group.id > 0
                && ids.insert(group.id)
                && !group.root_cause.trim().is_empty()
                && !group.reports.is_empty()
        })
    {
        return None;
    }
    Some(report)
}

fn verify_evidence(root: &str, head: &str, evidence: &RecheckEvidence) -> bool {
    evidence.line > 0
        && evidence.path.len() <= 512
        && evidence
            .path
            .split('/')
            .all(|part| !matches!(part, "" | "." | ".."))
        && !evidence.path.chars().any(char::is_control)
        && !evidence.quote.trim().is_empty()
        && evidence.quote.len() <= 512
        && !evidence.explanation.trim().is_empty()
        && evidence.explanation.len() <= 512
        && git::snapshot_document(root, head, &evidence.path).is_ok_and(|text| {
            text.lines()
                .nth(evidence.line - 1)
                .is_some_and(|line| line.trim() == evidence.quote.trim())
        })
}

async fn follow_up(
    config: &Config,
    root: &str,
    head: &str,
    checks: &[Check],
    path: &Path,
) -> Option<FollowUp> {
    const LIMIT: usize = 16;
    let mut previous = read_previous(path, head)?;
    let omitted = previous.groups.len().saturating_sub(LIMIT);
    previous.groups.truncate(LIMIT);
    let mut verdicts = Vec::new();
    if completed(checks)
        && completed(&previous.checks)
        && !previous.groups.is_empty()
        && let Some(git_dir) = git::common_dir(Path::new(root))
        && let Some(git_dir) = git_dir.to_str()
    {
        for group in &mut previous.groups {
            group.reports.truncate(1);
        }
        let prompt = json!({"review_kind": "finding_recheck", "previous_head": previous.head, "head": head, "findings": previous.groups});
        if let Some(answer) = check_worker::recheck_findings(config, &prompt, git_dir, head).await
            && answer.len() <= 32 * 1024
        {
            verdicts = serde_json::from_str::<Vec<Verdict>>(&answer).unwrap_or_default();
            if verdicts.len() > LIMIT {
                verdicts.clear();
            }
        }
    }
    let findings = previous
        .groups
        .into_iter()
        .map(|group| {
            let mut matches = verdicts.iter().filter(|verdict| verdict.id == group.id);
            let mut finding = RecheckedFinding {
                id: group.id,
                title: group.root_cause,
                status: RecheckStatus::NotVerified,
                evidence: None,
            };
            if let Some(verdict) = matches.next()
                && matches.next().is_none()
                && let Some(evidence) = &verdict.evidence
                && !matches!(verdict.status, RecheckStatus::NotVerified)
                && verify_evidence(root, head, evidence)
            {
                finding.status = verdict.status;
                finding.evidence = Some(RecheckEvidence {
                    path: evidence.path.clone(),
                    line: evidence.line,
                    quote: evidence.quote.clone(),
                    explanation: evidence.explanation.clone(),
                });
            }
            finding
        })
        .collect();
    Some(FollowUp {
        previous_head: previous.head,
        omitted,
        findings,
    })
}

pub async fn run(args: Args, config: Option<Config>) -> anyhow::Result<()> {
    let config = config
        .context("Review requires a trusted Factory config with Pi and pi_agent_dir configured.")?;
    let repo = args
        .repo
        .canonicalize()
        .context("resolving repository directory")?;
    let root = repo.to_str().context("Repository path is not UTF-8.")?;
    let (base, head, target) = git::review_commits(root, &args.base, &args.head)?;
    let checks = if git::has_revision_changes(root, &base, &head).map_err(anyhow::Error::msg)? {
        check_worker::review_snapshot(&config, root, &base, &head, &target).await?
    } else {
        Vec::new()
    };
    let groups = checks::finding_groups(&checks);
    let follow_up = if let Some(path) = args.previous_report {
        follow_up(&config, root, &head, &checks, &path).await
    } else {
        None
    };
    let report = Report {
        base,
        head,
        target,
        checks,
        groups,
        follow_up,
    };
    if let Some(path) = args.json_report {
        let file = std::fs::File::create(&path)
            .with_context(|| format!("creating review report {}", path.display()))?;
        serde_json::to_writer(file, &report)
            .with_context(|| format!("writing review report {}", path.display()))?;
    }
    let mut stdout = std::io::stdout().lock();
    match args.format {
        Format::Json => {
            serde_json::to_writer_pretty(&mut stdout, &report)?;
            writeln!(stdout)?;
        }
        Format::Markdown => write!(stdout, "{}", report.markdown())?,
        Format::GithubActions => {
            let summary = report.markdown();
            if let Some(path) = std::env::var_os("GITHUB_STEP_SUMMARY") {
                let mut file = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(path)
                    .context("opening GITHUB_STEP_SUMMARY")?;
                writeln!(file, "{summary}")?;
            } else {
                write!(stdout, "{summary}")?;
            }
            write!(stdout, "{}", report.annotations(root))?;
        }
    }
    stdout.flush()?;
    ensure!(
        !report
            .checks
            .iter()
            .any(|check| check.status == Status::Errored),
        "Review incomplete: one or more agents errored."
    );
    Ok(())
}

impl Report {
    fn markdown(&self) -> String {
        let mut output = format!(
            "## Factory code review\n\n`{}` → `{}`\n\n",
            self.base, self.head
        );
        if self
            .checks
            .iter()
            .any(|check| check.status == Status::Errored)
        {
            output.push_str("**Review incomplete:** One or more agents errored.\n\n");
        }
        if self.checks.is_empty() {
            output.push_str("No checks ran (no changes or no matching reviewers).\n");
            if self.follow_up.is_none() {
                return output;
            }
        }
        if self.groups.is_empty() {
            output.push_str("No findings reported.\n");
        }
        for group in &self.groups {
            let finding = &group.reports[0].finding;
            let disposition = if group.actionable {
                "Needs action"
            } else {
                "Follow-up"
            };
            let _ = writeln!(
                output,
                "### {}. {}\n\n**{} · {}**\n",
                group.id,
                markdown_text(&group.root_cause),
                finding.severity.label(),
                disposition
            );
            let _ = writeln!(
                output,
                "{}\n",
                markdown_text(group.summary.as_deref().unwrap_or(&finding.evidence))
            );
            for source in &group.reports {
                let _ = write!(output, "- {}", markdown_text(&source.source.check));
                if let Some(path) = &source.finding.path {
                    let _ = write!(output, " — {}", markdown_text(path));
                    if let Some(line) = source.finding.line {
                        let _ = write!(output, ":{line}");
                    }
                }
                output.push('\n');
            }
            output.push('\n');
        }
        output.push_str("### Checks\n\n");
        for check in &self.checks {
            let _ = write!(
                output,
                "- {}: **{}**",
                markdown_text(&check.name),
                check.status.as_str()
            );
            if let Some(detail) = check.error.as_ref().or(check.details.as_ref()) {
                let _ = write!(output, " — {}", markdown_text(detail));
            }
            output.push('\n');
        }
        if let Some(follow_up) = &self.follow_up {
            let _ = writeln!(
                output,
                "\n### Previous findings recheck (`{}`)\n",
                follow_up.previous_head
            );
            for finding in &follow_up.findings {
                let _ = writeln!(
                    output,
                    "- **{}**: {}",
                    finding.status.label(),
                    markdown_text(&finding.title)
                );
                if let Some(evidence) = &finding.evidence {
                    let _ = writeln!(
                        output,
                        "  - {}:{} — {}",
                        markdown_text(&evidence.path),
                        evidence.line,
                        markdown_text(&evidence.explanation)
                    );
                }
            }
            if follow_up.omitted > 0 {
                let _ = writeln!(
                    output,
                    "- {} additional findings were not rechecked.",
                    follow_up.omitted
                );
            }
        }
        output
    }

    fn annotations(&self, root: &str) -> String {
        let mut output = String::new();
        let mut added = BTreeMap::new();
        for group in &self.groups {
            let Some((path, line)) = group.reports.iter().find_map(|source| {
                let path = source.finding.path.as_deref()?;
                let line = source.finding.line?;
                added
                    .entry(path)
                    .or_insert_with(|| git::added_review_lines(root, &self.base, &self.head, path))
                    .iter()
                    .any(|range| range.contains(&line))
                    .then_some((path, line))
            }) else {
                continue;
            };
            let finding = &group.reports[0].finding;
            let level = match (group.actionable, &finding.severity) {
                (true, Severity::High | Severity::Critical | Severity::Medium) => "warning",
                _ => "notice",
            };
            let _ = writeln!(
                output,
                "::{level} file={},line={line},title={}::{}",
                actions_escape(path, true),
                actions_escape(&group.root_cause, true),
                actions_escape(group.summary.as_deref().unwrap_or(&finding.evidence), false)
            );
        }
        output
    }
}

// Model output is untrusted: neither Markdown nor runner commands are passed through raw.
fn markdown_text(text: &str) -> String {
    let mut output = String::new();
    for ch in text.chars() {
        if ch.is_ascii_punctuation() {
            let _ = write!(output, "&#{};", ch as u32);
        } else if ch.is_control() {
            output.push(' ');
        } else {
            output.push(ch);
        }
    }
    output
}

fn actions_escape(value: &str, property: bool) -> String {
    let mut output = String::new();
    for ch in value.chars() {
        match ch {
            '%' => output.push_str("%25"),
            '\n' => output.push_str("%0A"),
            '\r' => output.push_str("%0D"),
            ':' if property => output.push_str("%3A"),
            ',' if property => output.push_str("%2C"),
            ch if ch.is_control() => output.push(' '),
            ch => output.push(ch),
        }
    }
    output
}
