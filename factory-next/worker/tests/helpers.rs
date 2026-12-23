use std::{
    fs,
    io::Write,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

use anyhow::{Result, ensure};
use serde_json::{Value, json};

const ORIGIN: &str = "https://github.com/example/repo";
const RUN_ID: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";

struct Checkout {
    home: tempfile::TempDir,
    path: PathBuf,
    base: String,
}

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(["-c", "user.name=Fabro", "-c", "user.email=test@example.com"])
        .args(args)
        .output()?;
    ensure!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

impl Checkout {
    fn new() -> Result<Self> {
        let home = tempfile::tempdir()?;
        let path = home.path().join("workspaces").join(RUN_ID);
        fs::create_dir_all(&path)?;
        git(&path, &["init", "-q", "--object-format=sha1"])?;
        git(&path, &["remote", "add", "origin", ORIGIN])?;
        fs::write(path.join("base"), "initial content\n")?;
        git(&path, &["add", "base"])?;
        git(&path, &["commit", "-qm", "Initial commit"])?;
        let base = git(&path, &["rev-parse", "HEAD"])?;
        git(&path, &["update-ref", "refs/remotes/origin/HEAD", &base])?;
        Ok(Self { home, path, base })
    }

    fn worker(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_fabro-review-stage"));
        command
            .current_dir(&self.path)
            .env("FABRO_HOME", self.home.path())
            .env("FACTORY_GIT_SHA", &self.base)
            .env("FACTORY_GIT_URL", ORIGIN);
        command
    }
}

fn success(output: Output) -> Result<Vec<u8>> {
    ensure!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(output.stdout)
}

fn prompt(command: &mut Command) -> Result<Value> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    writeln!(
        child.stdin.take().unwrap(),
        "{}",
        json!({"jsonrpc": "2.0", "id": 1, "method": "session/prompt", "params": {"prompt": [{"type": "text", "text": "test"}]}})
    )?;
    let output = String::from_utf8(success(child.wait_with_output()?)?)?;
    Ok(serde_json::from_str(output.lines().last().unwrap())?)
}

#[test]
fn checkout_stage_checks_the_pin_without_launching_an_agent() -> Result<()> {
    let checkout = Checkout::new()?;
    let response = prompt(
        checkout
            .worker()
            .env("GITHUB_TOKEN", "test-token")
            .arg("checkout"),
    )?;
    assert_eq!(response["result"]["stopReason"], "end_turn");

    let rejected = prompt(
        checkout
            .worker()
            .env(
                "FACTORY_GIT_SHA",
                "0000000000000000000000000000000000000000",
            )
            .arg("checkout"),
    )?;
    assert!(
        rejected["error"]["message"]
            .as_str()
            .unwrap()
            .contains("does not match")
    );
    assert_eq!(git(&checkout.path, &["rev-parse", "HEAD"])?, checkout.base);
    Ok(())
}

#[test]
fn plan_review_rejects_worktree_edits_and_an_invalid_draft_before_calling_codex() -> Result<()> {
    let checkout = Checkout::new()?;
    let evidence = checkout.path.join("review-evidence");
    fs::create_dir(&evidence)?;
    fs::write(
        evidence.join("plan-draft.json"),
        json!({"schema_version": 1, "title": "Plan", "markdown": "No TL;DR"}).to_string(),
    )?;
    let mut worker = checkout.worker();
    worker.args(["stage", "review-plan", "not-codex", "unused", "unused"]);
    let rejected = prompt(&mut worker)?;
    assert!(
        rejected["error"]["message"]
            .as_str()
            .unwrap()
            .contains("TL;DR")
    );

    fs::write(checkout.path.join("base"), "Unexpected edit")?;
    let rejected = prompt(&mut worker)?;
    assert!(
        rejected["error"]["message"]
            .as_str()
            .unwrap()
            .contains("unchanged")
    );
    assert!(!evidence.join("plan.json").exists());
    Ok(())
}

#[test]
fn preview_validates_the_artifact_and_pinned_worktree() -> Result<()> {
    let checkout = Checkout::new()?;
    let evidence = checkout.path.join("review-evidence");
    fs::create_dir(&evidence)?;
    let plan = evidence.join("plan.json");
    let valid =
        json!({"schema_version": 1, "title": "Plan", "markdown": "## TL;DR\n\n- One\n- Two"});
    fs::write(&plan, valid.to_string())?;
    success(checkout.worker().arg("validate-plan").output()?)?;

    let unexpected = evidence.join("other");
    fs::write(&unexpected, "unexpected change")?;
    assert!(
        !checkout
            .worker()
            .arg("validate-plan")
            .output()?
            .status
            .success()
    );
    fs::remove_file(unexpected)?;

    fs::write(
        &plan,
        json!({"schema_version": 1, "title": "Plan", "markdown": " ", "extra": true}).to_string(),
    )?;
    assert!(
        !checkout
            .worker()
            .arg("validate-plan")
            .output()?
            .status
            .success()
    );
    fs::remove_file(&plan)?;
    let target = checkout.home.path().join("external-plan.json");
    fs::write(&target, valid.to_string())?;
    symlink(target, plan)?;
    assert!(
        !checkout
            .worker()
            .arg("validate-plan")
            .output()?
            .status
            .success()
    );
    Ok(())
}

#[test]
fn standalone_capture_uses_the_merge_base_and_rejects_an_oversized_patch() -> Result<()> {
    let checkout = Checkout::new()?;
    fs::write(checkout.path.join("binary"), b"\x00\x01\x02")?;
    git(&checkout.path, &["add", "binary"])?;
    git(&checkout.path, &["commit", "-qm", "Add binary"])?;
    let head = git(&checkout.path, &["rev-parse", "HEAD"])?;
    success(checkout.worker().arg("capture-revision").output()?)?;
    let evidence = checkout.path.join("review-evidence");
    let patch = fs::read_to_string(evidence.join("revision.diff"))?;
    assert!(patch.contains("GIT binary patch"));
    let metadata: Value = serde_json::from_slice(&fs::read(evidence.join("revision.json"))?)?;
    assert_eq!(
        metadata,
        json!({"schema_version": 1, "base": checkout.base, "head": head, "diff_bytes": patch.len()})
    );

    fs::remove_dir_all(&evidence)?;
    fs::write(checkout.path.join("large"), "new line\n".repeat(1_000_000))?;
    git(&checkout.path, &["add", "large"])?;
    git(&checkout.path, &["commit", "-qm", "Add large file"])?;
    let output = checkout.worker().arg("capture-revision").output()?;
    assert!(!output.status.success());
    assert!(String::from_utf8(output.stderr)?.contains("8 MiB"));
    assert!(!evidence.exists());
    Ok(())
}
