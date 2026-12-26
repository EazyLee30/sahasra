use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::{Path, State};
use sahasra_core::HandId;
use sahasra_core::tabs::{HandTabs, TabRequest};

use super::{ApiResult, AppState, extract_body, ok_json, parse_json_body};

pub(super) async fn list(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<HandTabs> {
    ok_json(state.backend().hand_tabs(&HandId::new(id), None).await?)
}

pub(super) async fn change(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<HandTabs> {
    let request: TabRequest = parse_json_body(&extract_body(body)?)?;
    ok_json(
        state
            .backend()
            .hand_tabs(&HandId::new(id), Some(request))
            .await?,
    )
}
