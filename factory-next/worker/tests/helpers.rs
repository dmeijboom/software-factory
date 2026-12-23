use std::{
    fs,
    io::Write,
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
        Ok(Self { home, path, base })
    }

    fn worker(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_fabro-review-stage"));
        command
            .current_dir(&self.path)
            .env("FABRO_HOME", self.home.path())
            .env("FACTORY_GIT_SHA", &self.base)
            .env("FACTORY_GIT_URL", ORIGIN)
            .env("FACTORY_TICKET_ID", "TEST-12");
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

fn snapshot(ticket_id: &str, description: &str) -> String {
    json!({"schema_version": 1, "ticket_id": ticket_id, "title": "Fixture", "description": description}).to_string()
}

#[test]
fn ticket_pin_rejects_missing_or_mismatched_results_and_cannot_be_replaced() -> Result<()> {
    let checkout = Checkout::new()?;
    let mut worker = checkout.worker();
    worker.arg("pin-ticket");
    assert!(prompt(&mut worker)?["error"].is_object());

    let evidence = checkout.path.join("review-evidence");
    fs::create_dir(&evidence)?;
    let ticket = evidence.join("ticket.json");
    fs::write(&ticket, snapshot("TEST-13", "Wrong ticket"))?;
    assert!(
        prompt(&mut worker)?["error"]["message"]
            .as_str()
            .unwrap()
            .contains("must match")
    );
    fs::write(&ticket, snapshot("TEST-12", "Original brief"))?;
    assert_eq!(prompt(&mut worker)?["result"]["stopReason"], "end_turn");
    assert_eq!(prompt(&mut worker)?["result"]["stopReason"], "end_turn");
    fs::write(&ticket, snapshot("TEST-12", "Changed brief"))?;
    assert!(
        prompt(&mut worker)?["error"]["message"]
            .as_str()
            .unwrap()
            .contains("already pinned")
    );
    Ok(())
}

#[test]
fn plan_review_rejects_worktree_edits_and_an_invalid_draft_before_calling_codex() -> Result<()> {
    let checkout = Checkout::new()?;
    let evidence = checkout.path.join("review-evidence");
    fs::create_dir(&evidence)?;
    let ticket = evidence.join("ticket.json");
    let original = snapshot("TEST-12", "Original brief");
    fs::write(&ticket, &original)?;
    assert_eq!(
        prompt(checkout.worker().arg("pin-ticket"))?["result"]["stopReason"],
        "end_turn"
    );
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

    fs::write(&ticket, snapshot("TEST-12", "Changed brief"))?;
    assert!(
        prompt(&mut worker)?["error"]["message"]
            .as_str()
            .unwrap()
            .contains("pinned ticket brief")
    );
    fs::write(&ticket, original)?;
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
