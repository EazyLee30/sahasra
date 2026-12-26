//! Crash recovery for a dedicated, test-owned daemon. Never send signals to a
//! PID discovered by process inspection. Verify and retain a CDP connection
//! to the test browser before terminating its parent.

use std::net::Ipv4Addr;
use std::os::unix::process::ExitStatusExt as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::body::Bytes;
use axum::http::Request;
use http_body_util::{BodyExt as _, Empty};
use hyper_util::rt::TokioIo;
use sahasra_core::ExecutionOutcome;
use sahasra_proto::CdpClient;
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio::process::Command;
use tokio::time::{sleep, timeout};

use super::{Daemon, Fixture, LIMIT, TestResult, chrome, private_home};

const CDP_LIMIT: Duration = Duration::from_secs(3);

struct OwnedBrowser {
    cdp: CdpClient,
    group: u32,
    processes: Vec<u32>,
    profile: PathBuf,
}

async fn browser_endpoint(port: u16) -> TestResult<String> {
    let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await?;
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream)).await?;
    let req = Request::builder()
        .uri("/json/version")
        .header("Host", format!("127.0.0.1:{port}"))
        .header("Connection", "close")
        .body(Empty::<Bytes>::new())?;
    let exchange = async move {
        let reply = sender.send_request(req).await?;
        Ok::<_, hyper::Error>(reply.into_body().collect().await?.to_bytes())
    };
    let (body, ()) = tokio::try_join!(exchange, conn)?;
    let version: Value = serde_json::from_slice(&body)?;
    let prefix = format!("ws://127.0.0.1:{port}/devtools/browser/");
    let endpoint = version["webSocketDebuggerUrl"]
        .as_str()
        .filter(|url| url.starts_with(&prefix))
        .ok_or("test browser did not expose its local browser endpoint")?;
    Ok(endpoint.to_owned())
}

impl OwnedBrowser {
    async fn attach(home: &Path, daemon: &Daemon, pid: u32) -> TestResult<Self> {
        let group = daemon.child.id().ok_or("test daemon already exited")?;
        let output = Command::new("/bin/ps")
            .args(["-ww", "-p", &pid.to_string(), "-o", "ppid=,pgid=,command="])
            .output()
            .await?;
        if !output.status.success() {
            return Err("cannot inspect the reported browser child".into());
        }
        let command = String::from_utf8(output.stdout)?;
        let mut fields = command.split_whitespace();
        let mut number = || fields.next().and_then(|s| s.parse::<u32>().ok());
        if number() != Some(group) || number() != Some(group) {
            return Err("browser parent or process group differs from the test daemon".into());
        }
        let arg = |prefix: &str| {
            command
                .split_whitespace()
                .find_map(|v| v.strip_prefix(prefix))
        };
        let profile =
            PathBuf::from(arg("--user-data-dir=").ok_or("missing private browser profile")?);
        let directory = home.join("enclaves/default/profiles");
        if profile.parent() != Some(directory.as_path())
            || !std::fs::symlink_metadata(&profile)?.is_dir()
            || !profile.canonicalize()?.starts_with(home.canonicalize()?)
        {
            return Err("browser profile is outside the test home".into());
        }
        let port: u16 = arg("--remote-debugging-port=")
            .ok_or("missing local debugging port")?
            .parse()?;
        let endpoint = timeout(CDP_LIMIT, browser_endpoint(port)).await??;
        let cdp = timeout(CDP_LIMIT, CdpClient::connect(endpoint)).await??;
        let info = cdp
            .call_with_timeout("SystemInfo.getProcessInfo", json!({}), CDP_LIMIT)
            .await?;
        let rows = info["processInfo"]
            .as_array()
            .ok_or("cannot identify browser via CDP")?;
        if !rows
            .iter()
            .any(|p| p["type"] == "browser" && p["id"].as_u64() == Some(u64::from(pid)))
        {
            return Err("CDP browser process does not match the isolated child".into());
        }
        let processes = rows
            .iter()
            .filter_map(|p| u32::try_from(p["id"].as_u64()?).ok())
            .collect();
        let owned = Self {
            cdp,
            group,
            processes,
            profile,
        };
        if !owned.any_running().await? {
            return Err("isolated process tracking unavailable".into());
        }
        Ok(owned)
    }

    // Only numeric process metadata. Check the dedicated process group and
    // any Chromium helpers that the verified browser identified outside it.
    async fn any_running(&self) -> TestResult<bool> {
        let ps = Command::new("/bin/ps")
            .args(["-axo", "pid=,pgid=,state="])
            .output()
            .await?;
        if !ps.status.success() {
            return Err("cannot verify isolated process cleanup".into());
        }
        Ok(String::from_utf8(ps.stdout)?.lines().any(|line| {
            let mut fields = line.split_whitespace();
            let pid = fields.next().and_then(|v| v.parse::<u32>().ok());
            let group = fields.next().and_then(|v| v.parse::<u32>().ok());
            let zombie = fields.next().is_some_and(|state| state.starts_with('Z'));
            !zombie
                && (group == Some(self.group) || pid.is_some_and(|id| self.processes.contains(&id)))
        }))
    }

    async fn close(self) -> TestResult {
        // Browser.close can close the socket before replying. Verify the real
        // process exits before removing its disposable profile.
        let _ = self
            .cdp
            .call_with_timeout("Browser.close", json!({}), CDP_LIMIT)
            .await;
        let _ = self.cdp.close().await;
        timeout(LIMIT, async {
            while self.any_running().await? {
                sleep(Duration::from_millis(30)).await;
            }
            Ok::<_, Box<dyn std::error::Error>>(())
        })
        .await??;
        std::fs::remove_dir_all(self.profile)?;
        Ok(())
    }
}

#[tokio::test]
#[ignore = "requires dedicated real Chromium, daemon and Unix process inspection"]
async fn sigkill_after_click_keeps_the_prefix_and_rejects_replay_after_restart() -> TestResult {
    let Some(chrome) = chrome()? else {
        return Ok(());
    };
    let home = private_home()?;
    let page = Fixture::start().await?;
    let mut daemon = Daemon::start(home.path(), &chrome).await?;
    let setup = async {
        let (base, _, client, pid) = daemon.begin(&page).await?;
        let browser = OwnedBrowser::attach(home.path(), &daemon, pid).await?;
        let before = daemon.progress(&base, &page).await?;
        Ok::<_, Box<dyn std::error::Error>>((base, client, browser, before))
    }
    .await;
    let (base, client, browser, before) = match setup {
        Ok(verified) => verified,
        Err(error) => {
            daemon.stop().await?;
            return Err(error);
        }
    };
    // This retained Child handle is the only signal target. Keep both the raw
    // request and the delayed HTTP receipt open until the process has exited.
    if let Err(error) = daemon.child.start_kill() {
        daemon.stop().await?;
        return Err(error.into());
    }
    let exit = timeout(LIMIT, daemon.child.wait()).await;
    drop(client);
    page.release.cancel();
    browser.close().await?;
    assert_eq!(exit??.signal(), Some(9));

    // No graceful-shutdown hook or manual socket/database repair.
    let fresh = Daemon::start(home.path(), &chrome).await?;
    let probe = async {
        let recovered = fresh.progress(&base, &page).await?;
        let (current, button, _) = fresh.open_page(&page).await?;
        fresh.reject_replay(&current, &button, &page).await?;
        let after = fresh.progress(&base, &page).await?;
        Ok::<_, Box<dyn std::error::Error>>((recovered, after))
    }
    .await;
    fresh.stop().await?;
    let (recovered, after) = probe?;
    assert_eq!(before, recovered);
    assert_eq!(recovered, after);
    assert_eq!(recovered.outcome, ExecutionOutcome::Unknown);
    assert_eq!(recovered.completed_steps, 1);
    assert_eq!(recovered.failed_step, None);
    assert_eq!(recovered.evidence, None);
    assert_eq!(page.writes.load(Ordering::SeqCst), 1);
    eprintln!(
        "sigkill outcome=Unknown steps=1 writes=1 duplicate_status=409 browser_cleanup=verified"
    );
    Ok(())
}
