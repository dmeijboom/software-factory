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

fn stage(dir: &Path, args: &[&str], input: Option<&str>) -> Result<std::process::Output> {
    use std::{io::Write, process::Stdio};
    let mut child = Command::new(env!("CARGO_BIN_EXE_fabro-review-stage"))
        .current_dir(dir)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    if let Some(input) = input {
        child
            .stdin
            .take()
            .ok_or_else(|| anyhow::anyhow!("missing stdin"))?
            .write_all(input.as_bytes())?;
    }
    Ok(child.wait_with_output()?)
}

fn success(dir: &Path, args: &[&str], input: Option<&str>) -> Result<serde_json::Value> {
    let output = stage(dir, args, input)?;
    anyhow::ensure!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    if output.stdout.is_empty() {
        return Ok(serde_json::Value::Null);
    }
    Ok(serde_json::from_slice::<serde_json::Value>(&output.stdout)?["context_updates"].clone())
}

fn repo() -> Result<(tempfile::TempDir, String)> {
    let dir = tempfile::tempdir()?;
    for args in [
        vec!["init", "-q", "--object-format=sha1"],
        vec!["commit", "-qm", "Initial", "--allow-empty"],
        vec!["rev-parse", "HEAD"],
    ] {
        let output = Command::new("git")
            .current_dir(dir.path())
            .args([
                "-c",
                "user.name=Fabro",
                "-c",
                "user.email=test@example.com",
                "-c",
                "commit.gpgSign=false",
            ])
            .args(&args)
            .output()?;
        anyhow::ensure!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        if args[0] == "rev-parse" {
            return Ok((dir, String::from_utf8(output.stdout)?.trim().to_owned()));
        }
    }
    anyhow::bail!("Missing fixture commit")
}

#[test]
fn exact_revision_requires_current_reports_and_matching_approval() -> Result<()> {
    let (repo, pin) = repo()?;
    let dir = repo.path();
    success(dir, &["begin", &pin, "workspace", "project"], None)?;
    fs::write(dir.join("lib.rs"), "pub fn answer() -> u8 { 42 }\n")?;
    let verification = r#"{"verification":"No test fixture configured"}"#;
    let selected = success(dir, &["candidate", &pin], Some(verification))?;
    assert_eq!(selected["check_language_rust"], true);
    assert_eq!(selected["check_language_go"], false);
    assert!(!stage(dir, &["collect"], None)?.status.success());
    for id in [
        "plan-alignment",
        "language-rust",
        "owasp",
        "security-by-design",
        "privacy-by-design",
    ] {
        success(
            dir,
            &["record", id],
            Some(r#"{"summary":"No material findings.","findings":[]}"#),
        )?;
    }
    success(dir, &["collect"], None)?;
    let result = success(
        dir,
        &["revision"],
        Some(r#"{"duplicates":[],"root_causes":[],"summaries":[],"keys":[]}"#),
    )?;
    assert_eq!(result["revision_route"], "human");
    assert!(!stage(dir, &["approve"], Some(&pin))?.status.success());
    let head = result["factory_reviewed_head"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("Missing reviewed head"))?;
    success(dir, &["approve"], Some(head))?;
    fs::write(dir.join("lib.rs"), "const UNREVIEWED: bool = true;\n")?;
    assert!(!stage(dir, &["approve"], Some(head))?.status.success());
    success(dir, &["candidate", &pin], Some(verification))?;
    assert!(!stage(dir, &["collect"], None)?.status.success());
    Ok(())
}

#[test]
fn five_plan_rewrites_then_human_gate() -> Result<()> {
    let (repo, pin) = repo()?;
    let dir = repo.path();
    success(dir, &["begin", &pin, "workspace", "project"], None)?;
    for count in 0..6 {
        fs::write(
            dir.join("review-evidence/plan-draft.json"),
            json!({"schema_version":1,"title":"Plan","markdown":"## TL;DR\n- A small change."})
                .to_string(),
        )?;
        let result = success(
            dir,
            &["plan", "--pinned-sha", &pin],
            Some(
                r#"{"verdict":"revise","summary":"Needs evidence","findings":[],"relevant_adrs":[]}"#,
            ),
        )?;
        assert_eq!(
            result["plan_route"],
            if count < 5 { "revise" } else { "human" }
        );
    }
    assert!(
        !stage(
            dir,
            &["plan", "--pinned-sha", &pin],
            Some(r#"{"verdict":"ready"}"#)
        )?
        .status
        .success()
    );
    Ok(())
}
