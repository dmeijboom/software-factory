use super::findings::{Finding, render_findings};

use axum::{
    Form, Router,
    extract::{DefaultBodyLimit, Path, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
    routing::get,
};
use maud::{Markup, html};
use serde::Deserialize;

use crate::{Fabro, fabro::PlanAnswer, markdown, page, ui::action_bar};

const MAX_PLAN: usize = 64 * 1024;
const MAX_FEEDBACK: usize = 4000;

pub(crate) fn router() -> Router<Fabro> {
    Router::new().route(
        "/runs/{id}/plan",
        get(view_fabro_plan)
            .post(decide_plan)
            .layer(DefaultBodyLimit::max(64 * 1024)),
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlanArtifact {
    schema_version: u32,
    title: String,
    markdown: String,
}

fn parse_artifact(bytes: &[u8]) -> Result<PlanArtifact, StatusCode> {
    let bad_artifact = StatusCode::BAD_GATEWAY;
    let mut artifact: PlanArtifact = serde_json::from_slice(bytes).map_err(|_| bad_artifact)?;
    if artifact.schema_version != 1
        || artifact.markdown.trim().is_empty()
        || artifact.markdown.len() > MAX_PLAN
        || artifact.title.trim().is_empty()
        || artifact.title.chars().count() > 200
        || artifact
            .title
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        return Err(bad_artifact);
    }
    artifact.title = artifact.title.trim().to_owned();
    Ok(artifact)
}

#[derive(Deserialize)]
struct PlanChecks {
    schema_version: u32,
    verdict: String,
    summary: String,
    findings: Vec<Finding>,
    relevant_adrs: Vec<String>,
}

async fn view_fabro_plan(
    State(fabro): State<Fabro>,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, StatusCode> {
    let question = fabro.plan_question(&id).await;
    let artifacts = fabro.artifacts(&id).await?;
    let plan = artifacts.plan()?.ok_or(StatusCode::NOT_FOUND)?;
    let bytes = fabro.download(&id, plan, MAX_PLAN * 6 + 4096).await?;
    let artifact = parse_artifact(&bytes)?;
    let checks = match artifacts.sibling(plan, "review-evidence/plan-checks.json")? {
        Some(report) => {
            let bytes = fabro.download(&id, report, MAX_PLAN).await?;
            let checks: PlanChecks =
                serde_json::from_slice(&bytes).map_err(|_| StatusCode::BAD_GATEWAY)?;
            if checks.schema_version != 1 {
                return Err(StatusCode::BAD_GATEWAY);
            }
            Some(checks)
        }
        None => None,
    };
    Ok(render_plan(
        &artifact,
        &id,
        match &question {
            Ok(Some(question)) => plan_actions(&id, question, &plan.attempt()),
            Ok(None) => action_bar(
                "Plan decision",
                "No decision is pending for this plan.",
                None,
            ),
            Err(_) => action_bar(
                "Plan decision",
                "Couldn’t load the decision. Reload to try again.",
                None,
            ),
        },
        checks.as_ref(),
    ))
}

fn render_plan(
    artifact: &PlanArtifact,
    id: &str,
    actions: Markup,
    checks: Option<&PlanChecks>,
) -> axum::response::Response {
    let title = &artifact.title;
    let (body, diagrams) = markdown::render(&artifact.markdown);
    let body = html! {
        main {
            header.plan-header {
                (crate::routes::room::review_navigation(id))
                p.kicker { "Factory · Plan review" }
                h1 { (title) }
            }
            (actions)
            @if let Some(checks) = checks {
                section.review-findings {
                    h2 { "Independent plan review" }
                    p { (match checks.verdict.as_str() { "ready" => "Ready for human review", "revise" => "Changes requested by checks", "human" => "Human decision needed", _ => "Check error" }) ": " (&checks.summary) }
                    (render_findings(&checks.findings))
                    @if !checks.relevant_adrs.is_empty() {
                        p { strong { "Relevant ADRs: " } (checks.relevant_adrs.join(", ")) }
                    }
                }
            }
            article.plan-markdown { (body) }
        }
    };
    let scripts: &[&str] = if diagrams {
        &["/mermaid.js", "/diagrams.js"]
    } else {
        &[]
    };
    let mut response = page(title, "Plan review", body, scripts);
    // `no-referrer` also makes the Origin of a native form POST `null`.
    response.headers_mut().insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("same-origin"),
    );
    response
}

fn plan_actions(id: &str, question: &str, attempt: &str) -> Markup {
    let url = format!("/runs/{id}/plan");
    let fields = html! {
        input type="hidden" name="question" value=(question);
        input type="hidden" name="attempt" value=(attempt);
    };
    html! {
        (action_bar("Plan decision", "Approve to start implementation.", Some(html! {
            button.action-button type="button" commandfor="plan-rejection" command="show-modal"
                aria-haspopup="dialog" { "Reject plan" }
            form method="post" action=(&url) {
                (&fields)
                input type="hidden" name="decision" value="approve";
                button.action-button.primary type="submit" {
                    svg viewBox="0 0 24 24" aria-hidden="true" { path d="m5 12 4 4L19 6" {} }
                    "Approve plan"
                }
            }
        })))
        dialog.action-dialog id="plan-rejection" aria-labelledby="plan-rejection-title"
            aria-describedby="plan-feedback-help" {
            form method="post" action=(&url) {
                (fields)
                input type="hidden" name="decision" value="reject";
                div.action-dialog-body {
                    h2 id="plan-rejection-title" { "Reject plan" }
                    p id="plan-feedback-help" { "Your feedback sends the plan back for drafting and another review." }
                    label for="plan-feedback" { "What needs to change?" }
                    textarea id="plan-feedback" name="feedback" required maxlength=(MAX_FEEDBACK)
                        rows="4" autofocus {}
                }
                div.action-dialog-footer {
                    button.action-button type="button" commandfor="plan-rejection" command="close" { "Cancel" }
                    button.action-button.danger type="submit" { "Send feedback" }
                }
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Decision {
    Approve,
    Reject,
}

#[derive(Deserialize)]
struct DecisionForm {
    question: String,
    attempt: String,
    decision: Decision,
    feedback: Option<String>,
}

async fn decide_plan(
    State(fabro): State<Fabro>,
    Path(id): Path<String>,
    Form(form): Form<DecisionForm>,
) -> Response {
    let result = submit_decision(&fabro, &id, &form).await;
    let (status, message) = match result {
        Ok(()) => return Redirect::to(&format!("/runs/{id}")).into_response(),
        Err(StatusCode::NOT_FOUND) => return StatusCode::NOT_FOUND.into_response(),
        Err(StatusCode::CONFLICT) => (
            StatusCode::CONFLICT,
            "The plan or its review gate changed. Review the current plan before deciding again.",
        ),
        Err(StatusCode::UNPROCESSABLE_ENTITY) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            "Enter feedback of 1–4,000 characters before rejecting the plan.",
        ),
        Err(status) => (
            status,
            "Couldn’t confirm the decision with Fabro. Check the current plan before trying again.",
        ),
    };
    let mut response = page(
        "Plan decision",
        "Plan review",
        html! {
            main {
                h1 { "Plan decision not confirmed" }
                p { (message) }
                a href=(format!("/runs/{id}/plan")) { "Return to the plan" }
            }
        },
        &[],
    );
    *response.status_mut() = status;
    response
}

async fn submit_decision(fabro: &Fabro, id: &str, form: &DecisionForm) -> Result<(), StatusCode> {
    let answer = match form.decision {
        Decision::Approve => PlanAnswer::Selected { option_key: "A" },
        Decision::Reject => {
            let text = form.feedback.as_deref().unwrap_or_default().trim();
            if text.is_empty() || text.encode_utf16().count() > MAX_FEEDBACK {
                return Err(StatusCode::UNPROCESSABLE_ENTITY);
            }
            PlanAnswer::Text { text }
        }
    };
    if fabro.plan_question(id).await?.as_deref() != Some(&form.question) {
        return Err(StatusCode::CONFLICT);
    }
    let artifacts = fabro.artifacts(id).await?;
    let plan = artifacts.plan()?.ok_or(StatusCode::CONFLICT)?;
    if plan.attempt() != form.attempt {
        return Err(StatusCode::CONFLICT);
    }
    fabro.answer_plan(id, &form.question, answer).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fabro_plan_artifacts_are_versioned_and_bounded() {
        let plan =
            parse_artifact(br#"{"schema_version":1,"title":"Plan title","markdown":"Outline"}"#)
                .unwrap();
        assert_eq!(plan.title, "Plan title");
        for invalid in [
            br#"{"schema_version":2,"title":"Plan title","markdown":"Outline"}"#.as_slice(),
            br#"{"schema_version":1,"title":"","markdown":"Outline"}"#,
            br#"{"schema_version":1,"title":"Plan title","markdown":"","other":true}"#,
            b"not JSON",
        ] {
            assert!(parse_artifact(invalid).is_err());
        }
        let oversized = serde_json::to_vec(&serde_json::json!({"schema_version":1,"title":"Example","markdown":"x".repeat(MAX_PLAN + 1)})).unwrap();
        assert!(parse_artifact(&oversized).is_err());
    }
}
