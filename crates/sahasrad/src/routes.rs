//! Axum HTTP router and `/v1/*` control-plane handlers for `sahasrad`.

use std::collections::BTreeSet;
use std::future;

use axum::Router;
use axum::body::{Body, Bytes, to_bytes};
use axum::extract::rejection::{BytesRejection, QueryRejection};
use axum::extract::{Extension, Path, Query, Request, State};
use axum::http::header::{AUTHORIZATION, CACHE_CONTROL};
use axum::http::{HeaderMap, HeaderValue, Method, Uri};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use sahasra_core::browser_dialogs::{
    BrowserDialogResolution, BrowserDialogStatus, ResolveBrowserDialog,
};
use sahasra_core::network_detail::NetworkDetailQuery;
use sahasra_core::{
    ActRequest, ActResponse, AuditRecord, CallerSource, CloudNodeSpec, ConsoleLogResponse,
    ConsoleQuery, CreateHandRequest, EnclaveConfig, FleetPlacementDecision, FleetSnapshot, HandId,
    HandSummary, HealthResponse, LicenseStatusResponse, NetworkLogResponse, NetworkQuery,
    PdfExportRequest, PdfExportResponse, RbacPermission, SahasraError, ScreenshotRequest,
    ScreenshotResponse, SnapshotRequest, SnapshotResponse, SwarmRunRequest, TakeoverRequest,
};
use sahasra_core::{ExecuteRequest, ExecuteResponse, ExecutionProgress};
use sahasra_runtime::{
    ApiResponseResult, DesktopActionResult, EngineMatrixReport, McpToolCallResult,
};

use crate::backend::{
    AuditQuery, HandListFilter, NavigateRequest, NavigateResponse, ResumeRequest, ResumeResponse,
    SwarmRunStatusResponse, TakeoverResponse, scope_request_auth,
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
    RbacStatusResponse, RegisterFleetNodeRequest, RequestAuthContext, RevokeTokenResponse,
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
use crate::uds::TcpTransportMarker;
use crate::v02_controls::{
    HumanInputRequest, HumanInputResponse, RamGovernorEnforceRequest, RamGovernorEnforceResponse,
    RamGovernorStatus,
};

mod tabs;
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
        .route("/v1/rbac/tokens/{id}", delete(revoke_rbac_token))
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
        .merge(browser_hand_routes())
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
        .route("/v1/daemon/shutdown", post(shutdown_daemon))
        .fallback(fallback_handler)
        .layer(middleware::from_fn_with_state(
            state.clone(),
            rbac_auth_middleware,
        ))
        .with_state(state)
}

fn browser_hand_routes() -> Router<AppState> {
    crate::downloads_routes::router()
        .route("/v1/hands/{id}", get(get_hand).delete(delete_hand))
        .route("/v1/hands/{id}/navigate", post(navigate_hand))
        .route("/v1/hands/{id}/tabs", get(tabs::list).post(tabs::change))
        .route("/v1/hands/{id}/snapshot", post(snapshot_hand))
        .route(
            "/v1/hands/{id}/dialog",
            get(hand_browser_dialog).post(resolve_hand_browser_dialog),
        )
        .route("/v1/hands/{id}/console", get(hand_console_logs))
        .route("/v1/hands/{id}/network", get(hand_network_logs))
        .route("/v1/hands/{id}/network/detail", get(hand_network_detail))
        .route("/v1/hands/{id}/screenshot", post(hand_capture_screenshot))
        .route("/v1/hands/{id}/pdf", post(hand_capture_pdf))
        .route("/v1/hands/{id}/act", post(act_hand))
        .route("/v1/hands/{id}/batch", post(act_hand))
        .route("/v1/hands/{id}/execute", post(execute_hand))
        .route(
            "/v1/hands/{id}/operations/{operation}",
            get(operation_progress),
        )
        .route("/v1/hands/{id}/takeover", post(takeover_hand))
        .route("/v1/hands/{id}/resume", post(resume_hand))
        .route("/v1/hands/{id}/hibernate", post(hibernate_hand))
        .route("/v1/hands/{id}/migrate", post(migrate_hand))
        .route("/v1/hands/{id}/stream", get(hand_screencast_ws_handler))
        .route("/v1/hands/{id}/input", post(send_human_input_hand))
        .route("/v1/hands/{id}/record/start", post(start_hand_recording))
        .route("/v1/hands/{id}/record/status", get(hand_recording_status))
        .route("/v1/hands/{id}/record/stop", post(stop_hand_recording))
}

const MAX_AUTH_BODY_INSPECT_BYTES: usize = 4 * 1024 * 1024;
const CALLER_SOURCE_HEADER: &str = "x-sahasra-caller";

async fn rbac_auth_middleware(State(state): State<AppState>, req: Request, next: Next) -> Response {
    // Apply the same resolution rule to RBAC lookup and execution. This header
    // may only narrow the set of possible targets, never grant permissions.
    let exact = req.headers().contains_key("x-sahasra-exact-hand");
    crate::backend::EXACT_HAND_ONLY
        .scope(exact, authorize_and_run(state, req, next))
        .await
}

async fn authorize_and_run(state: AppState, mut req: Request, next: Next) -> Response {
    let method = req.method().clone();
    let path = req.uri().path().to_owned();

    // Public liveness probe bypasses RBAC enforcement.
    if method == Method::GET && path == "/v1/health" {
        return next.run(req).await;
    }

    let credential = match extract_request_credential(&req, &path) {
        Ok(cred) => cred,
        Err(err) => return err.into_response(),
    };
    let caller_source = derive_caller_source(&req, credential.is_some());

    let permission = required_permission_for_route(&method, &path, req.uri().query());
    let target_enclaves =
        match resolve_target_enclaves(&state, &method, &path, &mut req, credential.is_some()).await
        {
            Ok(enclaves) => enclaves,
            Err(err) => return err.into_response(),
        };

    let req_auth = match state.backend().rbac_authorize_request_with_context(
        credential.as_deref(),
        permission,
        &target_enclaves,
        caller_source,
    ) {
        Ok(ctx) => ctx,
        Err(err) => return ApiError(err).into_response(),
    };

    req.extensions_mut().insert(req_auth.clone());
    scope_request_auth(req_auth, next.run(req)).await
}

fn derive_caller_source(req: &Request, has_credential: bool) -> CallerSource {
    if let Some(raw_header) = req.headers().get(CALLER_SOURCE_HEADER)
        && let Ok(raw_value) = raw_header.to_str()
    {
        match raw_value.trim().to_ascii_lowercase().as_str() {
            "mcp" | "mcp_agent" | "mcp-agent" => return CallerSource::McpAgent,
            "external" | "external_api" | "external-api" | "api" | "agent" => {
                return CallerSource::ExternalApi;
            }
            _ => {}
        }
    }

    if has_credential || req.extensions().get::<TcpTransportMarker>().is_some() {
        CallerSource::ExternalApi
    } else {
        CallerSource::HumanLocal
    }
}

fn extract_request_credential(req: &Request, path: &str) -> Result<Option<String>, ApiError> {
    if let Some(raw) = req.headers().get(AUTHORIZATION) {
        let value = raw.to_str().map_err(|_| {
            ApiError(SahasraError::PolicyDenied(
                "invalid non-ASCII Authorization header".to_owned(),
            ))
        })?;
        return Ok(Some(value.to_owned()));
    }

    if is_websocket_route(path)
        && let Some(query) = req.uri().query()
        && let Some(token) = query_param_value(query, "token")
    {
        return Ok(Some(token));
    }

    Ok(None)
}

fn is_websocket_route(path: &str) -> bool {
    path == "/v1/events"
        || path
            .strip_prefix("/v1/hands/")
            .and_then(|rest| rest.strip_suffix("/stream"))
            .is_some_and(|hand_id| !hand_id.is_empty() && !hand_id.contains('/'))
}

fn required_permission_for_route(
    method: &Method,
    path: &str,
    query: Option<&str>,
) -> RbacPermission {
    if *method == Method::GET {
        if is_hand_log_clear_route(path, query) {
            return RbacPermission::ManageHands;
        }
        if path == "/v1/enclaves" || path.starts_with("/v1/enclaves/") {
            return RbacPermission::ReadEnclaves;
        }
        if path == "/v1/audit" {
            return RbacPermission::ReadAudit;
        }
        if path == "/v1/audit/export" {
            return RbacPermission::ExportAudit;
        }
        if path == "/v1/fleet" || path.starts_with("/v1/fleet/") {
            return RbacPermission::ReadFleet;
        }
        if path == "/v1/license" || path == "/v1/rbac/status" {
            return RbacPermission::ReadLicense;
        }
        return RbacPermission::ReadHands;
    }

    if path == "/v1/rbac/tokens" || path.starts_with("/v1/rbac/tokens/") {
        return RbacPermission::ManageTokens;
    }
    if path.starts_with("/v1/license/") || path == "/v1/license" {
        return RbacPermission::ManageLicense;
    }
    if path == "/v1/fleet"
        || path.starts_with("/v1/fleet/")
        || path == "/v1/shutdown"
        || path == "/v1/daemon/shutdown"
        || path.starts_with("/v1/system/")
    {
        return RbacPermission::ManageFleet;
    }
    if path.starts_with("/v1/enclaves/") {
        return RbacPermission::ManageEnclaves;
    }
    if path.starts_with("/v1/multicursor") {
        return RbacPermission::MultiCursorSync;
    }
    if path.starts_with("/v1/dags/runs/") && path.ends_with("/approve") {
        return RbacPermission::ApproveDag;
    }
    if path.starts_with("/v1/dags/") || path == "/v1/dags" {
        return RbacPermission::RunDag;
    }
    if is_hand_read_route(path) {
        return RbacPermission::ReadHands;
    }
    if is_hand_takeover_route(path) {
        return RbacPermission::TakeoverHand;
    }
    if path.starts_with("/v1/hands")
        || path.starts_with("/v1/scripts")
        || path.starts_with("/v1/schedules")
        || path.starts_with("/v1/swarm")
        || path == "/v1/governor/enforce"
    {
        return RbacPermission::ManageHands;
    }

    RbacPermission::ManageFleet
}

fn is_hand_log_clear_route(path: &str, query: Option<&str>) -> bool {
    let Some(rest) = path.strip_prefix("/v1/hands/") else {
        return false;
    };
    let Some((hand_id, action)) = rest.split_once('/') else {
        return false;
    };
    if hand_id.is_empty() || !matches!(action, "console" | "network") {
        return false;
    }
    let Some(raw_query) = query else {
        return false;
    };
    query_param_values(raw_query, "clear")
        .into_iter()
        .any(|val| {
            let trimmed = val.trim();
            trimmed.eq_ignore_ascii_case("true") || trimmed == "1"
        })
}

fn is_hand_read_route(path: &str) -> bool {
    if is_static_hand_subroute(path) {
        return false;
    }
    let Some(rest) = path.strip_prefix("/v1/hands/") else {
        return false;
    };
    let Some((hand_id, action)) = rest.split_once('/') else {
        return false;
    };
    !hand_id.is_empty() && matches!(action, "screenshot" | "snapshot" | "pdf")
}

fn is_hand_takeover_route(path: &str) -> bool {
    if is_static_hand_subroute(path) {
        return false;
    }
    let Some(rest) = path.strip_prefix("/v1/hands/") else {
        return false;
    };
    let Some((hand_id, action)) = rest.split_once('/') else {
        return false;
    };
    !hand_id.is_empty() && matches!(action, "takeover" | "resume" | "input")
}

fn is_static_hand_subroute(path: &str) -> bool {
    matches!(
        path,
        "/v1/hands/api/invoke"
            | "/v1/hands/mcp/call"
            | "/v1/hands/desktop/action"
            | "/v1/hands/script/run"
    )
}

fn is_enclave_query_filter_route(method: &Method, path: &str) -> bool {
    *method == Method::GET && matches!(path, "/v1/hands" | "/v1/audit" | "/v1/audit/export")
}

async fn resolve_target_enclaves(
    state: &AppState,
    method: &Method,
    path: &str,
    req: &mut Request,
    has_credential: bool,
) -> Result<Vec<String>, ApiError> {
    let mut targets = BTreeSet::new();

    if let Some(rest) = path.strip_prefix("/v1/enclaves/")
        && let Some(name) = rest
            .split('/')
            .next()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        targets.insert(percent_decode_query_value(name));
        return Ok(targets.into_iter().collect());
    }

    // Only read `?enclave=` on list/audit endpoints whose handlers actually filter by it.
    if is_enclave_query_filter_route(method, path) {
        if let Some(query) = req.uri().query() {
            for enclave in query_param_values(query, "enclave") {
                let trimmed = enclave.trim();
                if !trimmed.is_empty() {
                    targets.insert(trimmed.to_owned());
                }
            }
        }
        return Ok(targets.into_iter().collect());
    }

    if !has_credential {
        return Ok(Vec::new());
    }

    if let Some(hand_id) = extract_hand_id_from_path(path) {
        if let Ok(summary) = state
            .backend()
            .get_hand(&HandId::new(percent_decode_query_value(hand_id)))
            .await
        {
            targets.insert(summary.enclave);
        }
        return Ok(targets.into_iter().collect());
    }

    if let Some(schedule_id) = extract_first_segment_after(path, "/v1/schedules/") {
        if let Ok(summary) = state
            .scheduler()
            .get_schedule(&percent_decode_query_value(schedule_id))
            .await
        {
            targets.insert(summary.enclave);
            if let Some(ref hid) = summary.hand_id
                && let Ok(hand) = state.backend().get_hand(hid).await
            {
                targets.insert(hand.enclave);
            }
        }
        return Ok(targets.into_iter().collect());
    }

    if let Some(run_id) = extract_first_segment_after(path, "/v1/dags/runs/") {
        if let Ok(summary) = state
            .backend()
            .get_dag_run(&percent_decode_query_value(run_id))
            .await
        {
            for enclave in summary.enclaves {
                targets.insert(enclave);
            }
        }
        return Ok(targets.into_iter().collect());
    }

    if let Some(swarm_id) = extract_first_segment_after(path, "/v1/swarms/")
        .or_else(|| extract_first_segment_after(path, "/v1/swarm/runs/"))
    {
        if let Ok(enclaves) = state
            .backend()
            .swarm_run_enclaves(&percent_decode_query_value(swarm_id))
            .await
        {
            for enclave in enclaves {
                targets.insert(enclave);
            }
        }
        return Ok(targets.into_iter().collect());
    }

    if let Some(group_id) = extract_first_segment_after(path, "/v1/multicursor/groups/") {
        if let Ok(enclaves) = state
            .backend()
            .multicursor_group_enclaves(&percent_decode_query_value(group_id))
            .await
        {
            for enclave in enclaves {
                targets.insert(enclave);
            }
        }
        return Ok(targets.into_iter().collect());
    }

    if *method == Method::POST && is_enclave_body_post_route(path) {
        return extract_enclaves_from_post_body(state, path, req).await;
    }

    Ok(Vec::new())
}

fn extract_first_segment_after<'a>(path: &'a str, prefix: &str) -> Option<&'a str> {
    let rest = path.strip_prefix(prefix)?;
    let seg = rest.split('/').next()?.trim();
    (!seg.is_empty()).then_some(seg)
}

fn extract_hand_id_from_path(path: &str) -> Option<&str> {
    if is_static_hand_subroute(path) {
        return None;
    }
    extract_first_segment_after(path, "/v1/hands/")
}

fn is_enclave_body_post_route(path: &str) -> bool {
    matches!(
        path,
        "/v1/hands"
            | "/v1/hands/api/invoke"
            | "/v1/hands/mcp/call"
            | "/v1/hands/desktop/action"
            | "/v1/hands/script/run"
            | "/v1/schedules"
            | "/v1/multicursor/groups"
            | "/v1/swarms"
            | "/v1/swarm/runs"
            | "/v1/dags/runs"
            | "/v1/fleet/plan"
    )
}

async fn extract_enclaves_from_post_body(
    state: &AppState,
    path: &str,
    req: &mut Request,
) -> Result<Vec<String>, ApiError> {
    let original = std::mem::replace(req, Request::new(Body::empty()));
    let (parts, body) = original.into_parts();
    let bytes = to_bytes(body, MAX_AUTH_BODY_INSPECT_BYTES)
        .await
        .map_err(|err| {
            ApiError(SahasraError::InvalidConfig(format!(
                "failed to read request body: {err}"
            )))
        })?;
    *req = Request::from_parts(parts, Body::from(bytes.clone()));

    let Ok(serde_json::Value::Object(map)) = serde_json::from_slice::<serde_json::Value>(&bytes)
    else {
        return Ok(Vec::new());
    };

    let mut targets = BTreeSet::new();
    let default_enclave = if matches!(path, "/v1/hands" | "/v1/schedules") {
        "default".to_owned()
    } else {
        state.backend().current_config().default_enclave
    };

    match path {
        "/v1/hands/script/run" => {
            let root = non_empty_str_field(&map, "enclave").unwrap_or(&default_enclave);
            targets.insert(root.to_owned());
            if let Some(source_id) = non_empty_str_field(&map, "source_hand_id")
                && let Ok(hand) = state.backend().get_hand(&HandId::new(source_id)).await
            {
                targets.insert(hand.enclave);
            }
        }
        "/v1/schedules" => {
            let root = non_empty_str_field(&map, "enclave").unwrap_or(&default_enclave);
            targets.insert(root.to_owned());
            if let Some(existing_id) = non_empty_str_field(&map, "existing_hand_id")
                && let Ok(hand) = state.backend().get_hand(&HandId::new(existing_id)).await
            {
                targets.insert(hand.enclave);
            }
        }
        "/v1/multicursor/groups" => {
            if let Some(leader_id) = non_empty_str_field(&map, "leader")
                && let Ok(hand) = state.backend().get_hand(&HandId::new(leader_id)).await
            {
                targets.insert(hand.enclave);
            }
            if let Some(followers) = map.get("followers").and_then(serde_json::Value::as_array) {
                for follower in followers {
                    if let Some(obj) = follower.as_object() {
                        if let Some(enclave) = non_empty_str_field(obj, "enclave") {
                            targets.insert(enclave.to_owned());
                        }
                        if let Some(hand_id) = non_empty_str_field(obj, "hand_id")
                            && let Ok(hand) = state.backend().get_hand(&HandId::new(hand_id)).await
                        {
                            targets.insert(hand.enclave);
                        }
                    }
                }
            }
            if targets.is_empty() {
                targets.insert(default_enclave);
            }
        }
        "/v1/dags/runs" => {
            let root = non_empty_str_field(&map, "enclave").unwrap_or(&default_enclave);
            targets.insert(root.to_owned());
            if let Some(nodes) = map.get("nodes").and_then(serde_json::Value::as_array) {
                for node in nodes {
                    if let Some(obj) = node.as_object()
                        && let Some(enclave) = non_empty_str_field(obj, "enclave")
                    {
                        targets.insert(enclave.to_owned());
                    }
                }
            }
        }
        "/v1/swarms" | "/v1/swarm/runs" => {
            let root = non_empty_str_field(&map, "enclave")
                .or_else(|| non_empty_str_field(&map, "default_enclave"))
                .unwrap_or(&default_enclave);
            targets.insert(root.to_owned());
            if let Some(tasks) = map.get("tasks").and_then(serde_json::Value::as_array) {
                for task in tasks {
                    if let Some(obj) = task.as_object()
                        && let Some(enclave) = non_empty_str_field(obj, "enclave")
                    {
                        targets.insert(enclave.to_owned());
                    }
                }
            }
        }
        _ => {
            let root = non_empty_str_field(&map, "enclave").unwrap_or(&default_enclave);
            targets.insert(root.to_owned());
        }
    }

    Ok(targets.into_iter().collect())
}

fn non_empty_str_field<'a>(
    map: &'a serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Option<&'a str> {
    map.get(key)
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn query_param_value(query: &str, expected_key: &str) -> Option<String> {
    query_param_values(query, expected_key).into_iter().next()
}

fn query_param_values(query: &str, expected_key: &str) -> Vec<String> {
    let mut values = Vec::new();
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (raw_key, raw_val) = match pair.split_once('=') {
            Some((k, v)) => (k, v),
            None => (pair, ""),
        };
        if percent_decode_query_value(raw_key) == expected_key {
            values.push(percent_decode_query_value(raw_val));
        }
    }
    values
}

fn percent_decode_query_value(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut idx = 0;
    while idx < bytes.len() {
        if bytes[idx] == b'%'
            && idx + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_nibble(bytes[idx + 1]), hex_nibble(bytes[idx + 2]))
        {
            out.push((hi << 4) | lo);
            idx += 3;
            continue;
        }
        out.push(bytes[idx]);
        idx += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

const fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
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
    let hand = state.backend().get_hand_with_usage(&hand_id).await?;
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

async fn hand_browser_dialog(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<BrowserDialogStatus> {
    ok_json(state.backend().browser_dialog(&HandId::new(id)).await?)
}

async fn resolve_hand_browser_dialog(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<BrowserDialogResolution> {
    let req: ResolveBrowserDialog = parse_json_body(&extract_body(body)?)?;
    ok_json(
        state
            .backend()
            .resolve_browser_dialog(&HandId::new(id), req)
            .await?,
    )
}

async fn hand_console_logs(
    State(state): State<AppState>,
    Path(id): Path<String>,
    query: Result<Query<ConsoleQuery>, QueryRejection>,
) -> ApiResult<ConsoleLogResponse> {
    let filter = extract_query(query)?;
    let hand_id = HandId::new(id);
    let response = state.backend().console_logs(&hand_id, filter).await?;
    ok_json(response)
}

async fn hand_network_logs(
    State(state): State<AppState>,
    Path(id): Path<String>,
    query: Result<Query<NetworkQuery>, QueryRejection>,
) -> ApiResult<NetworkLogResponse> {
    let filter = extract_query(query)?;
    let hand_id = HandId::new(id);
    let response = state.backend().network_logs(&hand_id, filter).await?;
    ok_json(response)
}

async fn hand_network_detail(
    State(state): State<AppState>,
    Path(id): Path<String>,
    uri: Uri,
) -> Result<Response, ApiError> {
    if uri.query().is_none_or(|query| query.len() > 512) {
        return Err(SahasraError::InvalidConfig(
            "network detail requires a query of at most 512 bytes".to_owned(),
        )
        .into());
    }
    let Query(query) = Query::<NetworkDetailQuery>::try_from_uri(&uri).map_err(|_| {
        SahasraError::InvalidConfig(
            "network detail requires request_id and an optional include_body boolean".to_owned(),
        )
    })?;
    let response = state
        .backend()
        .network_detail(&HandId::new(id), query)
        .await?;
    let mut response = ok_json(response)?.into_response();
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

async fn hand_capture_screenshot(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<ScreenshotResponse> {
    let bytes = extract_body(body)?;
    let req: ScreenshotRequest = parse_optional_json_body(&bytes)?;
    let hand_id = HandId::new(id);
    let response = state.backend().capture_screenshot(&hand_id, req).await?;
    ok_json(response)
}

async fn hand_capture_pdf(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<PdfExportResponse> {
    let bytes = extract_body(body)?;
    let req: PdfExportRequest = parse_optional_json_body(&bytes)?;
    let hand_id = HandId::new(id);
    let response = state.backend().capture_pdf(&hand_id, req).await?;
    ok_json(response)
}

// A malformed action can contain user-entered text. Serde diagnostics can
// quote the offending value, so return a location without the input itself.
fn parse_browser_actions<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, ApiError> {
    serde_json::from_slice(bytes).map_err(|error| {
        ApiError(SahasraError::InvalidConfig(format!(
            "invalid browser action JSON at line {}, column {}",
            error.line(),
            error.column()
        )))
    })
}

async fn act_hand(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<ActResponse> {
    let bytes = extract_body(body)?;
    let req: ActRequest = parse_browser_actions(&bytes)?;
    let hand_id = HandId::new(id);
    let response = state.backend().act(&hand_id, req).await?;
    ok_json(response)
}

async fn execute_hand(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<ExecuteResponse> {
    let req: ExecuteRequest = parse_browser_actions(&extract_body(body)?)?;
    let result = state.backend().execute(&HandId::new(id), req).await?;
    ok_json(result)
}

async fn operation_progress(
    State(state): State<AppState>,
    Path((id, operation)): Path<(String, String)>,
) -> ApiResult<ExecutionProgress> {
    ok_json(
        state
            .backend()
            .operation_progress(&HandId::new(id), operation)
            .await?,
    )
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
) -> ApiResult<SwarmRunStatusResponse> {
    let bytes = extract_body(body)?;
    let req: SwarmRunRequest = parse_json_body(&bytes)?;
    let status = state.backend().start_swarm_run_with_enclaves(req).await?;
    created_json(status)
}

async fn list_swarm_runs(
    State(state): State<AppState>,
    Extension(caller): Extension<RequestAuthContext>,
) -> ApiResult<Vec<SwarmRunStatusResponse>> {
    let runs = state
        .backend()
        .list_swarm_runs_with_enclaves()
        .await?
        .into_iter()
        .filter(|run| caller.allows_all_enclaves(&run.enclaves))
        .collect();
    ok_json(runs)
}

async fn get_swarm_run(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<SwarmRunStatusResponse> {
    let status = state.backend().get_swarm_run_with_enclaves(&id).await?;
    ok_json(status)
}

async fn list_dag_runs(
    State(state): State<AppState>,
    Extension(caller): Extension<RequestAuthContext>,
) -> ApiResult<Vec<DagRunSummary>> {
    let runs = state
        .backend()
        .list_dag_runs()
        .await?
        .into_iter()
        .filter(|run| caller.allows_all_enclaves(&run.enclaves))
        .collect();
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

async fn revoke_rbac_token(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<RevokeTokenResponse> {
    let revoked = state.backend().revoke_rbac_token(&id).await?;
    ok_json(revoked)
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
    Extension(caller): Extension<RequestAuthContext>,
) -> ApiResult<Vec<MultiCursorGroupInfo>> {
    let groups = state
        .backend()
        .list_multicursor_groups_with_enclaves()
        .await?
        .into_iter()
        .filter(|(_, enclaves)| caller.allows_all_enclaves(enclaves))
        .map(|(info, _)| info)
        .collect();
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

async fn list_schedules(
    State(state): State<AppState>,
    Extension(caller): Extension<RequestAuthContext>,
) -> ApiResult<Vec<ScheduleTaskSummary>> {
    let tasks = state
        .scheduler()
        .list_schedules()
        .await
        .into_iter()
        .filter(|task| caller.allows_enclave(&task.enclave))
        .collect();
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
    Extension(caller): Extension<RequestAuthContext>,
    Path(id): Path<String>,
) -> ApiResult<ScheduleTaskSummary> {
    let summary = state.scheduler().get_schedule(&id).await?;
    caller.require_enclave(&summary.enclave)?;
    ok_json(summary)
}

async fn trigger_schedule(
    State(state): State<AppState>,
    Extension(caller): Extension<RequestAuthContext>,
    Path(id): Path<String>,
) -> ApiResult<ScheduleTaskSummary> {
    let current = state.scheduler().get_schedule(&id).await?;
    caller.require_enclave(&current.enclave)?;
    let summary = state.scheduler().trigger_schedule(&id).await?;
    ok_json(summary)
}

async fn complete_schedule(
    State(state): State<AppState>,
    Extension(caller): Extension<RequestAuthContext>,
    Path(id): Path<String>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<ScheduleTaskSummary> {
    let current = state.scheduler().get_schedule(&id).await?;
    caller.require_enclave(&current.enclave)?;
    let bytes = extract_body(body)?;
    let req: CompleteScheduleRequest = parse_optional_json_body(&bytes)?;
    let summary = state.scheduler().complete_schedule(&id, req).await?;
    ok_json(summary)
}

async fn cancel_schedule(
    State(state): State<AppState>,
    Extension(caller): Extension<RequestAuthContext>,
    Path(id): Path<String>,
) -> ApiResult<CancelScheduleResponse> {
    let current = state.scheduler().get_schedule(&id).await?;
    caller.require_enclave(&current.enclave)?;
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
    if response.restart_scheduled {
        let shutdown_state = state.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
            shutdown_state.trigger_shutdown();
        });
    }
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

pub(crate) fn extract_body(body: Result<Bytes, BytesRejection>) -> Result<Bytes, ApiError> {
    body.map_err(|err| {
        ApiError(SahasraError::InvalidConfig(format!(
            "failed to read request body: {err}"
        )))
    })
}
