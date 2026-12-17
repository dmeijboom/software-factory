#![cfg(unix)]

use std::{fs, os::unix::fs::PermissionsExt, process::Command};

use anyhow::{Context, ensure};
use serde_json::Value;

#[test]
fn reviews_pinned_commits_without_sqlite_and_exports_grouped_annotations() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("repo");
    fs::create_dir(&root)?;
    let git = |args: &[&str]| -> anyhow::Result<String> {
        let output = Command::new("git")
            .current_dir(&root)
            .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
            .args(args)
            .output()?;
        ensure!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(String::from_utf8(output.stdout)?.trim().to_owned())
    };
    git(&["init", "-q", "-b", "target"])?;
    fs::write(root.join("feature,one.txt"), "unchanged\nold\n")?;
    git(&["add", "."])?;
    git(&["commit", "-qm", "Base"])?;
    let base = git(&["rev-parse", "HEAD"])?;
    git(&["switch", "-qc", "feature"])?;
    fs::write(root.join("feature,one.txt"), "unchanged\nreviewed\n")?;
    git(&["commit", "-qam", "Feature"])?;
    let head = git(&["rev-parse", "HEAD"])?;
    git(&["switch", "-q", "target"])?;
    fs::write(root.join("target-only.txt"), "not under review\n")?;
    git(&["add", "."])?;
    git(&["commit", "-qm", "Target advances"])?;
    let target = git(&["rev-parse", "HEAD"])?;
    fs::write(root.join("feature,one.txt"), "dirty working tree\n")?;

    let python = Command::new("sh")
        .args(["-c", "command -v python3"])
        .output()?;
    ensure!(
        python.status.success(),
        "Python is required for the fake Pi runner"
    );
    let pi = dir.path().join("pi");
    let script = r#"
import json, pathlib, sys
model = json.loads(input())
if model['modelId'] == 'broken':
    sys.exit(1)
print(json.dumps(dict(type='response', id='model', success=True)), flush=True)
request = json.loads(json.loads(input())['message'])
if model['modelId'] == 'group':
    assert '--no-tools' in sys.argv and not list(pathlib.Path.cwd().iterdir())
    findings = request['findings']
    kept = {}
    duplicates = []
    for item in findings:
        title = item['finding']['title']
        if title in kept:
            duplicates.append([item['id'], kept[title]])
        else:
            kept[title] = item['id']
    assert duplicates
    result = dict(duplicates=duplicates, root_causes=[[kept['Changed'], 'Grouped: 100%, readable']])
else:
    assert request['review_kind'] == 'planless' and 'plan' not in request
    assert 'target-only.txt' not in str(request['diff'])
    assert request['peer_reviews']
    assert pathlib.Path('feature,one.txt').read_text() == 'unchanged\nreviewed\n'
    result = dict(summary='Checked', findings=[
        dict(severity='medium', title='Changed', evidence='Unsafe text\n::error::not a command', change_evidence='Changed in the diff', path='feature,one.txt', line=2),
        dict(severity='medium', title='Unchanged line', evidence='Context only', path='feature,one.txt', line=1),
    ])
print(json.dumps(dict(type='message_end', message=dict(role='assistant', stopReason='stop', content=[dict(type='text', text=json.dumps(result))]))))
print(json.dumps(dict(type='agent_settled', aborted=False)), flush=True)
sys.stdin.read()
"#;
    fs::write(
        &pi,
        format!("#!{}\n{script}", String::from_utf8(python.stdout)?.trim()),
    )?;
    fs::set_permissions(&pi, fs::Permissions::from_mode(0o700))?;
    let settings = format!(
        "pi = {pi:?}\npi_agent_dir = {:?}\nreview_model = 'fixture/review'\n[builtin_agents.group-findings]\nmodel = 'fixture/group'\n",
        dir.path()
    );
    let config = dir.path().join("factory.toml");
    fs::write(&config, &settings)?;
    let summary = dir.path().join("summary.md");
    let json_report = dir.path().join("review.json");
    let review = |format: &str, standalone: bool| {
        let mut command = if standalone {
            Command::new(env!("CARGO_BIN_EXE_factory-review"))
        } else {
            let mut command = Command::new(env!("CARGO_BIN_EXE_software-factory"));
            command.arg("review");
            command
        };
        command
            .current_dir(dir.path())
            .env("AGENTS_DB", config.join("cannot-open.sqlite3"))
            .env("AGENTS_PORT", "not-a-port")
            .env("GITHUB_STEP_SUMMARY", &summary)
            .arg("--config")
            .arg(&config)
            .args(["--base", "target", "--head", "feature", "--repo"])
            .arg(&root)
            .args(["--format", format]);
        if format == "github-actions" {
            command.arg("--json-report").arg(&json_report);
        }
        if !standalone {
            command.env_remove("AGENTS_PORT");
        }
        command.output()
    };
    let json = review("json", true)?;
    ensure!(
        json.status.success(),
        "{}",
        String::from_utf8_lossy(&json.stderr)
    );
    let report: Value = serde_json::from_slice(&json.stdout)?;
    assert_eq!(report["base"], base);
    assert_eq!(report["head"], head);
    assert_eq!(report["target"], target);
    let groups = report["groups"].as_array().context("missing groups")?;
    assert_eq!(groups.len(), 2);
    assert!(
        groups[0]["reports"]
            .as_array()
            .is_some_and(|reports| reports.len() > 1)
    );
    assert!(
        report["checks"]
            .as_array()
            .context("missing checks")?
            .iter()
            .all(|check| check["name"] != "builtin:plan-alignment"
                && check["name"] != "builtin:language-go")
    );

    let legacy = review("json", false)?;
    assert!(legacy.status.success());
    assert_eq!(json.stdout, legacy.stdout);

    let actions = review("github-actions", true)?;
    ensure!(
        actions.status.success(),
        "{}",
        String::from_utf8_lossy(&actions.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(&json_report)?)?,
        report
    );
    let annotations = String::from_utf8(actions.stdout)?;
    assert_eq!(annotations.lines().count(), 1);
    assert!(annotations.starts_with(
        "::warning file=feature%2Cone.txt,line=2,title=Grouped%3A 100%25%2C readable::"
    ));
    assert!(annotations.contains("%0A::error::not a command"));
    let markdown = fs::read_to_string(&summary)?;
    assert!(markdown.contains("Unchanged line"));
    assert!(markdown.contains("**passed**"));

    fs::write(&config, settings.replace("fixture/group", "fixture/broken"))?;
    let failed = review("github-actions", true)?;
    assert!(!failed.status.success());
    let report: Value = serde_json::from_slice(&fs::read(&json_report)?)?;
    assert!(
        report["groups"]
            .as_array()
            .is_some_and(|groups| !groups.is_empty())
    );
    assert_eq!(
        report["checks"]
            .as_array()
            .and_then(|checks| checks.last())
            .context("missing grouper")?["status"],
        "errored"
    );
    assert!(!dir.path().join(".agents").exists());
    Ok(())
}
