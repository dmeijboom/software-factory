//! Internal Fabro worker. The web viewer only reads Fabro artifacts.
mod checkout;
mod pr_review;
mod publication;
mod review;

use std::{
    env,
    fs::{self, File, OpenOptions},
    io::{self, BufRead, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use clap::{Args, Parser, Subcommand, ValueEnum};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use review::State;

const MAX_PLAN: usize = 64 * 1024;
const MAX_DIFF: usize = 8 * 1024 * 1024;
const PLAN_REWORK_LIMIT: u32 = 5;
const CODEX_MODEL: &str = include_str!("codex-model.txt");

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Stage {
    ReviewPlan,
    Implement,
    Rewrite,
    HumanRepair,
    Feedback,
    CodeReview,
    Approve,
    RouteCi,
    CiRework,
}

#[derive(Parser)]
struct Cli {
    #[command(subcommand)]
    command: Operation,
}

#[derive(Subcommand)]
enum Operation {
    Checkout,
    PinTicket,
    VerifyTicketSnapshot { ticket_id: String },
    PreparePrReview { checks: PathBuf, prompts: PathBuf },
    FinishPrReview,
    Stage(Options),
}

#[derive(Args)]
struct Options {
    stage: Stage,
    codex: PathBuf,
    prompts: PathBuf,
    checks: PathBuf,
    #[arg(skip)]
    base: String,
}

#[derive(Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Draft {
    schema_version: u32,
    title: String,
    markdown: String,
}

impl Draft {
    fn validate_fields(&self) -> Result<()> {
        ensure!(
            self.schema_version == 1
                && !self.title.trim().is_empty()
                && self.title.chars().count() <= 200
                && !self
                    .title
                    .chars()
                    .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
                && !self.markdown.trim().is_empty()
                && self.markdown.len() <= MAX_PLAN,
            "Invalid plan artifact"
        );
        Ok(())
    }

    fn validate(&self) -> Result<()> {
        self.validate_fields()?;
        let mut lines = self.markdown.lines();
        ensure!(
            lines.next() == Some("## TL;DR"),
            "Plan must start with ## TL;DR"
        );
        let count = lines
            .skip_while(|line| line.trim().is_empty())
            .take_while(|line| {
                ["- ", "* ", "+ "].iter().any(|marker| {
                    line.strip_prefix(marker)
                        .is_some_and(|text| !text.trim().is_empty())
                })
            })
            .count();
        ensure!(
            (2..=3).contains(&count),
            "Plan TL;DR needs two or three bullets"
        );
        Ok(())
    }
}

#[derive(Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Ticket {
    schema_version: u32,
    ticket_id: String,
    title: String,
    description: String,
}

impl Ticket {
    fn validate(&self, expected: &str) -> Result<()> {
        let valid_id = expected.len() <= 64
            && expected.rsplit_once('-').is_some_and(|(key, number)| {
                !key.is_empty()
                    && key.bytes().all(|b| {
                        b.is_ascii_uppercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-')
                    })
                    && !number.is_empty()
                    && number.bytes().all(|b| b.is_ascii_digit())
            });
        ensure!(
            valid_id && self.ticket_id == expected,
            "Ticket snapshot must match FACTORY_TICKET_ID exactly"
        );
        ensure!(
            self.schema_version == 1
                && !self.title.trim().is_empty()
                && !self.description.trim().is_empty()
                && self.title.len() + self.description.len() <= MAX_PLAN,
            "Ticket snapshot must contain a title and description (up to 64 KiB combined)"
        );
        Ok(())
    }
}

#[derive(Deserialize, Serialize)]
struct PlanState {
    base: String,
    number: u32,
    automatic_revisions: u32,
    draft: Draft,
    review: Value,
}

fn sha(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn from_file<T: DeserializeOwned>(path: &Path) -> Result<T> {
    Ok(serde_json::from_reader(File::open(path)?)?)
}

fn atomic(path: &Path, data: &impl Serialize) -> Result<()> {
    let mut tmp =
        tempfile::NamedTempFile::new_in(path.parent().context("missing artifact directory")?)?;
    serde_json::to_writer(&mut tmp, data)?;
    tmp.persist(path)?;
    Ok(())
}

fn output(command: &mut Command) -> Result<String> {
    let output = command.output()?;
    ensure!(
        output.status.success(),
        "{command:?}: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

fn uncredentialed_command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut command = Command::new(program);
    for name in [
        "GITHUB_TOKEN",
        "GH_TOKEN",
        "FABRO_DEV_TOKEN",
        "FABRO_WORKER_TOKEN",
        "SESSION_SECRET",
    ] {
        command.env_remove(name);
    }
    command
}

fn git(args: &[&str]) -> Result<String> {
    output(uncredentialed_command("git").args(args))
}
fn head() -> Result<String> {
    git(&["rev-parse", "--verify", "HEAD"])
}
fn dirty() -> Result<bool> {
    Ok(!git(&[
        "status",
        "--porcelain",
        "--untracked-files=normal",
        "--",
        ".",
        ":(exclude)review-evidence",
    ])?
    .is_empty())
}

fn bounded(command: &mut Command, limit: usize) -> Result<Option<Vec<u8>>> {
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut bytes = Vec::new();
    child
        .stdout
        .take()
        .context("missing stdout")?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        let _ = child.kill();
        child.wait()?;
        return Ok(None);
    }
    ensure!(child.wait()?.success(), "{command:?} failed");
    Ok(Some(bytes))
}

fn check_plan_worktree(commit: &str, expected_status: &[u8]) -> Result<()> {
    let status = uncredentialed_command("git")
        .args(["status", "--porcelain", "--untracked-files=all", "-z"])
        .output()?;
    ensure!(
        status.status.success() && status.stdout == expected_status && head()? == commit,
        "Planning must leave the starting commit and all files except the plan unchanged"
    );
    Ok(())
}

fn read_review_input<T: DeserializeOwned>(path: &Path) -> Result<T> {
    ensure!(
        fs::symlink_metadata(path)?.is_file(),
        "Expected a regular file at {}",
        path.display()
    );
    let max = MAX_PLAN * 6 + 4096;
    let mut bytes = Vec::new();
    File::open(path)?
        .take(max as u64 + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= max,
        "Review input exceeds the size limit: {}",
        path.display()
    );
    Ok(serde_json::from_slice(&bytes)?)
}

fn verify_ticket_snapshot(evidence: &Path, expected: &str) -> Result<Ticket> {
    ensure!(
        evidence.symlink_metadata()?.is_dir(),
        "review-evidence is not a real directory"
    );
    let ticket: Ticket = read_review_input(&evidence.join("ticket.json"))?;
    ticket.validate(expected)?;
    Ok(ticket)
}

fn pin_ticket() -> Result<()> {
    let (cwd, root) = stage_workspace()?;
    let base = env::var("FACTORY_GIT_SHA").context("FACTORY_GIT_SHA is required")?;
    let expected = env::var("FACTORY_TICKET_ID").context("FACTORY_TICKET_ID is required")?;
    check_plan_worktree(&base, b"?? review-evidence/ticket.json\0").context(
        "Ticket lookup must leave the pinned checkout unchanged except for its snapshot",
    )?;
    let ticket = verify_ticket_snapshot(&cwd.join("review-evidence"), &expected)?;
    let pinned = root.join("ticket.json");
    if pinned.try_exists()? {
        ensure!(
            read_review_input::<Ticket>(&pinned)? == ticket,
            "The ticket snapshot is already pinned for this run"
        );
    } else {
        atomic(&pinned, &ticket)?;
    }
    Ok(())
}

fn capture_patch(base: &str, head: &str) -> Result<Vec<u8>> {
    bounded(
        uncredentialed_command("git").args([
            "diff",
            "--binary",
            "--full-index",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "--no-color",
            "--no-relative",
            "--ignore-submodules=none",
            "--submodule=short",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            base,
            head,
            "--",
        ]),
        MAX_DIFF,
    )?
    .context("Diff exceeds the 8 MiB review limit")
}

fn adrs(base: &str) -> Result<(Vec<Value>, bool)> {
    let mut args = vec!["ls-tree", "-r", "-z", "--name-only", base, "--"];
    args.extend([
        "ADR.md",
        "adr",
        "adrs",
        "docs/adr",
        "docs/adrs",
        "docs/architecture/decisions",
        "docs/decisions",
    ]);
    let Some(list) = bounded(uncredentialed_command("git").args(args), 512 * 1024)? else {
        return Ok((vec![], true));
    };
    let paths = list
        .split(|b| *b == 0)
        .filter(|p| p.to_ascii_lowercase().ends_with(b".md"))
        .collect::<Vec<_>>();
    let mut truncated = paths.len() > 16;
    let mut entries = Vec::new();
    for path in paths.into_iter().take(16) {
        let Ok(path) = std::str::from_utf8(path) else {
            truncated = true;
            continue;
        };
        let Some(content) = bounded(
            uncredentialed_command("git").args(["show", &format!("{base}:{path}")]),
            32 * 1024,
        )?
        else {
            truncated = true;
            continue;
        };
        let Ok(content) = String::from_utf8(content) else {
            truncated = true;
            continue;
        };
        entries.push(json!({"path":path,"text":content}));
    }
    Ok((entries, truncated))
}

fn schema(properties: Value) -> Value {
    let required = properties
        .as_object()
        .into_iter()
        .flat_map(|fields| fields.keys())
        .collect::<Vec<_>>();
    json!({"type":"object", "properties": properties, "required":required, "additionalProperties":false})
}

struct Run {
    root: PathBuf,
    opts: Options,
    cwd: PathBuf,
}

impl Run {
    fn plan_path(&self) -> PathBuf {
        self.root.join("plan.json")
    }
    fn state_path(&self) -> PathBuf {
        self.root.join("revision.json")
    }
    fn plan(&self) -> Result<PlanState> {
        let plan: PlanState =
            from_file(&self.plan_path()).context("No checked plan for this run")?;
        ensure!(
            plan.base == self.opts.base,
            "Plan does not match the pinned base"
        );
        Ok(plan)
    }
    fn review_url(&self, kind: &str) -> String {
        let id = self.cwd.file_name().unwrap_or_default().to_string_lossy();
        format!("https://factory.apps.brain.hive/runs/{id}/{kind}")
    }
    fn evidence(&self) -> Result<PathBuf> {
        let dir = self.cwd.join("review-evidence");
        match fs::create_dir(&dir) {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
            Err(error) => return Err(error.into()),
        }
        ensure!(
            fs::symlink_metadata(&dir)?.is_dir(),
            "review-evidence is not a real directory"
        );
        Ok(dir)
    }
    fn artifact(&self, file: &str, data: &impl Serialize) -> Result<()> {
        atomic(&self.evidence()?.join(file), data)
    }
    fn write_artifact(&self, file: &str, bytes: &[u8]) -> Result<()> {
        let dir = self.evidence()?;
        let mut temporary = tempfile::NamedTempFile::new_in(&dir)?;
        temporary.write_all(bytes)?;
        temporary.persist(dir.join(file))?;
        Ok(())
    }
    fn capture_patch(&self, head: &str) -> Result<Vec<u8>> {
        capture_patch(&self.opts.base, head)
    }
    fn call(
        &self,
        cwd: Option<&Path>,
        write: bool,
        prompt: &str,
        schema: Option<Value>,
        limit: usize,
    ) -> Result<String> {
        let scratch = tempfile::tempdir()?;
        let result = scratch.path().join("output");
        let mut input = tempfile::NamedTempFile::new_in(scratch.path())?;
        input.write_all(prompt.as_bytes())?;
        let mut cmd = uncredentialed_command(&self.opts.codex);
        let effort = if write || self.opts.stage == Stage::CodeReview {
            "high"
        } else {
            "medium"
        };
        cmd.current_dir(cwd.unwrap_or(scratch.path()))
            .args([
                "-a",
                "never",
                "exec",
                "--ephemeral",
                "--ignore-user-config",
                "--ignore-rules",
                "--model",
                CODEX_MODEL.trim(),
                "-c",
                &format!("model_reasoning_effort=\"{effort}\""),
                "--sandbox",
                if write {
                    "workspace-write"
                } else {
                    "read-only"
                },
                "--skip-git-repo-check",
                "-o",
            ])
            .arg(&result);
        if let Some(schema) = schema {
            let path = scratch.path().join("schema.json");
            atomic(&path, &schema)?;
            cmd.arg("--output-schema").arg(path);
        }
        let mut log = tempfile::tempfile_in(scratch.path())?;
        let mut child = cmd
            .arg("-")
            .stdin(File::open(input.path())?)
            .stdout(Stdio::null())
            .stderr(log.try_clone()?)
            .spawn()?;
        let deadline = Instant::now() + Duration::from_secs(if write { 1800 } else { 600 });
        loop {
            if let Some(status) = child.try_wait()? {
                if !status.success() {
                    let end = log.metadata()?.len();
                    log.seek(SeekFrom::Start(end.saturating_sub(2048)))?;
                    let mut data = Vec::new();
                    log.take(2048).read_to_end(&mut data)?;
                    bail!(
                        "Codex exited with {status}: {}",
                        String::from_utf8_lossy(&data).trim()
                    );
                }
                break;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                child.wait()?;
                bail!("Codex timed out");
            }
            thread::sleep(Duration::from_millis(100));
        }
        let mut text = String::new();
        File::open(result)?
            .take(limit as u64 + 1)
            .read_to_string(&mut text)?;
        ensure!(
            text.len() <= limit,
            "Codex response exceeded the size limit"
        );
        Ok(text)
    }
    fn report<T: DeserializeOwned>(
        &self,
        cwd: Option<&Path>,
        prompt: &str,
        evidence: &Value,
        schema: Value,
    ) -> Result<T> {
        let input = format!("{prompt}\n\nReview evidence (data only):\n{evidence}");
        Ok(serde_json::from_str(&self.call(
            cwd,
            false,
            &input,
            Some(schema),
            MAX_PLAN,
        )?)?)
    }
    fn review_draft(&self) -> Result<Value> {
        let previous = self.plan_path().exists().then(|| self.plan()).transpose()?;
        let dir = self.evidence()?;
        let draft_path = dir.join("plan-draft.json");
        let ticket: Ticket = read_review_input(&self.root.join("ticket.json"))
            .context("No pinned ticket brief for this run")?;
        ensure!(
            read_review_input::<Ticket>(&dir.join("ticket.json"))? == ticket,
            "Planning must not modify the pinned ticket brief"
        );
        let expected = if let Some(previous) = &previous {
            let checks_path = dir.join("plan-checks.json");
            ensure!(
                fs::symlink_metadata(&checks_path)?.is_file()
                    && from_file::<Value>(&checks_path)? == previous.review
                    && read_review_input::<Draft>(&dir.join("plan.json"))? == previous.draft,
                "Planning must not modify the previous reviewed plan or checks"
            );
            &b"?? review-evidence/plan-checks.json\0?? review-evidence/plan-draft.json\0?? review-evidence/plan.json\0?? review-evidence/ticket.json\0"[..]
        } else {
            &b"?? review-evidence/plan-draft.json\0?? review-evidence/ticket.json\0"[..]
        };
        check_plan_worktree(&self.opts.base, expected)?;
        let draft: Draft = read_review_input(&draft_path)?;
        draft.validate()?;
        let review =
            self.plan_review(&ticket, &draft, previous.as_ref().map(|plan| &plan.review))?;
        let mut automatic_revisions = previous.as_ref().map_or(0, |p| p.automatic_revisions);
        let automatic = matches!(review["verdict"].as_str(), Some("revise" | "error"))
            && automatic_revisions < PLAN_REWORK_LIMIT;
        if automatic {
            automatic_revisions += 1;
        }
        let plan = PlanState {
            base: self.opts.base.clone(),
            number: previous.map_or(1, |p| p.number + 1),
            automatic_revisions,
            draft,
            review,
        };
        self.artifact("plan.json", &plan.draft)?;
        self.artifact("plan-checks.json", &plan.review)?;
        atomic(&self.plan_path(), &plan)?;
        fs::remove_file(draft_path)?;
        Ok(
            json!({"response.plan":format!("{} — {}", self.review_url("plan"), plan.review["summary"].as_str().unwrap_or_default()), "plan_route":if automatic {"revise"} else {"human"}}),
        )
    }
    fn plan_review(
        &self,
        ticket: &Ticket,
        draft: &Draft,
        previous: Option<&Value>,
    ) -> Result<Value> {
        #[derive(Deserialize, Serialize)]
        struct Finding {
            severity: String,
            title: String,
            evidence: String,
            adr: Option<String>,
        }
        #[derive(Deserialize)]
        struct Report {
            verdict: String,
            summary: String,
            findings: Vec<Finding>,
            relevant_adrs: Vec<String>,
        }
        let (adrs, truncated) = adrs(&self.opts.base)?;
        let shape = schema(
            json!({"verdict":{"type":"string","enum":["ready","revise","human"]},"summary":{"type":"string"},
            "relevant_adrs":{"type":"array","items":{"type":"string"}}, "findings":{"type":"array","items":schema(json!({
                "severity":{"type":"string","enum":["info","low","medium","high","critical"]}, "title":{"type":"string"},
                "evidence":{"type":"string"},"adr":{"type":["string","null"]}}))}}),
        );
        let fallback = || Report {
            verdict: "error".into(),
            summary: "The reviewer did not return valid findings. This is not a pass.".into(),
            findings: vec![],
            relevant_adrs: vec![],
        };
        let evidence = json!({"ticket":ticket,"plan":draft,"base_adrs":adrs,"adr_refs_truncated":truncated,"previous_review":previous});
        let prompt = format!(
            "{}\n\n{}\n\n{}",
            include_str!("../prompts/workflows/plan-review.md"),
            fs::read_to_string(self.opts.prompts.join("adr-review.md"))?,
            fs::read_to_string(self.opts.prompts.join("check-output.md"))?
        );
        let mut report: Report = self
            .report(None, &prompt, &evidence, shape)
            .unwrap_or_else(|e| {
                eprintln!("Plan review failed: {e:#}");
                fallback()
            });
        let valid_adr = |path: &str| adrs.iter().any(|adr| adr["path"] == path);
        let material = report
            .findings
            .iter()
            .any(|f| matches!(f.severity.as_str(), "medium" | "high" | "critical"));
        if !matches!(report.verdict.as_str(), "ready" | "revise" | "human")
            || report.summary.trim().is_empty()
            || report.summary.len() > 3000
            || report.findings.len() > 16
            || report.relevant_adrs.iter().any(|p| !valid_adr(p))
            || report.findings.iter().any(|f| {
                f.title.trim().is_empty()
                    || f.evidence.trim().is_empty()
                    || f.title.len() > 800
                    || f.evidence.len() > 8000
                    || f.adr.as_deref().is_some_and(|p| !valid_adr(p))
            })
            || report.verdict == "revise" && !material
        {
            report = fallback();
        }
        if report.verdict == "ready" && material {
            report.verdict = "revise".into();
        }
        if truncated && report.verdict == "ready" {
            report.verdict = "human".into();
            report.summary.push_str(" ADR coverage is incomplete.");
        }
        Ok(
            json!({"schema_version":1,"verdict":report.verdict,"summary":report.summary,"findings":report.findings,"relevant_adrs":report.relevant_adrs}),
        )
    }
    fn revision_state(&self, plan: &str) -> Result<State> {
        let state = match File::open(self.state_path()) {
            Ok(file) => serde_json::from_reader(file)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => State::new(plan, &self.opts.base),
            Err(e) => return Err(e.into()),
        };
        ensure!(
            state.plan == plan,
            "Plan changed after implementation began"
        );
        ensure!(
            head()? == state.head && !dirty()?,
            "Worktree moved or has uncommitted changes"
        );
        Ok(state)
    }
    fn implementation(&self, prompt: &str, plan: &str, mut state: State) -> Result<Value> {
        let automatic = self.opts.stage == Stage::Rewrite;
        let human_budget = self.opts.stage == Stage::HumanRepair;
        if human_budget {
            state.eligible = state
                .groups
                .iter()
                .filter(|group| group.actionable)
                .map(|group| group.key.clone())
                .collect();
            if state.eligible.is_empty() {
                return Ok(
                    json!({"response.implementation":"No actionable groups need a fix; review the current revision.","human_fix_route":"review"}),
                );
            }
            for key in &state.eligible {
                let issue = state
                    .issues
                    .get_mut(key)
                    .context("unknown reviewed issue")?;
                issue.human_budget = true;
                issue.attempts = 0;
            }
            state.reset_churn();
        }
        let scoped = automatic || human_budget;
        ensure!(
            !scoped || !state.eligible.is_empty(),
            "No findings are eligible for scoped rework"
        );
        let groups: Vec<_> = state
            .groups
            .iter()
            .filter(|g| !scoped || state.eligible.contains(&g.key))
            .collect();
        let mut evidence = json!({"approved_plan":plan,"review_feedback":groups});
        if self.opts.stage == Stage::CiRework {
            evidence["ci_feedback"] = publication::feedback(self)?;
        }
        let input = format!("{prompt}\n\nPinned implementation input:\n{evidence}");
        let verification = self.call(Some(&self.cwd), true, &input, None, MAX_PLAN)?;
        ensure!(
            head()? == state.head,
            "Codex changed the worktree commit directly"
        );
        ensure!(
            git(&["diff", "--cached", "--name-only", "--", "review-evidence"])?.is_empty(),
            "Review artifacts must not be staged or committed"
        );
        if scoped {
            for key in &state.eligible {
                state
                    .issues
                    .get_mut(key)
                    .context("unknown eligible issue")?
                    .attempts += 1;
            }
        }
        state.unchanged = !dirty()?;
        if !state.unchanged {
            git(&["add", "--all", "--", ".", ":(exclude)review-evidence"])?;
            git(&[
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "commit.gpgSign=false",
                "-c",
                "user.name=Fabro",
                "-c",
                "user.email=noreply@fabro.sh",
                "commit",
                "-m",
                if self.opts.stage == Stage::Implement {
                    "Implement approved Fabro plan"
                } else {
                    "Address Fabro revision review"
                },
            ])?;
            let new_head = head()?;
            ensure!(
                git(&["rev-list", "--parents", "-1", "HEAD"])?
                    == format!("{new_head} {}", state.head)
                    && !dirty()?,
                "Git did not produce a clean revision based on the previous candidate"
            );
            state.head = new_head;
        }
        ensure!(
            state.head != self.opts.base,
            "The implementation produced no committed changes"
        );
        state.automatic = automatic;
        state.approved_head = None;
        state.verification = verification
            .chars()
            .rev()
            .take(4000)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        atomic(&self.state_path(), &state)?;
        Ok(
            json!({"response.implementation":format!("Committed candidate {}",state.head),"human_fix_route":"check"}),
        )
    }
    fn execute(&self, prompt: &str) -> Result<Value> {
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.root.join("lock"))?;
        lock.try_lock()
            .context("Another Fabro stage is using this worktree")?;
        ensure!(
            git(&[
                "ls-tree",
                "--name-only",
                &self.opts.base,
                "--",
                "review-evidence"
            ])?
            .is_empty(),
            "The checkout already tracks the reserved review-evidence directory"
        );
        if self.opts.stage == Stage::ReviewPlan {
            return self.review_draft();
        }
        let plan = self.plan()?;
        let mut state = self.revision_state(&plan.number.to_string())?;
        let text = format!("# {}\n\n{}", plan.draft.title, plan.draft.markdown);
        if self.opts.stage == Stage::Approve {
            ensure!(
                state.reviewed_head.as_deref() == Some(state.head.as_str())
                    && state.head != self.opts.base,
                "Current commit is not the reviewed revision"
            );
            state.approved_head = Some(state.head.clone());
            atomic(&self.state_path(), &state)?;
            self.artifact(
                "approval.json",
                &json!({"schema_version":1,"base":self.opts.base,"head":state.head}),
            )?;
            return Ok(
                json!({"response.approved":format!("Approved exact commit {} for publication.", state.head), "approved_head":state.head}),
            );
        }
        if self.opts.stage == Stage::CodeReview {
            return review::run(self, &text, state);
        }
        if self.opts.stage == Stage::RouteCi {
            return publication::route(self, state);
        }
        self.implementation(prompt, &text, state)
    }
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Operation::Checkout => serve(|_| {
            checkout::prepare()?;
            Ok(json!({}))
        }),
        Operation::PinTicket => serve(|_| {
            pin_ticket()?;
            Ok(json!({}))
        }),
        Operation::VerifyTicketSnapshot { ticket_id } => {
            verify_ticket_snapshot(Path::new("review-evidence"), &ticket_id)?;
            Ok(())
        }
        Operation::PreparePrReview { checks, prompts } => {
            serve(|_| pr_review::prepare(&checks, &prompts))
        }
        Operation::FinishPrReview => {
            println!("{}", pr_review::finish()?);
            Ok(())
        }
        Operation::Stage(opts) => run_stage(opts),
    }
}

fn workspace() -> Result<(PathBuf, PathBuf)> {
    let cwd = env::current_dir()?.canonicalize()?;
    let workspaces = PathBuf::from(env::var_os("FABRO_HOME").context("FABRO_HOME is required")?)
        .join("workspaces")
        .canonicalize()?;
    let id = cwd
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or_default();
    ensure!(
        cwd.parent() == Some(workspaces.as_path())
            && id.len() == 26
            && matches!(id.as_bytes()[0], b'0'..=b'7')
            && id
                .bytes()
                .all(|b| b"0123456789ABCDEFGHJKMNPQRSTVWXYZ".contains(&b)),
        "Expected an isolated Fabro run workspace"
    );
    Ok((cwd, workspaces))
}

fn stage_workspace() -> Result<(PathBuf, PathBuf)> {
    let (cwd, _) = workspace()?;
    ensure!(
        git(&["rev-parse", "--show-toplevel"])?
            == cwd.to_str().context("Invalid workspace path")?,
        "Not a Fabro checkout"
    );
    let root = PathBuf::from(git(&["rev-parse", "--absolute-git-dir"])?).join("fabro-review-stage");
    fs::create_dir_all(&root)?;
    Ok((cwd, root))
}

fn run_stage(mut opts: Options) -> Result<()> {
    opts.base = env::var("FACTORY_GIT_SHA").context("FACTORY_GIT_SHA is required")?;
    ensure!(sha(&opts.base), "Invalid pinned base commit");
    let (cwd, root) = stage_workspace()?;
    let run = Run { root, opts, cwd };
    serve(|prompt| run.execute(prompt))
}

fn serve(execute: impl Fn(&str) -> Result<Value>) -> Result<()> {
    let mut stdout = io::stdout().lock();
    let mut send = |value: Value| -> Result<()> {
        serde_json::to_writer(&mut stdout, &value)?;
        writeln!(stdout)?;
        stdout.flush()?;
        Ok(())
    };
    for line in io::stdin().lock().lines() {
        let message: Value = serde_json::from_str(&line?)?;
        let Some(id) = message.get("id") else {
            continue;
        };
        let result = match message["method"].as_str() {
            Some("initialize") => Ok(json!({"protocolVersion":1,"agentCapabilities":{}})),
            Some("session/new") => Ok(json!({"sessionId":"factory"})),
            Some("session/prompt") => {
                let prompt = message["params"]["prompt"]
                    .as_array()
                    .context("missing ACP prompt")?
                    .iter()
                    .filter(|item| item["type"] == "text")
                    .filter_map(|item| item["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                execute(&prompt).and_then(|updates| {
                    send(json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"factory","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":json!({"context_updates":updates}).to_string()}}}}))?;
                    Ok(json!({"stopReason":"end_turn"}))
                })
            }
            _ => {
                send(
                    json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Method not found"}}),
                )?;
                continue;
            }
        };
        match result {
            Ok(result) => send(json!({"jsonrpc":"2.0","id":id,"result":result}))?,
            Err(error) => send(
                json!({"jsonrpc":"2.0","id":id,"error":{"code":-32603,"message":format!("{error:#}")}}),
            )?,
        }
    }
    Ok(())
}
