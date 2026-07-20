use std::{net::SocketAddr, path::Path, sync::Arc};

use axum::{
    Json, Router,
    extract::{Path as AxumPath, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    domain::{Task, WorkerContract, WorkerKind},
    error::{AgentSwarmError, Result},
    orchestrator::{Orchestrator, RunSummary},
    security::ProjectSandbox,
};

#[derive(Clone)]
struct ApiState {
    orchestrator: Arc<Orchestrator>,
}

#[derive(Debug, Serialize)]
pub struct HealthResponse {
    pub status: &'static str,
    pub version: &'static str,
    pub project_root: String,
    pub strict_sandbox: bool,
    pub worker_adapter: String,
    pub mco_available: bool,
    pub ao_available: bool,
}

#[derive(Debug, Serialize)]
struct TasksResponse {
    tasks: Vec<Task>,
}

#[derive(Debug, Serialize)]
struct EventsResponse {
    events: Vec<crate::domain::Event>,
}

#[derive(Debug, Deserialize)]
pub struct CreateTaskRequest {
    pub title: String,
    pub worker: WorkerKind,
    #[serde(default)]
    pub priority: i32,
    pub contract: WorkerContract,
}

#[derive(Debug, Deserialize)]
struct EventQuery {
    #[serde(default)]
    after: i64,
    #[serde(default = "default_event_limit")]
    limit: usize,
}

fn default_event_limit() -> usize {
    200
}

pub fn router(orchestrator: Arc<Orchestrator>) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/api/state", get(project_state))
        .route("/api/tasks", get(list_tasks).post(create_task))
        .route("/api/tasks/{id}/ready", post(mark_ready))
        .route("/api/tasks/{id}/verification", get(latest_verification))
        .route("/api/run-once", post(run_once))
        .route("/api/events", get(events))
        .with_state(ApiState { orchestrator })
}

pub async fn serve(orchestrator: Arc<Orchestrator>, address: SocketAddr) -> Result<()> {
    if !address.ip().is_loopback() {
        return Err(AgentSwarmError::Configuration(
            "the V1 API may bind only to a loopback address".into(),
        ));
    }
    let listener = tokio::net::TcpListener::bind(address).await?;
    tracing::info!(%address, "AgentSwarm API listening");
    axum::serve(listener, router(orchestrator))
        .await
        .map_err(|error| anyhow::anyhow!(error).into())
}

async fn health(State(state): State<ApiState>) -> Json<HealthResponse> {
    let root = state.orchestrator.store().sandbox().root();
    let config = state.orchestrator.config();
    Json(HealthResponse {
        status: "ok",
        version: env!("CARGO_PKG_VERSION"),
        project_root: root.to_string_lossy().into_owned(),
        strict_sandbox: config.project.strict_sandbox,
        worker_adapter: state.orchestrator.worker_name().into(),
        mco_available: configured_tool_exists(
            state.orchestrator.store().sandbox(),
            &config.integrations.mco_command,
        ),
        ao_available: configured_tool_exists(
            state.orchestrator.store().sandbox(),
            &config.integrations.ao_command,
        ),
    })
}

async fn project_state(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> ApiResult<impl IntoResponse> {
    validate_project_binding(&state, &headers)?;
    Ok(Json(state.orchestrator.store().snapshot()?))
}

async fn list_tasks(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> ApiResult<impl IntoResponse> {
    validate_project_binding(&state, &headers)?;
    Ok(Json(TasksResponse {
        tasks: state.orchestrator.store().list_tasks()?,
    }))
}

async fn create_task(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(request): Json<CreateTaskRequest>,
) -> ApiResult<impl IntoResponse> {
    validate_mutation_request(&state, &headers)?;
    let task = Task::new(
        request.title,
        request.worker,
        request.priority,
        request.contract,
    )?;
    state.orchestrator.add_task(&task)?;
    Ok((StatusCode::CREATED, Json(task)))
}

async fn mark_ready(
    State(state): State<ApiState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> ApiResult<impl IntoResponse> {
    validate_mutation_request(&state, &headers)?;
    Ok(Json(state.orchestrator.mark_ready(&id)?))
}

async fn latest_verification(
    State(state): State<ApiState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> ApiResult<impl IntoResponse> {
    validate_project_binding(&state, &headers)?;
    if state.orchestrator.store().task(&id).is_err() {
        return Err(ApiError(AgentSwarmError::TaskNotFound(id)));
    }
    Ok(Json(state.orchestrator.store().latest_verification(&id)?))
}

async fn run_once(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> ApiResult<Json<RunSummary>> {
    validate_mutation_request(&state, &headers)?;
    Ok(Json(state.orchestrator.run_once().await?))
}

async fn events(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Query(query): Query<EventQuery>,
) -> ApiResult<impl IntoResponse> {
    validate_project_binding(&state, &headers)?;
    let limit = query.limit.clamp(1, 1_000);
    Ok(Json(EventsResponse {
        events: state
            .orchestrator
            .store()
            .events_after(query.after, limit)?,
    }))
}

fn configured_tool_exists(sandbox: &ProjectSandbox, command: &str) -> bool {
    let path = Path::new(command);
    let resolved = if path.is_absolute() {
        sandbox
            .relative(path)
            .and_then(|path| sandbox.resolve(path))
    } else {
        sandbox.resolve(path)
    };
    resolved.is_ok_and(|path| path.is_file())
}

fn validate_mutation_request(state: &ApiState, headers: &HeaderMap) -> Result<()> {
    if headers.contains_key("origin") {
        return Err(AgentSwarmError::Configuration(
            "browser-origin mutation requests are not accepted".into(),
        ));
    }
    validate_project_binding(state, headers)
}

fn validate_project_binding(state: &ApiState, headers: &HeaderMap) -> Result<()> {
    let supplied = headers
        .get("x-agentswarm-project-root")
        .and_then(|value| value.to_str().ok())
        .ok_or_else(|| {
            AgentSwarmError::Configuration(
                "X-AgentSwarm-Project-Root SHA-256 binding is required for project API requests"
                    .into(),
            )
        })?;
    let expected = state.orchestrator.store().sandbox().root();
    if supplied != project_binding_value(expected) {
        return Err(AgentSwarmError::Configuration(
            "request project binding does not match the bound project".into(),
        ));
    }
    Ok(())
}

fn project_binding_value(root: &Path) -> String {
    let digest = Sha256::digest(root.to_string_lossy().as_bytes());
    format!("sha256:{digest:x}")
}

type ApiResult<T> = std::result::Result<T, ApiError>;

struct ApiError(AgentSwarmError);

impl<E> From<E> for ApiError
where
    AgentSwarmError: From<E>,
{
    fn from(error: E) -> Self {
        Self(error.into())
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = match self.0 {
            AgentSwarmError::TaskNotFound(_) => StatusCode::NOT_FOUND,
            AgentSwarmError::InvalidContract(_)
            | AgentSwarmError::InvalidTransition { .. }
            | AgentSwarmError::Configuration(_)
            | AgentSwarmError::SandboxEscape(_)
            | AgentSwarmError::AbsoluteContractPath(_) => StatusCode::BAD_REQUEST,
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        };
        let body = serde_json::json!({
            "error": {
                "message": self.0.to_string()
            }
        });
        (status, Json(body)).into_response()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use axum::{
        body::Body,
        http::{Request, StatusCode},
    };
    use http_body_util::BodyExt;
    use tempfile::TempDir;
    use tower::ServiceExt;

    use crate::{AppConfig, MemoryStore, brain::DeterministicBrain, provider::MockWorkerAdapter};

    use super::*;

    fn test_app(project: &TempDir) -> Router {
        let store = Arc::new(MemoryStore::open(project.path()).unwrap());
        let mut config = AppConfig::default();
        config.project.strict_sandbox = false;
        let orchestrator = Arc::new(Orchestrator::with_components(
            store,
            config,
            Arc::new(DeterministicBrain),
            Arc::new(MockWorkerAdapter::default()),
        ));
        router(orchestrator)
    }

    #[tokio::test]
    async fn health_and_state_match_the_bound_project() {
        let project = TempDir::new().unwrap();
        let app = test_app(&project);
        let response = app
            .clone()
            .oneshot(Request::get("/health").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let health: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(health["status"], "ok");
        assert_eq!(
            health["project_root"],
            project
                .path()
                .canonicalize()
                .unwrap()
                .to_string_lossy()
                .as_ref()
        );

        let response = app
            .oneshot(
                Request::get("/api/state")
                    .header(
                        "x-agentswarm-project-root",
                        project_binding_value(&project.path().canonicalize().unwrap()),
                    )
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn creates_task_and_returns_null_until_verification_exists() {
        let project = TempDir::new().unwrap();
        let app = test_app(&project);
        let request = serde_json::json!({
            "title": "API task",
            "worker": "testing",
            "priority": 3,
            "contract": {
                "goal": "exercise the API",
                "allowed_files": ["tests"],
                "forbidden_files": [],
                "time_budget_seconds": 60,
                "token_budget": 100,
                "expected_output": "a test",
                "validation_rules": []
            }
        });
        let response = app
            .clone()
            .oneshot(
                Request::post("/api/tasks")
                    .header("content-type", "application/json")
                    .header(
                        "x-agentswarm-project-root",
                        project_binding_value(&project.path().canonicalize().unwrap()),
                    )
                    .body(Body::from(request.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let task: Task = serde_json::from_slice(&bytes).unwrap();

        let response = app
            .oneshot(
                Request::get(format!("/api/tasks/{}/verification", task.id))
                    .header(
                        "x-agentswarm-project-root",
                        project_binding_value(&project.path().canonicalize().unwrap()),
                    )
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(bytes.as_ref(), b"null");
    }

    #[test]
    fn tool_availability_never_probes_outside_the_project() {
        let project = TempDir::new().unwrap();
        let sandbox = ProjectSandbox::new(project.path()).unwrap();
        let local_tool = project.path().join("tool");
        std::fs::write(&local_tool, "binary").unwrap();

        assert!(configured_tool_exists(&sandbox, "tool"));
        assert!(!configured_tool_exists(&sandbox, "/usr/bin/git"));
    }

    #[test]
    fn project_binding_is_ascii_and_matches_the_swift_fixture() {
        assert_eq!(
            project_binding_value(Path::new("/tmp/AgentSwarm-工程")),
            "sha256:0382f1134b21a69542ae578f8264a9a324e33f3f3f892ee87735f6a60b1ba9b3"
        );
    }

    #[tokio::test]
    async fn mutations_require_an_exact_project_binding_and_reject_origins() {
        let project = TempDir::new().unwrap();
        let app = test_app(&project);

        let missing = app
            .clone()
            .oneshot(Request::post("/api/run-once").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(missing.status(), StatusCode::BAD_REQUEST);

        let browser = app
            .oneshot(
                Request::post("/api/run-once")
                    .header("origin", "https://example.invalid")
                    .header(
                        "x-agentswarm-project-root",
                        project_binding_value(&project.path().canonicalize().unwrap()),
                    )
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(browser.status(), StatusCode::BAD_REQUEST);
    }
}
