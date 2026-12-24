use std::{fs, io::Read, path::Path, process::Command};

use anyhow::{Context, Result, ensure};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

pub(crate) const DIR: &str = "review-evidence";
pub(crate) const LIMIT: usize = 2 * 1024 * 1024;

pub(crate) fn path(name: &str) -> Result<std::path::PathBuf> {
    ensure!(
        Path::new(DIR).symlink_metadata()?.is_dir(),
        "Invalid evidence directory"
    );
    let path = Path::new(DIR).join(name);
    if let Ok(meta) = path.symlink_metadata() {
        ensure!(meta.is_file(), "Invalid evidence file {name}");
    }
    Ok(path)
}

pub(crate) fn read<T: DeserializeOwned>(name: &str) -> Result<T> {
    let file = fs::File::open(path(name)?).with_context(|| format!("Missing {name}"))?;
    let mut bytes = Vec::new();
    file.take(LIMIT as u64 + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= LIMIT, "Evidence too large: {name}");
    serde_json::from_slice(&bytes).with_context(|| format!("Invalid {name}"))
}

pub(crate) fn write(name: &str, value: &impl serde::Serialize) -> Result<()> {
    let bytes = serde_json::to_vec(value)?;
    ensure!(bytes.len() <= LIMIT, "Evidence too large: {name}");
    // Replace instead of truncating a file that might be a hard link.
    let target = path(name)?;
    if target.exists() {
        fs::remove_file(&target)?;
    }
    use std::io::Write;
    fs::File::create_new(target)?.write_all(&bytes)?;
    Ok(())
}

pub(crate) fn git(args: &[&str]) -> Result<Vec<u8>> {
    let out = Command::new("git")
        .args(["-c", "core.hooksPath=/dev/null"])
        .args(args)
        .output()?;
    ensure!(
        out.status.success(),
        "git {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(out.stdout)
}

pub(crate) fn head() -> Result<String> {
    Ok(String::from_utf8(git(&["rev-parse", "--verify", "HEAD"])?)?
        .trim()
        .to_owned())
}

pub(crate) fn sha(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

pub(crate) fn route(key: &str, value: impl serde::Serialize) {
    println!("{}", json!({"context_updates": { (key): value }}));
}

pub(crate) fn begin(pin: &str, workspace: &str, project: &str) -> Result<()> {
    ensure!(
        sha(pin) && head()? == pin,
        "HEAD does not match the pinned commit"
    );
    ensure!(
        [workspace, project].into_iter().all(|s| !s.is_empty()
            && s.len() <= 128
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')),
        "Invalid Kaneo scope"
    );
    fs::create_dir(DIR).context("Checkout already contains review-evidence")?;
    write("plan-budget.json", &0_u8)
}

pub(crate) fn plan(pinned_sha: &str) -> Result<()> {
    ensure!(
        sha(pinned_sha) && head()? == pinned_sha,
        "Planning checkout moved from the pinned base"
    );
    crate::revision::clean()?;
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Draft {
        schema_version: u32,
        title: String,
        markdown: String,
    }
    let plan: Draft = read("plan-draft.json")?;
    ensure!(
        plan.schema_version == 1
            && !plan.title.trim().is_empty()
            && plan.title.chars().count() <= 200
            && !plan
                .title
                .chars()
                .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
            && plan.markdown.starts_with("## TL;DR\n")
            && plan.markdown.len() <= 64 * 1024,
        "Invalid plan draft"
    );
    let mut checks: Value = stdin()?;
    let verdict = checks["verdict"]
        .as_str()
        .context("Missing plan verdict")?
        .to_owned();
    ensure!(
        matches!(verdict.as_str(), "ready" | "revise" | "human")
            && checks["summary"]
                .as_str()
                .is_some_and(|s| !s.trim().is_empty())
            && checks["findings"].is_array()
            && checks["relevant_adrs"]
                .as_array()
                .is_some_and(|a| a.iter().all(Value::is_string)),
        "Invalid plan review"
    );
    checks["schema_version"] = json!(1);
    let mut count: u8 = read("plan-budget.json")?;
    let revise = verdict == "revise" && count < 5;
    if revise {
        count += 1;
        write("plan-budget.json", &count)?;
    }
    write(
        "plan.json",
        &json!({"schema_version": 1, "title": plan.title, "markdown": plan.markdown}),
    )?;
    write("plan-checks.json", &checks)?;
    fs::remove_file(path("plan-draft.json")?)?;
    route("plan_route", if revise { "revise" } else { "human" });
    Ok(())
}

pub(crate) fn stdin_text() -> Result<String> {
    let mut bytes = Vec::new();
    std::io::stdin()
        .take(LIMIT as u64 + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= LIMIT,
        "Stage output exceeds validation limit"
    );
    Ok(String::from_utf8(bytes)?)
}

pub(crate) fn stdin<T: DeserializeOwned>() -> Result<T> {
    serde_json::from_str(&stdin_text()?).context("Missing or invalid stage output")
}
