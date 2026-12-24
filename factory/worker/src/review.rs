use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Component, Path, PathBuf},
    process::Command,
    thread,
};

use anyhow::{Context, Result, ensure};
use glob::{MatchOptions, Pattern};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Run, adrs, atomic, bounded, from_file, schema, uncredentialed_command};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CheckConfig {
    id: String,
    prompt: PathBuf,
    #[serde(default)]
    always: bool,
    #[serde(default)]
    paths: Vec<String>,
}

pub(super) struct ReviewCheck {
    pub(super) id: String,
    prompt: String,
    pub(super) always: bool,
    paths: Vec<Pattern>,
}

impl ReviewCheck {
    pub(super) fn load(manifest: &Path, prompts: &Path) -> Result<Vec<Self>> {
        let configs: Vec<CheckConfig> = from_file(manifest)
            .with_context(|| format!("loading check manifest {}", manifest.display()))?;
        ensure!(!configs.is_empty(), "check manifest must not be empty");
        let output = read_prompt(&prompts.join("check-output.md"))?;
        let revision = read_prompt(&prompts.join("code-review-output.md"))?;
        let mut ids = BTreeSet::new();
        configs
            .into_iter()
            .map(|config| {
                let id = config.id;
                ensure!(
                    !id.is_empty()
                        && id
                            .bytes()
                            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
                    "invalid check ID {id:?}"
                );
                ensure!(
                    id != "group-findings" && ids.insert(id.clone()),
                    "duplicate or reserved check ID {id:?}"
                );
                ensure!(
                    config.always == config.paths.is_empty(),
                    "check {id:?} must set either always: true or nonempty paths"
                );
                ensure!(
                    !config.prompt.as_os_str().is_empty()
                        && config
                            .prompt
                            .components()
                            .all(|part| matches!(part, Component::Normal(_))),
                    "check {id:?} prompt must be relative to the prompt directory"
                );
                let paths = config
                    .paths
                    .iter()
                    .map(|path| {
                        ensure!(
                            !path.is_empty() && !path.starts_with('/'),
                            "check {id:?} has an empty or absolute path glob"
                        );
                        Pattern::new(path)
                            .with_context(|| format!("invalid path glob {path:?} for check {id:?}"))
                    })
                    .collect::<Result<_>>()?;
                let prompt = read_prompt(&prompts.join(config.prompt))?;
                Ok(Self {
                    id,
                    always: config.always,
                    paths,
                    prompt: format!("{prompt}\n\n{output}\n\n{revision}"),
                })
            })
            .collect()
    }

    pub(super) fn matches(&self, path: &str) -> bool {
        let options = MatchOptions {
            require_literal_separator: true,
            ..MatchOptions::new()
        };
        self.always
            || self
                .paths
                .iter()
                .any(|glob| glob.matches_with(path, options))
    }
}

fn read_prompt(path: &Path) -> Result<String> {
    let prompt =
        fs::read_to_string(path).with_context(|| format!("reading prompt {}", path.display()))?;
    ensure!(!prompt.trim().is_empty(), "empty prompt {}", path.display());
    Ok(prompt)
}

#[derive(Serialize)]
pub(super) struct FileChange {
    pub(super) path: String,
    status: String,
    diff: Option<String>,
    source: Option<String>,
}

pub(super) fn snapshot(base: &str, head: &str) -> Result<(Vec<String>, Vec<FileChange>, bool)> {
    let diff = || {
        let mut cmd = uncredentialed_command("git");
        cmd.args([
            "--literal-pathspecs",
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
        ]);
        cmd
    };
    let Some(names) = bounded(
        diff().args(["--name-status", "-z", base, head, "--"]),
        512 * 1024,
    )?
    else {
        return Ok((vec![], vec![], true));
    };
    let fields = names.strip_suffix(&[0]).unwrap_or(&names);
    if fields.is_empty() {
        return Ok((vec![], vec![], false));
    }
    let fields: Vec<_> = fields.split(|b| *b == 0).collect();
    ensure!(fields.len().is_multiple_of(2), "invalid Git path manifest");
    let mut incomplete = fields.len() / 2 > 80;
    let mut paths = Vec::new();
    let mut files = Vec::new();
    let mut budget = 768 * 1024;
    for (i, pair) in fields.as_chunks::<2>().0.iter().enumerate() {
        let Ok(path) = std::str::from_utf8(pair[1]) else {
            incomplete = true;
            continue;
        };
        paths.push(path.to_owned());
        if i >= 80 {
            continue;
        }
        let status = std::str::from_utf8(pair[0])?;
        let reference = format!("{}:{path}", if status == "D" { base } else { head });
        let mut read = |cmd: &mut Command| -> Result<Option<String>> {
            let content = bounded(cmd, budget.min(128 * 1024))?.and_then(|b| {
                if b.contains(&0) {
                    None
                } else {
                    String::from_utf8(b).ok()
                }
            });
            if let Some(text) = &content {
                budget -= text.len();
            } else {
                incomplete = true;
            }
            Ok(content)
        };
        let patch = read(diff().args(["--no-color", base, head, "--", path]))?;
        let kind = bounded(
            uncredentialed_command("git").args(["cat-file", "-t", &reference]),
            32,
        )
        .ok()
        .flatten();
        let source = if kind.as_deref() == Some(b"blob\n") {
            read(uncredentialed_command("git").args(["cat-file", "blob", &reference]))?
        } else {
            incomplete = true;
            None
        };
        files.push(FileChange {
            path: path.into(),
            status: status.into(),
            diff: patch,
            source,
        });
    }
    Ok((paths, files, incomplete))
}

#[derive(Clone, Deserialize, Serialize)]
struct Finding {
    severity: String,
    disposition: String,
    title: String,
    evidence: String,
    change_evidence: Option<String>,
    path: Option<String>,
    line: Option<u32>,
    adr: Option<String>,
}
impl Finding {
    fn actionable(&self) -> bool {
        self.disposition == "needs_action"
    }
}

#[derive(Deserialize, Serialize)]
pub(super) struct Check {
    name: String,
    pub(super) status: String,
    summary: String,
    findings: Vec<Finding>,
}

#[derive(Deserialize, Serialize)]
pub(super) struct Group {
    pub key: String,
    title: String,
    summary: String,
    pub(super) actionable: bool,
    attempts: u32,
    checks: BTreeSet<String>,
    evidence: Vec<Finding>,
}

#[derive(Default, Deserialize, Serialize)]
pub(super) struct Issue {
    pub attempts: u32,
    #[serde(default)]
    pub human_budget: bool,
    resolved: bool,
    title: String,
    checks: BTreeSet<String>,
}

#[derive(Deserialize, Serialize)]
pub(super) struct State {
    pub plan: String,
    pub head: String,
    pub issues: BTreeMap<String, Issue>,
    churn: usize,
    pub eligible: Vec<String>,
    checks: BTreeMap<String, Check>,
    pub groups: Vec<Group>,
    pub verification: String,
    pub unchanged: bool,
    pub automatic: bool,
    pub reviewed_head: Option<String>,
    pub approved_head: Option<String>,
}
impl State {
    pub fn new(plan: &str, base: &str) -> Self {
        Self {
            plan: plan.into(),
            head: base.into(),
            issues: BTreeMap::new(),
            churn: 0,
            eligible: vec![],
            checks: BTreeMap::new(),
            groups: vec![],
            verification: String::new(),
            unchanged: false,
            automatic: false,
            reviewed_head: None,
            approved_head: None,
        }
    }
    pub(super) fn reset_churn(&mut self) {
        self.churn = 0;
    }

    fn budget(&mut self, groups: &mut [Group], checks: &[Check]) -> Vec<String> {
        let active: BTreeSet<_> = groups
            .iter()
            .filter(|g| g.actionable)
            .map(|g| g.key.clone())
            .collect();
        let mut verified = 0;
        for (key, issue) in &mut self.issues {
            if !active.contains(key)
                && issue.attempts > 0
                && !issue.resolved
                && issue
                    .checks
                    .iter()
                    .all(|n| checks.iter().any(|c| &c.name == n && c.status == "passed"))
            {
                issue.resolved = true;
                verified += 1;
            }
        }
        let mut introduced = 0;
        let mut eligible = vec![];
        for group in groups.iter_mut().filter(|g| g.actionable) {
            let issue = self.issues.entry(group.key.clone()).or_insert_with(|| {
                introduced += 1;
                Issue::default()
            });
            if issue.resolved {
                introduced += 1;
                *issue = Issue::default();
            }
            issue.title.clone_from(&group.title);
            issue.checks.extend(group.checks.iter().cloned());
            group.attempts = issue.attempts;
            if issue.attempts < if issue.human_budget { 10 } else { 3 } {
                eligible.push(group.key.clone());
            }
        }
        if self.automatic && 2 * introduced > active.len() && introduced >= verified {
            self.churn += 1;
        } else {
            self.churn = 0;
        }
        eligible
    }
}

#[derive(Deserialize)]
pub(super) struct Report {
    summary: String,
    findings: Vec<Finding>,
}

impl Report {
    pub(super) fn into_check(self, name: String) -> Result<Check> {
        self.validate()?;
        Ok(Check {
            name,
            status: if self.findings.iter().any(Finding::actionable) {
                "findings"
            } else {
                "passed"
            }
            .into(),
            summary: self.summary.chars().take(750).collect(),
            findings: self.findings,
        })
    }

    fn validate(&self) -> Result<()> {
        ensure!(
            !self.summary.trim().is_empty() && self.findings.len() <= 24,
            "Invalid report"
        );
        ensure!(
            !self.findings.iter().any(|f| f.title.trim().is_empty()
                || f.evidence.trim().is_empty()
                || !matches!(f.severity.as_str(), "medium" | "high" | "critical")
                || !matches!(f.disposition.as_str(), "needs_action" | "follow_up")
                || f.line == Some(0)
                || f.actionable()
                    && f.change_evidence
                        .as_deref()
                        .is_none_or(|v| v.trim().is_empty())),
            "Invalid finding"
        );
        Ok(())
    }
}

fn check(run: &Run, check: &ReviewCheck, evidence: Value) -> Check {
    let name = &check.id;
    let review = || -> Result<Check> {
        let shape = schema(
            json!({"summary":{"type":"string"}, "findings":{"type":"array","items":schema(json!({
            "severity":{"type":"string","enum":["medium","high","critical"]},"disposition":{"type":"string","enum":["needs_action","follow_up"]},
            "title":{"type":"string"},"evidence":{"type":"string"},"change_evidence":{"type":["string","null"]},"path":{"type":["string","null"]},
            "line":{"type":["integer","null"]},"adr":{"type":["string","null"]}}))}}),
        );
        let report: Report = run.report(Some(&run.cwd), &check.prompt, &evidence, shape)?;
        report.into_check(name.clone())
    };
    match review() {
        Ok(check) => check,
        Err(e) => {
            eprintln!("{name} review failed: {e:#}");
            Check {
                name: name.clone(),
                status: "error".into(),
                summary: "The reviewer did not produce a valid report.".into(),
                findings: vec![],
            }
        }
    }
}

fn stable_key(key: &str) -> bool {
    key.len() <= 256
        && key.split('|').count() == 3
        && key.split('|').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_.:/".contains(&b))
        })
}

fn pairs(entries: Vec<(String, String)>) -> Result<BTreeMap<String, String>> {
    let count = entries.len();
    let map: BTreeMap<_, _> = entries.into_iter().collect();
    ensure!(map.len() == count, "duplicate grouping identifier");
    Ok(map)
}

fn grouping(run: &Run, checks: &[Check], known: &BTreeMap<String, Issue>) -> Result<Vec<Group>> {
    #[derive(Deserialize)]
    struct Report {
        duplicates: Vec<(String, String)>,
        root_causes: Vec<(String, String)>,
        summaries: Vec<(String, String)>,
        keys: Vec<(String, String)>,
    }
    let mut findings: Vec<_> = checks
        .iter()
        .flat_map(|c| c.findings.iter().map(|f| (&c.name, f)))
        .collect();
    findings.sort_by_key(|(_, f)| !f.actionable());
    if findings.is_empty() {
        return Ok(vec![]);
    }
    let order: BTreeMap<_, _> = (0..findings.len())
        .map(|i| ((i + 1).to_string(), i))
        .collect();
    let data: Vec<_> = findings.iter().enumerate().map(|(i,(name,f))| json!({"id":(i+1).to_string(),"check":name,"title":f.title,"severity":f.severity,"disposition":f.disposition,"evidence":f.evidence,"change_evidence":f.change_evidence,"path":f.path,"line":f.line})).collect();
    let known: Vec<_> = known
        .iter()
        .map(|(k, i)| json!({"key":k,"title":i.title}))
        .collect();
    let pair = json!({"type":"array","items":{"type":"array","items":{"type":"string"}}});
    let shape = schema(json!({"duplicates":pair,"root_causes":pair,"summaries":pair,"keys":pair}));
    let prompt = read_prompt(&run.opts.prompts.join("flag-duplicates.md"))?;
    let report: Report = run.report(
        None,
        &prompt,
        &json!({"findings":data,"known_issues":known}),
        shape,
    )?;
    let (duplicates, titles, summaries, keys) = (
        pairs(report.duplicates)?,
        pairs(report.root_causes)?,
        pairs(report.summaries)?,
        pairs(report.keys)?,
    );
    let reps: BTreeSet<_> = order
        .keys()
        .filter(|key| !duplicates.contains_key(*key))
        .collect();
    ensure!(
        [&titles, &summaries, &keys]
            .iter()
            .all(|m| m.keys().collect::<BTreeSet<_>>() == reps)
            && keys.values().all(|k| stable_key(k))
            && keys.values().collect::<BTreeSet<_>>().len() == keys.len()
            && duplicates
                .iter()
                .all(|(source, target)| reps.contains(target)
                    && order.get(source).is_some_and(|s| *s > order[target])),
        "Invalid grouping result"
    );
    let mut groups = Vec::new();
    for i in 0..findings.len() {
        let id = (i + 1).to_string();
        if !reps.contains(&id) {
            continue;
        }
        let mut group = Group {
            key: keys[&id].clone(),
            title: titles[&id].chars().take(256).collect(),
            summary: summaries[&id].chars().take(640).collect(),
            actionable: false,
            attempts: 0,
            checks: BTreeSet::new(),
            evidence: vec![],
        };
        for (j, (name, f)) in findings.iter().enumerate() {
            if i == j || duplicates.get(&(j + 1).to_string()) == Some(&id) {
                group.checks.insert((*name).clone());
                group.actionable |= f.actionable();
                group.evidence.push((*f).clone());
            }
        }
        groups.push(group);
    }
    Ok(groups)
}

pub(super) fn run(run: &Run, plan: &str, mut state: State) -> Result<Value> {
    let configured = ReviewCheck::load(&run.opts.checks, &run.opts.prompts)?;
    let (paths, files, incomplete) = snapshot(&run.opts.base, &state.head)?;
    let (adrs, truncated) = adrs(&run.opts.base)?;
    let roster: Vec<_> = configured
        .iter()
        .filter(|check| check.always || paths.iter().any(|path| check.matches(path)))
        .collect();
    let mut checks = vec![];
    for batch in roster.chunks(5) {
        checks.extend(thread::scope(|scope| {
            let workers: Vec<_> = batch.iter().map(|&review| {
                let selected: Vec<_> = files.iter().filter(|file| review.matches(&file.path)).collect();
                let changed_paths: Vec<_> = paths.iter().filter(|path| review.matches(path)).collect();
                let peers: Vec<_> = roster.iter().filter(|peer| peer.id != review.id).map(|peer| &peer.id).collect();
                let evidence = json!({"base":run.opts.base,"head":state.head,"plan":plan,"plan_approval_required":true,"base_adrs":adrs,"adr_refs_truncated":truncated,"verification":state.verification,"changed_paths":changed_paths,"diff":selected,"diff_incomplete":incomplete,"previous_review":state.checks.get(&review.id),"peer_reviews":peers});
                scope.spawn(move || check(run, review, evidence))
            }).collect();
            workers.into_iter().map(|worker| worker.join().ok().context("review worker panicked")).collect::<Result<Vec<_>>>()
        })?);
    }
    let error =
        incomplete || truncated || paths.is_empty() || checks.iter().any(|c| c.status == "error");
    let (groups, eligible, grouping_failed) = match grouping(run, &checks, &state.issues) {
        Ok(mut groups) => {
            let eligible = state.budget(&mut groups, &checks);
            (groups, eligible, false)
        }
        Err(e) => {
            eprintln!("Grouping failed: {e:#}");
            checks.push(Check {
                name: "group-findings".into(),
                status: "error".into(),
                summary: "Grouping failed; raw findings require human review.".into(),
                findings: vec![],
            });
            (vec![], vec![], true)
        }
    };
    let actionable = groups.iter().any(|g| g.actionable);
    let (verdict, status, reason) = if error || grouping_failed {
        (
            "human",
            "Needs human review",
            "A check failed or the reviewed snapshot was incomplete.",
        )
    } else if actionable && state.unchanged {
        (
            "human",
            "Needs human review",
            "The previous fix produced no new commit.",
        )
    } else if actionable && state.churn >= 3 {
        (
            "human",
            "Needs human review",
            "Automatic rework paused because new findings keep replacing fixes.",
        )
    } else if actionable && eligible.is_empty() {
        (
            "human",
            "Needs human review",
            "Automatic fix budget exhausted.",
        )
    } else if actionable {
        ("revise", "Changes requested", "")
    } else {
        ("ready", "Checks passed", "")
    };
    let visible_groups: Vec<_> = groups.iter().map(|g| json!({
        "key":g.key,"title":g.title,"summary":g.summary,"actionable":g.actionable,"attempts":g.attempts,
        "attempt_limit": if state.issues.get(&g.key).is_some_and(|issue| issue.human_budget) { 10 } else { 3 },
    })).collect();
    let diff = run.capture_patch(&state.head)?;
    run.write_artifact("revision.diff", &diff)?;
    run.artifact(
        "revision.json",
        &json!({"schema_version":1,"base":run.opts.base,"head":state.head,"diff_bytes":diff.len()}),
    )?;
    run.artifact("findings.json", &json!({"schema_version":1,"base":run.opts.base,"head":state.head,"status":status,"reason":reason,"verification":state.verification,"incomplete":incomplete,"checks":checks,"groups":visible_groups}))?;
    state.checks = checks.into_iter().map(|c| (c.name.clone(), c)).collect();
    state.groups = groups;
    state.eligible = if verdict == "revise" {
        eligible
    } else {
        vec![]
    };
    state.approved_head = None;
    state.reviewed_head = Some(state.head.clone());
    atomic(&run.state_path(), &state)?;
    Ok(
        json!({"response.revision":format!("{} — {status}. {reason}", run.review_url("revision")).trim_end(),"code_review_verdict":verdict,"revision_head":state.head}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prompt_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("prompts/checks")
    }

    #[test]
    fn bundled_checks_match_repository_paths() {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("checks.json");
        let checks = ReviewCheck::load(&manifest, &prompt_root()).unwrap();
        for (id, path, expected) in [
            ("language-go", "main.go", true),
            ("language-go", "cmd/main.go", true),
            ("language-go", "main.go.bak", false),
            ("language-javascript", "module.mts", true),
            ("framework-react", "module.mts", false),
            ("github-workflows", ".github/workflows/test.yml", true),
            ("github-workflows", "docs/.github/workflows/test.yml", false),
            ("helm", "charts/app/templates/nested/deploy.yaml", true),
            ("helm", "charts/app/values-prod.yml", true),
            ("helm", "charts/app/values-prod.json", false),
            ("plan-alignment", "README.md", true),
        ] {
            let check = checks.iter().find(|check| check.id == id).unwrap();
            assert_eq!(check.matches(path), expected, "{id}: {path}");
        }
    }

    #[test]
    fn checks_can_be_added_without_rust_changes() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = dir.path().join("checks.json");
        atomic(
            &manifest,
            &json!([
                {"id":"custom-check","prompt":"adr-review.md","paths":["docs/*.md"]}
            ]),
        )
        .unwrap();
        let checks = ReviewCheck::load(&manifest, &prompt_root()).unwrap();
        assert_eq!(checks[0].id, "custom-check");
        assert!(checks[0].matches("docs/index.md"));
        assert!(!checks[0].matches("docs/subdir/index.md"));
        assert!(checks[0].prompt.contains("base_adrs"));
    }

    #[test]
    fn invalid_manifests_fail_before_checks_run() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = dir.path().join("checks.json");
        let always = json!({"id":"custom-check","prompt":"adr-review.md","always":true});
        for (config, expected) in [
            (json!([always, always]), "duplicate"),
            (
                json!([{"id":"custom-check","prompt":"adr-review.md","paths":["[bad"]}]),
                "invalid path glob",
            ),
            (
                json!([{"id":"custom-check","prompt":"checks/missing.md","always":true}]),
                "missing.md",
            ),
            (
                json!([{"id":"custom-check","prompt":"../README.md","always":true}]),
                "relative to the prompt directory",
            ),
            (
                json!([{"id":"custom-check","prompt":"adr-review.md"}]),
                "nonempty paths",
            ),
        ] {
            atomic(&manifest, &config).unwrap();
            let error = ReviewCheck::load(&manifest, &prompt_root()).err().unwrap();
            assert!(error.to_string().contains(expected), "{error:#}");
        }
    }

    fn group(key: &str) -> Group {
        Group {
            key: key.into(),
            title: key.into(),
            summary: String::new(),
            actionable: true,
            attempts: 0,
            checks: BTreeSet::from(["plan-alignment".into()]),
            evidence: vec![],
        }
    }
    fn check(status: &str) -> Check {
        Check {
            name: "plan-alignment".into(),
            status: status.into(),
            summary: String::new(),
            findings: vec![],
        }
    }

    #[test]
    fn budgets_require_a_verified_fix_before_resetting() {
        let mut state = State::new("plan", "base");
        let key = "queue|delivery|retry";
        assert_eq!(state.budget(&mut [group(key)], &[check("findings")]), [key]);
        state.issues.get_mut(key).unwrap().attempts = 3;
        assert!(
            state
                .budget(&mut [group(key)], &[check("findings")])
                .is_empty()
        );
        state.budget(&mut [], &[check("error")]);
        assert!(!state.issues[key].resolved);
        state.budget(&mut [], &[check("passed")]);
        assert!(state.issues[key].resolved);
        assert_eq!(state.budget(&mut [group(key)], &[check("findings")]), [key]);
    }

    #[test]
    fn human_requested_rework_counts_the_first_attempt_and_stops_at_ten() {
        let mut state = State::new("plan", "base");
        let key = "queue|delivery|retry";
        assert_eq!(state.budget(&mut [group(key)], &[check("findings")]), [key]);
        let issue = state.issues.get_mut(key).unwrap();
        issue.human_budget = true;
        issue.attempts = 9;
        assert_eq!(state.budget(&mut [group(key)], &[check("findings")]), [key]);
        state.issues.get_mut(key).unwrap().attempts += 1;
        assert!(
            state
                .budget(&mut [group(key)], &[check("findings")])
                .is_empty()
        );
        state.budget(&mut [], &[check("passed")]);
        let mut recurrence = [group(key)];
        assert_eq!(state.budget(&mut recurrence, &[check("findings")]), [key]);
        assert_eq!(recurrence[0].attempts, 0);
        assert!(!state.issues[key].human_budget);
    }

    #[test]
    fn repeated_new_issues_count_toward_churn() {
        let mut state = State::new("plan", "base");
        state.automatic = true;
        for i in 0..3 {
            state.budget(
                &mut [group(&format!("queue|delivery|{i}"))],
                &[check("findings")],
            );
        }
        assert_eq!(state.churn, 3);
    }
}
