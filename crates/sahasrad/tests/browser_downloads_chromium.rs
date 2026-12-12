//! Hermetic controlled downloads through REST and real Chromium.

use std::convert::Infallible;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Path as RoutePath, State};
use axum::http::{Method, Request, StatusCode, header};
use axum::response::{Html, Response};
use axum::routing::get;
use base64::Engine as _;
use futures_util::{StreamExt as _, stream};
use http_body_util::BodyExt as _;
use sahasra_core::downloads::{
    BrowserDownload, BrowserDownloadContent, BrowserDownloadList, BrowserDownloadState,
    MAX_BROWSER_DOWNLOAD_BYTES,
};
use sahasra_core::tabs::HandTabs;
use sahasra_core::{ApiEnvelope, DaemonEvent, GlobalConfig, HandSummary, SnapshotResponse};
use sahasra_runtime::discover_chromium;
use sahasrad::{AppState, ControlPlaneBackend as _, LiveChromiumBackend, build_router};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::broadcast;
use tower::ServiceExt as _;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;
const PAYLOAD: &[u8] = b"isolated attachment\0\xff\r\n";
const PAGE: &str = r#"<title>Downloads</title>
    <a href="/file/exact">Exact bytes</a>
    <a href="/file/slow">Slow transfer</a>
    <a href="/file/oversize">Too large</a>"#;

fn attachment(
    State(hits): State<Arc<AtomicUsize>>,
    RoutePath(kind): RoutePath<String>,
) -> TestResult<Response> {
    hits.fetch_add(1, Ordering::SeqCst);
    let (length, body) = match kind.as_str() {
        "slow" => (512 * 1024, waiting_body()),
        "oversize" => (MAX_BROWSER_DOWNLOAD_BYTES + 1, waiting_body()),
        _ => (PAYLOAD.len() as u64, Body::from(PAYLOAD)),
    };
    Ok(Response::builder()
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(
            header::CONTENT_DISPOSITION,
            "attachment; filename=\"../../chosen-by-page.bin\"",
        )
        .header(header::CONTENT_LENGTH, length.to_string())
        .body(body)?)
}

fn waiting_body() -> Body {
    Body::from_stream(
        stream::iter([Ok::<_, Infallible>(Bytes::from_static(PAYLOAD))]).chain(stream::pending()),
    )
}

async fn request<T: DeserializeOwned>(
    app: &Router,
    method: Method,
    path: &str,
    payload: Value,
) -> TestResult<(StatusCode, ApiEnvelope<T>)> {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(path)
                .header(header::CONTENT_TYPE, "application/json")
                .body(if payload.is_null() {
                    Body::empty()
                } else {
                    Body::from(payload.to_string())
                })?,
        )
        .await?;
    let status = response.status();
    let body = response.into_body().collect().await?.to_bytes();
    Ok((status, serde_json::from_slice(&body)?))
}

async fn ok<T: DeserializeOwned>(
    app: &Router,
    method: Method,
    path: &str,
    payload: Value,
) -> TestResult<T> {
    let (status, response) = request(app, method, path, payload).await?;
    let response: ApiEnvelope<T> = response;
    response.data.ok_or_else(|| {
        std::io::Error::other(format!("{path} returned {status} ({:?})", response.error)).into()
    })
}

async fn click(app: &Router, hand: &HandSummary, name: &str) -> TestResult {
    let path = format!("/v1/hands/{}", hand.hand_id);
    let snapshot: SnapshotResponse =
        ok(app, Method::POST, &format!("{path}/snapshot"), json!({})).await?;
    let link = snapshot
        .nodes
        .iter()
        .find(|node| node.role == "link" && node.name == name)
        .ok_or_else(|| std::io::Error::other(format!("link {name} missing from {snapshot:?}")))?;
    let _: Value = ok(
        app,
        Method::POST,
        &format!("{path}/act"),
        json!({ "actions": [{ "kind": "click", "handle": link.handle }] }),
    )
    .await?;
    Ok(())
}

async fn next_state(
    events: &mut broadcast::Receiver<DaemonEvent>,
    hand: &HandSummary,
    id: &str,
    desired: BrowserDownloadState,
) -> TestResult<BrowserDownload> {
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if let DaemonEvent::HandDownloadChanged {
                hand_id, download, ..
            } = events.recv().await?
                && hand_id == hand.hand_id
                && download.download_id == id
            {
                if download.state == desired {
                    return TestResult::Ok(download);
                }
                if matches!(
                    download.state,
                    BrowserDownloadState::Completed | BrowserDownloadState::Canceled
                ) {
                    return Err(std::io::Error::other(format!(
                        "expected {desired:?}, got {download:?}"
                    ))
                    .into());
                }
            }
        }
    })
    .await?
}

async fn verify_tab_download(
    app: &Router,
    hand: &HandSummary,
    origin: &str,
    events: &mut broadcast::Receiver<DaemonEvent>,
    previous: &str,
) -> TestResult {
    let root = format!("/v1/hands/{}", hand.hand_id);
    let tabs = format!("{root}/tabs");
    let downloads = format!("{root}/downloads");
    let initial: HandTabs = ok(app, Method::GET, &tabs, Value::Null).await?;
    let opened: HandTabs = ok(
        app,
        Method::POST,
        &tabs,
        json!({ "action": "open", "url": origin }),
    )
    .await?;
    assert_ne!(initial.active_tab_id, opened.active_tab_id);
    let tab = opened.active_tab_id.ok_or("missing new tab")?;
    let armed: BrowserDownload = ok(
        app,
        Method::POST,
        &downloads,
        json!({ "action": "enable", "url": format!("{origin}/file/exact") }),
    )
    .await?;
    click(app, hand, "Exact bytes").await?;
    next_state(
        events,
        hand,
        &armed.download_id,
        BrowserDownloadState::Completed,
    )
    .await?;
    let closed: HandTabs = ok(
        app,
        Method::POST,
        &tabs,
        json!({ "action": "close", "tab_id": tab }),
    )
    .await?;
    assert_eq!(closed.active_tab_id, initial.active_tab_id);
    for id in [previous, armed.download_id.as_str()] {
        let data: BrowserDownloadContent = ok(
            app,
            Method::GET,
            &format!("{downloads}/{id}/content"),
            Value::Null,
        )
        .await?;
        assert_eq!(
            base64::engine::general_purpose::STANDARD.decode(data.data_b64)?,
            PAYLOAD
        );
    }
    Ok(())
}

fn staging_roots(path: &Path) -> usize {
    std::fs::read_dir(path)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| {
            if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                0
            } else if entry
                .file_name()
                .to_string_lossy()
                .starts_with("controlled-downloads-")
            {
                1
            } else {
                staging_roots(&entry.path())
            }
        })
        .sum()
}

#[cfg(unix)]
async fn assert_cli_save(
    app: &Router,
    home: &Path,
    hand: &HandSummary,
    artifact: &BrowserDownload,
) -> TestResult {
    let Some(cli) = std::env::var_os("SAHASRA_DOWNLOAD_TEST_CLI") else {
        return Ok(());
    };
    let socket = home.join("downloads.sock");
    let listener = sahasrad::uds::bind_unix_listener(&socket)?;
    let stop = tokio_util::sync::CancellationToken::new();
    let server = tokio::spawn(sahasrad::uds::serve_unix_listener(
        listener,
        socket.clone(),
        app.clone(),
        stop.clone(),
    ));
    let path = home.join("operator-output.bin");
    let invoke = || {
        let mut command = tokio::process::Command::new(&cli);
        command
            .env("SAHASRA_HOME", home)
            .env_remove("SAHASRA_TOKEN")
            .arg("--socket")
            .arg(&socket)
            .args(["--json", "hand", "downloads", hand.hand_id.as_str(), "save"])
            .arg(&artifact.download_id)
            .arg("--out")
            .arg(&path)
            .kill_on_drop(true);
        command
    };
    let first = tokio::time::timeout(Duration::from_secs(10), invoke().output()).await??;
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stdout)
    );
    assert_eq!(tokio::fs::read(&path).await?, PAYLOAD);
    let second = tokio::time::timeout(Duration::from_secs(10), invoke().output()).await??;
    assert!(
        !second.status.success(),
        "CLI save must reject an existing file"
    );
    assert_eq!(tokio::fs::read(&path).await?, PAYLOAD);
    stop.cancel();
    server.await??;
    Ok(())
}

#[tokio::test]
#[ignore = "requires the dedicated real-Chromium CI step"]
#[allow(clippy::too_many_lines)]
async fn browser_downloads_chromium() -> TestResult {
    let chromium = discover_chromium(None)?;
    let temp = tempfile::tempdir()?;
    let enclaves = temp.path().join("enclaves");
    let config = GlobalConfig {
        chromium_bin: Some(chromium.path.to_string_lossy().into_owned()),
        max_concurrent_hands: 3,
        max_ram_mb: 4096,
        ..GlobalConfig::default()
    };
    let backend = Arc::new(
        LiveChromiumBackend::new(config, "download-test").with_enclaves_dir(enclaves.clone()),
    );
    let app = build_router(AppState::with_runtime_dirs(
        backend.clone(),
        temp.path(),
        None,
        None,
    ));
    let mut events = backend.subscribe_events();
    let hits = Arc::new(AtomicUsize::new(0));
    let fixture = Router::new()
        .route("/", get(|| async { Html(PAGE) }))
        .route(
            "/file/{kind}",
            get(|state, path| async {
                attachment(state, path).unwrap_or_else(|_| Response::new(Body::empty()))
            }),
        )
        .with_state(hits.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}", listener.local_addr()?);
    let fixture_task = tokio::spawn(async { axum::serve(listener, fixture).await });
    let first: HandSummary = ok(
        &app,
        Method::POST,
        "/v1/hands",
        json!({ "name": "first", "url": origin }),
    )
    .await?;
    let second: HandSummary = ok(
        &app,
        Method::POST,
        "/v1/hands",
        json!({ "name": "second", "url": origin }),
    )
    .await?;
    assert!(first.pid.is_some());
    assert_eq!(
        first.pid, second.pid,
        "the two Hands must share one Chromium host"
    );
    let first_path = format!("/v1/hands/{}/downloads", first.hand_id);
    let second_path = format!("/v1/hands/{}/downloads", second.hand_id);
    click(&app, &first, "Exact bytes").await?;
    tokio::time::timeout(Duration::from_secs(10), async {
        while hits.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await?;
    let empty: BrowserDownloadList = ok(&app, Method::GET, &first_path, Value::Null).await?;
    assert!(empty.entries.is_empty());
    assert_eq!(staging_roots(&enclaves), 0);

    let (status, _) = request::<Value>(
        &app,
        Method::POST,
        &first_path,
        json!({ "action": "enable", "url": "https://example.invalid/file" }),
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = request::<Value>(
        &app,
        Method::POST,
        &first_path,
        json!({
            "action": "enable", "url": format!("{origin}/file/exact"), "path": "/untrusted",
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let exact = json!({ "action": "enable", "url": format!("{origin}/file/exact") });
    let first_armed: BrowserDownload = ok(&app, Method::POST, &first_path, exact.clone()).await?;
    let other_armed: BrowserDownload = ok(&app, Method::POST, &second_path, exact).await?;
    assert_eq!(first_armed.state, BrowserDownloadState::Armed);
    click(&app, &first, "Exact bytes").await?;
    let artifact = next_state(
        &mut events,
        &first,
        &first_armed.download_id,
        BrowserDownloadState::Completed,
    )
    .await?;
    assert_eq!(artifact.received_bytes, PAYLOAD.len() as u64);
    assert!(
        !artifact
            .suggested_name
            .as_deref()
            .unwrap_or_default()
            .contains('/')
    );
    let content_url = format!("{first_path}/{}/content", artifact.download_id);
    let content: BrowserDownloadContent = ok(&app, Method::GET, &content_url, Value::Null).await?;
    assert_eq!(
        base64::engine::general_purpose::STANDARD.decode(content.data_b64)?,
        PAYLOAD
    );
    #[cfg(unix)]
    assert_cli_save(&app, temp.path(), &first, &artifact).await?;
    let (status, _) = request::<Value>(
        &app,
        Method::GET,
        &format!("{second_path}/{}/content", artifact.download_id),
        Value::Null,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = request::<Value>(
        &app,
        Method::POST,
        &second_path,
        json!({ "action": "cancel", "download_id": artifact.download_id }),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let second_list: BrowserDownloadList = ok(&app, Method::GET, &second_path, Value::Null).await?;
    assert_eq!(second_list.entries, vec![other_armed]);

    verify_tab_download(&app, &first, &origin, &mut events, &artifact.download_id).await?;

    let slow: BrowserDownload = ok(
        &app,
        Method::POST,
        &first_path,
        json!({ "action": "enable", "url": format!("{origin}/file/slow") }),
    )
    .await?;
    click(&app, &first, "Slow transfer").await?;
    next_state(
        &mut events,
        &first,
        &slow.download_id,
        BrowserDownloadState::InProgress,
    )
    .await?;
    let stopped: BrowserDownload = ok(
        &app,
        Method::POST,
        &first_path,
        json!({ "action": "cancel", "download_id": slow.download_id }),
    )
    .await?;
    assert_eq!(stopped.state, BrowserDownloadState::Canceled);
    next_state(
        &mut events,
        &first,
        &slow.download_id,
        BrowserDownloadState::Canceled,
    )
    .await?;
    let (status, _) = request::<Value>(
        &app,
        Method::GET,
        &format!("{first_path}/{}/content", slow.download_id),
        Value::Null,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let too_big: BrowserDownload = ok(
        &app,
        Method::POST,
        &first_path,
        json!({ "action": "enable", "url": format!("{origin}/file/oversize") }),
    )
    .await?;
    click(&app, &first, "Too large").await?;
    let rejected = next_state(
        &mut events,
        &first,
        &too_big.download_id,
        BrowserDownloadState::Canceled,
    )
    .await?;
    assert_eq!(rejected.reason.as_deref(), Some("size_limit"));
    assert_eq!(rejected.received_bytes, 0);

    assert_eq!(staging_roots(&enclaves), 2);
    let _: HandSummary = ok(
        &app,
        Method::DELETE,
        &format!("/v1/hands/{}", first.hand_id),
        Value::Null,
    )
    .await?;
    assert_eq!(
        staging_roots(&enclaves),
        1,
        "close must clean up even with a live pooled host"
    );
    let (status, _) = request::<Value>(&app, Method::GET, &content_url, Value::Null).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let _: HandSummary = ok(
        &app,
        Method::DELETE,
        &format!("/v1/hands/{}", second.hand_id),
        Value::Null,
    )
    .await?;
    assert_eq!(staging_roots(&enclaves), 0);
    backend.shutdown().await;
    fixture_task.abort();
    Ok(())
}
