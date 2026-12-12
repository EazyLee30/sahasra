//! Native form validation against a disposable loopback HTTP fixture.

use std::error::Error;
use std::sync::Arc;
use std::time::Duration;

use sahasra_core::{ActKind, ActRequest, HandId, SahasraResult, SnapshotRequest, SnapshotResponse};
use sahasra_net::EnvProxyConfig;
use sahasra_proto::{BrowserDriver, NativeHttpEcoConfig, NativeHttpEcoDriver};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Mutex;
use tokio::task::JoinHandle;

type TestResult = Result<(), Box<dyn Error>>;

struct Fixture {
    driver: NativeHttpEcoDriver,
    hand: HandId,
    page: SnapshotResponse,
    url: String,
    requests: Arc<Mutex<Vec<(String, String)>>>,
    server: JoinHandle<()>,
}

impl Fixture {
    async fn open(html: impl Into<String>) -> Result<Self, Box<dyn Error>> {
        let html = html.into();
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let origin = format!("http://{}", listener.local_addr()?);
        let url = format!("{origin}/form");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&requests);
        let server = tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                if let Err(err) = serve(socket, &html, &recorded).await {
                    panic!("loopback fixture I/O failed: {err}");
                }
            }
        });
        let driver = NativeHttpEcoDriver::with_proxy_config(
            NativeHttpEcoConfig {
                request_timeout: Duration::from_secs(2),
                ..NativeHttpEcoConfig::default()
            },
            EnvProxyConfig::default(),
        )
        .with_url_policy(Arc::new(move |candidate| {
            candidate
                .strip_prefix(&origin)
                .filter(|path| path.starts_with('/'))
                .map(|_| ())
                .ok_or_else(|| "fixture allows its loopback origin only".to_owned())
        }));
        let hand = HandId::new("eco-validation");
        driver.navigate(&url).await?;
        let page = driver.snapshot(&hand, &SnapshotRequest::default()).await?;
        Ok(Self {
            driver,
            hand,
            page,
            url,
            requests,
            server,
        })
    }

    fn handle(&self, name: &str) -> String {
        let Some(node) = self
            .page
            .nodes
            .iter()
            .find(|node| node.name == name && !node.handle.is_empty())
        else {
            panic!("missing fixture control {name:?}");
        };
        node.handle.clone()
    }

    fn click(&self, name: &str) -> ActKind {
        ActKind::Click {
            handle: self.handle(name),
        }
    }

    fn edit(&self, name: &str, text: &str, submit: bool) -> ActKind {
        ActKind::Type {
            handle: self.handle(name),
            text: text.to_owned(),
            submit,
        }
    }

    async fn act(&self, actions: Vec<ActKind>) -> SahasraResult<()> {
        self.driver
            .act(&self.hand, &ActRequest { actions })
            .await
            .map(|_| ())
    }

    async fn rejects(&self, actions: Vec<ActKind>, reason: &str) -> TestResult {
        let Err(err) = self.act(actions).await else {
            panic!("expected form validation error containing {reason:?}");
        };
        let message = err.to_string();
        assert!(
            message.contains("form validation failed") && message.contains(reason),
            "{message}"
        );
        assert_eq!(self.driver.current_url().await?, self.url);
        self.assert_delivery(None).await;
        Ok(())
    }

    async fn assert_delivery(&self, delivery: Option<(&str, &str)>) {
        let requests = self.requests.lock().await;
        assert_eq!(requests.len(), 1 + usize::from(delivery.is_some()));
        assert_eq!(
            requests[0],
            ("GET /form HTTP/1.1".to_owned(), String::new())
        );
        if let Some((line, body)) = delivery {
            assert_eq!(requests[1], (line.to_owned(), body.to_owned()));
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

async fn serve(
    socket: TcpStream,
    html: &str,
    requests: &Mutex<Vec<(String, String)>>,
) -> std::io::Result<()> {
    let mut stream = BufReader::new(socket);
    let mut line = String::new();
    if stream.read_line(&mut line).await? == 0 {
        return Ok(());
    }
    let mut length = 0;
    loop {
        let mut header = String::new();
        if stream.read_line(&mut header).await? == 0 || header == "\r\n" {
            break;
        }
        if let Some((name, value)) = header.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().map_err(std::io::Error::other)?;
        }
    }
    let mut body = vec![0; length];
    stream.read_exact(&mut body).await?;
    requests.lock().await.push((
        line.trim_end().to_owned(),
        String::from_utf8_lossy(&body).into_owned(),
    ));
    let body = if line.starts_with("GET /form ") {
        html
    } else {
        "<title>Delivered</title>"
    };
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await
}

fn enter() -> ActKind {
    ActKind::Key {
        key: "Enter".to_owned(),
    }
}

#[tokio::test]
async fn validates_required_controls_before_get_and_preserves_successful_controls() -> TestResult {
    let form = Fixture::open(
        r#"
      <form id="order" action="/send?replace=1">
        <input aria-label="Unnamed" required>
        <fieldset disabled>
          <legend><input aria-label="Legend" name="legend" required></legend>
          <input name="disabled" required>
          <legend><input name="later_legend" required></legend>
        </fieldset>
        <input name="readonly" readonly required>
        <input type="hidden" name="token" required>
        <input type="radio" name="plan" value="a" required disabled>
        <input aria-label="Plan B" type="radio" name="plan" value="b">
        <input aria-label="Consent" type="checkbox" name="consent" required>
        <button name="mode" value="get">Send</button>
        <button name="mode" value="other">Other</button>
      </form>
      <select form="order" name="choice" aria-label="Choice" required>
        <option value="" selected disabled>Choose</option>
        <option value="yes">Yes</option>
      </select>
    "#,
    )
    .await?;
    form.rejects(vec![form.click("Send")], "unnamed input")
        .await?;
    form.rejects(vec![form.edit("Unnamed", " ", true)], "\"legend\"")
        .await?;
    form.rejects(
        vec![form.edit("Legend", "first", false), enter()],
        "required radio group",
    )
    .await?;
    form.rejects(
        vec![form.click("Plan B"), form.click("Send")],
        "required checkbox",
    )
    .await?;
    form.rejects(
        vec![form.click("Consent"), form.click("Send")],
        "required select",
    )
    .await?;
    form.act(vec![
        ActKind::Select {
            handle: form.handle("Choice"),
            value: "yes".to_owned(),
        },
        form.click("Send"),
    ])
    .await?;
    form.assert_delivery(Some((
        "GET /send?legend=first&readonly=&token=&plan=b&consent=on&mode=get&choice=yes HTTP/1.1",
        "",
    )))
    .await;
    Ok(())
}

#[tokio::test]
async fn validates_typed_values_and_posts_after_enter() -> TestResult {
    let form = Fixture::open(r#"
      <form action="/send" method="post">
        <input aria-label="Contact" name="email" type="email" multiple required value="a@example.com, b@localhost">
        <input name="url" type="url" value="https://example.org/path?q=yes">
        <input aria-label="Quantity" name="amount" type="number" min="0.1" max="2.3" step="0.2" value="0.1">
        <textarea aria-label="Note" name="note" minlength="2" maxlength="2" required>default</textarea>
        <button name="submit" value="enter">Send</button>
      </form>
    "#).await?;
    form.rejects(
        vec![form.edit("Note", "x", false), form.click("Send")],
        "minlength",
    )
    .await?;
    form.rejects(
        vec![form.edit("Note", "🙂x", false), form.click("Send")],
        "maxlength",
    )
    .await?;
    form.rejects(
        vec![
            form.edit("Note", "🙂", false),
            form.edit("Contact", "a@example.com,", true),
        ],
        "invalid email",
    )
    .await?;
    form.rejects(
        vec![
            form.edit("Contact", "a@example.com, b@localhost", false),
            form.edit("Quantity", "0.2", true),
        ],
        "does not match step",
    )
    .await?;
    form.act(vec![form.edit("Quantity", "0.3", false), enter()])
        .await?;
    form.assert_delivery(Some((
        "POST /send HTTP/1.1",
        "email=a%40example.com%2Cb%40localhost&url=https%3A%2F%2Fexample.org%2Fpath%3Fq%3Dyes&amount=0.3&note=%F0%9F%99%82&submit=enter",
    ))).await;
    Ok(())
}

#[tokio::test]
async fn limits_validation_bypass_to_the_form_or_the_actual_submitter() -> TestResult {
    let form = Fixture::open(
        r#"
      <form action="/send">
        <input aria-label="Text" name="text" required>
        <input name="code" pattern="[a-z]+" value="123">
        <button name="mode" value="check">Check</button>
        <button name="mode" value="skip" formnovalidate formmethod="post">Skip</button>
      </form>
    "#,
    )
    .await?;
    form.rejects(vec![form.edit("Text", "", true)], "required value")
        .await?;
    form.rejects(
        vec![form.edit("Text", "value", true)],
        "pattern validation is unsupported",
    )
    .await?;
    form.act(vec![form.click("Skip")]).await?;
    form.assert_delivery(Some((
        "POST /send HTTP/1.1",
        "text=value&code=123&mode=skip",
    )))
    .await;

    let form = Fixture::open(
        r#"
      <form action="/send" novalidate>
        <input aria-label="Only field" name="field" type="email" required>
      </form>
    "#,
    )
    .await?;
    form.act(vec![form.edit("Only field", "broken", true)])
        .await?;
    form.assert_delivery(Some(("GET /send?field=broken HTTP/1.1", "")))
        .await;
    Ok(())
}

#[tokio::test]
async fn rejects_invalid_defaults_and_unsupported_constraints_before_http() -> TestResult {
    for (control, reason) in [
        (
            r#"<input type="url" value="/relative">"#,
            "invalid absolute URL",
        ),
        (
            r#"<input type="url" value="https://[bad]/">"#,
            "invalid absolute URL",
        ),
        (
            r#"<input type="email" value="a@example.com,b@example.com">"#,
            "invalid email",
        ),
        (
            r#"<input type="number" required value="NaN">"#,
            "required value",
        ),
        (r#"<input type="number" min="1" value="0">"#, "below min"),
        (r#"<input type="number" max="8" value="9">"#, "above max"),
        (
            r#"<input type="number" step="any" value="1e-10">"#,
            "must use plain decimals",
        ),
        (
            r#"<input type="date" value="2026-12-12">"#,
            "date and time input validation is unsupported",
        ),
        (
            r#"<input type="file" required>"#,
            "file input validation is unsupported",
        ),
        (
            r#"<select required multiple><option value="">Empty</option></select>"#,
            "required select",
        ),
    ] {
        let form = Fixture::open(format!(
            r#"<form action="/send" method="post">{control}<button>Send</button></form>"#
        ))
        .await?;
        form.rejects(vec![form.click("Send")], reason).await?;
    }
    Ok(())
}

#[tokio::test]
async fn reset_restores_defaults_and_selection_validity_is_distinct_from_serialization()
-> TestResult {
    let form = Fixture::open(
        r#"
      <form action="/send">
        <input aria-label="Code" name="code" value="x" minlength="2">
        <select name="disabled_option" required>
          <option value="" disabled>Placeholder</option>
          <option value="omit" disabled selected>Selected</option>
        </select>
        <select name="empty_option" required>
          <option value="">Placeholder</option>
          <option value="" selected>Real empty value</option>
        </select>
        <select name="multiple" required multiple>
          <option value="" selected>Empty is a selection</option>
        </select>
        <input name="optional_number" type="number" value="nonsense">
        <button type="reset">Reset</button>
        <button>Send</button>
      </form>
    "#,
    )
    .await?;
    form.rejects(vec![form.edit("Code", "y", true)], "minlength")
        .await?;
    form.act(vec![form.click("Reset"), form.click("Send")])
        .await?;
    form.assert_delivery(Some((
        "GET /send?code=x&empty_option=&multiple=&optional_number= HTTP/1.1",
        "",
    )))
    .await;
    Ok(())
}
