//! Axum HTTP router and `/v1/*` control-plane handlers for `sahasrad`.

use std::future;

use axum::Router;
use axum::body::Bytes;
use axum::extract::rejection::{BytesRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::routing::{get, post};
use sahasra_core::{
    ActRequest, ActResponse, AuditRecord, CreateHandRequest, EnclaveConfig, HandId, HandSummary,
    HealthResponse, LicenseStatusResponse, SahasraError, SnapshotRequest, SnapshotResponse,
    SwarmRunRequest, SwarmRunStatus, TakeoverRequest,
};

use crate::backend::{
    AuditQuery, HandListFilter, NavigateRequest, NavigateResponse, ResumeRequest, ResumeResponse,
    TakeoverResponse,
};
use crate::error::{
    ApiError, ApiResult, created_json, ok_json, parse_json_body, parse_optional_json_body,
};
use crate::phase456::{
    CreateMultiCursorGroupRequest, DagApproveRequest, DagRunRequest, DagRunSummary,
    EnclaveProxyStatus, HibernateRequest, HibernateResponse, MigrateRequest, MigrationReport,
    MultiCursorBroadcastRequest, MultiCursorBroadcastSummary, MultiCursorGroupInfo,
    ShutdownRequest, ShutdownResponse, StartProxyRequest,
};
use crate::state::AppState;
use crate::v02_controls::{
    HumanInputRequest, HumanInputResponse, RamGovernorEnforceRequest, RamGovernorEnforceResponse,
    RamGovernorStatus,
};
use crate::ws::{events_ws_handler, hand_screencast_ws_handler};

/// Builds the complete `/v1/*` HTTP + WebSocket control-plane [`Router`].
pub fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/v1/health", get(health))
        .route("/v1/license", get(license_status))
        .route("/v1/enclaves", get(list_enclaves))
        .route("/v1/enclaves/{name}/proxy/start", post(start_enclave_proxy))
        .route("/v1/enclaves/{name}/proxy/stop", post(stop_enclave_proxy))
        .route(
            "/v1/enclaves/{name}/proxy/status",
            get(enclave_proxy_status),
        )
        .route("/v1/hands", get(list_hands).post(create_hand))
        .route("/v1/hands/{id}", get(get_hand).delete(delete_hand))
        .route("/v1/hands/{id}/navigate", post(navigate_hand))
        .route("/v1/hands/{id}/snapshot", post(snapshot_hand))
        .route("/v1/hands/{id}/act", post(act_hand))
        .route("/v1/hands/{id}/batch", post(act_hand))
        .route("/v1/hands/{id}/takeover", post(takeover_hand))
        .route("/v1/hands/{id}/resume", post(resume_hand))
        .route("/v1/hands/{id}/hibernate", post(hibernate_hand))
        .route("/v1/hands/{id}/migrate", post(migrate_hand))
        .route("/v1/hands/{id}/stream", get(hand_screencast_ws_handler))
        .route("/v1/hands/{id}/input", post(send_human_input_hand))
        .route("/v1/governor/status", get(governor_status))
        .route("/v1/governor/enforce", post(enforce_governor))
        .route("/v1/swarm/runs", get(list_swarm_runs).post(start_swarm_run))
        .route("/v1/swarm/runs/{id}", get(get_swarm_run))
        .route("/v1/swarms", get(list_swarm_runs).post(start_swarm_run))
        .route("/v1/swarms/{id}", get(get_swarm_run))
        .route("/v1/dags/runs", get(list_dag_runs).post(start_dag_run))
        .route("/v1/dags/runs/{id}", get(get_dag_run))
        .route("/v1/dags/runs/{id}/approve", post(approve_dag_node))
        .route(
            "/v1/multicursor/groups",
            get(list_multicursor_groups).post(create_multicursor_group),
        )
        .route(
            "/v1/multicursor/groups/{id}/broadcast",
            post(broadcast_multicursor),
        )
        .route("/v1/audit", get(list_audit_records))
        .route("/v1/events", get(events_ws_handler))
        .route("/v1/shutdown", post(shutdown_daemon))
        .fallback(fallback_handler)
        .with_state(state)
}

async fn health(State(state): State<AppState>) -> ApiResult<HealthResponse> {
    let response = state.backend().health().await?;
    ok_json(response)
}

async fn license_status(State(state): State<AppState>) -> ApiResult<LicenseStatusResponse> {
    let response = state.backend().license_status().await?;
    ok_json(response)
}

async fn list_enclaves(State(state): State<AppState>) -> ApiResult<Vec<EnclaveConfig>> {
    let enclaves = state.backend().list_enclaves().await?;
    ok_json(enclaves)
}

async fn list_hands(
    State(state): State<AppState>,
    query: Result<Query<HandListFilter>, QueryRejection>,
) -> ApiResult<Vec<HandSummary>> {
    let filter = extract_query(query)?;
    let hands = state.backend().list_hands(filter).await?;
    ok_json(hands)
}

async fn create_hand(
    State(state): State<AppState>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<HandSummary> {
    let bytes = extract_body(body)?;
    let req: CreateHandRequest = parse_json_body(&bytes)?;
    let hand = state.backend().create_hand(req).await?;
    created_json(hand)
}

async fn get_hand(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult<HandSummary> {
    let hand_id = HandId::new(id);
    let hand = state.backend().get_hand(&hand_id).await?;
    ok_json(hand)
}

async fn delete_hand(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<HandSummary> {
    let hand_id = HandId::new(id);
    let hand = state.backend().delete_hand(&hand_id).await?;
    ok_json(hand)
}

async fn navigate_hand(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<NavigateResponse> {
    let bytes = extract_body(body)?;
    let req: NavigateRequest = parse_json_body(&bytes)?;
    let hand_id = HandId::new(id);
    let response = state.backend().navigate(&hand_id, req).await?;
    ok_json(response)
}

async fn snapshot_hand(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<SnapshotResponse> {
    let bytes = extract_body(body)?;
    let req: SnapshotRequest = parse_optional_json_body(&bytes)?;
    let hand_id = HandId::new(id);
    let response = state.backend().snapshot(&hand_id, req).await?;
    ok_json(response)
}

async fn act_hand(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<ActResponse> {
    let bytes = extract_body(body)?;
    let req: ActRequest = parse_json_body(&bytes)?;
    let hand_id = HandId::new(id);
    let response = state.backend().act(&hand_id, req).await?;
    ok_json(response)
}

async fn takeover_hand(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<TakeoverResponse> {
    let bytes = extract_body(body)?;
    let req: TakeoverRequest = parse_optional_json_body(&bytes)?;
    let hand_id = HandId::new(id);
    let response = state.backend().takeover(&hand_id, req).await?;
    ok_json(response)
}

async fn resume_hand(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<ResumeResponse> {
    let bytes = extract_body(body)?;
    let req: ResumeRequest = parse_optional_json_body(&bytes)?;
    let hand_id = HandId::new(id);
    let response = state.backend().resume(&hand_id, req).await?;
    ok_json(response)
}

async fn hibernate_hand(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<HibernateResponse> {
    let bytes = extract_body(body)?;
    let req: HibernateRequest = parse_optional_json_body(&bytes)?;
    let hand_id = HandId::new(id);
    let response = state.backend().hibernate_hand(&hand_id, req).await?;
    ok_json(response)
}

async fn migrate_hand(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<MigrationReport> {
    let bytes = extract_body(body)?;
    let req: MigrateRequest = parse_json_body(&bytes)?;
    let hand_id = HandId::new(id);
    let report = state.backend().migrate_hand(&hand_id, req).await?;
    ok_json(report)
}

async fn send_human_input_hand(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<HumanInputResponse> {
    let bytes = extract_body(body)?;
    let req: HumanInputRequest = parse_json_body(&bytes)?;
    let response = state
        .backend()
        .send_human_input(HandId::new(id), req)
        .await?;
    ok_json(response)
}

async fn governor_status(State(state): State<AppState>) -> ApiResult<RamGovernorStatus> {
    let status = state.backend().governor_status().await?;
    ok_json(status)
}

async fn enforce_governor(
    State(state): State<AppState>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<RamGovernorEnforceResponse> {
    let bytes = extract_body(body)?;
    let req: RamGovernorEnforceRequest = parse_optional_json_body(&bytes)?;
    let response = state.backend().enforce_governor(req).await?;
    ok_json(response)
}

async fn start_swarm_run(
    State(state): State<AppState>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<SwarmRunStatus> {
    let bytes = extract_body(body)?;
    let req: SwarmRunRequest = parse_json_body(&bytes)?;
    let status = state.backend().start_swarm_run(req).await?;
    created_json(status)
}

async fn list_swarm_runs(State(state): State<AppState>) -> ApiResult<Vec<SwarmRunStatus>> {
    let runs = state.backend().list_swarm_runs().await?;
    ok_json(runs)
}

async fn get_swarm_run(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<SwarmRunStatus> {
    let status = state.backend().get_swarm_run(&id).await?;
    ok_json(status)
}

async fn list_dag_runs(State(state): State<AppState>) -> ApiResult<Vec<DagRunSummary>> {
    let runs = state.backend().list_dag_runs().await?;
    ok_json(runs)
}

async fn start_dag_run(
    State(state): State<AppState>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<DagRunSummary> {
    let bytes = extract_body(body)?;
    let req: DagRunRequest = parse_json_body(&bytes)?;
    let summary = state.backend().start_dag_run(req).await?;
    created_json(summary)
}

async fn get_dag_run(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<DagRunSummary> {
    let summary = state.backend().get_dag_run(&id).await?;
    ok_json(summary)
}

async fn approve_dag_node(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<DagRunSummary> {
    let bytes = extract_body(body)?;
    let req: DagApproveRequest = parse_json_body(&bytes)?;
    let summary = state.backend().approve_dag_node(&id, req).await?;
    ok_json(summary)
}

async fn list_multicursor_groups(
    State(state): State<AppState>,
) -> ApiResult<Vec<MultiCursorGroupInfo>> {
    let groups = state.backend().list_multicursor_groups().await?;
    ok_json(groups)
}

async fn create_multicursor_group(
    State(state): State<AppState>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<MultiCursorGroupInfo> {
    let bytes = extract_body(body)?;
    let req: CreateMultiCursorGroupRequest = parse_json_body(&bytes)?;
    let group = state.backend().create_multicursor_group(req).await?;
    created_json(group)
}

async fn broadcast_multicursor(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<MultiCursorBroadcastSummary> {
    let bytes = extract_body(body)?;
    let req: MultiCursorBroadcastRequest = parse_json_body(&bytes)?;
    let summary = state.backend().broadcast_multicursor(&id, req).await?;
    ok_json(summary)
}

async fn start_enclave_proxy(
    State(state): State<AppState>,
    Path(name): Path<String>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<EnclaveProxyStatus> {
    let bytes = extract_body(body)?;
    let req: StartProxyRequest = parse_optional_json_body(&bytes)?;
    let status = state.backend().start_enclave_proxy(&name, req).await?;
    ok_json(status)
}

async fn stop_enclave_proxy(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> ApiResult<EnclaveProxyStatus> {
    let status = state.backend().stop_enclave_proxy(&name).await?;
    ok_json(status)
}

async fn enclave_proxy_status(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> ApiResult<EnclaveProxyStatus> {
    let status = state.backend().enclave_proxy_status(&name).await?;
    ok_json(status)
}

async fn list_audit_records(
    State(state): State<AppState>,
    query: Result<Query<AuditQuery>, QueryRejection>,
) -> ApiResult<Vec<AuditRecord>> {
    let filter = extract_query(query)?;
    let records = state.backend().list_audit_records(filter).await?;
    ok_json(records)
}

async fn shutdown_daemon(
    State(state): State<AppState>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<ShutdownResponse> {
    let bytes = extract_body(body)?;
    let req: ShutdownRequest = parse_optional_json_body(&bytes)?;
    let response = state.backend().request_shutdown(req).await?;
    state.trigger_shutdown();
    ok_json(response)
}

fn fallback_handler() -> future::Ready<ApiError> {
    tracing::debug!("control-plane route not found");
    future::ready(ApiError(SahasraError::HandNotFound(
        "route not found".to_owned(),
    )))
}

fn extract_query<T>(query: Result<Query<T>, QueryRejection>) -> Result<T, ApiError> {
    query.map(|Query(inner)| inner).map_err(|err| {
        ApiError(SahasraError::InvalidConfig(format!(
            "invalid query parameters: {err}"
        )))
    })
}

fn extract_body(body: Result<Bytes, BytesRejection>) -> Result<Bytes, ApiError> {
    body.map_err(|err| {
        ApiError(SahasraError::InvalidConfig(format!(
            "failed to read request body: {err}"
        )))
    })
}
