use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode};
use axum::response::Html;
use axum::routing::get;
use sahasra_core::browser_dialogs::{BrowserDialogAction, ResolveBrowserDialog};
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
<button onclick="window.open('/popup')">Open popup</button>
<button onclick="setTimeout(() => prompt('Code?'), 100)">Show prompt</button>"#;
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
    description: &str,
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
    .await
    .map_err(|_| std::io::Error::other(format!("timed out waiting for {description}")))?
}

async fn verify_modal_tab_guard(
    backend: &LiveChromiumBackend,
    hand: &HandSummary,
    popup: &str,
    parent: &str,
) -> TestResult {
    let id = &hand.hand_id;
    backend
        .hand_tabs(
            id,
            Some(TabRequest::Select {
                tab_id: parent.to_owned(),
            }),
        )
        .await?;
    let snapshot = backend.snapshot(id, SnapshotRequest::default()).await?;
    let show = ActRequest {
        actions: vec![ActKind::Click {
            handle: handle(&snapshot, "Show prompt")?,
        }],
    };
    // A prompt may interrupt the click reply. Observe the actual dialog through the daemon.
    if let Err(error) = tokio::time::timeout(Duration::from_secs(5), backend.act(id, show))
        .await
        .map_err(|_| std::io::Error::other("prompt click stalled"))?
    {
        assert!(error.to_string().contains("dialog"), "{error}");
    }
    let pending = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(prompt) = backend.browser_dialog(id).await?.pending {
                return TestResult::Ok(prompt);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .map_err(|_| std::io::Error::other("prompt did not appear"))??;
    assert_eq!(pending.message, "Code?");
    for operation in [
        TabRequest::Select {
            tab_id: popup.to_owned(),
        },
        TabRequest::Open { url: None },
        TabRequest::Close {
            tab_id: parent.to_owned(),
        },
    ] {
        let result = tokio::time::timeout(
            Duration::from_secs(3),
            backend.hand_tabs(id, Some(operation)),
        )
        .await
        .map_err(|_| std::io::Error::other("tab change stalled behind the dialog"))?;
        assert!(
            matches!(&result, Err(error) if error.to_string().contains("dialog")),
            "a tab change must preserve the pending prompt, got {result:?}"
        );
        let listed = backend.hand_tabs(id, None).await?;
        assert_eq!(listed.active_tab_id.as_deref(), Some(parent));
        assert_eq!(listed.tabs.len(), 2);
        assert_eq!(
            backend.browser_dialog(id).await?.pending.as_ref(),
            Some(&pending)
        );
    }
    backend
        .resolve_browser_dialog(
            id,
            ResolveBrowserDialog {
                dialog_id: pending.id,
                action: BrowserDialogAction::Dismiss,
                text: None,
            },
        )
        .await?;
    assert!(backend.browser_dialog(id).await?.pending.is_none());
    Ok(())
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn real_chromium_tab_management_keeps_pooled_hands_isolated() -> TestResult {
    let _tracing = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_env_filter("sahasrad::live_backend=debug")
            .with_test_writer()
            .finish(),
    );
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
        .route("/other", get(|| async { Html(OTHER) }));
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
            engine: None,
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
        let (host, context) = {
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
            (Arc::clone(host), browser_context_id.clone())
        };
        let other_entry = backend.get_hand_entry(&b.hand_id).await?;
        assert!(matches!(
            other_entry.runtime.read().await.as_ref(),
            Some(LiveBrowserRuntime::PooledChromium { host: other_host, browser_context_id, .. })
                if Arc::ptr_eq(&host, other_host) && browser_context_id != &context
        ), "the two Hands must share the host but own different browser contexts");
        let browser = &host.browser_cdp;

        // A page with an unsupported URL in this context must stay outside the tab surface.
        let unsupported_url = "data:text/html,unsupported";
        let internal = browser
            .call(
                "Target.createTarget",
                json!({
                    "url": unsupported_url, "browserContextId": context,
                }),
            )
            .await?;
        let internal_id = internal["targetId"]
            .as_str()
            .ok_or_else(|| std::io::Error::other("missing internal target"))?;
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let info = browser
                    .call("Target.getTargetInfo", json!({ "targetId": internal_id }))
                    .await?;
                if info["targetInfo"]["url"].as_str() == Some(unsupported_url) {
                    return Ok::<_, sahasra_core::SahasraError>(());
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .map_err(|_| std::io::Error::other("unsupported-URL target did not settle"))??;
        let wrappers = browser
            .call(
                "Target.getTargets",
                json!({ "filter": [{ "type": "tab" }] }),
            )
            .await?;
        let non_page_id = wrappers["targetInfos"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|target| {
                target["type"] == "tab"
                    && target["browserContextId"].as_str() == Some(context.as_str())
            })
            .find_map(|target| target["targetId"].as_str())
            .ok_or_else(|| {
                std::io::Error::other(
                    "Chromium did not expose a non-page tab wrapper in the Hand context",
                )
            })?;
        assert_eq!(list(&router, &a_path).await?, a_initial);

        let snapshot = SnapshotRequest::default();
        let parent_snapshot = backend.snapshot(&a.hand_id, snapshot.clone()).await?;
        let parent_ref = handle(&parent_snapshot, "Open popup")?;
        let click = |handle: String| ActRequest {
            actions: vec![ActKind::Click { handle }],
        };
        let clicked: ActResponse = backend.act(&a.hand_id, click(parent_ref.clone())).await?;
        assert_eq!(clicked.applied, 1);
        let discovered = wait_for_tabs(&router, &a_path, "the child popup", |tabs| {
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
            (a_path.as_str(), non_page_id),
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

        verify_modal_tab_guard(&backend, &a, &popup_id, &parent).await?;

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
        let remaining = wait_for_tabs(&router, &a_path, "the popup to close itself", |tabs| {
            tabs.tabs.len() == 1
        })
        .await?;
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
        let paused = list(&router, &a_path).await?;
        assert_eq!(paused.active_tab_id, left_open.active_tab_id);
        assert_eq!(paused.tabs.len(), 2);
        assert!(paused.tabs.iter().any(|tab| {
            Some(tab.tab_id.as_str()) == paused.active_tab_id.as_deref() && tab.url == "about:blank"
        }));
        let (frozen, _) =
            request::<HandTabs>(&router, Method::POST, &a_path, json!({"action":"open"})).await?;
        assert_eq!(frozen, StatusCode::CONFLICT);
        assert_eq!(list(&router, &a_path).await?, paused);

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
        assert!(!host.profile_dir.exists());
        Ok(())
    }
    .await;

    backend.shutdown().await;
    server.abort();
    result
}
