use std::{sync::Arc, time::Duration};

use axum::http::StatusCode;
use reqwest::{Client, Response, Url};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

pub(crate) const PLAN: &str = "review-evidence/plan.json";
pub(crate) const REVISION: &str = "review-evidence/revision.json";
pub(crate) const DIFF: &str = "review-evidence/revision.diff";
const JSON_LIMIT: usize = 2 * 1024 * 1024;
const BAD_GATEWAY: StatusCode = StatusCode::BAD_GATEWAY;

#[derive(Clone)]
pub(crate) struct Fabro {
    http: Client,
    origin: Url,
    token: Arc<str>,
}

#[derive(Deserialize)]
struct List<T> {
    data: Vec<T>,
}

#[derive(Deserialize)]
pub(crate) struct Run {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) workflow: Workflow,
    pub(crate) lifecycle: Lifecycle,
}

#[derive(Deserialize)]
pub(crate) struct Workflow {
    pub(crate) slug: String,
}

#[derive(Deserialize)]
pub(crate) struct Lifecycle {
    pub(crate) status: RunStatus,
}

#[derive(Deserialize)]
pub(crate) struct RunStatus {
    pub(crate) kind: String,
}

#[derive(Deserialize)]
pub(crate) struct Artifact {
    stage_id: String,
    node_slug: String,
    relative_path: String,
    retry: u64,
}

impl Artifact {
    pub(crate) fn attempt(&self) -> String {
        format!("{}:{}", self.stage_id, self.retry)
    }
}

#[derive(Deserialize)]
struct Question {
    id: String,
    stage: String,
    question_type: String,
    allow_freeform: bool,
    options: Vec<QuestionOption>,
}

#[derive(Deserialize)]
struct QuestionOption {
    key: String,
    label: String,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum PlanAnswer<'a> {
    Selected { option_key: &'static str },
    Text { text: &'a str },
}

pub(crate) struct Artifacts(Vec<Artifact>);

impl Artifacts {
    pub(crate) fn plan(&self) -> Result<Option<&Artifact>, StatusCode> {
        self.find("plan", PLAN)
    }

    pub(crate) fn revision(&self) -> Result<Option<(&Artifact, &Artifact)>, StatusCode> {
        let Some(meta) = self.find("revision", REVISION)? else {
            return Ok(None);
        };
        Ok(self.sibling(meta, DIFF)?.map(|diff| (meta, diff)))
    }

    pub(crate) fn sibling(
        &self,
        artifact: &Artifact,
        path: &str,
    ) -> Result<Option<&Artifact>, StatusCode> {
        let mut matches = self.0.iter().filter(|a| {
            a.node_slug == artifact.node_slug
                && a.stage_id == artifact.stage_id
                && a.retry == artifact.retry
                && a.relative_path == path
        });
        let result = matches.next();
        if matches.next().is_some() {
            return Err(BAD_GATEWAY);
        }
        Ok(result)
    }

    pub(crate) fn approval(&self) -> Result<Option<&Artifact>, StatusCode> {
        self.find("approved", "review-evidence/approval.json")
    }

    fn find(&self, node: &str, path: &str) -> Result<Option<&Artifact>, StatusCode> {
        let mut latest = None;
        let mut attempts = std::collections::BTreeSet::new();
        for artifact in self
            .0
            .iter()
            .filter(|a| a.node_slug == node && a.relative_path == path)
        {
            let visit = artifact
                .stage_id
                .split_once('@')
                .and_then(|(slug, visit)| {
                    (slug == node).then(|| visit.parse::<u64>().ok()).flatten()
                })
                .ok_or(BAD_GATEWAY)?;
            let attempt = (visit, artifact.retry);
            if !attempts.insert(attempt) {
                return Err(BAD_GATEWAY);
            }
            if latest.is_none_or(|(current, _)| attempt > current) {
                latest = Some((attempt, artifact));
            }
        }
        Ok(latest.map(|(_, artifact)| artifact))
    }
}

impl Fabro {
    pub(crate) fn new(origin: Url, token: &str) -> anyhow::Result<Self> {
        anyhow::ensure!(
            origin.scheme() == "https"
                && origin.host().is_some()
                && origin.username().is_empty()
                && origin.password().is_none()
                && origin.path() == "/"
                && origin.query().is_none()
                && origin.fragment().is_none(),
            "Fabro origin must be an HTTPS origin"
        );
        anyhow::ensure!(
            token
                .strip_prefix("fabro_dev_")
                .is_some_and(|suffix| !suffix.is_empty()
                    && suffix
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))),
            "Invalid Fabro dev token"
        );
        Ok(Self::client(origin, token)?)
    }

    fn client(origin: Url, token: &str) -> Result<Self, reqwest::Error> {
        let http = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .read_timeout(Duration::from_secs(45))
            .build()?;
        Ok(Self {
            http,
            origin,
            token: Arc::from(token),
        })
    }

    #[cfg(test)]
    pub(crate) fn test_client() -> Self {
        Self::client("http://127.0.0.1:0".parse().unwrap(), "test").unwrap()
    }

    pub(crate) fn link(&self, id: &str) -> String {
        format!("{}runs/{id}", self.origin)
    }

    fn endpoint(&self, parts: &[&str]) -> Url {
        let mut url = self.origin.clone();
        if let Ok(mut path) = url.path_segments_mut() {
            path.pop_if_empty().extend(["api", "v1"]).extend(parts);
        }
        url
    }

    fn run_endpoint(&self, id: &str, parts: &[&str]) -> Result<Url, StatusCode> {
        if !valid_id(id) {
            return Err(StatusCode::NOT_FOUND);
        }
        let mut url = self.endpoint(&["runs", id]);
        if let Ok(mut path) = url.path_segments_mut() {
            path.extend(parts);
        }
        Ok(url)
    }

    async fn checked(response: Result<Response, reqwest::Error>) -> Result<Response, StatusCode> {
        let response = response.map_err(|_| BAD_GATEWAY)?;
        match response.status() {
            StatusCode::OK => Ok(response),
            StatusCode::NOT_FOUND => Err(StatusCode::NOT_FOUND),
            _ => Err(BAD_GATEWAY),
        }
    }

    async fn bytes(&self, url: Url, limit: usize) -> Result<Vec<u8>, StatusCode> {
        let mut response = Self::checked(
            self.http
                .get(url)
                .bearer_auth(&*self.token)
                .timeout(Duration::from_secs(10))
                .send()
                .await,
        )
        .await?;
        let mut bytes = vec![];
        while let Some(chunk) = response.chunk().await.map_err(|_| BAD_GATEWAY)? {
            if chunk.len() > limit - bytes.len() {
                return Err(BAD_GATEWAY);
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    }

    async fn json<T: DeserializeOwned>(&self, url: Url) -> Result<T, StatusCode> {
        serde_json::from_slice(&self.bytes(url, JSON_LIMIT).await?).map_err(|_| BAD_GATEWAY)
    }

    pub(crate) async fn runs(&self) -> Result<Vec<Run>, StatusCode> {
        let mut url = self.endpoint(&["runs"]);
        url.query_pairs_mut()
            .extend_pairs([("page[limit]", "20"), ("sort", "updated_at")]);
        let list: List<Run> = self.json(url).await?;
        Ok(list
            .data
            .into_iter()
            .filter(|run| valid_id(&run.id))
            .collect())
    }

    pub(crate) async fn run(&self, id: &str) -> Result<Run, StatusCode> {
        self.json(self.run_endpoint(id, &[])?).await
    }

    pub(crate) async fn artifacts(&self, id: &str) -> Result<Artifacts, StatusCode> {
        let list: List<Artifact> = self.json(self.run_endpoint(id, &["artifacts"])?).await?;
        Ok(Artifacts(list.data))
    }

    pub(crate) async fn plan_question(&self, id: &str) -> Result<Option<String>, StatusCode> {
        let list: List<Question> = self.json(self.run_endpoint(id, &["questions"])?).await?;
        let mut questions = list.data.into_iter().filter(|q| q.stage == "plan_gate");
        let Some(q) = questions.next() else {
            return Ok(None);
        };
        if questions.next().is_some() {
            return Err(BAD_GATEWAY);
        }
        Ok((valid_id(&q.id)
            && q.question_type == "multiple_choice"
            && q.allow_freeform
            && q.options
                .iter()
                .any(|o| o.key == "A" && o.label == "[A] Approve plan"))
        .then_some(q.id))
    }

    pub(crate) async fn answer_plan(
        &self,
        id: &str,
        question: &str,
        answer: PlanAnswer<'_>,
    ) -> Result<(), StatusCode> {
        let url = self.run_endpoint(id, &["questions", question, "answer"])?;
        let response = self
            .http
            .post(url)
            .bearer_auth(&*self.token)
            .timeout(Duration::from_secs(10))
            .json(&answer)
            .send()
            .await
            .map_err(|_| BAD_GATEWAY)?;
        match response.status() {
            StatusCode::NO_CONTENT => Ok(()),
            StatusCode::NOT_FOUND | StatusCode::CONFLICT => Err(StatusCode::CONFLICT),
            _ => Err(BAD_GATEWAY),
        }
    }

    pub(crate) async fn download(
        &self,
        id: &str,
        artifact: &Artifact,
        limit: usize,
    ) -> Result<Vec<u8>, StatusCode> {
        let mut url =
            self.run_endpoint(id, &["stages", &artifact.stage_id, "artifacts", "download"])?;
        url.query_pairs_mut()
            .append_pair("filename", &artifact.relative_path)
            .append_pair("retry", &artifact.retry.to_string());
        self.bytes(url, limit).await
    }

    pub(crate) async fn events(&self) -> Result<Response, StatusCode> {
        let response = Self::checked(
            self.http
                .get(self.endpoint(&["attach"]))
                .bearer_auth(&*self.token)
                .header("accept", "text/event-stream")
                .send()
                .await,
        )
        .await?;
        if !response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|value| value.split(';').next() == Some("text/event-stream"))
        {
            return Err(BAD_GATEWAY);
        }
        Ok(response)
    }
}

fn valid_id(id: &str) -> bool {
    id.len() == 26
        && matches!(id.as_bytes()[0], b'0'..=b'7')
        && id
            .bytes()
            .all(|b| b"0123456789ABCDEFGHJKMNPQRSTVWXYZ".contains(&b))
}

#[cfg(test)]
mod tests {
    use axum::{
        Json, Router,
        extract::{Path, Query, State},
        http::HeaderMap,
        routing::{get, post},
    };
    use serde_json::{Value, json};
    use std::{
        collections::HashMap,
        sync::atomic::{AtomicBool, Ordering},
    };
    use tokio::net::TcpListener;

    use super::*;

    const RUN: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
    const OTHER: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAW";
    const CHANGES_ONLY: &str = "01ARZ3NDEKTSV4RRFFQ69G5FB2";
    const PLAN_QUESTION: &str = "01ARZ3NDEKTSV4RRFFQ69G5FB3";
    const REVISION_QUESTION: &str = "01ARZ3NDEKTSV4RRFFQ69G5FB4";
    const PATCH: &str = "diff --git a/main.rs b/main.rs\n-old\n+new\n";

    fn fixture_run(waiting: &AtomicBool) -> Value {
        let kind = if waiting.load(Ordering::Relaxed) {
            "blocked"
        } else {
            "running"
        };
        json!({"id": RUN, "title": "Review the checkout", "workflow": {"slug": "code-review"}, "lifecycle": {"status": {"kind": kind}}})
    }

    async fn fixture() -> (Fabro, tokio::task::JoinHandle<()>) {
        let waiting = Arc::new(AtomicBool::new(false));
        let app = Router::new()
            .route("/api/v1/runs", get(|State(waiting): State<Arc<AtomicBool>>, headers: HeaderMap| async move {
                assert_eq!(headers["authorization"], "Bearer fixture");
                Json(json!({"data": [
                    fixture_run(&waiting),
                    {"id": OTHER, "title": "Review the plan", "workflow": {"slug": "plan-preview"}, "lifecycle": {"status": {"kind": "blocked"}}},
                    {"id": "01ARZ3NDEKTSV4RRFFQ69G5FAX", "title": "Check the build", "workflow": {"slug": "verify"}, "lifecycle": {"status": {"kind": "succeeded"}}},
                    {"id": "01ARZ3NDEKTSV4RRFFQ69G5FAY", "title": "Test the branch", "workflow": {"slug": "verify"}, "lifecycle": {"status": {"kind": "pending"}}},
                    {"id": "01ARZ3NDEKTSV4RRFFQ69G5FAZ", "title": "Build the package", "workflow": {"slug": "verify"}, "lifecycle": {"status": {"kind": "running"}}},
                    {"id": "01ARZ3NDEKTSV4RRFFQ69G5FB0", "title": "Publish the package", "workflow": {"slug": "verify"}, "lifecycle": {"status": {"kind": "failed"}}},
                    {"id": "01ARZ3NDEKTSV4RRFFQ69G5FB1", "title": "Run the integration tests", "workflow": {"slug": "verify"}, "lifecycle": {"status": {"kind": "dead"}}},
                    {"id": CHANGES_ONLY, "title": "Review the changes", "workflow": {"slug": "code-review"}, "lifecycle": {"status": {"kind": "blocked"}}},
                ]}))
            }))
            .route("/api/v1/runs/{id}", get(|State(waiting): State<Arc<AtomicBool>>, Path(id): Path<String>| async move {
                assert_eq!(id, RUN);
                Json(fixture_run(&waiting))
            }))
            .route("/api/v1/runs/{id}/questions", get(|Path(id): Path<String>| async move {
                let mut data = vec![json!({"id":REVISION_QUESTION,"stage":"revision_gate","question_type":"multiple_choice","allow_freeform":true,"options":[{"key":"A","label":"[A] Approve exact revision and publish PR"}]})];
                if id == RUN {
                    data.push(json!({"id":PLAN_QUESTION,"stage":"plan_gate","question_type":"multiple_choice","allow_freeform":true,"options":[{"key":"A","label":"[A] Approve plan"}]}));
                }
                Json(json!({"data":data}))
            }))
            .route("/api/v1/runs/{id}/questions/{qid}/answer", post(|Path((id, qid)): Path<(String, String)>, headers: HeaderMap, Json(answer): Json<Value>| async move {
                assert_eq!(headers["authorization"], "Bearer fixture");
                assert_eq!((id.as_str(), qid.as_str()), (RUN, PLAN_QUESTION));
                if answer == json!({"kind":"selected","option_key":"A"}) || answer == json!({"kind":"text","text":"Explain the rollout."}) {
                    StatusCode::NO_CONTENT
                } else if answer == json!({"kind":"text","text":"Already answered"}) {
                    StatusCode::CONFLICT
                } else {
                    panic!("unexpected answer: {answer}");
                }
            }))
            .route("/api/v1/runs/{id}/artifacts", get(|State(waiting): State<Arc<AtomicBool>>, Path(id): Path<String>| async move {
                let mut data = vec![
                    json!({"stage_id":"plan@1", "node_slug":"plan", "relative_path":PLAN, "retry":0}),
                    json!({"stage_id":"plan@1", "node_slug":"plan", "relative_path":"review-evidence/plan-checks.json", "retry":0}),
                    json!({"stage_id":"revision@1", "node_slug":"revision", "relative_path":REVISION, "retry":0}),
                    json!({"stage_id":"revision@1", "node_slug":"revision", "relative_path":DIFF, "retry":0}),
                    json!({"stage_id":"revision@1", "node_slug":"revision", "relative_path":"review-evidence/findings.json", "retry":0}),
                ];
                if waiting.load(Ordering::Relaxed) {
                    data.extend([
                        json!({"stage_id":"plan@2", "node_slug":"plan", "relative_path":PLAN, "retry":1}),
                        json!({"stage_id":"revision@2", "node_slug":"revision", "relative_path":DIFF, "retry":1}),
                        json!({"stage_id":"revision@2", "node_slug":"revision", "relative_path":REVISION, "retry":1}),
                        json!({"stage_id":"approved@1", "node_slug":"approved", "relative_path":"review-evidence/approval.json", "retry":1}),
                    ]);
                }
                if id == OTHER {
                    data.retain(|artifact| waiting.load(Ordering::Relaxed)
                        && (artifact["relative_path"] == PLAN || artifact["relative_path"] == REVISION));
                } else if id == CHANGES_ONLY {
                    data.retain(|artifact| artifact["node_slug"] == "revision");
                } else {
                    assert_eq!(id, RUN);
                }
                Json(json!({"data": data}))
            }))
            .route("/api/v1/runs/{id}/stages/{stage}/artifacts/download", get(|Path((id, stage)): Path<(String, String)>, Query(params): Query<HashMap<String, String>>| async move {
                assert_eq!(id, RUN);
                assert_eq!(params["retry"], if stage.ends_with("@2") || stage == "approved@1" { "1" } else { "0" });
                match (stage.as_str(), params["filename"].as_str()) {
                    ("plan@1", PLAN) => json!({"schema_version":1,"title":"Plan title","markdown":"Test plan"}).to_string(),
                    ("plan@2", PLAN) => json!({"schema_version":1,"title":"Revised plan title","markdown":"Superseding plan"}).to_string(),
                    ("plan@1", "review-evidence/plan-checks.json") => json!({"schema_version":1,"verdict":"revise","summary":"Review fixture finding", "findings":[], "relevant_adrs":["ADR.md"]}).to_string(),
                    ("revision@1" | "revision@2", REVISION) => json!({"schema_version":1,"base":"a".repeat(40),"head":if stage == "revision@1" {"b".repeat(40)} else {"c".repeat(40)},"diff_bytes":PATCH.len()}).to_string(),
                    ("revision@1" | "revision@2", DIFF) => PATCH.into(),
                    ("revision@1", "review-evidence/findings.json") => json!({"schema_version":1,"base":"a".repeat(40),"head":"b".repeat(40),"status":"Changes requested", "reason":"Fixture finding", "verification":"Tests were run", "incomplete":false,"groups":[{"key":"fixture|change|defect","title":"Repair the fixture","summary":"Grouped fixture finding","actionable":true,"attempts":2,"attempt_limit":3}],"checks":[{"name":"alignment","status":"findings","summary":"Found a fixture defect","findings":[{"title":"Repair the fixture","severity":"medium","evidence":"The fixture needs to be repaired.","path":"main.rs","line":1}]}]}).to_string(),
                    ("approved@1", "review-evidence/approval.json") => json!({"schema_version":1,"base":"a".repeat(40),"head":"c".repeat(40)}).to_string(),
                    _ => panic!("unexpected artifact requested"),
                }
            }))
            .route("/api/v1/attach", get(|State(waiting): State<Arc<AtomicBool>>| async move {
                let stream = async_stream::stream! {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    waiting.store(true, Ordering::Relaxed);
                    yield Ok::<_, std::convert::Infallible>(axum::response::sse::Event::default().data("private upstream event"));
                };
                axum::response::Sse::new(stream)
            }))
            .with_state(waiting);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = Fabro::client(
            format!("http://{}", listener.local_addr().unwrap())
                .parse()
                .unwrap(),
            "fixture",
        )
        .unwrap();
        let server = tokio::spawn(async { axum::serve(listener, app).await.unwrap() });
        (client, server)
    }

    #[tokio::test]
    async fn plan_decisions_forward_only_current_plan_gate_answers() {
        let (client, server) = fixture().await;
        let app = crate::viewer().with_state(client);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/runs/{RUN}/plan", listener.local_addr().unwrap());
        let web = tokio::spawn(async { axum::serve(listener, app).await.unwrap() });
        let http = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let response = http.get(&url).send().await.unwrap();
        assert_eq!(response.headers()["referrer-policy"], "same-origin");
        let plan = response.text().await.unwrap();
        assert!(plan.contains("Approve plan") && plan.contains("Reject plan"));
        assert!(plan.contains(r#"commandfor="plan-rejection" command="show-modal""#));
        assert!(plan.contains(r#"<dialog class="action-dialog" id="plan-rejection""#));
        assert!(plan.contains(r#"commandfor="plan-rejection" command="close""#));
        assert!(plan.contains("class=\"app-header\""));
        assert!(plan.contains(r#"class="app-current" aria-current="page">Plan review"#));
        assert!(plan.contains(PLAN_QUESTION) && !plan.contains(REVISION_QUESTION));
        for (qid, attempt, decision, feedback, status) in [
            (
                PLAN_QUESTION,
                "plan@1:0",
                "approve",
                "",
                StatusCode::SEE_OTHER,
            ),
            (
                PLAN_QUESTION,
                "plan@1:0",
                "reject",
                "  Explain the rollout.  ",
                StatusCode::SEE_OTHER,
            ),
            (
                PLAN_QUESTION,
                "plan@1:0",
                "reject",
                " \n ",
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                PLAN_QUESTION,
                "plan@1:0",
                "reject",
                "Already answered",
                StatusCode::CONFLICT,
            ),
            (
                PLAN_QUESTION,
                "plan@0:0",
                "approve",
                "",
                StatusCode::CONFLICT,
            ),
            (
                REVISION_QUESTION,
                "plan@1:0",
                "approve",
                "",
                StatusCode::CONFLICT,
            ),
        ] {
            let response = http
                .post(&url)
                .form(&[
                    ("question", qid),
                    ("attempt", attempt),
                    ("decision", decision),
                    ("feedback", feedback),
                ])
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), status);
            if status == StatusCode::SEE_OTHER {
                assert_eq!(response.headers()["location"], format!("/runs/{RUN}"));
            }
        }
        web.abort();
        server.abort();
    }

    #[tokio::test]
    async fn command_room_uses_rest_for_run_artifacts_and_sse_for_refresh() {
        let (client, server) = fixture().await;
        let viewer = crate::viewer().with_state(client);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let web = tokio::spawn(async { axum::serve(listener, viewer).await.unwrap() });
        let http = Client::builder()
            .timeout(Duration::from_secs(4))
            .build()
            .unwrap();
        for (path, expected) in [
            ("/".into(), "Open run"),
            ("/?view=board".into(), "Needs you"),
            ("/?view=list".into(), "Recent runs"),
            (format!("/runs/{RUN}"), "View code"),
            (format!("/runs/{RUN}/plan"), "Review fixture finding"),
            (
                format!("/runs/{RUN}/revision"),
                "Automatic attempts: 2 of 3",
            ),
            (format!("/runs/{RUN}/revision.diff"), PATCH),
        ] {
            let response = http
                .get(format!("{url}{path}"))
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap();
            let body = response.text().await.unwrap();
            assert!(body.contains(expected), "{path}");
            if !path.ends_with(".diff") {
                assert!(body.contains("class=\"app-header\""), "{path}");
            }
            if path == format!("/runs/{RUN}") {
                assert!(body.contains("View plan"));
            }
        }
        let events = http
            .get(format!("{url}/room/events"))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(events.contains("event: refresh"));
        assert!(!events.contains("private upstream event"));
        let revised = http
            .get(format!("{url}/runs/{RUN}/revision"))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(revised.contains("This exact commit was approved"));
        assert!(!revised.contains("Grouped fixture finding"));
        let plan = http
            .get(format!("{url}/runs/{RUN}/plan"))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(plan.contains("Revised plan title"));
        assert!(!plan.contains("Review fixture finding"));
        for (id, title, has_plan, has_changes) in [
            (OTHER, "Review the plan", true, false),
            (RUN, "Review the checkout", true, true),
            (CHANGES_ONLY, "Review the changes", false, true),
        ] {
            let stage = http
                .get(format!("{url}/room/runs?run={id}"))
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .text()
                .await
                .unwrap();
            assert!(stage.contains("Action queue"));
            assert!(stage.contains(&format!("<h3>{title}</h3>")));
            assert!(stage.contains(&format!("href=\"/?run={id}\" aria-current=\"true\"")));
            assert_eq!(
                stage.contains(&format!("href=\"/runs/{id}/plan\">View plan")),
                has_plan
            );
            assert_eq!(
                stage.contains(&format!("href=\"/runs/{id}/revision\">View changes")),
                has_changes
            );
            assert!(!stage.contains("Open run"));
        }
        let board = http
            .get(format!("{url}/room/runs?view=board"))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(board.contains("Workflow board"));
        for (lane, title, status) in [
            ("Queued", "Test the branch", "pending"),
            ("Agent activity", "Build the package", "running"),
            ("Failed", "Publish the package", "failed"),
            ("Failed", "Run the integration tests", "dead"),
        ] {
            let (_, section) = board
                .split_once(&format!("class=\"room-lane\" aria-label=\"{lane}\""))
                .unwrap();
            let (rows, _) = section.split_once("</section>").unwrap();
            assert!(rows.contains(&format!("<strong>{title}</strong>")));
            assert!(rows.contains(&format!("data-status=\"{status}\"")));
        }
        assert!(!board.contains("On stage"));
        web.abort();
        server.abort();
    }
}
