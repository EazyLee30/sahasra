//! Native multipart request regressions using generated files and loopback only.

use std::error::Error;
use std::fs::{self, DirBuilder, File};
use std::path::PathBuf;
use std::sync::Arc;

use sahasra_core::{
    ActKind, ActRequest, HandId, NetworkQuery, SahasraError, SnapshotRequest, SnapshotResponse,
};
use sahasra_net::EnvProxyConfig;
use sahasra_proto::{BrowserDriver, NativeHttpEcoConfig, NativeHttpEcoDriver};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Mutex;
use tokio::task::JoinHandle;

type TestResult = Result<(), Box<dyn Error>>;

struct PrivateFiles(PathBuf);

impl PrivateFiles {
    fn new() -> std::io::Result<Self> {
        let path = std::env::temp_dir().join(format!("eco-multipart-{}", uuid::Uuid::new_v4()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt as _;
            DirBuilder::new().mode(0o700).create(&path)?;
        }
        #[cfg(not(unix))]
        DirBuilder::new().create(&path)?;
        Ok(Self(path))
    }

    fn write(&self, name: &str, content: &[u8]) -> std::io::Result<String> {
        let path = self.0.join(name);
        fs::write(&path, content)?;
        Ok(path.to_string_lossy().into_owned())
    }

    fn sized(&self, name: &str, length: u64) -> std::io::Result<String> {
        let path = self.0.join(name);
        File::create(&path)?.set_len(length)?;
        Ok(path.to_string_lossy().into_owned())
    }
}

impl Drop for PrivateFiles {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Request {
    line: String,
    content_type: String,
    body: Vec<u8>,
}

struct Server {
    origin: String,
    requests: Arc<Mutex<Vec<Request>>>,
    task: JoinHandle<()>,
}

impl Server {
    async fn start(html: String, redirects: Vec<(&'static str, String)>) -> TestResultValue<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let origin = format!("http://{}", listener.local_addr()?);
        let requests = Arc::new(Mutex::new(Vec::new()));
        let captured = Arc::clone(&requests);
        let task = tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                if let Err(err) = serve(socket, &html, &redirects, &captured).await {
                    panic!("multipart fixture I/O failed: {err}");
                }
            }
        });
        Ok(Self {
            origin,
            requests,
            task,
        })
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.origin)
    }
}

type TestResultValue<T> = Result<T, Box<dyn Error>>;

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn serve(
    socket: TcpStream,
    html: &str,
    redirects: &[(&str, String)],
    captured: &Mutex<Vec<Request>>,
) -> std::io::Result<()> {
    let mut io = BufReader::new(socket);
    let mut line = String::new();
    if io.read_line(&mut line).await? == 0 {
        return Ok(());
    }
    let mut length = 0;
    let mut content_type = String::new();
    loop {
        let mut header = String::new();
        if io.read_line(&mut header).await? == 0 || header == "\r\n" {
            break;
        }
        if let Some((name, value)) = header.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse().map_err(std::io::Error::other)?;
            } else if name.eq_ignore_ascii_case("content-type") {
                content_type = value.trim().to_owned();
            }
        }
    }
    let mut body = vec![0; length];
    io.read_exact(&mut body).await?;
    let (status, headers) = redirects
        .iter()
        .find(|(prefix, _)| line.starts_with(prefix))
        .map_or_else(
            || ("200 OK", String::new()),
            |(_, target)| ("307 Temporary Redirect", format!("Location: {target}\r\n")),
        );
    captured.lock().await.push(Request {
        line,
        content_type,
        body,
    });
    let response = format!(
        "HTTP/1.1 {status}\r\n{headers}Content-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}",
        html.len()
    );
    io.write_all(response.as_bytes()).await
}

struct Browser {
    driver: NativeHttpEcoDriver,
    hand: HandId,
    page: SnapshotResponse,
}

impl Browser {
    async fn open(url: &str, proxy: EnvProxyConfig, blocked_replay: bool) -> TestResultValue<Self> {
        let hand = HandId::new("eco-multipart");
        let driver = NativeHttpEcoDriver::with_proxy_config(NativeHttpEcoConfig::default(), proxy)
            .with_url_policy(Arc::new(move |url| {
                if !url.starts_with("http://127.0.0.1:")
                    || (blocked_replay && url.ends_with("/denied"))
                {
                    return Err("fixture URL policy refused request".to_owned());
                }
                Ok(())
            }));
        driver.navigate(url).await?;
        let page = driver.snapshot(&hand, &SnapshotRequest::default()).await?;
        Ok(Self { driver, hand, page })
    }

    fn handle(&self, name: &str) -> String {
        let Some(node) = self.page.nodes.iter().find(|node| node.name == name) else {
            panic!("missing fixture control {name:?}");
        };
        node.handle.clone()
    }

    fn click(&self, name: &str) -> ActKind {
        ActKind::Click {
            handle: self.handle(name),
        }
    }

    fn upload(&self, name: &str, paths: Vec<String>) -> ActKind {
        ActKind::Upload {
            handle: self.handle(name),
            files: paths,
        }
    }

    async fn act(&self, actions: Vec<ActKind>) -> Result<(), SahasraError> {
        self.driver
            .act(&self.hand, &ActRequest { actions })
            .await
            .map(|_| ())
    }
}

#[tokio::test]
async fn multipart_posts_exact_binary_successful_controls_and_replays_on_same_origin() -> TestResult
{
    let server = Server::start(
        r#"
      <form method="post" action="/relay">
        <textarea name="memo">line 1
line 2</textarea>
        <input aria-label="Files" type="file" name="asset" multiple required>
        <input type="file" name="empty" value="/page/cannot-select.bin">
        <input type="file" name="disabled" disabled>
        <input type="checkbox" name="checked" value="yes" checked>
        <input type="hidden" name="quo&quot;te" value="escaped">
        <button name="submit" value="go" formenctype="multipart/form-data">Send</button>
        <button name="submit" value="skip">Skip</button>
      </form>"#
            .to_owned(),
        vec![("POST /relay ", "/submitted".to_owned())],
    )
    .await?;
    let browser = Browser::open(&server.url("/form"), EnvProxyConfig::default(), false).await?;
    let dir = PrivateFiles::new()?;
    let binary = b"generated private marker\x00\xff\r\n\x80";
    let first = dir.write("a.bin", binary)?;
    let second = dir.write("b.bin", b"\x01\n\x02")?;
    browser
        .act(vec![browser.upload("Files", vec![first.clone(), second])])
        .await?;
    fs::write(&first, b"replacement must not be read")?;
    let page = browser
        .driver
        .snapshot(&browser.hand, &SnapshotRequest::default())
        .await?;
    assert!(page.text.contains("a.bin, b.bin"));
    assert!(!page.text.contains(&first) && !page.text.contains("generated private marker"));
    browser.act(vec![browser.click("Send")]).await?;
    let requests = server.requests.lock().await;
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[1].line.trim_end(), "POST /relay HTTP/1.1");
    assert_eq!(requests[2].line.trim_end(), "POST /submitted HTTP/1.1");
    let boundary = requests[1]
        .content_type
        .strip_prefix("multipart/form-data; boundary=")
        .ok_or("missing multipart boundary")?;
    let mut expected = Vec::new();
    for (disposition, mime, data) in [
        (r#"name="memo""#, "", b"line 1\r\nline 2".as_slice()),
        (
            r#"name="asset"; filename="a.bin""#,
            "Content-Type: application/octet-stream\r\n",
            binary.as_slice(),
        ),
        (
            r#"name="asset"; filename="b.bin""#,
            "Content-Type: application/octet-stream\r\n",
            b"\x01\n\x02".as_slice(),
        ),
        (
            r#"name="empty"; filename="""#,
            "Content-Type: application/octet-stream\r\n",
            b"".as_slice(),
        ),
        (r#"name="checked""#, "", b"yes".as_slice()),
        (r#"name="quo%22te""#, "", b"escaped".as_slice()),
        (r#"name="submit""#, "", b"go".as_slice()),
    ] {
        expected.extend_from_slice(
            format!("--{boundary}\r\nContent-Disposition: form-data; {disposition}\r\n{mime}\r\n")
                .as_bytes(),
        );
        expected.extend_from_slice(data);
        expected.extend_from_slice(b"\r\n");
    }
    expected.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    assert_eq!(requests[1].body, expected);
    assert_eq!(requests[2].body, expected);
    assert_eq!(requests[1].content_type, requests[2].content_type);
    let logs = browser
        .driver
        .network_logs(&browser.hand, &NetworkQuery::default())
        .await?;
    let logged = serde_json::to_string(&logs)?;
    assert!(!logged.contains(&first) && !logged.contains("generated private marker"));
    Ok(())
}

#[tokio::test]
async fn missing_required_fields_and_reset_prevent_multipart_requests() -> TestResult {
    let server = Server::start(
        r#"
      <form method="post" action="/submit" enctype="multipart/form-data">
        <input aria-label="File" name="asset" type="file" value="pretend.bin" required>
        <input aria-label="Label" name="label" required>
        <button>Send</button><button type="reset">Reset</button>
      </form>"#
            .to_owned(),
        vec![],
    )
    .await?;
    let browser = Browser::open(&server.url("/form"), EnvProxyConfig::default(), false).await?;
    let dir = PrivateFiles::new()?;
    let path = dir.write("live.bin", b"generated contents")?;
    for (actions, reason) in [
        (vec![browser.click("Send")], "required file selection"),
        (
            vec![browser.upload("File", vec![path]), browser.click("Send")],
            "required value is missing",
        ),
        (
            vec![browser.click("Reset"), browser.click("Send")],
            "required file selection",
        ),
    ] {
        assert!(matches!(
            browser.act(actions).await,
            Err(SahasraError::ProtocolError(msg)) if msg.contains(reason)
        ));
        assert_eq!(server.requests.lock().await.len(), 1);
    }
    Ok(())
}

#[tokio::test]
async fn upload_blocks_cross_origin_targets_replays_and_policy_denials() -> TestResult {
    let other = Server::start(String::new(), vec![]).await?;
    let server = Server::start(
        format!(
            r#"
      <form method="post" enctype="multipart/form-data">
        <input aria-label="File" type="file" name="asset" required>
        <button formaction="{}">Cross</button>
        <button formaction="/relay">Replay</button>
        <button formaction="/policy">Policy</button>
      </form>"#,
            other.url("/cross")
        ),
        vec![
            ("POST /relay ", other.url("/replay")),
            ("POST /policy ", "/denied".to_owned()),
        ],
    )
    .await?;
    let browser = Browser::open(&server.url("/form"), EnvProxyConfig::default(), true).await?;
    let dir = PrivateFiles::new()?;
    browser
        .act(vec![
            browser.upload("File", vec![dir.write("test.bin", b"private")?]),
        ])
        .await?;
    for (button, reason) in [
        ("Cross", "same-origin"),
        ("Replay", "same-origin"),
        ("Policy", "fixture URL policy"),
    ] {
        assert!(matches!(
            browser.act(vec![browser.click(button)]).await,
            Err(SahasraError::NetworkBlocked(msg)) if msg.contains(reason)
        ));
    }
    assert!(other.requests.lock().await.is_empty());
    let requests = server.requests.lock().await;
    assert_eq!(requests.len(), 3);
    assert!(requests[1].line.starts_with("POST /relay "));
    assert!(requests[2].line.starts_with("POST /policy "));
    Ok(())
}

#[tokio::test]
async fn literal_loopback_file_body_never_uses_an_http_proxy() -> TestResult {
    let destination = Server::start(String::new(), vec![]).await?;
    let proxy = Server::start(
        r#"
      <form method="post" action="/submit" enctype="multipart/form-data">
        <input aria-label="File" type="file" name="asset"><button>Send</button>
      </form>"#
            .to_owned(),
        vec![],
    )
    .await?;
    let browser = Browser::open(
        &destination.url("/form"),
        EnvProxyConfig {
            http_proxy: Some(proxy.origin.clone()),
            ..EnvProxyConfig::default()
        },
        false,
    )
    .await?;
    let dir = PrivateFiles::new()?;
    assert!(matches!(
        browser.act(vec![browser.upload("File", vec![dir.write("test.bin", b"private")?]), browser.click("Send")]).await,
        Err(SahasraError::NetworkBlocked(msg)) if msg.contains("direct connection")
    ));
    assert!(destination.requests.lock().await.is_empty());
    assert_eq!(proxy.requests.lock().await.len(), 1);
    Ok(())
}

#[tokio::test]
async fn file_selection_limits_are_aggregate_and_updates_are_atomic() -> TestResult {
    let server = Server::start(
        r#"
      <input aria-label="First" type="file">
      <input aria-label="Second" type="file" multiple>
      <input aria-label="Disabled" type="file" disabled>
    "#
        .to_owned(),
        vec![],
    )
    .await?;
    let browser = Browser::open(&server.url("/form"), EnvProxyConfig::default(), false).await?;
    let dir = PrivateFiles::new()?;
    let max = 4 * 1024 * 1024;
    let first = dir.sized("first.bin", max)?;
    let second = dir.sized("second.bin", max)?;
    let extra = dir.write("extra.bin", b"x")?;
    let disabled = browser
        .act(vec![browser.upload("Disabled", vec![String::new()])])
        .await;
    assert!(matches!(
        disabled,
        Err(SahasraError::TargetNotActionable(_))
    ));
    browser
        .act(vec![
            browser.upload("First", vec![first.clone()]),
            browser.upload("Second", vec![second.clone()]),
        ])
        .await?;
    for (control, paths, reason) in [
        ("First", vec![first, extra.clone()], "multiple file input"),
        ("First", vec![dir.sized("too-big.bin", max + 1)?], "4 MiB"),
        ("Second", vec![second, extra], "8 MiB per-Hand limit"),
        ("Second", vec![String::new(); 32], "32-file Hand limit"),
    ] {
        let failed = browser.act(vec![browser.upload(control, paths)]).await;
        assert!(matches!(failed, Err(SahasraError::InvalidConfig(msg))
            if msg.contains(reason) && !msg.contains("eco-multipart-")));
    }
    let page = browser
        .driver
        .snapshot(&browser.hand, &SnapshotRequest::default())
        .await?;
    assert!(
        page.nodes
            .iter()
            .any(|node| node.name == "First" && node.value.as_deref() == Some("first.bin"))
    );
    assert!(
        page.nodes
            .iter()
            .any(|node| node.name == "Second" && node.value.as_deref() == Some("second.bin"))
    );
    assert_eq!(server.requests.lock().await.len(), 1);
    Ok(())
}
