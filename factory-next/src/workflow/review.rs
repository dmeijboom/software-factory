use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    process::Command,
    thread,
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Run, adrs, atomic, bounded, schema};

const CHECKS: &[&str] = &[
    "plan-alignment",
    "language-go",
    "language-rust",
    "language-javascript",
    "language-python",
    "framework-react",
    "github-workflows",
    "helm",
    "owasp",
    "security-by-design",
    "privacy-by-design",
];

fn matches(name: &str, path: &str) -> bool {
    let extension = path
        .rsplit_once('.')
        .map(|(_, ext)| ext)
        .unwrap_or_default();
    match name {
        "language-go" => extension == "go",
        "language-rust" => extension == "rs",
        "language-javascript" => matches!(
            extension,
            "js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" | "mts" | "cts"
        ),
        "language-python" => matches!(extension, "py" | "pyi"),
        "framework-react" => matches!(extension, "js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs"),
        "github-workflows" => path.starts_with(".github/workflows/"),
        "helm" => {
            let file = path.rsplit('/').next().unwrap_or(path);
            matches!(
                file,
                "Chart.yaml" | "Chart.lock" | "values.yaml" | "values.yml"
            ) || path.contains("/templates/")
                || file.starts_with("values-") && matches!(extension, "yaml" | "yml")
        }
        _ => true,
    }
}

#[derive(Serialize)]
struct FileChange {
    path: String,
    status: String,
    diff: Option<String>,
    source: Option<String>,
}

fn snapshot(base: &str, head: &str) -> Result<(Vec<String>, Vec<FileChange>, bool)> {
    let diff = || {
        let mut cmd = Command::new("git");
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
        let kind = bounded(Command::new("git").args(["cat-file", "-t", &reference]), 32)
            .ok()
            .flatten();
        let source = if kind.as_deref() == Some(b"blob\n") {
            read(Command::new("git").args(["cat-file", "blob", &reference]))?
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
struct Check {
    name: String,
    status: String,
    summary: String,
    findings: Vec<Finding>,
}

#[derive(Deserialize, Serialize)]
pub(super) struct Group {
    pub key: String,
    title: String,
    summary: String,
    actionable: bool,
    attempts: u32,
    checks: BTreeSet<String>,
    evidence: Vec<Finding>,
}

#[derive(Default, Deserialize, Serialize)]
pub(super) struct Issue {
    pub attempts: u32,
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
    pub rounds: u32,
    pub eligible: Vec<String>,
    checks: BTreeMap<String, Check>,
    pub groups: Vec<Group>,
    pub verification: String,
    pub unchanged: bool,
    pub automatic: bool,
    pub reviewed_head: Option<String>,
    pub url: Option<String>,
}
impl State {
    pub fn new(plan: &str, base: &str) -> Self {
        Self {
            plan: plan.into(),
            head: base.into(),
            issues: BTreeMap::new(),
            churn: 0,
            rounds: 0,
            eligible: vec![],
            checks: BTreeMap::new(),
            groups: vec![],
            verification: String::new(),
            unchanged: false,
            automatic: false,
            reviewed_head: None,
            url: None,
        }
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
                    .all(|n| checks.iter().any(|c| &c.name == n && c.status != "error"))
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
            issue.checks.clone_from(&group.checks);
            group.attempts = issue.attempts;
            if issue.attempts < 3 {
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

fn check(run: &Run, name: &str, evidence: Value) -> Check {
    #[derive(Deserialize)]
    struct Report {
        summary: String,
        findings: Vec<Finding>,
    }
    let review = || -> Result<Report> {
        let prompt = [name, "check-output", "code-review-output"]
            .iter()
            .map(|name| fs::read_to_string(run.opts.prompts.join(format!("{name}.md"))))
            .collect::<std::io::Result<Vec<_>>>()?
            .join("\n\n");
        let shape = schema(
            json!({"summary":{"type":"string"}, "findings":{"type":"array","items":schema(json!({
            "severity":{"type":"string","enum":["medium","high","critical"]},"disposition":{"type":"string","enum":["needs_action","follow_up"]},
            "title":{"type":"string"},"evidence":{"type":"string"},"change_evidence":{"type":["string","null"]},"path":{"type":["string","null"]},
            "line":{"type":["integer","null"]},"adr":{"type":["string","null"]}}))}}),
        );
        let report: Report = run.report(&prompt, &evidence, shape)?;
        ensure!(
            !report.summary.trim().is_empty() && report.findings.len() <= 24,
            "Invalid report"
        );
        ensure!(
            !report.findings.iter().any(|f| f.title.trim().is_empty()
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
        Ok(report)
    };
    match review() {
        Ok(report) => Check {
            name: name.into(),
            status: if report.findings.iter().any(Finding::actionable) {
                "findings"
            } else {
                "passed"
            }
            .into(),
            summary: report.summary.chars().take(750).collect(),
            findings: report.findings,
        },
        Err(e) => {
            eprintln!("{name} review failed: {e:#}");
            Check {
                name: name.into(),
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
    let prompt = fs::read_to_string(run.opts.prompts.join("flag-duplicates.md"))?;
    let report: Report = run.report(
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
    let (paths, files, incomplete) = snapshot(&run.opts.base, &state.head)?;
    let (adrs, truncated) = adrs(&run.opts.base)?;
    let roster: Vec<_> = CHECKS
        .iter()
        .copied()
        .filter(|n| {
            paths.iter().any(|p| matches(n, p))
                || [
                    "plan-alignment",
                    "owasp",
                    "security-by-design",
                    "privacy-by-design",
                ]
                .contains(n)
        })
        .collect();
    let mut checks = vec![];
    for batch in roster.chunks(5) {
        checks.extend(thread::scope(|scope| {
            let workers: Vec<_> = batch.iter().map(|name| {
                let selected: Vec<_> = files.iter().filter(|f| matches(name, &f.path)).collect();
                let changed_paths: Vec<_> = paths.iter().filter(|p| matches(name, p)).collect();
                let peers: Vec<_> = roster.iter().filter(|peer| *peer != name).collect();
                let evidence = json!({"base":run.opts.base,"head":state.head,"plan":plan,"plan_approval_required":true,"base_adrs":adrs,"adr_refs_truncated":truncated,"verification":state.verification,"changed_paths":changed_paths,"diff":selected,"diff_incomplete":incomplete,"previous_review":state.checks.get(*name),"peer_reviews":peers});
                scope.spawn(move || check(run, name, evidence))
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
    } else if actionable && (eligible.is_empty() || state.rounds >= 12) {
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
    let visible_groups: Vec<_> = groups.iter().map(|g| json!({"key":g.key,"title":g.title,"summary":g.summary,"actionable":g.actionable,"attempts":g.attempts})).collect();
    let (_, url) = run.publish("revisions", &json!({"plan":state.plan,"base":run.opts.base,"head":state.head,"status":status,"verification":state.verification,"incomplete":incomplete,"files":files,"checks":checks,"groups":visible_groups}))?;
    state.checks = checks.into_iter().map(|c| (c.name.clone(), c)).collect();
    state.groups = groups;
    state.eligible = if verdict == "revise" {
        eligible
    } else {
        vec![]
    };
    state.url = Some(url.clone());
    state.reviewed_head = Some(state.head.clone());
    atomic(&run.state_path(), &state)?;
    Ok(
        json!({"response.code_review":format!("Revision: {url}\n{status}. {reason}").trim_end(),"code_review_verdict":verdict,"revision_head":state.head,"revision_url":url}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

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
