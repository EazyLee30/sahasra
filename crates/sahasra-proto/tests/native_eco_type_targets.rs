//! Legacy Type target validation on a static loopback form.

use std::error::Error;
use std::sync::Arc;

use sahasra_core::{ActKind, ActRequest, HandId, SahasraError, SnapshotRequest, SnapshotResponse};
use sahasra_net::EnvProxyConfig;
use sahasra_proto::{BrowserDriver, NativeHttpEcoConfig, NativeHttpEcoDriver};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Mutex;
use tokio::task::JoinHandle;

type TestResult = Result<(), Box<dyn Error>>;

const FORM: &str = r#"<!doctype html>
<meta charset="utf-8">
<form action="/send" novalidate>
  <input aria-label="Query" name="q" value="old">
  <textarea aria-label="Notes" name="notes">starting</textarea>
  <select aria-label="Choice" name="choice">
    <option value="a">Alpha</option><option value="b">Beta</option>
  </select>
  <input type="number" aria-label="Number" name="number" value="1">
  <input type="checkbox" aria-label="Checkbox" name="flag" checked>
  <input type="radio" aria-label="Radio" name="mode" value="r" checked>
  <input type="file" aria-label="File">
  <input type="range" aria-label="Range">
  <input type="color" aria-label="Color">
  <input type="date" aria-label="Date">
  <button type="button">Ordinary</button>
  <button name="via" value="send">Submit</button>
  <a href="/send">Link</a>
  <div role="textbox" aria-label="Custom editor" contenteditable></div>
</form>"#;

struct Fixture {
    driver: NativeHttpEcoDriver,
    hand: HandId,
    page: SnapshotResponse,
    requests: Arc<Mutex<Vec<String>>>,
    server: JoinHandle<()>,
}

impl Fixture {
    async fn open() -> Result<Self, Box<dyn Error>> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let origin = format!("http://{}", listener.local_addr()?);
        let url = format!("{origin}/form");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&requests);
        let server = tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                if let Err(err) = serve(socket, &recorded).await {
                    panic!("loopback fixture I/O failed: {err}");
                }
            }
        });
        let driver = NativeHttpEcoDriver::with_proxy_config(
            NativeHttpEcoConfig::default(),
            EnvProxyConfig::default(),
        )
        .with_url_policy(Arc::new(move |target| {
            target
                .strip_prefix(&origin)
                .filter(|path| path.starts_with('/'))
                .map(|_| ())
                .ok_or_else(|| "fixture permits its loopback origin only".to_owned())
        }));
        let hand = HandId::new("eco-type-target");
        driver.navigate(&url).await?;
        let page = driver.snapshot(&hand, &SnapshotRequest::default()).await?;
        Ok(Self {
            driver,
            hand,
            page,
            requests,
            server,
        })
    }

    fn type_on(&self, name: &str, text: &str, submit: bool) -> Result<ActKind, Box<dyn Error>> {
        let target = self
            .page
            .nodes
            .iter()
            .find(|node| node.name == name)
            .ok_or_else(|| format!("missing fixture control {name:?}"))?;
        Ok(ActKind::Type {
            handle: target.handle.clone(),
            text: text.to_owned(),
            submit,
        })
    }

    async fn assert_requests(&self, expected: &[&str]) {
        assert_eq!(self.requests.lock().await.as_slice(), expected);
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

async fn serve(socket: TcpStream, requests: &Mutex<Vec<String>>) -> std::io::Result<()> {
    let mut stream = BufReader::new(socket);
    let mut request = String::new();
    if stream.read_line(&mut request).await? == 0 {
        return Ok(());
    }
    loop {
        let mut line = String::new();
        if stream.read_line(&mut line).await? == 0 || line == "\r\n" {
            break;
        }
    }
    let body = if request.starts_with("GET /form ") {
        FORM
    } else {
        "<title>Received</title>"
    };
    requests.lock().await.push(request.trim_end().to_owned());
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.get_mut().write_all(response.as_bytes()).await?;
    stream.get_mut().shutdown().await
}

#[tokio::test]
async fn native_eco_type_rejects_non_text_controls_before_edit_focus_or_submit() -> TestResult {
    let fixture = Fixture::open().await?;
    let driver = &fixture.driver;
    let hand = &fixture.hand;
    driver
        .act(
            hand,
            &ActRequest {
                actions: vec![fixture.type_on("Query", "keep", false)?],
            },
        )
        .await?;
    let before = driver.snapshot(hand, &SnapshotRequest::default()).await?;

    for name in [
        "Checkbox",
        "Ordinary",
        "Submit",
        "Radio",
        "File",
        "Range",
        "Color",
        "Date",
        "Link",
        "Custom editor",
    ] {
        for submit in [false, true] {
            let action = fixture.type_on(name, "xyz", submit)?;
            let result = driver
                .act(
                    hand,
                    &ActRequest {
                        actions: vec![action],
                    },
                )
                .await;
            assert!(
                matches!(result, Err(SahasraError::TargetNotActionable(ref message))
                    if message.contains("type on handle") && message.contains("expected a")),
                "{name} with submit={submit}: {result:?}"
            );
            fixture.assert_requests(&["GET /form HTTP/1.1"]).await;
        }
    }
    let after = driver.snapshot(hand, &SnapshotRequest::default()).await?;
    assert_eq!(after.rev, before.rev);
    assert_eq!(after.nodes, before.nodes);
    // Enter must still act on the text input focused before the rejected operations.
    driver
        .act(
            hand,
            &ActRequest {
                actions: vec![ActKind::Key {
                    key: "Enter".to_owned(),
                }],
            },
        )
        .await?;
    fixture
        .assert_requests(&[
            "GET /form HTTP/1.1",
            "GET /send?q=keep&notes=starting&choice=a&number=1&flag=on&mode=r&via=send HTTP/1.1",
        ])
        .await;
    Ok(())
}

#[tokio::test]
async fn native_eco_type_preserves_text_textarea_number_and_select_behavior() -> TestResult {
    let fixture = Fixture::open().await?;
    let driver = &fixture.driver;
    let hand = &fixture.hand;
    let actions = vec![
        fixture.type_on("Notes", "first\r\nsecond", true)?,
        fixture.type_on("Number", "12", false)?,
        fixture.type_on("Choice", "Beta", true)?,
    ];
    let act = driver.act(hand, &ActRequest { actions }).await?;
    assert_eq!(act.applied, 3);
    fixture.assert_requests(&["GET /form HTTP/1.1"]).await;

    driver
        .act(
            hand,
            &ActRequest {
                actions: vec![fixture.type_on("Query", "new + é\nvalue", true)?],
            },
        )
        .await?;
    fixture.assert_requests(&[
        "GET /form HTTP/1.1",
        "GET /send?q=new+%2B+%C3%A9value&notes=first%0D%0Asecond%0D%0A&choice=b&number=12&flag=on&mode=r&via=send HTTP/1.1",
    ]).await;
    Ok(())
}
