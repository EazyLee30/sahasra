//! Axum HTTP router and `/v1/*` control-plane handlers for `sahasrad`.

use std::future;

use axum::Router;
use axum::body::Bytes;
use axum::extract::rejection::{BytesRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::http::header::AUTHORIZATION;
use axum::routing::{delete, get, post};
use sahasra_core::{
    ActRequest, ActResponse, AuditRecord, CloudNodeSpec, CreateHandRequest, EnclaveConfig,
    FleetPlacementDecision, FleetSnapshot, HandId, HandSummary, HealthResponse,
    LicenseStatusResponse, SahasraError, SnapshotRequest, SnapshotResponse, SwarmRunRequest,
    SwarmRunStatus, TakeoverRequest,
};
use sahasra_runtime::{
    ApiResponseResult, DesktopActionResult, EngineMatrixReport, McpToolCallResult,
};

use crate::backend::{
    AuditQuery, HandListFilter, NavigateRequest, NavigateResponse, ResumeRequest, ResumeResponse,
    TakeoverResponse,
};
use crate::error::{
    ApiError, ApiResult, created_json, ok_json, parse_json_body, parse_optional_json_body,
};
use crate::ota::{
    ConfigReloadRequest, ConfigReloadResponse, OtaApplyRequest, OtaApplyResponse, OtaAutoPolicy,
    OtaCheckRequest, OtaCheckResponse, OtaRollbackResponse, OtaStageRequest, OtaStageResponse,
    OtaStatusResponse,
};
use crate::phase7_control::{
    ApiHandInvokeRequest, AuditExportQuery, AuditExportResponse, DeleteFleetNodeResponse,
    DesktopHandActionRequest, EnclaveIsolationReport, FleetPlanRequest, LicenseKeyRequest,
    LicenseVerifyResponse, McpHandCallRequest, MintTokenRequest, MintTokenResponse,
    RbacStatusResponse, RegisterFleetNodeRequest,
};
use crate::phase456::{
    CreateMultiCursorGroupRequest, DagApproveRequest, DagResumeRequest, DagRunRequest,
    DagRunSummary, EnclaveProxyStatus, HibernateRequest, HibernateResponse, MigrateRequest,
    MigrationReport, MultiCursorBroadcastRequest, MultiCursorBroadcastSummary,
    MultiCursorGroupInfo, ShutdownRequest, ShutdownResponse, StartProxyRequest,
};
use crate::recorder::{
    ScriptRecordingStatus, StartScriptRecordingRequest, StopScriptRecordingRequest,
    StopScriptRecordingResponse, stop_recording_and_synthesize,
};
use crate::scheduler::{
    CancelScheduleResponse, CompleteScheduleRequest, CreateScheduleRequest, ScheduleTaskSummary,
};
use crate::scripts::{
    DeleteScriptResponse, ScriptRecord, ScriptRunRequest, ScriptRunResult, ScriptSummary,
    UpsertScriptRequest,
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
        .route("/v1/engines", get(engine_matrix))
        .route("/v1/license", get(license_status))
        .route("/v1/license/activate", post(activate_license))
        .route("/v1/license/verify", post(verify_license))
        .route("/v1/rbac/status", get(rbac_status))
        .route("/v1/rbac/tokens", post(mint_rbac_token))
        .route(
            "/v1/fleet/nodes",
            get(list_fleet_nodes).post(register_fleet_node),
        )
        .route("/v1/fleet/nodes/{id}", delete(delete_fleet_node))
        .route("/v1/fleet/plan", post(plan_fleet_placement))
        .route("/v1/enclaves", get(list_enclaves))
        .route("/v1/enclaves/{name}/isolation", get(enclave_isolation))
        .route("/v1/enclaves/{name}/proxy/start", post(start_enclave_proxy))
        .route("/v1/enclaves/{name}/proxy/stop", post(stop_enclave_proxy))
        .route(
            "/v1/enclaves/{name}/proxy/status",
            get(enclave_proxy_status),
        )
        .route("/v1/hands", get(list_hands).post(create_hand))
        .route("/v1/hands/api/invoke", post(invoke_api_hand))
        .route("/v1/hands/mcp/call", post(call_mcp_hand))
        .route("/v1/hands/desktop/action", post(execute_desktop_action))
        .route("/v1/hands/script/run", post(run_script_hand))
        .route("/v1/scripts", get(list_scripts).post(upsert_script))
        .route("/v1/scripts/{name}", get(get_script).delete(delete_script))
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
        .route("/v1/hands/{id}/record/start", post(start_hand_recording))
        .route("/v1/hands/{id}/record/status", get(hand_recording_status))
        .route("/v1/hands/{id}/record/stop", post(stop_hand_recording))
        .route("/v1/governor/status", get(governor_status))
        .route("/v1/governor/enforce", post(enforce_governor))
        .route("/v1/swarm/runs", get(list_swarm_runs).post(start_swarm_run))
        .route("/v1/swarm/runs/{id}", get(get_swarm_run))
        .route("/v1/swarms", get(list_swarm_runs).post(start_swarm_run))
        .route("/v1/swarms/{id}", get(get_swarm_run))
        .route("/v1/dags/runs", get(list_dag_runs).post(start_dag_run))
        .route("/v1/dags/runs/{id}", get(get_dag_run))
        .route("/v1/dags/runs/{id}/approve", post(approve_dag_node))
        .route("/v1/dags/runs/{id}/resume", post(resume_dag_run))
        .route("/v1/schedules", get(list_schedules).post(create_schedule))
        .route(
            "/v1/schedules/{id}",
            get(get_schedule).delete(cancel_schedule),
        )
        .route("/v1/schedules/{id}/trigger", post(trigger_schedule))
        .route("/v1/schedules/{id}/complete", post(complete_schedule))
        .route(
            "/v1/multicursor/groups",
            get(list_multicursor_groups).post(create_multicursor_group),
        )
        .route(
            "/v1/multicursor/groups/{id}/broadcast",
            post(broadcast_multicursor),
        )
        .route("/v1/audit", get(list_audit_records))
        .route("/v1/audit/export", get(export_audit))
        .route("/v1/events", get(events_ws_handler))
        .route("/v1/system/update/status", get(ota_status))
        .route(
            "/v1/system/update/policy",
            get(ota_get_policy).post(ota_update_policy),
        )
        .route("/v1/system/update/check", post(ota_check))
        .route("/v1/system/update/stage", post(ota_stage))
        .route("/v1/system/update/apply", post(ota_apply))
        .route("/v1/system/update/rollback", post(ota_rollback))
        .route("/v1/system/reload", post(reload_system_config))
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

async fn start_hand_recording(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<ScriptRecordingStatus> {
    let bytes = extract_body(body)?;
    let req: StartScriptRecordingRequest = parse_optional_json_body(&bytes)?;
    let hand_id = HandId::new(id);
    let status = state.backend().start_hand_recording(&hand_id, req).await?;
    ok_json(status)
}

async fn hand_recording_status(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<ScriptRecordingStatus> {
    let hand_id = HandId::new(id);
    let status = state.backend().hand_recording_status(&hand_id).await?;
    ok_json(status)
}

async fn stop_hand_recording(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<StopScriptRecordingResponse> {
    let bytes = extract_body(body)?;
    let req: StopScriptRecordingRequest = parse_optional_json_body(&bytes)?;
    let hand_id = HandId::new(id);
    let response =
        stop_recording_and_synthesize(state.backend(), state.scripts(), &hand_id, req).await?;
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

async fn resume_dag_run(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<DagRunSummary> {
    let bytes = extract_body(body)?;
    let req: DagResumeRequest = parse_optional_json_body(&bytes)?;
    let summary = state.backend().resume_dag_run(&id, req).await?;
    ok_json(summary)
}

async fn engine_matrix(State(state): State<AppState>) -> ApiResult<EngineMatrixReport> {
    let report = state.backend().engine_matrix().await?;
    ok_json(report)
}

async fn enclave_isolation(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> ApiResult<EnclaveIsolationReport> {
    let report = state.backend().enclave_isolation(&name).await?;
    ok_json(report)
}

async fn export_audit(
    State(state): State<AppState>,
    query: Result<Query<AuditExportQuery>, QueryRejection>,
) -> ApiResult<AuditExportResponse> {
    let filter = extract_query(query)?;
    let exported = state.backend().export_audit(filter).await?;
    ok_json(exported)
}

async fn invoke_api_hand(
    State(state): State<AppState>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<ApiResponseResult> {
    let bytes = extract_body(body)?;
    let req: ApiHandInvokeRequest = parse_json_body(&bytes)?;
    let response = state.backend().invoke_api_hand(req).await?;
    ok_json(response)
}

async fn call_mcp_hand(
    State(state): State<AppState>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<McpToolCallResult> {
    let bytes = extract_body(body)?;
    let req: McpHandCallRequest = parse_json_body(&bytes)?;
    let response = state.backend().call_mcp_hand(req).await?;
    ok_json(response)
}

async fn execute_desktop_action(
    State(state): State<AppState>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<DesktopActionResult> {
    let bytes = extract_body(body)?;
    let req: DesktopHandActionRequest = parse_json_body(&bytes)?;
    let response = state.backend().execute_desktop_action(req).await?;
    ok_json(response)
}

async fn activate_license(
    State(state): State<AppState>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<LicenseStatusResponse> {
    let bytes = extract_body(body)?;
    let req: LicenseKeyRequest = parse_json_body(&bytes)?;
    let status = state.backend().activate_license(req).await?;
    ok_json(status)
}

async fn verify_license(
    State(state): State<AppState>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<LicenseVerifyResponse> {
    let bytes = extract_body(body)?;
    let req: LicenseKeyRequest = parse_json_body(&bytes)?;
    let report = state.backend().verify_license(req).await?;
    ok_json(report)
}

async fn rbac_status(
    State(state): State<AppState>,
    mut headers: HeaderMap,
) -> ApiResult<RbacStatusResponse> {
    let auth_header = match headers.remove(AUTHORIZATION) {
        Some(raw) => {
            let value = raw.to_str().map_err(|_| {
                ApiError(SahasraError::PolicyDenied(
                    "invalid non-ASCII Authorization header".to_owned(),
                ))
            })?;
            Some(value.to_owned())
        }
        None => None,
    };
    let status = state.backend().rbac_status(auth_header).await?;
    ok_json(status)
}

async fn mint_rbac_token(
    State(state): State<AppState>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<MintTokenResponse> {
    let bytes = extract_body(body)?;
    let req: MintTokenRequest = parse_json_body(&bytes)?;
    let minted = state.backend().mint_rbac_token(req).await?;
    created_json(minted)
}

async fn list_fleet_nodes(State(state): State<AppState>) -> ApiResult<FleetSnapshot> {
    let snapshot = state.backend().list_fleet_nodes().await?;
    ok_json(snapshot)
}

async fn register_fleet_node(
    State(state): State<AppState>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<CloudNodeSpec> {
    let bytes = extract_body(body)?;
    let req: RegisterFleetNodeRequest = parse_json_body(&bytes)?;
    let node = state.backend().register_fleet_node(req).await?;
    created_json(node)
}

async fn delete_fleet_node(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<DeleteFleetNodeResponse> {
    let response = state.backend().delete_fleet_node(&id).await?;
    ok_json(response)
}

async fn plan_fleet_placement(
    State(state): State<AppState>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<FleetPlacementDecision> {
    let bytes = extract_body(body)?;
    let req: FleetPlanRequest = parse_json_body(&bytes)?;
    let decision = state.backend().plan_fleet_placement(req).await?;
    ok_json(decision)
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

async fn list_schedules(State(state): State<AppState>) -> ApiResult<Vec<ScheduleTaskSummary>> {
    let tasks = state.scheduler().list_schedules().await;
    ok_json(tasks)
}

async fn create_schedule(
    State(state): State<AppState>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<ScheduleTaskSummary> {
    let bytes = extract_body(body)?;
    let req: CreateScheduleRequest = parse_json_body(&bytes)?;
    let created = state.scheduler().create_schedule(req).await?;
    created_json(created)
}

async fn get_schedule(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<ScheduleTaskSummary> {
    let summary = state.scheduler().get_schedule(&id).await?;
    ok_json(summary)
}

async fn trigger_schedule(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<ScheduleTaskSummary> {
    let summary = state.scheduler().trigger_schedule(&id).await?;
    ok_json(summary)
}

async fn complete_schedule(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<ScheduleTaskSummary> {
    let bytes = extract_body(body)?;
    let req: CompleteScheduleRequest = parse_optional_json_body(&bytes)?;
    let summary = state.scheduler().complete_schedule(&id, req).await?;
    ok_json(summary)
}

async fn cancel_schedule(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<CancelScheduleResponse> {
    let resp = state.scheduler().cancel_schedule(&id).await?;
    ok_json(resp)
}

async fn ota_status(State(state): State<AppState>) -> ApiResult<OtaStatusResponse> {
    let status = state.ota().status().await?;
    ok_json(status)
}

async fn ota_get_policy(State(state): State<AppState>) -> ApiResult<OtaAutoPolicy> {
    let policy = state.ota().policy().await;
    ok_json(policy)
}

async fn ota_update_policy(
    State(state): State<AppState>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<OtaAutoPolicy> {
    let bytes = extract_body(body)?;
    let req: OtaAutoPolicy = parse_json_body(&bytes)?;
    let updated = state.ota().update_policy(req).await?;
    ok_json(updated)
}

async fn list_scripts(State(state): State<AppState>) -> ApiResult<Vec<ScriptSummary>> {
    let scripts = state.scripts().list_scripts().await;
    ok_json(scripts)
}

async fn get_script(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> ApiResult<ScriptRecord> {
    let record = state.scripts().get_script(&name).await?;
    ok_json(record)
}

async fn upsert_script(
    State(state): State<AppState>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<ScriptRecord> {
    let bytes = extract_body(body)?;
    let req: UpsertScriptRequest = parse_json_body(&bytes)?;
    let saved = state.scripts().upsert_script(req).await?;
    created_json(saved)
}

async fn delete_script(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> ApiResult<DeleteScriptResponse> {
    let deleted = state.scripts().delete_script(&name).await?;
    ok_json(deleted)
}

async fn run_script_hand(
    State(state): State<AppState>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<ScriptRunResult> {
    let bytes = extract_body(body)?;
    let req: ScriptRunRequest = parse_json_body(&bytes)?;
    let result = state.scripts().run_script(req).await?;
    ok_json(result)
}

async fn ota_check(
    State(state): State<AppState>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<OtaCheckResponse> {
    let bytes = extract_body(body)?;
    let req: OtaCheckRequest = parse_optional_json_body(&bytes)?;
    let response = state.ota().check(req).await?;
    ok_json(response)
}

async fn ota_stage(
    State(state): State<AppState>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<OtaStageResponse> {
    let bytes = extract_body(body)?;
    let req: OtaStageRequest = parse_optional_json_body(&bytes)?;
    let response = state.ota().stage(req).await?;
    ok_json(response)
}

async fn ota_apply(
    State(state): State<AppState>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<OtaApplyResponse> {
    let bytes = extract_body(body)?;
    let req: OtaApplyRequest = parse_optional_json_body(&bytes)?;
    let response = state.ota().apply(req).await?;
    ok_json(response)
}

async fn ota_rollback(State(state): State<AppState>) -> ApiResult<OtaRollbackResponse> {
    let response = state.ota().rollback().await?;
    ok_json(response)
}

async fn reload_system_config(
    State(state): State<AppState>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<ConfigReloadResponse> {
    let bytes = extract_body(body)?;
    let req: ConfigReloadRequest = parse_optional_json_body(&bytes)?;
    let response = state.ota().reload_config(req).await?;
    ok_json(response)
}

async fn shutdown_daemon(
    State(state): State<AppState>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<ShutdownResponse> {
    let bytes = extract_body(body)?;
    let req: ShutdownRequest = parse_optional_json_body(&bytes)?;
    state.scheduler().cancel_all().await;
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
