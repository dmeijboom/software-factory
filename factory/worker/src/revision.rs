use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
};

use anyhow::{Context, Result, ensure};
use glob::{MatchOptions, Pattern};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::evidence::{LIMIT, git, head, path, read, route, sha, stdin, write};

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
    attempt_limit: u32,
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

#[derive(Default, Deserialize, Serialize)]
pub(super) struct State {
    issues: BTreeMap<String, Issue>,
    churn: usize,
    automatic: bool,
    repair_head: Option<String>,
}
impl State {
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
            group.attempt_limit = if issue.human_budget { 10 } else { 3 };
            if issue.attempts < group.attempt_limit {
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

#[derive(Deserialize)]
struct Grouping {
    duplicates: Vec<(String, String)>,
    root_causes: Vec<(String, String)>,
    summaries: Vec<(String, String)>,
    keys: Vec<(String, String)>,
}

fn grouping(checks: &[Check]) -> Result<Vec<Group>> {
    let mut findings: Vec<_> = checks
        .iter()
        .flat_map(|c| c.findings.iter().map(|f| (&c.name, f)))
        .collect();
    findings.sort_by_key(|(_, f)| !f.actionable());
    let order: BTreeMap<_, _> = (0..findings.len())
        .map(|i| ((i + 1).to_string(), i))
        .collect();
    let report: Grouping = crate::evidence::stdin()?;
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
            && titles.values().all(|v| valid_label(v, 256))
            && summaries.values().all(|v| valid_label(v, 640))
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
            attempt_limit: 3,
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

#[derive(Deserialize)]
struct RosterEntry {
    id: String,
    #[serde(default)]
    always: bool,
    #[serde(default)]
    paths: Vec<String>,
}

fn roster() -> Result<Vec<RosterEntry>> {
    Ok(serde_json::from_str(include_str!("../checks.json"))?)
}

#[derive(Deserialize, Serialize)]
struct Revision {
    schema_version: u32,
    base: String,
    head: String,
    diff_bytes: usize,
}

fn paths(bytes: &[u8]) -> Result<Vec<String>> {
    Ok(std::str::from_utf8(bytes)?
        .split_terminator('\0')
        .map(str::to_owned)
        .collect())
}

pub(crate) fn clean() -> Result<()> {
    let changed = paths(&git(&[
        "ls-files",
        "-m",
        "-d",
        "-o",
        "--exclude-standard",
        "-z",
    ])?)?;
    ensure!(
        changed.iter().all(|p| p.starts_with("review-evidence/"))
            && git(&["diff", "--cached", "--name-only", "-z"])?.is_empty(),
        "Source changed after pinning the candidate"
    );
    Ok(())
}

fn current() -> Result<Revision> {
    let revision: Revision = read("candidate.json")?;
    ensure!(
        revision.schema_version == 1 && sha(&revision.base) && revision.head == head()?,
        "Candidate no longer matches HEAD"
    );
    clean()?;
    Ok(revision)
}

pub(crate) fn candidate(base: &str) -> Result<()> {
    ensure!(sha(base), "Invalid base commit");
    git(&["merge-base", "--is-ancestor", base, "HEAD"])?;
    git(&["add", "-A", "--", ".", ":(exclude)review-evidence"])?;
    if !git(&["diff", "--cached", "--name-only", "-z"])?.is_empty() {
        git(&[
            "-c",
            "user.name=Software Factory",
            "-c",
            "user.email=factory@brainhive.nl",
            "-c",
            "commit.gpgSign=false",
            "commit",
            "-m",
            "Implement approved Factory plan",
        ])?;
    }
    clean()?;
    let head = head()?;
    let changed_paths = paths(&git(&[
        "diff",
        "--name-only",
        "--no-renames",
        "-z",
        base,
        &head,
    ])?)?;
    ensure!(
        changed_paths
            .iter()
            .all(|p| !p.starts_with("review-evidence/")),
        "Candidate contains review evidence"
    );
    let diff = git(&[
        "diff",
        "--no-ext-diff",
        "--no-textconv",
        "--binary",
        base,
        &head,
    ])?;
    ensure!(
        diff.len() <= LIMIT,
        "Candidate diff exceeds Factory's review limit"
    );
    let applicable: Vec<String> = roster()?
        .into_iter()
        .filter_map(|entry| {
            let options = MatchOptions {
                require_literal_separator: true,
                ..Default::default()
            };
            let patterns = entry
                .paths
                .iter()
                .map(|p| Pattern::new(p))
                .collect::<Result<Vec<_>, _>>();
            match patterns {
                Ok(patterns) => (entry.always
                    || changed_paths
                        .iter()
                        .any(|p| patterns.iter().any(|pat| pat.matches_with(p, options))))
                .then_some(Ok(entry.id)),
                Err(e) => Some(Err(e)),
            }
        })
        .collect::<Result<_, _>>()?;
    for entry in roster()? {
        let report = path(&format!("check-{}.json", entry.id))?;
        if report.exists() {
            fs::remove_file(report)?;
        }
    }
    let verification: serde_json::Value = stdin()?;
    let verification = verification["verification"]
        .as_str()
        .filter(|s| !s.trim().is_empty() && s.len() <= 8000)
        .context("Missing implementation verification report")?;
    write(
        "candidate.json",
        &Revision {
            schema_version: 1,
            base: base.into(),
            head: head.clone(),
            diff_bytes: diff.len(),
        },
    )?;
    write(
        "review-input.json",
        &json!({"base":base,"head":head,"changed_paths":changed_paths,"diff_incomplete":false,"diff":"review-evidence/candidate.diff","verification":verification,"applicable":applicable}),
    )?;
    let file = path("candidate.diff")?;
    if file.exists() {
        fs::remove_file(&file)?;
    }
    use std::io::Write;
    fs::File::create_new(file)?.write_all(&diff)?;
    if !path("review-state.json")?.exists() {
        write("review-state.json", &State::default())?;
    }
    let updates: BTreeMap<_, _> = roster()?
        .into_iter()
        .map(|entry| {
            (
                format!("check_{}", entry.id.replace('-', "_")),
                applicable.contains(&entry.id),
            )
        })
        .collect();
    println!("{}", json!({"context_updates": updates}));
    Ok(())
}

pub(crate) fn record(name: &str) -> Result<()> {
    let candidate = current()?;
    let input: serde_json::Value = read("review-input.json")?;
    ensure!(
        input["applicable"]
            .as_array()
            .is_some_and(|a| a.iter().any(|v| v == name)),
        "Unexpected review check"
    );
    let report: Report = stdin()?;
    write(
        &format!("check-{name}.json"),
        &(candidate.head, report.into_check(name.into())?),
    )
}

fn checks() -> Result<Vec<Check>> {
    let revision = current()?;
    let input: serde_json::Value = read("review-input.json")?;
    let mut checks = vec![];
    for id in input["applicable"]
        .as_array()
        .context("Missing checklist")?
    {
        let id = id.as_str().context("Invalid checklist")?;
        ensure!(
            roster()?.iter().any(|entry| entry.id == id),
            "Unknown check"
        );
        let (head, check): (String, Check) = read(&format!("check-{id}.json"))?;
        ensure!(
            head == revision.head && check.name == id,
            "Expected current report for {id}"
        );
        checks.push(check);
    }
    Ok(checks)
}

pub(crate) fn collect() -> Result<()> {
    let checks = checks()?;
    let state: State = read("review-state.json")?;
    let mut findings: Vec<_> = checks
        .iter()
        .flat_map(|c| c.findings.iter().map(|f| (&c.name, f)))
        .collect();
    findings.sort_by_key(|(_, f)| !f.actionable());
    let findings: Vec<_> = findings
        .into_iter()
        .enumerate()
        .map(|(i, (name, f))| json!({"id":(i+1).to_string(),"check":name,"finding":f}))
        .collect();
    let known: Vec<_> = state
        .issues
        .iter()
        .map(|(key, issue)| json!({"key":key,"title":issue.title}))
        .collect();
    write(
        "grouping-input.json",
        &json!({"findings":findings,"known_issues":known}),
    )
}

fn valid_label(text: &str, max: usize) -> bool {
    !text.trim().is_empty() && text.len() <= max && !text.chars().any(char::is_control)
}

pub(crate) fn finish() -> Result<()> {
    let revision = current()?;
    let checks = checks()?;
    let mut groups = grouping(&checks)?;
    let mut state: State = read("review-state.json")?;
    let mut eligible = state.budget(&mut groups, &checks);
    let unchanged = state.repair_head.take().as_deref() == Some(&revision.head);
    state.automatic = false;
    if state.churn >= 3 || unchanged {
        eligible.clear();
    }
    let reason = if unchanged {
        "The repair did not change the candidate; review is needed."
    } else if state.churn >= 3 {
        "Automatic repair paused: new findings dominated three consecutive revisions."
    } else if groups.iter().any(|g| g.actionable) && eligible.is_empty() {
        "Automatic repair budget exhausted."
    } else {
        "All applicable independent checks reported on the pinned candidate."
    };
    let input: serde_json::Value = read("review-input.json")?;
    let diff = fs::read(path("candidate.diff")?)?;
    ensure!(
        diff.len() == revision.diff_bytes
            && diff
                == git(&[
                    "diff",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--binary",
                    &revision.base,
                    &revision.head
                ])?,
        "Candidate diff changed"
    );
    write("revision.json", &revision)?;
    let out = path("revision.diff")?;
    if out.exists() {
        fs::remove_file(&out)?;
    }
    use std::io::Write;
    fs::File::create_new(out)?.write_all(&diff)?;
    write(
        "findings.json",
        &json!({"schema_version":1,"base":revision.base,"head":revision.head,"status":if groups.iter().any(|g| g.actionable) {"findings"} else {"passed"},"reason":reason,"verification":input["verification"],"incomplete":false,"checks":checks,"groups":groups}),
    )?;
    write("review-state.json", &state)?;
    write("repair-eligible.json", &eligible)?;
    println!(
        "{}",
        json!({"context_updates": {
            "revision_route": if eligible.is_empty() { "human" } else { "revise" },
            "factory_reviewed_head": revision.head,
        }})
    );
    Ok(())
}

pub(crate) fn repair(human: bool) -> Result<()> {
    let revision = current()?;
    let review: serde_json::Value = read("findings.json")?;
    ensure!(
        review["head"] == revision.head,
        "Repair requires a current review"
    );
    let eligible: BTreeSet<String> = read("repair-eligible.json")?;
    let mut state: State = read("review-state.json")?;
    let groups: Vec<Group> = serde_json::from_value(review["groups"].clone())?;
    let mut selected = vec![];
    for group in groups
        .into_iter()
        .filter(|g| g.actionable && (human || eligible.contains(&g.key)))
    {
        let issue = state
            .issues
            .get_mut(&group.key)
            .context("Missing finding occurrence")?;
        if human {
            issue.human_budget = true;
        }
        if issue.attempts < if issue.human_budget { 10 } else { 3 } {
            issue.attempts += 1;
            selected.push(group);
        }
    }
    if human {
        state.churn = 0;
    }
    state.automatic = !human && !selected.is_empty();
    state.repair_head = (!selected.is_empty()).then_some(revision.head);
    write("review-state.json", &state)?;
    write("repair-selection.json", &selected)?;
    route(
        "repair_route",
        if selected.is_empty() {
            "human"
        } else {
            "repair"
        },
    );
    Ok(())
}

pub(crate) fn approve() -> Result<()> {
    let reviewed_head = crate::evidence::stdin_text()?;
    let candidate = current()?;
    let revision: Revision = read("revision.json")?;
    let review: serde_json::Value = read("findings.json")?;
    ensure!(
        reviewed_head == candidate.head
            && revision.base == candidate.base
            && revision.head == candidate.head
            && review["head"] == candidate.head,
        "Approval does not match the reviewed revision"
    );
    write(
        "approval.json",
        &json!({"schema_version":1,"base":revision.base,"head":revision.head}),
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
            attempt_limit: 0,
            attempts: 0,
            checks: BTreeSet::from(["owasp".into()]),
            evidence: vec![],
        }
    }

    #[test]
    fn budgets_follow_occurrences_and_not_just_finding_titles() {
        let key = "component|rule|mechanism";
        let mut state = State::default();
        assert_eq!(state.budget(&mut [group(key)], &[]), [key]);
        let issue = state.issues.get_mut(key).unwrap();
        issue.attempts = 3;
        assert!(state.budget(&mut [group(key)], &[]).is_empty());
        let issue = state.issues.get_mut(key).unwrap();
        issue.human_budget = true;
        issue.attempts = 9;
        let mut groups = [group(key)];
        assert_eq!(state.budget(&mut groups, &[]), [key]);
        assert_eq!((groups[0].attempts, groups[0].attempt_limit), (9, 10));
        state.issues.get_mut(key).unwrap().attempts = 10;
        assert!(state.budget(&mut [group(key)], &[]).is_empty());
        state.budget(&mut [], &[]);
        assert!(!state.issues[key].resolved);
        state.budget(
            &mut [],
            &[Check {
                name: "owasp".into(),
                status: "passed".into(),
                summary: String::new(),
                findings: vec![],
            }],
        );
        assert!(state.issues[key].resolved);
        assert_eq!(state.budget(&mut [group(key)], &[]), [key]);
        assert_eq!(state.issues[key].attempts, 0);
    }

    #[test]
    fn three_new_finding_dominated_automatic_revisions_trigger_churn() {
        let mut state = State {
            automatic: true,
            ..Default::default()
        };
        for i in 1..=3 {
            state.budget(&mut [group(&format!("component|rule|mechanism-{i}"))], &[]);
            assert_eq!(state.churn, i);
        }
        state.automatic = false;
        state.budget(&mut [group("component|rule|mechanism-4")], &[]);
        assert_eq!(state.churn, 0);
    }
}
