//! Exercises the dialog control-plane route with a disposable real Chromium profile.

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::response::Html;
use axum::routing::get;
use http_body_util::BodyExt as _;
use sahasra_core::browser_dialogs::{BrowserDialogStatus, PendingBrowserDialog};
use sahasra_core::{EnclaveConfig, EnclavePolicyMode, GlobalConfig, HandSummary, SnapshotResponse};
use sahasra_runtime::discover_chromium;
use sahasrad::{AppState, LiveChromiumBackend, NetPolicyGuard, build_router};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::time::timeout;
use tower::ServiceExt as _;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const FIXTURE: &str = r#"<!doctype html>
<title>Dialog fixture</title>
<button onclick="alert('Clicked'); window.clickFinished = true">Open alert</button>
"#;

async fn request(
    router: &Router,
    method: Method,
    path: &str,
    body: Option<Value>,
    caller: Option<&str>,
) -> TestResult<(StatusCode, Value)> {
    let mut builder = Request::builder().method(method).uri(path);
    if body.is_some() {
        builder = builder.header("content-type", "application/json");
    }
    if let Some(source) = caller {
        builder = builder.header("x-sahasra-caller", source);
    }
    let body = body.map_or_else(Body::empty, |body| Body::from(body.to_string()));
    let response = timeout(
        Duration::from_secs(20),
        router.clone().oneshot(builder.body(body)?),
    )
    .await??;
    let status = response.status();
    let envelope = serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
    Ok((status, envelope))
}

async fn read_dialog(router: &Router, path: &str) -> TestResult<Option<PendingBrowserDialog>> {
    let (status, envelope) = request(router, Method::GET, path, None, None).await?;
    assert_eq!(status, StatusCode::OK, "{envelope}");
    let status: BrowserDialogStatus = serde_json::from_value(envelope["data"].clone())?;
    Ok(status.pending)
}

async fn create_hand(
    router: &Router,
    name: &str,
    engine_mode: &str,
    url: Option<&str>,
) -> TestResult<HandSummary> {
    let body = json!({ "name": name, "engine_mode": engine_mode, "url": url });
    let (status, envelope) = request(router, Method::POST, "/v1/hands", Some(body), None).await?;
    assert_eq!(status, StatusCode::CREATED, "{envelope}");
    Ok(serde_json::from_value(envelope["data"].clone())?)
}

async fn eval(router: &Router, path: &str, expression: &str) -> TestResult<(StatusCode, Value)> {
    request(
        router,
        Method::POST,
        path,
        Some(json!({"actions": [{"kind": "eval", "expression": expression}]})),
        None,
    )
    .await
}

async fn run_dialog_cases(router: Router, url: String) -> TestResult {
    let hand = create_hand(&router, "dialog-fixture", "full", Some(&url)).await?;
    let path = format!("/v1/hands/{}", hand.hand_id);
    let dialog_path = format!("{path}/dialog");
    let act_path = format!("{path}/act");
    assert!(read_dialog(&router, &dialog_path).await?.is_none());
    let other = create_hand(&router, "dialog-other", "full", None).await?;
    let alert_id = check_click_dialog(&router, &path, &url, &other).await?;
    check_eval_dialog(&router, &act_path, &dialog_path, &alert_id).await?;
    check_beforeunload(&router, &path, &url).await?;

    let eco = create_hand(&router, "dialog-unsupported", "eco", None).await?;
    let eco_path = format!("/v1/hands/{}/dialog", eco.hand_id);
    let (status, envelope) = request(&router, Method::GET, &eco_path, None, None).await?;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{envelope}");
    assert!(
        envelope["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("Chromium"))
    );
    let (status, _) = request(
        &router,
        Method::POST,
        &eco_path,
        Some(json!({"dialog_id":alert_id,"action":"dismiss"})),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    Ok(())
}

async fn check_click_dialog(
    router: &Router,
    path: &str,
    url: &str,
    other: &HandSummary,
) -> TestResult<Value> {
    let dialog_path = format!("{path}/dialog");
    let act_path = format!("{path}/act");

    let (status, envelope) = request(
        router,
        Method::POST,
        &format!("{path}/snapshot"),
        None,
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{envelope}");
    let snap: SnapshotResponse = serde_json::from_value(envelope["data"].clone())?;
    let button = snap
        .nodes
        .iter()
        .find(|node| node.name == "Open alert")
        .ok_or_else(|| std::io::Error::other("missing alert button"))?;
    let click = json!({"actions":[{"kind":"click","handle":button.handle}]});
    // Both the interrupted client and the next eval must return well before the normal CDP timeout.
    let (status, envelope) = timeout(
        Duration::from_secs(5),
        request(router, Method::POST, &act_path, Some(click), None),
    )
    .await??;
    assert!(
        status == StatusCode::OK
            || envelope["error"]["message"]
                .as_str()
                .is_some_and(|message| message.contains("JavaScript dialog")),
        "{envelope}"
    );
    timeout(Duration::from_secs(5), async {
        while read_dialog(router, &dialog_path).await?.is_none() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        Ok::<(), Box<dyn std::error::Error + Send + Sync>>(())
    })
    .await??;
    let (status, envelope) =
        timeout(Duration::from_secs(5), eval(router, &act_path, "1")).await??;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{envelope}");

    let (status, envelope) = request(router, Method::GET, &dialog_path, None, None).await?;
    assert_eq!(status, StatusCode::OK);
    let alert = &envelope["data"]["pending"];
    assert_eq!(alert["kind"], "alert");
    assert_eq!(alert["message"], "Clicked");
    assert_eq!(alert["url"], url);
    let alert_id = alert["id"].clone();
    let decision = json!({"dialog_id": alert_id, "action":"accept"});
    let other_dialog = format!("/v1/hands/{}/dialog", other.hand_id);
    assert!(read_dialog(router, &other_dialog).await?.is_none());
    let (status, _) = request(
        router,
        Method::POST,
        &other_dialog,
        Some(decision.clone()),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    check_takeover_dialog(router, path, &dialog_path, &decision).await?;
    let (status, envelope) =
        request(router, Method::POST, &dialog_path, Some(decision), None).await?;
    assert_eq!(status, StatusCode::OK, "{envelope}");
    assert!(read_dialog(router, &dialog_path).await?.is_none());
    let (_, envelope) = eval(router, &act_path, "window.clickFinished").await?;
    assert_eq!(envelope["data"]["eval_results"], json!([true]));
    Ok(alert_id)
}

async fn check_takeover_dialog(
    router: &Router,
    path: &str,
    dialog_path: &str,
    decision: &Value,
) -> TestResult {
    let (status, envelope) = request(
        router,
        Method::POST,
        &format!("{path}/takeover"),
        None,
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{envelope}");
    assert!(read_dialog(router, dialog_path).await?.is_some());
    let (status, envelope) = request(
        router,
        Method::POST,
        dialog_path,
        Some(decision.clone()),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{envelope}");
    let (status, envelope) = request(
        router,
        Method::POST,
        &format!("{path}/resume"),
        Some(json!({"snapshot":false})),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{envelope}");
    Ok(())
}

async fn check_beforeunload(router: &Router, path: &str, url: &str) -> TestResult {
    // The real click earlier gave this document the sticky activation Chromium
    // requires before allowing a beforeunload dialog.
    let (status, _) = eval(router, &format!("{path}/act"), "window.onbeforeunload = event => { event.preventDefault(); event.returnValue = true; }; true").await?;
    assert_eq!(status, StatusCode::OK);
    let (status, envelope) = timeout(
        Duration::from_secs(5),
        request(
            router,
            Method::POST,
            &format!("{path}/navigate"),
            Some(json!({ "url": format!("{url}next") })),
            None,
        ),
    )
    .await??;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{envelope}");
    let dialog_path = format!("{path}/dialog");
    let pending = read_dialog(router, &dialog_path)
        .await?
        .ok_or_else(|| std::io::Error::other("missing beforeunload dialog"))?;
    assert_eq!(
        pending.kind,
        sahasra_core::browser_dialogs::BrowserDialogKind::BeforeUnload
    );
    let (status, envelope) = request(
        router,
        Method::POST,
        &dialog_path,
        Some(json!({"dialog_id": pending.id, "action":"dismiss"})),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{envelope}");
    let (status, envelope) = eval(router, &format!("{path}/act"), "window.location.href").await?;
    assert_eq!(status, StatusCode::OK, "{envelope}");
    assert_eq!(envelope["data"]["eval_results"], json!([url]));
    Ok(())
}

async fn check_eval_dialog(
    router: &Router,
    act: &str,
    dialog: &str,
    stale_id: &Value,
) -> TestResult {
    for (expression, kind, action, text, result) in [
        (
            "confirm('Continue?')",
            "confirm",
            "accept",
            None,
            json!(true),
        ),
        (
            "confirm('Continue?')",
            "confirm",
            "dismiss",
            None,
            json!(false),
        ),
        (
            "prompt('Enter text', 'default')",
            "prompt",
            "accept",
            Some("fixture response λ"),
            json!("fixture response λ"),
        ),
        (
            "prompt('Enter text', 'default')",
            "prompt",
            "accept",
            None,
            json!("default"),
        ),
        (
            "prompt('Enter text', 'default')",
            "prompt",
            "dismiss",
            None,
            Value::Null,
        ),
    ] {
        let script = format!("window.dialogResult = {expression}");
        let (status, envelope) =
            timeout(Duration::from_secs(5), eval(router, act, &script)).await??;
        assert_eq!(status, StatusCode::BAD_GATEWAY, "{envelope}");
        let (status, envelope) = request(router, Method::GET, dialog, None, Some("mcp")).await?;
        assert_eq!(status, StatusCode::OK);
        let pending = &envelope["data"]["pending"];
        assert_eq!(pending["kind"], kind);
        assert_eq!(
            pending["default_prompt"],
            if kind == "prompt" {
                json!("default")
            } else {
                Value::Null
            }
        );
        let id = &pending["id"];
        assert_ne!(id, stale_id);

        let response = json!({"dialog_id": id, "action": action, "text": text});
        let (status, _) = request(
            router,
            Method::POST,
            dialog,
            Some(response.clone()),
            Some("mcp"),
        )
        .await?;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _) = request(
            router,
            Method::POST,
            dialog,
            Some(json!({"dialog_id": stale_id, "action": "accept"})),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let still_pending = read_dialog(router, dialog).await?;
        assert_eq!(
            still_pending.as_ref().map(|pending| pending.id.as_str()),
            id.as_str()
        );

        let (status, envelope) = timeout(
            Duration::from_secs(5),
            request(router, Method::POST, dialog, Some(response.clone()), None),
        )
        .await??;
        assert_eq!(status, StatusCode::OK, "{envelope}");
        assert_eq!(envelope["data"]["action"], action);
        assert!(envelope["data"].get("text").is_none());
        assert!(read_dialog(router, dialog).await?.is_none());
        let (status, _) = request(router, Method::POST, dialog, Some(response), None).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, envelope) = eval(router, act, "window.dialogResult").await?;
        assert_eq!(status, StatusCode::OK, "{envelope}");
        assert_eq!(envelope["data"]["eval_results"], json!([result]));
    }
    Ok(())
}

#[tokio::test]
async fn real_chromium_browser_dialogs() -> TestResult {
    let browser = match discover_chromium(None) {
        Ok(browser) => browser,
        Err(err) if std::env::var("SAHASRA_E2E_CHROME_REQUIRED").ok().as_deref() != Some("1") => {
            eprintln!("SKIP real_chromium_browser_dialogs: missing Chrome ({err})");
            return Ok(());
        }
        Err(err) => return Err(err.into()),
    };

    let temp = tempfile::tempdir()?;
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let url = format!("http://{}/", listener.local_addr()?);
    let fixture = tokio::spawn(async move {
        axum::serve(
            listener,
            Router::new()
                .route("/", get(|| async { Html(FIXTURE) }))
                .route("/next", get(|| async { Html("<title>Next</title>") })),
        )
        .await
    });
    let config = GlobalConfig {
        max_ram_mb: 4096,
        chromium_bin: Some(browser.path.to_string_lossy().into_owned()),
        ..GlobalConfig::default()
    };
    let mut enclave = EnclaveConfig::default();
    enclave.policy.mode = EnclavePolicyMode::Supervised;
    enclave.policy.pause_on_actions = vec!["dialog".to_owned()];
    let net_guard = Arc::new(NetPolicyGuard::with_enclaves([enclave])?);
    let live = Arc::new(
        LiveChromiumBackend::new(
            config,
            temp.path()
                .join("daemon.sock")
                .to_string_lossy()
                .into_owned(),
        )
        .with_enclaves_dir(temp.path().join("enclaves"))
        .with_disable_external_eco(true)
        .with_net_guard(net_guard),
    );
    let router = build_router(AppState::new(live.clone()));
    let result = tokio::spawn(run_dialog_cases(router, url)).await;
    live.shutdown().await;
    fixture.abort();
    result?
}
