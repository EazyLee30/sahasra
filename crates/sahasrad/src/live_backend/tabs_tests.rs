use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode};
use axum::response::Html;
use axum::routing::get;
use sahasra_core::tabs::{HandTabs, TabRequest};
use sahasra_core::{ApiEnvelope, ErrorCode};
use serde::de::DeserializeOwned;
use tokio::net::TcpListener;
use tower::ServiceExt as _;

use super::{
    ActKind, ActRequest, ActResponse, Arc, ControlPlaneBackend, CreateHandRequest, Duration,
    EnclaveConfig, EngineMode, GlobalConfig, HandSummary, InteractionMode, Ipv4Addr,
    LiveBrowserRuntime, LiveChromiumBackend, NavigateAction, NavigateRequest, SnapshotRequest,
    SnapshotResponse, TakeoverRequest, discover_chromium, json,
};
use crate::{AppState, build_router};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PARENT: &str = r#"<!doctype html><title>Parent tab</title>
<button onclick="window.open('/popup')">Open popup</button>"#;
const POPUP: &str = r#"<!doctype html><title>Child tab</title>
<button onclick="setTimeout(() => window.close(), 150)">Close this popup</button>"#;
const OTHER: &str = "<!doctype html><title>Other tab</title><button>Other page</button>";

async fn request<T: DeserializeOwned>(
    router: &Router,
    method: Method,
    path: &str,
    body: serde_json::Value,
) -> TestResult<(StatusCode, ApiEnvelope<T>)> {
    let response = router
        .clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(path)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))?,
        )
        .await?;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1024 * 1024).await?;
    Ok((status, serde_json::from_slice(&bytes)?))
}

fn ok<T>(envelope: ApiEnvelope<T>) -> TestResult<T> {
    envelope.data.ok_or_else(|| {
        std::io::Error::other(format!("unexpected API error: {:?}", envelope.error)).into()
    })
}

async fn list(router: &Router, path: &str) -> TestResult<HandTabs> {
    let (status, response) = request(router, Method::GET, path, json!(null)).await?;
    assert_eq!(status, StatusCode::OK);
    ok(response)
}

async fn change(router: &Router, path: &str, req: TabRequest) -> TestResult<HandTabs> {
    let (_, response) = request(router, Method::POST, path, serde_json::to_value(req)?).await?;
    ok(response)
}

fn handle(snapshot: &SnapshotResponse, name: &str) -> TestResult<String> {
    snapshot
        .nodes
        .iter()
        .find(|node| node.role == "button" && node.name == name)
        .map(|node| node.handle.clone())
        .ok_or_else(|| {
            std::io::Error::other(format!("missing button {name:?} in {}", snapshot.text)).into()
        })
}

async fn wait_for_tabs(
    router: &Router,
    path: &str,
    condition: impl Fn(&HandTabs) -> bool,
) -> TestResult<HandTabs> {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let result = list(router, path).await?;
            if condition(&result) {
                return Ok(result);
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await?
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn real_chromium_tab_management_keeps_pooled_hands_isolated() -> TestResult {
    let browser = match discover_chromium(None) {
        Ok(browser) => browser,
        Err(err) if std::env::var("SAHASRA_E2E_CHROME_REQUIRED").as_deref() == Ok("1") => {
            return Err(err.into());
        }
        Err(err) => {
            eprintln!("SKIP Chromium tab test: {err}");
            return Ok(());
        }
    };
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let address = listener.local_addr()?;
    let fixture = Router::new()
        .route("/parent", get(|| async { Html(PARENT) }))
        .route("/popup", get(|| async { Html(POPUP) }))
        .route("/other", get(|| async { Html(OTHER) }))
        .route(
            "/worker.js",
            get(|| async {
                (
                    [("content-type", "text/javascript")],
                    "self.onmessage = () => {};",
                )
            }),
        );
    let server = tokio::spawn(async move { axum::serve(listener, fixture).await });

    let home = tempfile::tempdir()?;
    let config = GlobalConfig {
        chromium_bin: Some(browser.path.display().to_string()),
        max_ram_mb: 4096,
        ..GlobalConfig::default()
    };
    let backend = Arc::new(
        LiveChromiumBackend::new(config, home.path().join("tabs.sock").display().to_string())
            .with_enclaves_dir(home.path().join("enclaves")),
    );
    let mut enclave = EnclaveConfig::default_for("tabs-e2e");
    enclave.network.allow_domains = vec!["127.0.0.1".to_owned()];
    enclave.network.deny_domains = vec!["localhost".to_owned()];
    backend.register_enclave(enclave).await?;
    let router = build_router(AppState::with_runtime_dirs(
        Arc::clone(&backend) as Arc<dyn ControlPlaneBackend>,
        home.path(),
        None,
        None,
    ));

    let result = async {
        let make_hand = |name: &str, path: &str| CreateHandRequest {
            name: name.to_owned(),
            enclave: "tabs-e2e".to_owned(),
            engine_mode: EngineMode::Full,
            url: Some(format!("http://{address}{path}")),
            interaction_mode: InteractionMode::Headless,
        };
        let a = backend
            .create_hand(make_hand("tab-parent", "/parent"))
            .await?;
        let b = backend
            .create_hand(make_hand("tab-other", "/other"))
            .await?;
        assert_eq!(a.pid, b.pid, "both Hands must be on one Chromium host");
        let a_path = format!("/v1/hands/{}/tabs", a.hand_id);
        let b_path = format!("/v1/hands/{}/tabs", b.hand_id);
        let a_initial = list(&router, &a_path).await?;
        let b_initial = list(&router, &b_path).await?;
        assert_eq!(a_initial.tabs.len(), 1);
        assert_eq!(b_initial.tabs.len(), 1);
        let parent = a_initial.tabs[0].tab_id.clone();
        let other = b_initial.tabs[0].tab_id.clone();
        let entry = backend.get_hand_entry(&a.hand_id).await?;
        let (browser, context, profile_dir) = {
            let runtime = entry.runtime.read().await;
            let Some(LiveBrowserRuntime::PooledChromium {
                host,
                browser_context_id,
                ..
            }) = runtime.as_ref()
            else {
                return Err(
                    std::io::Error::other("tab test requires a pooled Chromium context").into(),
                );
            };
            (
                Arc::clone(&host.browser_cdp),
                browser_context_id.clone(),
                host.profile_dir.clone(),
            )
        };

        // A privileged page in the same context must stay outside the tab surface.
        let internal = browser
            .call(
                "Target.createTarget",
                json!({
                    "url": "chrome://version", "browserContextId": context,
                }),
            )
            .await?;
        let internal_id = internal["targetId"]
            .as_str()
            .ok_or_else(|| std::io::Error::other("missing internal target"))?;
        let worker_url = format!("http://{address}/worker.js");
        backend
            .act(
                &a.hand_id,
                ActRequest {
                    actions: vec![ActKind::Eval {
                        expression: "window.tabFixtureWorker = new Worker('/worker.js'); true"
                            .to_owned(),
                    }],
                },
            )
            .await?;
        let worker_id = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let info = browser.call("Target.getTargets", json!({})).await?;
                let targets = info["targetInfos"]
                    .as_array()
                    .ok_or_else(|| std::io::Error::other("missing target inventory"))?;
                let internal_ready = targets.iter().any(|target| {
                    target["targetId"].as_str() == Some(internal_id)
                        && target["url"]
                            .as_str()
                            .is_some_and(|url| url.starts_with("chrome://version"))
                });
                if internal_ready
                    && let Some(id) = targets
                        .iter()
                        .find(|target| {
                            target["type"] == "worker"
                                && target["url"].as_str() == Some(worker_url.as_str())
                        })
                        .and_then(|target| target["targetId"].as_str())
                {
                    return Ok::<_, Box<dyn std::error::Error>>(id.to_owned());
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await??;
        assert_eq!(list(&router, &a_path).await?, a_initial);

        let snapshot = SnapshotRequest::default();
        let parent_snapshot = backend.snapshot(&a.hand_id, snapshot.clone()).await?;
        let parent_ref = handle(&parent_snapshot, "Open popup")?;
        let click = |handle: String| ActRequest {
            actions: vec![ActKind::Click { handle }],
        };
        let clicked: ActResponse = backend.act(&a.hand_id, click(parent_ref.clone())).await?;
        assert_eq!(clicked.applied, 1);
        let discovered = wait_for_tabs(&router, &a_path, |tabs| {
            tabs.tabs.iter().any(|tab| tab.title == "Child tab")
        })
        .await?;
        assert_eq!(discovered.tabs.len(), 2);
        assert_eq!(discovered.active_tab_id.as_deref(), Some(parent.as_str()));
        let popup_id = discovered
            .tabs
            .iter()
            .find(|tab| tab.title == "Child tab")
            .ok_or_else(|| std::io::Error::other("popup missing"))?
            .tab_id
            .clone();

        for (path, foreign) in [
            (a_path.as_str(), other.as_str()),
            (b_path.as_str(), popup_id.as_str()),
            (a_path.as_str(), internal_id),
            (a_path.as_str(), worker_id.as_str()),
        ] {
            let (status, denied) = request::<HandTabs>(
                &router,
                Method::POST,
                path,
                json!({"action":"select", "tab_id": foreign}),
            )
            .await?;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert_eq!(
                denied.error.map(|err| err.code),
                Some(ErrorCode::InvalidConfig)
            );
        }
        assert_eq!(list(&router, &b_path).await?, b_initial);

        let selected = change(
            &router,
            &a_path,
            TabRequest::Select {
                tab_id: popup_id.clone(),
            },
        )
        .await?;
        assert_eq!(selected.active_tab_id.as_deref(), Some(popup_id.as_str()));
        let summary = backend.get_hand(&a.hand_id).await?;
        assert_eq!(summary.url, Some(format!("http://{address}/popup")));
        assert_eq!(summary.title.as_deref(), Some("Child tab"));
        let popup_snapshot = backend.snapshot(&a.hand_id, snapshot.clone()).await?;
        assert!(popup_snapshot.rev > parent_snapshot.rev);
        let close_ref = handle(&popup_snapshot, "Close this popup")?;
        assert_ne!(close_ref, parent_ref);
        let stale = backend.act(&a.hand_id, click(parent_ref.clone())).await;
        assert!(stale.is_err_and(|err| err.to_string().contains("STALE_ELEMENT_REF")));

        backend.act(&a.hand_id, click(close_ref)).await?;
        let remaining = wait_for_tabs(&router, &a_path, |tabs| tabs.tabs.len() == 1).await?;
        assert_eq!(remaining.active_tab_id, None);
        change(
            &router,
            &a_path,
            TabRequest::Select {
                tab_id: parent.clone(),
            },
        )
        .await?;
        let recovered = backend.snapshot(&a.hand_id, snapshot.clone()).await?;
        assert_eq!(recovered.title, "Parent tab");
        assert_ne!(handle(&recovered, "Open popup")?, parent_ref);

        let (last_status, _) = request::<HandTabs>(
            &router,
            Method::POST,
            &a_path,
            json!({"action":"close", "tab_id": parent}),
        )
        .await?;
        assert_eq!(last_status, StatusCode::BAD_REQUEST);
        assert_eq!(list(&router, &a_path).await?, a_initial);
        for (url, status) in [
            ("file:///etc/hosts".to_owned(), StatusCode::BAD_REQUEST),
            (
                format!("http://localhost:{}/other", address.port()),
                StatusCode::FORBIDDEN,
            ),
        ] {
            let (actual, _) = request::<HandTabs>(
                &router,
                Method::POST,
                &a_path,
                json!({"action":"open", "url": url}),
            )
            .await?;
            assert_eq!(actual, status);
            assert_eq!(list(&router, &a_path).await?, a_initial);
        }

        let opened = change(
            &router,
            &a_path,
            TabRequest::Open {
                url: Some(format!("http://{address}/other")),
            },
        )
        .await?;
        let child = opened
            .active_tab_id
            .ok_or_else(|| std::io::Error::other("new tab not selected"))?;
        assert_ne!(child, parent);
        let child_snapshot = backend.snapshot(&a.hand_id, snapshot.clone()).await?;
        assert_eq!(child_snapshot.title, "Other tab");
        backend
            .navigate(
                &a.hand_id,
                NavigateRequest {
                    action: NavigateAction::Goto,
                    url: Some(format!("http://{address}/popup")),
                },
            )
            .await?;
        assert_eq!(
            backend.get_hand(&a.hand_id).await?.title.as_deref(),
            Some("Child tab")
        );
        let closed = change(&router, &a_path, TabRequest::Close { tab_id: child }).await?;
        assert_eq!(closed, a_initial);
        assert_eq!(
            backend.snapshot(&a.hand_id, snapshot).await?.title,
            "Parent tab"
        );

        let left_open = change(&router, &a_path, TabRequest::Open { url: None }).await?;
        backend
            .takeover(&a.hand_id, TakeoverRequest::default())
            .await?;
        assert_eq!(list(&router, &a_path).await?, left_open);
        let (frozen, _) =
            request::<HandTabs>(&router, Method::POST, &a_path, json!({"action":"open"})).await?;
        assert_eq!(frozen, StatusCode::CONFLICT);

        backend.delete_hand(&a.hand_id).await?;
        let targets = browser.call("Target.getTargets", json!({})).await?;
        let target_infos = targets["targetInfos"]
            .as_array()
            .ok_or_else(|| std::io::Error::other("missing target inventory"))?;
        assert!(
            target_infos
                .iter()
                .all(|target| target["browserContextId"].as_str() != Some(context.as_str()))
        );
        let other_hand = backend.get_hand(&b.hand_id).await?;
        assert_eq!(other_hand.title.as_deref(), Some("Other tab"));
        assert_eq!(list(&router, &b_path).await?, b_initial);
        let (deleted, _) =
            request::<HandSummary>(&router, Method::GET, &a_path, json!(null)).await?;
        assert_eq!(deleted, StatusCode::NOT_FOUND);
        backend.delete_hand(&b.hand_id).await?;
        assert!(!profile_dir.exists());
        Ok(())
    }
    .await;

    backend.shutdown().await;
    server.abort();
    result
}
