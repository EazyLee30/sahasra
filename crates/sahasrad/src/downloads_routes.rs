use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use sahasra_core::HandId;
use sahasra_core::downloads::{BrowserDownload, BrowserDownloadList};

use crate::error::{ApiError, ApiResult, ok_json, parse_json_body};
use crate::state::AppState;

pub(crate) fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/hands/{id}/downloads", get(list).post(control))
        .route("/v1/hands/{id}/downloads/{download_id}", get(status))
        .route(
            "/v1/hands/{id}/downloads/{download_id}/content",
            get(content),
        )
}

async fn list(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<BrowserDownloadList> {
    ok_json(state.backend().browser_downloads(&HandId::new(id)).await?)
}

async fn status(
    State(state): State<AppState>,
    Path((id, download_id)): Path<(String, String)>,
) -> ApiResult<BrowserDownload> {
    ok_json(
        state
            .backend()
            .browser_download_status(&HandId::new(id), download_id)
            .await?,
    )
}

async fn content(
    State(state): State<AppState>,
    Path((id, download_id)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    let data = state
        .backend()
        .browser_download_content(&HandId::new(id), download_id)
        .await?;
    let mut response = ok_json(data)?.into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    Ok(response)
}

async fn control(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Result<Bytes, axum::extract::rejection::BytesRejection>,
) -> ApiResult<BrowserDownload> {
    let body = crate::routes::extract_body(body)?;
    let command = parse_json_body(&body)?;
    ok_json(
        state
            .backend()
            .control_browser_download(&HandId::new(id), command)
            .await?,
    )
}
