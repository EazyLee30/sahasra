//! Keyboard actions against an isolated local headless Chrome page.

use std::fs;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use sahasra_core::{
    ActKind, ActRequest, ActResponse, HandId, SahasraError, SahasraResult, SnapshotRequest,
};
use sahasra_proto::{BrowserDriver, ChromiumCdpDriver, discover_ws_debugger_url};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const FIXTURE: &str = r#"<!doctype html>
<meta charset="utf-8">
<button id="before">Before</button>
<label>Editor <input id="editor" value="select this"></label>
<button id="after">After</button>
<script>
  window.keys = [];
  for (const type of ['keydown', 'keyup']) {
    document.addEventListener(type, e => {
      keys.push([e.type, e.key, e.code, e.ctrlKey, e.metaKey, e.shiftKey]);
    });
  }
</script>"#;

fn chrome_binary() -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mac_chrome = PathBuf::from("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome");
    std::iter::once(mac_chrome)
        .chain(std::env::split_paths(&path).flat_map(|dir| {
            [
                "google-chrome",
                "google-chrome-stable",
                "chromium",
                "chromium-browser",
                "chrome.exe",
            ]
            .map(|name| dir.join(name))
        }))
        .find(|path| path.is_file())
}

struct Chrome {
    profile: PathBuf,
    child: Option<Child>,
}

impl Chrome {
    fn launch(bin: PathBuf) -> TestResult<Self> {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let profile =
            std::env::temp_dir().join(format!("sahasra-key-chords-{}-{nanos}", std::process::id()));
        fs::create_dir(&profile)?;
        let mut chrome = Self {
            profile,
            child: None,
        };
        let mut command = Command::new(bin);
        command
            .args([
                "--headless=new",
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-background-networking",
                "--disable-component-extensions-with-background-pages",
                "--disable-default-apps",
                "--disable-sync",
                "--use-mock-keychain",
                "--password-store=basic",
                "--remote-debugging-port=0",
            ])
            .arg(format!("--user-data-dir={}", chrome.profile.display()))
            .arg("about:blank")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(fs::File::create(
                chrome.profile.join("chrome.stderr"),
            )?));
        if cfg!(target_os = "linux") {
            command.arg("--disable-dev-shm-usage");
            if std::env::var_os("CI").is_some()
                || std::env::var("SAHASRA_CHROMIUM_NO_SANDBOX").as_deref() == Ok("1")
            {
                command.arg("--no-sandbox");
            }
        }
        chrome.child = Some(command.spawn()?);
        Ok(chrome)
    }

    async fn connect(&mut self) -> TestResult<ChromiumCdpDriver> {
        let port_file = self.profile.join("DevToolsActivePort");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        let child = self.child.as_mut().ok_or("Chrome was not started")?;
        loop {
            if let Ok(contents) = fs::read_to_string(&port_file)
                && let Some(port) = contents
                    .lines()
                    .next()
                    .and_then(|line| line.parse::<u16>().ok())
                && let Ok(ws_url) = discover_ws_debugger_url(&format!("127.0.0.1:{port}")).await
                && ws_url.contains("/devtools/page/")
            {
                return Ok(ChromiumCdpDriver::connect(ws_url).await?);
            }
            if child.try_wait()?.is_some() || tokio::time::Instant::now() >= deadline {
                let stderr = fs::read_to_string(self.profile.join("chrome.stderr"))?;
                return Err(format!("Chrome DevTools did not become ready\n{stderr}").into());
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }
}

impl Drop for Chrome {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = fs::remove_dir_all(&self.profile);
    }
}

async fn act(
    driver: &ChromiumCdpDriver,
    hand: &HandId,
    action: ActKind,
) -> SahasraResult<ActResponse> {
    driver
        .act(
            hand,
            &ActRequest {
                actions: vec![action],
            },
        )
        .await
}

async fn eval(driver: &ChromiumCdpDriver, hand: &HandId, expression: &str) -> TestResult<Value> {
    let result = act(
        driver,
        hand,
        ActKind::Eval {
            expression: expression.to_owned(),
        },
    )
    .await?;
    result
        .eval_results
        .into_iter()
        .next()
        .ok_or_else(|| "missing evaluation result".into())
}

fn key(key: &str) -> ActKind {
    ActKind::Key {
        key: key.to_owned(),
    }
}

#[tokio::test]
async fn real_chromium_key_chords() -> TestResult {
    let bin = std::env::var_os("SAHASRA_CHROMIUM_BIN")
        .map(PathBuf::from)
        .or_else(chrome_binary);
    let Some(bin) = bin else {
        if std::env::var("SAHASRA_E2E_CHROME_REQUIRED").as_deref() == Ok("1") {
            return Err("Chrome/Chromium is required; set SAHASRA_CHROMIUM_BIN".into());
        }
        eprintln!("SKIP real_chromium_key_chords: no Chrome/Chromium binary found");
        return Ok(());
    };

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/", listener.local_addr()?);
    let fixture_task = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut request = [0; 4096];
                if let Ok(Ok(1..)) =
                    tokio::time::timeout(Duration::from_secs(2), stream.read(&mut request)).await
                {
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{FIXTURE}",
                        FIXTURE.len()
                    );
                    let _ = stream.write_all(response.as_bytes()).await;
                }
            });
        }
    });

    let mut chrome = Chrome::launch(bin)?;
    let driver = chrome.connect().await?;
    driver.navigate(&url).await?;
    let hand = HandId::new("h1");
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(Value::Bool(true)) = eval(&driver, &hand, "Array.isArray(window.keys)").await
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await?;

    verify_select_all_and_type(&driver, &hand).await?;
    verify_reverse_tab_and_invalid_names(&driver, &hand).await?;

    driver.close().await?;
    fixture_task.abort();
    Ok(())
}

async fn verify_select_all_and_type(driver: &ChromiumCdpDriver, hand: &HandId) -> TestResult {
    let mac = cfg!(target_os = "macos");
    if mac {
        // An explicit Control chord still emits Control on macOS.
        assert_eq!(act(driver, hand, key("Control+a")).await?.applied, 1);
        assert_eq!(
            eval(driver, hand, "keys.splice(0)").await?,
            json!([
                ["keydown", "Control", "ControlLeft", true, false, false],
                ["keydown", "a", "KeyA", true, false, false],
                ["keyup", "a", "KeyA", true, false, false],
                ["keyup", "Control", "ControlLeft", false, false, false]
            ])
        );
    }
    eval(
        driver,
        hand,
        "editor.focus(); editor.setSelectionRange(3, 3); true",
    )
    .await?;

    let (select_all, modifier) = if mac {
        ("Cmd+a", "Meta")
    } else {
        ("Control+a", "Control")
    };
    let modifier_code = format!("{modifier}Left");
    let result = act(driver, hand, key(select_all)).await?;
    assert_eq!(result.applied, 1);
    assert_eq!(
        eval(
            driver,
            hand,
            "[editor.selectionStart, editor.selectionEnd, editor.value]"
        )
        .await?,
        json!([0, 11, "select this"])
    );
    assert_eq!(
        eval(driver, hand, "keys.splice(0)").await?,
        json!([
            ["keydown", modifier, &modifier_code, !mac, mac, false],
            ["keydown", "a", "KeyA", !mac, mac, false],
            ["keyup", "a", "KeyA", !mac, mac, false],
            ["keyup", modifier, &modifier_code, false, false, false]
        ])
    );

    // Type still replaces the selection through the normal action, including Unicode.
    let snap = driver.snapshot(hand, &SnapshotRequest::default()).await?;
    let handle = snap
        .nodes
        .iter()
        .find(|n| n.role == "textbox" && n.name == "Editor")
        .ok_or("missing Editor textbox in snapshot")?
        .handle
        .clone();
    let result = act(
        driver,
        hand,
        ActKind::Type {
            handle,
            text: "café".to_owned(),
            submit: false,
        },
    )
    .await?;
    assert_eq!(result.applied, 1);
    assert_eq!(eval(driver, hand, "editor.value").await?, "café");
    Ok(())
}

async fn verify_reverse_tab_and_invalid_names(
    driver: &ChromiumCdpDriver,
    hand: &HandId,
) -> TestResult {
    // A reverse Tab really changes focus, and the following Tab has no Shift flag.
    eval(driver, hand, "keys.length = 0; editor.focus(); true").await?;
    let result = act(driver, hand, key("Shift+Tab")).await?;
    assert_eq!(result.applied, 1);
    assert_eq!(
        eval(driver, hand, "document.activeElement.id").await?,
        "before"
    );
    assert_eq!(act(driver, hand, key("Tab")).await?.applied, 1);
    assert_eq!(
        eval(driver, hand, "document.activeElement.id").await?,
        "editor"
    );
    assert_eq!(
        eval(driver, hand, "keys.splice(0)").await?,
        json!([
            ["keydown", "Shift", "ShiftLeft", false, false, true],
            ["keydown", "Tab", "Tab", false, false, true],
            ["keyup", "Tab", "Tab", false, false, true],
            ["keyup", "Shift", "ShiftLeft", false, false, false],
            ["keydown", "Tab", "Tab", false, false, false],
            ["keyup", "Tab", "Tab", false, false, false]
        ])
    );

    for invalid in ["NotAKey", "Control+", "Shift+Shift+Tab"] {
        let result = act(driver, hand, key(invalid)).await;
        assert!(
            matches!(result, Err(SahasraError::InvalidConfig(_))),
            "{invalid}: {result:?}"
        );
    }
    assert_eq!(eval(driver, hand, "keys").await?, json!([]));
    assert_eq!(
        eval(driver, hand, "document.activeElement.id").await?,
        "editor"
    );

    Ok(())
}
