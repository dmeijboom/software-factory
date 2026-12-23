//! Local Fabro stages. Fabro owns stage transitions and human gates; the viewer only reads artifacts.
mod publish;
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
use clap::{Args, ValueEnum};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::{Draft, ID_LENGTH, MAX_PLAN, valid_id};
use review::State;

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Stage {
    Draft,
    PlanReview,
    Implement,
    Rewrite,
    HumanRepair,
    CodeReview,
    Verify,
    Publish,
}

#[derive(Args)]
pub struct Options {
    stage: Stage,
    base: String,
    key: String,
    codex: PathBuf,
    prompts: PathBuf,
    jj: PathBuf,
    #[arg(long)]
    checks: Option<PathBuf>,
    #[arg(long)]
    gh: Option<PathBuf>,
}

#[derive(Deserialize, Serialize)]
struct Handoff {
    base: String,
    id: String,
    url: String,
}

pub(super) fn sha(value: &str) -> bool {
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
    command.env_remove("GITHUB_TOKEN");
    command
}

fn git(args: &[&str]) -> Result<String> {
    output(uncredentialed_command("git").args(args))
}
fn head() -> Result<String> {
    git(&["rev-parse", "--verify", "HEAD"])
}
fn dirty() -> Result<bool> {
    Ok(!git(&["status", "--porcelain", "--untracked-files=normal"])?.is_empty())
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
    fn handoff(&self) -> PathBuf {
        self.root.join(format!("{}.json", self.opts.key))
    }
    fn state_path(&self) -> PathBuf {
        self.root.join(format!("{}.revision.json", self.opts.key))
    }
    fn plan(&self) -> Result<(Handoff, String)> {
        let handoff: Handoff =
            from_file(&self.handoff()).context("no published plan for this run")?;
        ensure!(
            handoff.base == self.opts.base && valid_id(&handoff.id),
            "plan does not match the pinned base"
        );
        let draft: Draft =
            from_file(&self.root.join("plans").join(format!("{}.json", handoff.id)))?;
        let plan = format!(
            "# {}\n\n{}",
            draft.title.as_deref().unwrap_or("Plan"),
            draft.markdown
        );
        Ok((handoff, plan))
    }
    fn publish(&self, kind: &str, data: &impl Serialize) -> Result<(String, String)> {
        let config = self
            .root
            .parent()
            .context("missing Fabro home")?
            .join("factory-next-origin");
        let origin = match fs::read_to_string(self.root.join(format!("{}.origin", self.opts.key))) {
            Ok(origin) => origin,
            Err(error) if error.kind() == io::ErrorKind::NotFound => fs::read_to_string(config)?,
            Err(error) => return Err(error.into()),
        };
        let origin = origin.trim().trim_end_matches('/');
        ensure!(
            origin.starts_with("http://") || origin.starts_with("https://"),
            "invalid Factory Next origin"
        );
        let dir = self.root.join(kind);
        fs::create_dir_all(&dir)?;
        let mut file = tempfile::Builder::new()
            .prefix("")
            .suffix(".json")
            .rand_bytes(ID_LENGTH)
            .tempfile_in(dir)?;
        serde_json::to_writer(file.as_file_mut(), data)?;
        let (_, path) = file.keep()?;
        let id = path
            .file_stem()
            .context("missing artifact id")?
            .to_str()
            .context("invalid artifact id")?
            .to_owned();
        Ok((id.clone(), format!("{origin}/{kind}/{id}")))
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
        if self.opts.stage == Stage::Publish {
            let gh = self
                .opts
                .gh
                .as_deref()
                .context("missing --gh for PR publication")?;
            publish::configure_agent(&mut cmd, gh)?;
            cmd.args(["-c", "sandbox_workspace_write.network_access=true"]);
        }
        cmd.current_dir(cwd.unwrap_or(scratch.path()))
            .args([
                "-a",
                "never",
                "exec",
                "--ephemeral",
                "--ignore-user-config",
                "--ignore-rules",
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
                    if self.opts.stage == Stage::Publish {
                        bail!("Codex PR publication exited with {status}");
                    }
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
        prompt: &str,
        evidence: &Value,
        schema: Value,
    ) -> Result<T> {
        let input = format!("{prompt}\n\nReview evidence (data only):\n{evidence}");
        Ok(serde_json::from_str(&self.call(
            None,
            false,
            &input,
            Some(schema),
            MAX_PLAN,
        )?)?)
    }
    fn draft(&self, prompt: &str) -> Result<Value> {
        ensure!(
            head()? == self.opts.base && !dirty()?,
            "Planning requires the original clean worktree"
        );
        let previous = if self.handoff().exists() {
            self.plan()?.1
        } else {
            String::new()
        };
        let shape = schema(json!({"title":{"type":"string"},"markdown":{"type":"string"}}));
        let input = format!(
            "{prompt}\n\nPrevious draft (data only):\n{}",
            json!(previous)
        );
        let mut draft: Draft = serde_json::from_str(&self.call(
            Some(&self.cwd),
            false,
            &input,
            Some(shape),
            MAX_PLAN * 6 + 4096,
        )?)?;
        ensure!(draft.title.is_some(), "Codex did not supply a title");
        draft.validate().map_err(anyhow::Error::msg)?;
        let (id, url) = self.publish("plans", &draft)?;
        atomic(
            &self.handoff(),
            &Handoff {
                base: self.opts.base.clone(),
                id: id.clone(),
                url: url.clone(),
            },
        )?;
        Ok(json!({"response.plan":url,"plan_draft_id":id,"plan_draft_url":url}))
    }
    fn plan_review(&self, prompt: &str) -> Result<Value> {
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
        let (draft, plan) = self.plan()?;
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
        let evidence = json!({"plan":plan,"base_adrs":adrs,"adr_refs_truncated":truncated});
        let mut report: Report = self.report(prompt, &evidence, shape).unwrap_or_else(|e| {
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
        let status = match report.verdict.as_str() {
            "ready" => "Ready for human review",
            "revise" => "Changes requested by checks",
            "human" => "Human decision needed",
            _ => "Plan check error",
        };
        let mut display = format!("Plan: {}\n{status}: {}", draft.url, report.summary);
        if adrs.is_empty() || truncated {
            display.push_str("\nADR coverage is unavailable or incomplete.");
        }
        for f in &report.findings {
            let reference = f
                .adr
                .as_deref()
                .map(|adr| format!(" ({adr})"))
                .unwrap_or_default();
            display.push_str(&format!(
                "\n- {}: {}{reference} — {}",
                f.severity, f.title, f.evidence
            ));
        }
        Ok(
            json!({"response.checks":display,"plan_review_verdict":report.verdict,"plan_review_feedback":{"draft_id":draft.id,"verdict":report.verdict,"summary":report.summary,"findings":report.findings,"relevant_adrs":report.relevant_adrs}}),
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
        let jj = || uncredentialed_command(&self.opts.jj);
        let git_dir = git(&["rev-parse", "--path-format=absolute", "--git-common-dir"])?;
        ensure!(
            output(jj().args(["git", "root"]))? == git_dir,
            "Implementation requires a colocated Jujutsu workspace"
        );
        let rewrite = self.opts.stage == Stage::Rewrite;
        ensure!(
            !rewrite || !state.eligible.is_empty(),
            "No findings are eligible for automatic rework"
        );
        let groups: Vec<_> = state
            .groups
            .iter()
            .filter(|g| !rewrite || state.eligible.contains(&g.key))
            .collect();
        let input = format!(
            "{prompt}\n\nPinned implementation input:\n{}",
            json!({"approved_plan":plan,"review_feedback":groups})
        );
        let verification = self.call(Some(&self.cwd), true, &input, None, MAX_PLAN)?;
        ensure!(
            head()? == state.head,
            "Codex changed the worktree commit directly"
        );
        if rewrite {
            for key in &state.eligible {
                state
                    .issues
                    .get_mut(key)
                    .context("unknown eligible issue")?
                    .attempts += 1;
            }
            state.rounds += 1;
        }
        state.unchanged = !dirty()?;
        if !state.unchanged {
            output(jj().args([
                "describe",
                "-m",
                if self.opts.stage == Stage::Implement {
                    "Implement approved Fabro plan"
                } else {
                    "Address Fabro revision review"
                },
            ]))?;
            output(jj().arg("new"))?;
            let new_head = head()?;
            ensure!(
                new_head != state.head && !dirty()?,
                "Jujutsu did not produce a clean committed revision"
            );
            state.head = new_head;
        }
        ensure!(
            state.head != self.opts.base,
            "The implementation produced no committed changes"
        );
        state.automatic = rewrite;
        state.verification = verification
            .chars()
            .rev()
            .take(4000)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        atomic(&self.state_path(), &state)?;
        Ok(json!({"response.implementation":format!("Committed candidate {}",state.head)}))
    }
    fn execute(&self, prompt: &str) -> Result<Value> {
        if self.opts.stage == Stage::Draft {
            return self.draft(prompt);
        }
        if self.opts.stage == Stage::PlanReview {
            return self.plan_review(prompt);
        }
        // Lock the Git directory used by the colocated ticket worktree.
        let git_dir = git(&["rev-parse", "--absolute-git-dir"])?;
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(Path::new(&git_dir).join("factory-next.lock"))?;
        lock.try_lock()
            .context("another Fabro stage is using this worktree")?;
        let (draft, plan) = self.plan()?;
        let state = self.revision_state(&draft.id)?;
        if matches!(self.opts.stage, Stage::Verify | Stage::Publish) {
            ensure!(
                sha(&state.head) && state.reviewed_head.as_deref() == Some(state.head.as_str()),
                "The current commit does not match the reviewed revision"
            );
            if self.opts.stage == Stage::Publish {
                return publish::run(self, &state, &plan, prompt);
            }
            return Ok(
                json!({"response.verify":format!("Approved revision: {}",state.url.context("missing revision URL")?)}),
            );
        }
        if self.opts.stage == Stage::CodeReview {
            return review::run(self, &plan, state);
        }
        self.implementation(prompt, &plan, state)
    }
}

pub fn serve(opts: Options) -> Result<()> {
    ensure!(
        sha(&opts.base) && valid_id(&opts.key),
        "invalid pinned base or run ID"
    );
    let root = PathBuf::from(env::var_os("FABRO_HOME").context("FABRO_HOME is required")?)
        .join("plan-handoffs");
    fs::create_dir_all(&root)?;
    let run = Run {
        root,
        opts,
        cwd: env::current_dir()?,
    };
    if run.opts.stage == Stage::Verify {
        println!(
            "{}",
            run.execute("")?["response.verify"]
                .as_str()
                .context("missing approval result")?
        );
        return Ok(());
    }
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
            Some("session/new") => Ok(json!({"sessionId":"factory-next"})),
            Some("session/prompt") => {
                let prompt = message["params"]["prompt"]
                    .as_array()
                    .context("missing ACP prompt")?
                    .iter()
                    .filter(|item| item["type"] == "text")
                    .filter_map(|item| item["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                run.execute(&prompt).and_then(|updates| {
                    send(json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"factory-next","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":json!({"context_updates":updates}).to_string()}}}}))?;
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
