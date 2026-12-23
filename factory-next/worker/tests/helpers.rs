use std::{
    fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    process::{Command, Output},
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

#[test]
fn bootstrap_checks_the_pin_and_passes_no_credentials_to_the_agent() -> Result<()> {
    let checkout = Checkout::new()?;
    let output = success(
        checkout
            .worker()
            .env("GITHUB_TOKEN", "test-token")
            .env("FACTORY_GITHUB_AUTHORIZATION", "test-authorization")
            .args(["bootstrap", "env"])
            .output()?,
    )?;
    let env = String::from_utf8(output)?;
    assert!(
        env.lines()
            .any(|line| line == "INITIAL_AGENT_MODE=workspace-write")
    );
    assert!(!env.lines().any(|line| line.starts_with("GITHUB_TOKEN=")
        || line.starts_with("FACTORY_GITHUB_AUTHORIZATION=")));

    let rejected = checkout
        .worker()
        .env(
            "FACTORY_GIT_SHA",
            "0000000000000000000000000000000000000000",
        )
        .args(["bootstrap", "env"])
        .output()?;
    assert!(!rejected.status.success());
    assert!(rejected.stdout.is_empty());
    assert_eq!(git(&checkout.path, &["rev-parse", "HEAD"])?, checkout.base);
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
