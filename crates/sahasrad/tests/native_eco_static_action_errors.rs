//! REST error mapping for static actions on the built-in Native HTTP Eco engine.

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::OriginalUri;
use axum::http::{Request, StatusCode, header};
use axum::response::Html;
use axum::routing::get;
use http_body_util::BodyExt as _;
use sahasra_core::{
    ActKind, ActRequest, ActResponse, ApiEnvelope, BrowserEngine, CreateHandRequest, EnclaveConfig,
    EngineMode, ErrorCode, GlobalConfig, HandSummary, InteractionMode, SelectorState,
    SnapshotRequest, SnapshotResponse,
};
use sahasrad::{AppState, LiveChromiumBackend, build_router};
use serde::Serialize;
use serde::de::DeserializeOwned;
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use tokio::task::JoinHandle;
use tower::ServiceExt as _;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

const FORM: &str = r#"<!doctype html>
<form action="/send">
  <input aria-label="Query" name="q" value="initial">
  <select aria-label="Readonly choice" aria-readonly="true" size="3" name="locked">
    <option value="a" selected>Locked Alpha</option>
    <option value="b">Locked Beta</option>
  </select>
  <select aria-label="Editable choice" name="editable">
    <option value="one" selected>One</option>
    <option value="two" disabled>Disabled Two</option>
    <option value="three">Three</option>
  </select>
  <button name="via" value="submit">Send</button>
</form>"#;

async fn post<T: DeserializeOwned>(
    router: &Router,
    path: &str,
    body: &impl Serialize,
) -> TestResult<(StatusCode, ApiEnvelope<T>)> {
    let req = Request::post(path)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(serde_json::to_vec(body)?))?;
    let response = router.clone().oneshot(req).await?;
    let status = response.status();
    let body = response.into_body().collect().await?.to_bytes();
    Ok((status, serde_json::from_slice(&body)?))
}

fn data<T>(response: ApiEnvelope<T>) -> TestResult<T> {
    assert!(response.ok, "{:?}", response.error);
    response.data.ok_or_else(|| "missing response data".into())
}

struct Fixture {
    router: Router,
    hand_path: String,
    submissions: Arc<Mutex<Vec<String>>>,
    server: JoinHandle<std::io::Result<()>>,
    _state_dir: TempDir,
}

impl Fixture {
    async fn open() -> TestResult<Self> {
        let state_dir = tempfile::tempdir()?;
        let backend = LiveChromiumBackend::in_memory_with_vault(
            GlobalConfig::default(),
            state_dir
                .path()
                .join("eco-static.sock")
                .display()
                .to_string(),
        )
        .await?
        .with_enclaves_dir(state_dir.path().join("enclaves"))
        .with_disable_external_eco(true);
        let mut enclave = EnclaveConfig::default_for("eco-static");
        enclave.network.allow_domains = vec!["127.0.0.1".to_owned()];
        backend.register_enclave(enclave).await?;
        let router = build_router(AppState::new(Arc::new(backend)));

        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}/form", listener.local_addr()?);
        let submissions = Arc::new(Mutex::new(Vec::new()));
        let received = Arc::clone(&submissions);
        let site = Router::new()
            .route("/form", get(|| async { Html(FORM) }))
            .route(
                "/send",
                get(move |OriginalUri(uri): OriginalUri| {
                    let received = Arc::clone(&received);
                    async move {
                        received.lock().await.push(uri.to_string());
                        Html("<title>Received</title>")
                    }
                }),
            );
        let server = tokio::spawn(async move { axum::serve(listener, site).await });

        let (status, response) = post::<HandSummary>(
            &router,
            "/v1/hands",
            &CreateHandRequest {
                name: "native-eco-static-errors".to_owned(),
                enclave: "eco-static".to_owned(),
                engine_mode: EngineMode::Eco,
                engine: Some(BrowserEngine::NativeHttpEco),
                url: Some(url),
                interaction_mode: InteractionMode::Headless,
            },
        )
        .await?;
        assert_eq!(status, StatusCode::CREATED, "{:?}", response.error);
        let hand = data(response)?;
        assert_eq!(hand.engine, BrowserEngine::NativeHttpEco);
        assert!(hand.pid.is_none());

        Ok(Self {
            router,
            hand_path: format!("/v1/hands/{}", hand.hand_id.as_str()),
            submissions,
            server,
            _state_dir: state_dir,
        })
    }

    async fn snapshot(&self) -> TestResult<SnapshotResponse> {
        let (status, response) = post(
            &self.router,
            &format!("{}/snapshot", self.hand_path),
            &SnapshotRequest::default(),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{:?}", response.error);
        data(response)
    }

    async fn act(
        &self,
        actions: Vec<ActKind>,
    ) -> TestResult<(StatusCode, ApiEnvelope<ActResponse>)> {
        post(
            &self.router,
            &format!("{}/act", self.hand_path),
            &ActRequest { actions },
        )
        .await
    }

    async fn rejects(
        &self,
        actions: Vec<ActKind>,
        expected_status: StatusCode,
        code: ErrorCode,
        reason: &str,
    ) -> TestResult {
        let (status, response) = self.act(actions).await?;
        assert_eq!(status, expected_status, "{response:?}");
        assert!(!response.ok && response.data.is_none());
        let error = response.error.ok_or("missing action error")?;
        assert_eq!(error.code, code, "{error:?}");
        assert!(!error.retryable, "{error:?}");
        assert!(error.message.contains(reason), "{error:?}");
        assert!(self.submissions.lock().await.is_empty());
        Ok(())
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

fn handle(page: &SnapshotResponse, name: &str) -> TestResult<String> {
    page.nodes
        .iter()
        .find(|node| node.name == name)
        .map(|node| node.handle.clone())
        .ok_or_else(|| format!("missing control {name:?}").into())
}

#[tokio::test]
async fn native_eco_readonly_select_rejects_select_type_and_option_click_without_changes()
-> TestResult {
    let fixture = Fixture::open().await?;
    let page = fixture.snapshot().await?;
    let (status, response) = fixture
        .act(vec![ActKind::Type {
            handle: handle(&page, "Query")?,
            text: "retained".to_owned(),
            submit: false,
        }])
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(data(response)?.applied, 1);
    let before = fixture.snapshot().await?;
    let readonly = handle(&before, "Readonly choice")?;

    for action in [
        ActKind::Select {
            handle: readonly.clone(),
            value: "b".to_owned(),
        },
        ActKind::Type {
            handle: readonly,
            text: "b".to_owned(),
            submit: true,
        },
        ActKind::Click {
            handle: handle(&before, "Locked Beta")?,
        },
    ] {
        fixture
            .rejects(
                vec![action],
                StatusCode::CONFLICT,
                ErrorCode::TargetNotActionable,
                "read-only",
            )
            .await?;
    }

    let after = fixture.snapshot().await?;
    assert_eq!(after.rev, before.rev);
    assert_eq!(after.nodes, before.nodes);
    assert_eq!(after.url, before.url);

    let (status, response) = fixture
        .act(vec![ActKind::Key {
            key: "Enter".to_owned(),
        }])
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(data(response)?.applied, 1);
    assert_eq!(
        fixture.submissions.lock().await.as_slice(),
        ["/send?q=retained&locked=a&editable=one&via=submit"],
    );
    Ok(())
}

#[tokio::test]
async fn native_eco_permanent_action_errors_are_client_errors_and_stop_batches() -> TestResult {
    let fixture = Fixture::open().await?;
    let before = fixture.snapshot().await?;
    let send = handle(&before, "Send")?;
    let editable = handle(&before, "Editable choice")?;
    let submit = ActKind::Click {
        handle: send.clone(),
    };

    for action in [
        ActKind::Hover {
            handle: send.clone(),
        },
        ActKind::Scroll {
            handle: None,
            delta_x: 0,
            delta_y: 10,
        },
        ActKind::Focus {
            handle: send.clone(),
        },
        ActKind::DoubleClick {
            handle: send.clone(),
        },
        ActKind::Drag {
            handle: send.clone(),
            target_handle: editable.clone(),
        },
        ActKind::Key {
            key: "Tab".to_owned(),
        },
        ActKind::WaitForSelector {
            selector: "form".to_owned(),
            state: SelectorState::Visible,
            timeout_ms: 5,
        },
    ] {
        fixture
            .rejects(
                vec![action, submit.clone()],
                StatusCode::BAD_REQUEST,
                ErrorCode::InvalidConfig,
                "Full Chromium",
            )
            .await?;
    }
    for (action, reason) in [
        (
            ActKind::Type {
                handle: send.clone(),
                text: "unapplied".to_owned(),
                submit: true,
            },
            "expected a text input",
        ),
        (
            ActKind::Select {
                handle: send,
                value: "one".to_owned(),
            },
            "not a <select>",
        ),
        (
            ActKind::Select {
                handle: editable.clone(),
                value: "two".to_owned(),
            },
            "no enabled <option> matched",
        ),
    ] {
        fixture
            .rejects(
                vec![action, submit.clone()],
                StatusCode::CONFLICT,
                ErrorCode::TargetNotActionable,
                reason,
            )
            .await?;
    }
    let after = fixture.snapshot().await?;
    assert_eq!(after.rev, before.rev);
    assert_eq!(after.nodes, before.nodes);
    assert_eq!(after.url, before.url);

    let (status, response) = fixture
        .act(vec![
            ActKind::Select {
                handle: editable,
                value: "Three".to_owned(),
            },
            submit,
        ])
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(data(response)?.applied, 2);
    assert_eq!(
        fixture.submissions.lock().await.as_slice(),
        ["/send?q=initial&locked=a&editable=three&via=submit"],
    );
    Ok(())
}
