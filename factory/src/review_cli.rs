use std::{
    collections::BTreeMap,
    fmt::Write as _,
    io::{Read as _, Write as _},
    path::PathBuf,
};

use anyhow::{Context, ensure};
use serde::Serialize;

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
    /// Trusted review decisions and scope, stored outside the reviewed checkout.
    #[arg(long)]
    review_context: Option<PathBuf>,
    #[arg(long, value_enum, default_value = "markdown")]
    format: Format,
    /// Also write the structured JSON report to this file, including on agent errors.
    #[arg(long)]
    json_report: Option<PathBuf>,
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
}

pub async fn run(args: Args, config: Option<Config>) -> anyhow::Result<()> {
    let config = config
        .context("Review requires a trusted Factory config with Pi and pi_agent_dir configured.")?;
    let repo = args
        .repo
        .canonicalize()
        .context("resolving repository directory")?;
    let root = repo.to_str().context("Repository path is not UTF-8.")?;
    let context = args
        .review_context
        .as_deref()
        .map(load_context)
        .transpose()?
        .into_iter()
        .collect::<Vec<_>>();
    let (base, head, target) = git::review_commits(root, &args.base, &args.head)?;
    let checks = if git::has_revision_changes(root, &base, &head).map_err(anyhow::Error::msg)? {
        check_worker::review_snapshot(&config, root, &base, &head, &target, &context).await?
    } else {
        Vec::new()
    };
    let groups = checks::finding_groups(&checks);
    let report = Report {
        base,
        head,
        target,
        checks,
        groups,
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

fn load_context(path: &std::path::Path) -> anyhow::Result<check_worker::ReviewContext> {
    const MAX_BYTES: usize = 16 * 1024;
    let mut text = String::new();
    std::fs::File::open(path)
        .with_context(|| format!("opening trusted review context {}", path.display()))?
        .take((MAX_BYTES + 1) as u64)
        .read_to_string(&mut text)?;
    ensure!(
        !text.trim().is_empty() && text.len() <= MAX_BYTES,
        "Review context must contain nonblank UTF-8 text of at most 16 KiB."
    );
    Ok(check_worker::ReviewContext {
        source: "trusted review context".into(),
        text,
    })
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
            return output;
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
