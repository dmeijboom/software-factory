use std::{fs, path::Path, process::Command};

use anyhow::Result;
use serde_json::json;

fn snapshot(ticket_id: &str, description: &str) -> String {
    json!({"schema_version": 1, "ticket_id": ticket_id, "title": "Fixture", "description": description}).to_string()
}

fn verifies(dir: &Path) -> Result<bool> {
    Ok(Command::new(env!("CARGO_BIN_EXE_fabro-review-stage"))
        .current_dir(dir)
        .args(["verify-ticket-snapshot", "TEST-12"])
        .output()?
        .status
        .success())
}

#[test]
fn native_ticket_snapshot_must_match_the_requested_ticket() -> Result<()> {
    let workspace = tempfile::tempdir()?;
    let evidence = workspace.path().join("review-evidence");
    fs::create_dir(&evidence)?;
    let ticket = evidence.join("ticket.json");

    assert!(!verifies(workspace.path())?);
    fs::write(&ticket, snapshot("TEST-13", "Wrong ticket"))?;
    assert!(!verifies(workspace.path())?);
    fs::write(&ticket, snapshot("TEST-12", ""))?;
    assert!(!verifies(workspace.path())?);
    fs::write(&ticket, snapshot("TEST-12", &"a".repeat(64 * 1024)))?;
    assert!(!verifies(workspace.path())?);
    fs::write(&ticket, snapshot("TEST-12", "Original brief"))?;
    assert!(verifies(workspace.path())?);
    Ok(())
}

#[cfg(unix)]
#[test]
fn rejects_a_symlinked_artifact_or_evidence_directory() -> Result<()> {
    use std::os::unix::fs::symlink;

    let workspace = tempfile::tempdir()?;
    let evidence = workspace.path().join("review-evidence");
    let elsewhere = tempfile::tempdir()?;
    let ticket = elsewhere.path().join("ticket.json");
    fs::write(&ticket, snapshot("TEST-12", "Original brief"))?;

    symlink(elsewhere.path(), &evidence)?;
    assert!(!verifies(workspace.path())?);
    fs::remove_file(&evidence)?;
    fs::create_dir(&evidence)?;
    symlink(ticket, evidence.join("ticket.json"))?;
    assert!(!verifies(workspace.path())?);
    Ok(())
}

#[test]
fn import_refuses_a_moved_commit_or_preexisting_evidence() -> Result<()> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};

    let workspace = tempfile::tempdir()?;
    let run_git = |args: &[&str]| -> Result<String> {
        let output = Command::new("git")
            .current_dir(workspace.path())
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(["-c", "user.name=Fabro", "-c", "user.email=test@example.com"])
            .args(args)
            .output()?;
        anyhow::ensure!(output.status.success(), "git {args:?} failed");
        Ok(String::from_utf8(output.stdout)?.trim().to_owned())
    };
    run_git(&["init", "-q", "--object-format=sha1"])?;
    run_git(&["commit", "-qm", "Initial", "--allow-empty"])?;
    let sha = run_git(&["rev-parse", "HEAD"])?;
    let raw = snapshot("TEST-12", "Original brief");
    let encoded = STANDARD.encode(&raw);
    let run = |ticket: &str, sha: &str| -> Result<bool> {
        Ok(Command::new(env!("CARGO_BIN_EXE_fabro-review-stage"))
            .current_dir(workspace.path())
            .args(["import-ticket-snapshot", ticket, sha, &encoded])
            .output()?
            .status
            .success())
    };
    assert!(!run("TEST-12", "0000000000000000000000000000000000000000")?);
    assert!(!run("TEST-13", &sha)?);
    assert!(run("TEST-12", &sha)?);
    let receipt = workspace.path().join("review-evidence/ticket.json");
    assert_eq!(fs::read_to_string(&receipt)?, raw);
    assert!(!run("TEST-12", &sha)?);
    assert_eq!(fs::read_to_string(receipt)?, raw);
    Ok(())
}
