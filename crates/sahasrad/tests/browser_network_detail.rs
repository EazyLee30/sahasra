//! Live localhost fixture for the daemon network-detail route.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use axum::routing::get;
use sahasra_core::network_detail::{NetworkBody, NetworkBodyUnavailable, NetworkDetailResponse};
use sahasra_core::{
    ApiEnvelope, CreateHandRequest, EnclaveConfig, EngineMode, ErrorCode, GlobalConfig, HandId,
    InteractionMode, NetworkLogResponse,
};
use sahasra_runtime::discover_chromium;
use sahasrad::integrations::NetPolicyGuard;
use sahasrad::{AppState, ControlPlaneBackend, LiveChromiumBackend, build_router};
use serde::de::DeserializeOwned;
use tokio::net::TcpListener;
use tower::ServiceExt as _;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PAGE: &str = r"<script>
fetch('/payload?token=query-secret', {
    headers: { 'Accept': 'application/json', 'Authorization': 'Bearer request-secret' }
}).then(r => r.text());
fetch('/empty');
</script>";

#[tokio::test]
async fn current_hand_detail_is_sanitized_bounded_and_policy_checked() -> TestResult {
    let chrome = match discover_chromium(None) {
        Ok(chrome) => chrome,
        Err(err) if std::env::var("SAHASRA_E2E_CHROME_REQUIRED").as_deref() == Ok("1") => {
            return Err(err.into());
        }
        Err(_) => {
            eprintln!("SKIP browser_network_detail: Chrome/Chromium unavailable");
            return Ok(());
        }
    };
    let dir = tempfile::tempdir()?;
    let guard = Arc::new(NetPolicyGuard::new());
    let config = GlobalConfig {
        chromium_bin: Some(chrome.path.to_string_lossy().into_owned()),
        ..GlobalConfig::default()
    };
    let backend = Arc::new(
        LiveChromiumBackend::new(config, dir.path().join("daemon.sock").display().to_string())
            .with_enclaves_dir(dir.path().join("enclaves"))
            .with_net_guard(Arc::clone(&guard)),
    );
    let (fixture_url, fixture_server) = fixture().await?;
    let result = exercise(&backend, &guard, dir.path(), &fixture_url).await;
    backend.shutdown().await;
    fixture_server.abort();
    result
}

async fn fixture() -> TestResult<(String, tokio::task::JoinHandle<std::io::Result<()>>)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let fixture = Router::new()
        .route(
            "/",
            get(|| async {
                (
                    [(header::SET_COOKIE, "session=request-cookie-secret; Path=/")],
                    axum::response::Html(PAGE),
                )
            }),
        )
        .route(
            "/payload",
            get(|| async {
                (
                    [
                        (header::CONTENT_TYPE, "application/json; charset=utf-8"),
                        (header::SET_COOKIE, "session=response-cookie-secret; Path=/"),
                        (header::WWW_AUTHENTICATE, "Bearer response-auth-secret"),
                    ],
                    format!(r#"{{"fixture":"ok","padding":"{}"}}"#, "🦀".repeat(3_000)),
                )
            }),
        )
        .route("/empty", get(|| async { StatusCode::NO_CONTENT }));
    let server = tokio::spawn(async move { axum::serve(listener, fixture).await });
    Ok((url, server))
}

async fn exercise(
    backend: &Arc<LiveChromiumBackend>,
    guard: &NetPolicyGuard,
    root: &Path,
    url: &str,
) -> TestResult {
    let router = build_router(AppState::with_runtime_dirs(
        backend.clone(),
        root,
        None,
        Some(root.join("enclaves")),
    ));
    let hand = create_hand(backend, "network-fixture", Some(url.to_owned())).await?;
    let other = create_hand(backend, "network-fixture-other", None).await?;
    let (payload_id, empty_id) = wait_for_fixture_requests(&router, &hand).await?;
    let detail = format!("/v1/hands/{hand}/network/detail?request_id={payload_id}");
    let with_body = format!("{detail}&include_body=true");

    assert_payload(&router, &hand, url, &detail, &with_body).await?;

    let empty = format!("/v1/hands/{hand}/network/detail?request_id={empty_id}&include_body=true");
    let (status, empty): (_, ApiEnvelope<NetworkDetailResponse>) =
        get_json(&router, &empty).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(matches!(
        empty.data.ok_or("missing empty response")?.body,
        NetworkBody::Unavailable { .. }
    ));

    let foreign =
        format!("/v1/hands/{other}/network/detail?request_id={payload_id}&include_body=true");
    assert_error(
        &router,
        &foreign,
        StatusCode::NOT_FOUND,
        ErrorCode::NetworkRequestNotFound,
    )
    .await?;
    assert_error(
        &router,
        &format!("{detail}&clear=true"),
        StatusCode::BAD_REQUEST,
        ErrorCode::InvalidConfig,
    )
    .await?;

    let mut enclave = EnclaveConfig::default_for("default");
    enclave.network.deny_domains = vec!["127.0.0.1".to_owned()];
    guard.register_enclave(enclave).await?;
    assert_error(
        &router,
        &with_body,
        StatusCode::FORBIDDEN,
        ErrorCode::NetworkBlocked,
    )
    .await?;

    let clear = format!("/v1/hands/{hand}/network?clear=true");
    let (status, _): (_, ApiEnvelope<NetworkLogResponse>) = get_json(&router, &clear).await?;
    assert_eq!(status, StatusCode::OK);
    assert_error(
        &router,
        &detail,
        StatusCode::NOT_FOUND,
        ErrorCode::NetworkRequestNotFound,
    )
    .await
}

async fn assert_payload(
    router: &Router,
    hand: &HandId,
    url: &str,
    detail: &str,
    with_body: &str,
) -> TestResult {
    let (status, metadata): (_, ApiEnvelope<NetworkDetailResponse>) =
        get_json(router, detail).await?;
    assert_eq!(status, StatusCode::OK);
    let metadata = metadata.data.ok_or("missing metadata")?;
    assert_eq!(&metadata.hand_id, hand);
    assert_eq!(metadata.entry.url, format!("{url}/payload"));
    assert_eq!(metadata.entry.status, Some(200));
    assert_eq!(
        metadata.request_headers.get("accept").map(String::as_str),
        Some("application/json")
    );
    assert_eq!(
        metadata
            .response_headers
            .get("content-type")
            .map(String::as_str),
        Some("application/json; charset=utf-8")
    );
    assert_eq!(metadata.body, NetworkBody::NotRequested);
    assert!(!serde_json::to_string(&metadata)?.contains("secret"));

    let response = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let (status, envelope): (_, ApiEnvelope<NetworkDetailResponse>) =
                get_json(router, with_body).await?;
            assert_eq!(status, StatusCode::OK, "{:?}", envelope.error);
            let body = envelope.data.ok_or("missing detail")?.body;
            if body
                != (NetworkBody::Unavailable {
                    reason: NetworkBodyUnavailable::CaptureIncomplete,
                })
            {
                break Ok::<_, Box<dyn std::error::Error>>(body);
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await??;
    let NetworkBody::Text { text, truncated } = response else {
        return Err(format!("expected a JSON body, got {response:?}").into());
    };
    assert!(truncated);
    assert!(text.starts_with(r#"{"fixture":"ok","padding":"#));
    assert!((8189..=8192).contains(&text.len()));

    Ok(())
}

async fn create_hand(
    backend: &LiveChromiumBackend,
    name: &str,
    url: Option<String>,
) -> TestResult<HandId> {
    let hand = backend
        .create_hand(CreateHandRequest {
            name: name.to_owned(),
            enclave: "default".to_owned(),
            url,
            engine_mode: EngineMode::Full,
            engine: None,
            interaction_mode: InteractionMode::Headless,
        })
        .await?;
    Ok(hand.hand_id)
}

async fn wait_for_fixture_requests(router: &Router, hand: &HandId) -> TestResult<(String, String)> {
    let list = format!("/v1/hands/{hand}/network");
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let (status, envelope): (_, ApiEnvelope<NetworkLogResponse>) =
                get_json(router, &list).await?;
            assert_eq!(status, StatusCode::OK, "{:?}", envelope.error);
            let entries = envelope.data.ok_or("missing list")?.entries;
            let payload = entries
                .iter()
                .find(|e| e.status == Some(200) && e.url.contains("/payload?"));
            let empty = entries
                .iter()
                .find(|e| e.status == Some(204) && e.url.ends_with("/empty"));
            if let (Some(payload), Some(empty)) = (payload, empty) {
                break Ok((payload.request_id.clone(), empty.request_id.clone()));
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await?
}

async fn get_json<T: DeserializeOwned>(
    router: &Router,
    uri: &str,
) -> TestResult<(StatusCode, ApiEnvelope<T>)> {
    let response = router
        .clone()
        .oneshot(Request::get(uri).body(Body::empty())?)
        .await?;
    let status = response.status();
    let body = to_bytes(response.into_body(), 128 * 1024).await?;
    Ok((status, serde_json::from_slice(&body)?))
}

async fn assert_error(
    router: &Router,
    uri: &str,
    expected_status: StatusCode,
    code: ErrorCode,
) -> TestResult {
    let (status, envelope): (_, ApiEnvelope<NetworkDetailResponse>) = get_json(router, uri).await?;
    assert_eq!(status, expected_status);
    assert!(envelope.data.is_none());
    assert_eq!(envelope.error.ok_or("missing API error")?.code, code);
    Ok(())
}
