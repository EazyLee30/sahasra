use std::collections::VecDeque;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use sahasra_core::downloads::{
    BrowserDownload, BrowserDownloadContent, BrowserDownloadState, MAX_BROWSER_DOWNLOAD_BYTES,
};
use sahasra_core::{DaemonEvent, HandId, SahasraError, SahasraResult};
use sahasra_proto::{CdpClient, CdpEvent};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::AsyncReadExt as _;
use tokio::sync::{Mutex, broadcast};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use url::Url;
use uuid::Uuid;

const MAX_ENTRIES: usize = 4;
const TRANSFER_TIMEOUT: Duration = Duration::from_secs(60);
const RETENTION: Duration = Duration::from_secs(300);
const CDP_TIMEOUT: Duration = Duration::from_secs(3);

fn attachment_address(raw: &str) -> Option<Url> {
    let (_, rest) = raw.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.is_empty()
        || authority.contains('@')
        || raw.contains('\\')
        || raw.bytes().any(|b| b.is_ascii_control())
    {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    if !url.username().is_empty() || url.password().is_some() || url.port() == Some(0) {
        return None;
    }
    match url.scheme() {
        "https" if url.host().is_some() => Some(url),
        "http" => {
            // The URL parser also accepts integer, hexadecimal and abbreviated IPv4
            // spellings. Plain HTTP requires an actual IP address literal.
            let host = if let Some(bracketed) = authority.strip_prefix('[') {
                bracketed.split_once(']')?.0
            } else {
                authority.split(':').next()?
            };
            host.parse::<IpAddr>().ok()?.is_loopback().then_some(url)
        }
        _ => None,
    }
}

pub(crate) fn attachment_url(page_url: &str, download_url: &str) -> SahasraResult<Url> {
    let page = attachment_address(page_url);
    let download = attachment_address(download_url);
    match (page, download) {
        (Some(page), Some(download))
            if page.origin() == download.origin()
                && download.fragment().is_none()
                && download.as_str().len() <= 2048 =>
        {
            Ok(download)
        }
        _ => Err(SahasraError::PolicyDenied(
            "downloads require a same-origin HTTPS URL or literal loopback HTTP without credentials"
                .to_owned(),
        )),
    }
}

fn capture_error() -> SahasraError {
    SahasraError::ProtocolError("controlled download session is unavailable".to_owned())
}

fn storage_error(_: std::io::Error) -> SahasraError {
    // Filesystem and CDP errors can contain the private daemon paths.
    SahasraError::Internal("controlled download storage is unavailable".to_owned())
}

fn not_found() -> SahasraError {
    SahasraError::HandNotFound("download does not belong to this Hand or has expired".to_owned())
}

struct Entry {
    info: BrowserDownload,
    path: Option<PathBuf>,
    expires: Instant,
}

struct Active {
    directory: TempDir,
    url: Url,
    frame_id: String,
    expires: Instant,
    approved_length: Option<u64>,
    guid: Option<String>,
    browser_allowed: bool,
}

struct CaptureState {
    hand_id: HandId,
    events: broadcast::Sender<DaemonEvent>,
    directory: TempDir,
    entries: VecDeque<Entry>,
    active: Option<Active>,
}

impl CaptureState {
    fn emit(&self, download: BrowserDownload) {
        let _ = self.events.send(DaemonEvent::HandDownloadChanged {
            hand_id: self.hand_id.clone(),
            download,
            timestamp: chrono::Utc::now(),
        });
    }

    async fn discard_front(&mut self) -> SahasraResult<()> {
        if let Some(path) = self.entries.front().and_then(|entry| entry.path.as_ref())
            && let Err(err) = tokio::fs::remove_file(path).await
            && err.kind() != std::io::ErrorKind::NotFound
        {
            return Err(storage_error(err));
        }
        self.entries.pop_front();
        Ok(())
    }

    async fn purge(&mut self) {
        while self
            .entries
            .front()
            .is_some_and(|entry| entry.expires <= Instant::now())
        {
            if self.discard_front().await.is_err() {
                break;
            }
        }
    }

    fn entry(&self, id: &str) -> SahasraResult<&Entry> {
        self.entries
            .iter()
            .find(|entry| entry.info.download_id == id && entry.expires > Instant::now())
            .ok_or_else(not_found)
    }
}

struct CaptureCdp {
    browser: CdpClient,
    page: CdpClient,
    context_id: Option<String>,
}

impl CaptureCdp {
    async fn behavior(&self, directory: Option<&Path>) -> SahasraResult<()> {
        let mut args = json!({
            "behavior": if directory.is_some() { "allowAndName" } else { "deny" },
            "eventsEnabled": true,
        });
        if let Some(id) = &self.context_id {
            args["browserContextId"] = json!(id);
        }
        if let Some(path) = directory {
            args["downloadPath"] = json!(path.to_str().ok_or_else(capture_error)?);
        }
        self.browser
            .call("Browser.setDownloadBehavior", args)
            .await
            .map_err(|_| capture_error())?;
        Ok(())
    }

    async fn cancel_guid(&self, guid: &str) -> SahasraResult<()> {
        let mut args = json!({ "guid": guid });
        if let Some(id) = &self.context_id {
            args["browserContextId"] = json!(id);
        }
        self.browser
            .call("Browser.cancelDownload", args)
            .await
            .map_err(|_| capture_error())?;
        Ok(())
    }

    async fn disarm(&self, active: &mut Active) {
        if active.browser_allowed && self.behavior(None).await.is_err() {
            // The dedicated CDP session owns this behavior override.
            let _ = self.browser.close().await;
        }
        active.browser_allowed = false;
    }

    async fn finish(
        &self,
        state: &mut CaptureState,
        mut active: Active,
        reason: Option<&str>,
        path: Option<PathBuf>,
    ) -> Option<BrowserDownload> {
        self.disarm(&mut active).await;
        if reason.is_some()
            && let Some(guid) = &active.guid
        {
            let _ = self.cancel_guid(guid).await;
        }
        if self.page.call("Fetch.disable", json!({})).await.is_err() {
            let _ = self.page.close().await;
        }
        drop(active);
        let entry = state.entries.back_mut()?;
        entry.info.state = if reason.is_some() {
            BrowserDownloadState::Canceled
        } else {
            BrowserDownloadState::Completed
        };
        entry.info.reason = reason.map(str::to_owned);
        entry.path = path;
        entry.expires = Instant::now() + RETENTION;
        let info = entry.info.clone();
        state.emit(info.clone());
        Some(info)
    }

    async fn response(&self, state: &mut CaptureState, mut active: Active, event: &CdpEvent) {
        let params = &event.params;
        let Some(request_id) = params["requestId"].as_str() else {
            state.active = Some(active);
            return;
        };
        let args = json!({ "requestId": request_id });
        // While Chrome can write to the staging directory, only the first header-checked
        // response may proceed through our interception pattern.
        if active.approved_length.is_some() {
            self.abort_response(request_id).await;
            state.active = Some(active);
            return;
        }
        if params["request"]["url"].as_str() != Some(active.url.as_str())
            || params["frameId"].as_str() != Some(active.frame_id.as_str())
            || params["request"]["method"].as_str() != Some("GET")
        {
            let _ = self.page.call("Fetch.continueRequest", args).await;
            state.active = Some(active);
            return;
        }
        let reason = match response_length(params) {
            Ok(length) => {
                // Track permission even if the RPC times out after Chrome applied it.
                active.browser_allowed = true;
                if self.behavior(Some(active.directory.path())).await.is_ok()
                    && self.page.call("Fetch.continueResponse", args).await.is_ok()
                {
                    active.approved_length = Some(length);
                    state.active = Some(active);
                    return;
                }
                "browser_rejected"
            }
            Err(reason) => reason,
        };
        self.disarm(&mut active).await;
        self.abort_response(request_id).await;
        self.finish(state, active, Some(reason), None).await;
    }

    async fn abort_response(&self, request_id: &str) {
        let _ = self
            .page
            .call(
                "Fetch.failRequest",
                json!({ "requestId": request_id, "errorReason": "Aborted" }),
            )
            .await;
    }

    async fn browser_event(&self, state: &mut CaptureState, mut active: Active, event: &CdpEvent) {
        let params = &event.params;
        let Some(guid) = params["guid"].as_str().filter(|id| valid_guid(id)) else {
            state.active = Some(active);
            return;
        };
        if event.method == "Browser.downloadWillBegin" {
            if active.approved_length.is_some()
                && active.guid.is_none()
                && params["frameId"].as_str() == Some(active.frame_id.as_str())
                && params["url"].as_str() == Some(active.url.as_str())
            {
                active.guid = Some(guid.to_owned());
                if let Some(entry) = state.entries.back_mut() {
                    entry.info.state = BrowserDownloadState::InProgress;
                    entry.info.total_bytes = active.approved_length;
                    if active.url.query().is_none() {
                        entry.info.suggested_name =
                            params["suggestedFilename"].as_str().and_then(display_name);
                    }
                    let info = entry.info.clone();
                    state.emit(info);
                }
            } else if active.browser_allowed && active.guid.as_deref() != Some(guid) {
                // Browser events are global. The RPC itself is scoped to our context.
                let _ = self.cancel_guid(guid).await;
            }
        } else if event.method == "Browser.downloadProgress" && active.guid.as_deref() == Some(guid)
        {
            let received = params["receivedBytes"].as_u64().unwrap_or_default();
            let progress = params["state"].as_str();
            if received > 0 {
                self.disarm(&mut active).await;
            }
            let Some(entry) = state.entries.back_mut() else {
                return;
            };
            entry.info.received_bytes = received.min(MAX_BROWSER_DOWNLOAD_BYTES);
            if received > active.approved_length.unwrap_or_default() {
                self.finish(state, active, Some("size_limit"), None).await;
                return;
            }
            if progress == Some("completed") {
                let target = state.directory.path().join(&entry.info.download_id);
                let source = active.directory.path().join(guid);
                let verified = tokio::fs::symlink_metadata(&source)
                    .await
                    .is_ok_and(|meta| {
                        meta.is_file()
                            && meta.len() == received
                            && Some(meta.len()) == active.approved_length
                    });
                let retained = verified && tokio::fs::rename(source, &target).await.is_ok();
                let (reason, path) = if retained {
                    (None, Some(target))
                } else {
                    (Some("artifact_unavailable"), None)
                };
                self.finish(state, active, reason, path).await;
                return;
            }
            if progress == Some("canceled") {
                self.finish(state, active, Some("browser_canceled"), None)
                    .await;
                return;
            }
        }
        state.active = Some(active);
    }
}

fn valid_guid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
        && Uuid::parse_str(value).is_ok()
}

fn display_name(value: &str) -> Option<String> {
    let name = value.rsplit(['/', '\\']).next()?;
    let name: String = name
        .chars()
        .take(80)
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = name.trim_matches(['.', ' ']);
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn response_length(params: &Value) -> Result<u64, &'static str> {
    let status = params["responseStatusCode"].as_u64();
    if params["redirectedRequestId"].is_string()
        || status.is_some_and(|status| (300..400).contains(&status))
    {
        return Err("redirect_not_allowed");
    }
    if status != Some(200) {
        return Err("response_not_supported");
    }
    let headers = params["responseHeaders"]
        .as_array()
        .ok_or("response_not_supported")?;
    let mut length = None;
    let mut attachment = false;
    for header in headers {
        let name = header["name"].as_str().unwrap_or_default();
        let value = header["value"].as_str().unwrap_or_default().trim();
        if name.eq_ignore_ascii_case("Content-Length") {
            if length.is_some() {
                return Err("response_not_supported");
            }
            length = Some(value.parse::<u64>().map_err(|_| "response_not_supported")?);
        } else if name.eq_ignore_ascii_case("Content-Disposition") {
            attachment = value
                .split(';')
                .next()
                .is_some_and(|kind| kind.trim().eq_ignore_ascii_case("attachment"));
        } else if name.eq_ignore_ascii_case("Transfer-Encoding")
            || (name.eq_ignore_ascii_case("Content-Encoding")
                && !value.eq_ignore_ascii_case("identity"))
        {
            return Err("response_not_supported");
        }
    }
    match (attachment, length) {
        (true, Some(length)) if length <= MAX_BROWSER_DOWNLOAD_BYTES => Ok(length),
        (true, Some(_)) => Err("size_limit"),
        _ => Err("response_not_supported"),
    }
}

pub(crate) struct HandDownloads {
    cdp: Arc<CaptureCdp>,
    state: Arc<Mutex<CaptureState>>,
    stop: CancellationToken,
    task: JoinHandle<()>,
}

fn download_busy() -> SahasraError {
    SahasraError::InvalidConfig(
        "cancel the current download or wait for it to finish before enabling another".to_owned(),
    )
}

impl HandDownloads {
    pub(crate) async fn open(
        hand_id: HandId,
        events: broadcast::Sender<DaemonEvent>,
        profile: &Path,
        browser_ws: &str,
        page_ws: &str,
        context_id: Option<String>,
    ) -> SahasraResult<Self> {
        let directory = tempfile::Builder::new()
            .prefix("controlled-downloads-")
            .tempdir_in(profile)
            .map_err(storage_error)?;
        let state = Arc::new(Mutex::new(CaptureState {
            hand_id,
            events,
            directory,
            entries: VecDeque::new(),
            active: None,
        }));
        Self::connect(state, browser_ws, page_ws, context_id).await
    }

    async fn connect(
        state: Arc<Mutex<CaptureState>>,
        browser_ws: &str,
        page_ws: &str,
        context_id: Option<String>,
    ) -> SahasraResult<Self> {
        let browser = CdpClient::connect_with_timeout(browser_ws, CDP_TIMEOUT)
            .await
            .map_err(|_| capture_error())?;
        let page = CdpClient::connect_with_timeout(page_ws, CDP_TIMEOUT)
            .await
            .map_err(|_| capture_error())?;
        let cdp = Arc::new(CaptureCdp {
            browser,
            page,
            context_id,
        });
        let browser_events = cdp.browser.subscribe_events();
        let page_events = cdp.page.subscribe_events();
        cdp.page
            .call("Page.enable", json!({}))
            .await
            .map_err(|_| capture_error())?;
        cdp.behavior(None).await?;
        let stop = CancellationToken::new();
        let task = tokio::spawn(run_capture(
            Arc::clone(&state),
            Arc::clone(&cdp),
            page_events,
            browser_events,
            stop.clone(),
        ));
        Ok(Self {
            cdp,
            state,
            stop,
            task,
        })
    }

    /// Fetch interception belongs to one page. Completed artifacts belong to the Hand.
    /// The Hand operation lock serializes rebinding and arming a new transfer.
    pub(crate) async fn bind_page(&mut self, page_ws: &str) -> SahasraResult<()> {
        if self.cdp.page.ws_url() == page_ws
            && !self.cdp.page.is_closed()
            && !self.cdp.browser.is_closed()
            && !self.task.is_finished()
        {
            return Ok(());
        }
        if self.state.lock().await.active.is_some() {
            return Err(download_busy());
        }
        let next = Self::connect(
            Arc::clone(&self.state),
            self.cdp.browser.ws_url(),
            page_ws,
            self.cdp.context_id.clone(),
        )
        .await?;
        let previous = std::mem::replace(self, next);
        previous.shutdown().await;
        Ok(())
    }

    pub(crate) async fn enable(&self, url: Url) -> SahasraResult<BrowserDownload> {
        let mut state = self.state.lock().await;
        if state.active.is_some() {
            return Err(download_busy());
        }
        if self.cdp.browser.is_closed() || self.cdp.page.is_closed() {
            return Err(capture_error());
        }
        let frame_tree = self
            .cdp
            .page
            .call("Page.getFrameTree", json!({}))
            .await
            .map_err(|_| capture_error())?;
        let frame = &frame_tree["frameTree"]["frame"];
        let frame_id = frame["id"].as_str().ok_or_else(capture_error)?.to_owned();
        if frame["unreachableUrl"].is_string() {
            return Err(capture_error());
        }
        attachment_url(frame["url"].as_str().unwrap_or_default(), url.as_str())?;
        state.purge().await;
        if state.entries.len() == MAX_ENTRIES {
            state.discard_front().await?;
        }
        let directory = tempfile::tempdir_in(state.directory.path()).map_err(storage_error)?;
        let info = BrowserDownload {
            download_id: Uuid::new_v4().to_string(),
            state: BrowserDownloadState::Armed,
            suggested_name: None,
            received_bytes: 0,
            total_bytes: None,
            reason: None,
        };
        state.entries.push_back(Entry {
            info: info.clone(),
            path: None,
            expires: Instant::now() + RETENTION,
        });
        let pattern = url
            .as_str()
            .replace('\\', "\\\\")
            .replace('*', "\\*")
            .replace('?', "\\?");
        state.active = Some(Active {
            directory,
            url,
            frame_id,
            expires: Instant::now() + TRANSFER_TIMEOUT,
            approved_length: None,
            guid: None,
            browser_allowed: false,
        });
        if self
            .cdp
            .page
            .call(
                "Fetch.enable",
                json!({
                    "patterns": [{
                        "urlPattern": pattern,
                        "resourceType": "Document",
                        "requestStage": "Response",
                    }],
                }),
            )
            .await
            .is_err()
        {
            if let Some(active) = state.active.take() {
                self.cdp
                    .finish(&mut state, active, Some("browser_rejected"), None)
                    .await;
            }
            return Err(capture_error());
        }
        state.emit(info.clone());
        Ok(info)
    }

    pub(crate) async fn cancel(&self, id: &str) -> SahasraResult<BrowserDownload> {
        let mut state = self.state.lock().await;
        let info = state.entry(id)?.info.clone();
        match info.state {
            BrowserDownloadState::Canceled => Ok(info),
            BrowserDownloadState::Completed => Err(SahasraError::InvalidConfig(
                "this download has already completed".to_owned(),
            )),
            BrowserDownloadState::Armed | BrowserDownloadState::InProgress => {
                let active = state.active.take().ok_or_else(capture_error)?;
                self.cdp
                    .finish(&mut state, active, Some("operator_canceled"), None)
                    .await
                    .ok_or_else(capture_error)
            }
        }
    }

    pub(crate) async fn list(&self) -> Vec<BrowserDownload> {
        let state = self.state.lock().await;
        let now = Instant::now();
        state
            .entries
            .iter()
            .filter(|entry| entry.expires > now)
            .map(|entry| entry.info.clone())
            .collect()
    }

    pub(crate) async fn status(&self, id: &str) -> SahasraResult<BrowserDownload> {
        Ok(self.state.lock().await.entry(id)?.info.clone())
    }

    pub(crate) async fn cancel_active(&self, reason: &str) {
        let mut state = self.state.lock().await;
        if let Some(active) = state.active.take() {
            self.cdp
                .finish(&mut state, active, Some(reason), None)
                .await;
        }
    }

    pub(crate) async fn content(&self, id: &str) -> SahasraResult<BrowserDownloadContent> {
        let state = self.state.lock().await;
        let entry = state.entry(id)?;
        let path = entry.path.as_ref().ok_or_else(|| {
            SahasraError::InvalidConfig(
                "only completed downloads have retrievable bytes".to_owned(),
            )
        })?;
        let file = tokio::fs::File::open(path).await.map_err(storage_error)?;
        let mut bytes = Vec::new();
        file.take(MAX_BROWSER_DOWNLOAD_BYTES + 1)
            .read_to_end(&mut bytes)
            .await
            .map_err(storage_error)?;
        if bytes.len() as u64 != entry.info.received_bytes
            || bytes.len() as u64 > MAX_BROWSER_DOWNLOAD_BYTES
        {
            return Err(capture_error());
        }
        Ok(BrowserDownloadContent {
            byte_len: entry.info.received_bytes,
            data_b64: base64::engine::general_purpose::STANDARD.encode(bytes),
        })
    }

    pub(crate) async fn shutdown(mut self) {
        self.stop.cancel();
        let _ = (&mut self.task).await;
    }
}

impl Drop for HandDownloads {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn run_capture(
    state: Arc<Mutex<CaptureState>>,
    cdp: Arc<CaptureCdp>,
    mut page_events: broadcast::Receiver<CdpEvent>,
    mut browser_events: broadcast::Receiver<CdpEvent>,
    stop: CancellationToken,
) {
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    loop {
        tokio::select! {
            () = stop.cancelled() => break,
            event = page_events.recv() => {
                match event {
                    Ok(event) if event.method == "Fetch.requestPaused" => {
                        let mut state = state.lock().await;
                        if let Some(active) = state.active.take() {
                            cdp.response(&mut state, active, &event).await;
                        }
                    }
                    Ok(event) if event.method == "Page.frameNavigated" && event.params["frame"]["parentId"].is_null() => {
                        let mut state = state.lock().await;
                        if let Some(active) = state.active.take() {
                            cdp.finish(&mut state, active, Some("page_navigated"), None).await;
                        }
                    }
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
            event = browser_events.recv() => {
                match event {
                    Ok(event) if matches!(event.method.as_str(), "Browser.downloadWillBegin" | "Browser.downloadProgress") => {
                        let mut state = state.lock().await;
                        if let Some(active) = state.active.take() {
                            cdp.browser_event(&mut state, active, &event).await;
                        }
                    }
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
            _ = tick.tick() => {
                let mut state = state.lock().await;
                state.purge().await;
                if state.active.as_ref().is_some_and(|active| active.expires <= Instant::now())
                    && let Some(active) = state.active.take()
                {
                    cdp.finish(&mut state, active, Some("timed_out"), None).await;
                }
                if cdp.browser.is_closed() || cdp.page.is_closed() {
                    break;
                }
            }
        }
    }
    {
        let mut guard = state.lock().await;
        if let Some(active) = guard.active.take() {
            let reason = if stop.is_cancelled() {
                "hand_closed"
            } else {
                "browser_disconnected"
            };
            cdp.finish(&mut guard, active, Some(reason), None).await;
        }
    }
    let _ = cdp.page.close().await;
    let _ = cdp.browser.close().await;
    // Continue removing expired artifacts if the browser disconnects while the Hand is still listed.
    loop {
        tokio::select! {
            () = stop.cancelled() => break,
            _ = tick.tick() => state.lock().await.purge().await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{attachment_url, response_length};
    use serde_json::json;

    #[test]
    fn attachment_urls_preserve_signatures_and_compare_effective_origins() {
        let accepted = [
            (
                "https://files.example.test:443/page",
                "https://files.example.test/export?signature=abc%2Fdef&part=1",
            ),
            (
                "https://files.example.test:9443/page",
                "https://files.example.test:9443/export",
            ),
            ("http://127.0.0.1:8000/page", "http://127.0.0.1:8000/export"),
            ("http://[::1]:8000/page", "http://[::1]:8000/export"),
        ];
        for (page, attachment) in accepted {
            assert_eq!(
                attachment_url(page, attachment)
                    .ok()
                    .as_ref()
                    .map(url::Url::as_str),
                Some(attachment)
            );
        }
    }

    #[test]
    fn attachment_urls_reject_credentials_other_origins_and_nonliteral_http() {
        let rejected = [
            ("https://a.test:443/page", "https://a.test:8443/export"),
            ("https://a.test/page", "https://b.test/export"),
            ("https://a.test/page", "http://a.test/export"),
            ("http://a.test/page", "http://a.test/export"),
            ("http://localhost/page", "http://localhost/export"),
            ("http://0x7f000001/page", "http://0x7f000001/export"),
            ("http://127.0.0.1/page", "http://2130706433/export"),
            ("https://alice:secret@a.test/page", "https://a.test/export"),
            ("https://@a.test/page", "https://a.test/export"),
            ("https://a.test/page", "https://alice:secret@a.test/export"),
            ("https://a.test/page", "https://@a.test/export"),
            ("https://a.test/page", "https:///@a.test/export"),
            ("https://a.test/page", "https://a.test/export#secret"),
            ("blob:https://a.test/page", "https://a.test/export"),
        ];
        for (page, attachment) in rejected {
            let error = attachment_url(page, attachment)
                .err()
                .map(|error| error.to_string());
            assert!(
                error.is_some(),
                "unexpected acceptance for {page} and {attachment}"
            );
            assert!(!error.as_deref().unwrap_or_default().contains("secret"));
        }
    }

    #[test]
    fn intercepted_attachment_rejects_redirect_responses_and_redirected_requests() {
        let mut response = json!({
            "responseStatusCode": 200,
            "responseHeaders": [
                { "name": "Content-Disposition", "value": "attachment" },
                { "name": "Content-Length", "value": "5" },
            ],
        });
        assert_eq!(response_length(&response), Ok(5));
        response["responseStatusCode"] = json!(302);
        assert_eq!(response_length(&response), Err("redirect_not_allowed"));
        response["responseStatusCode"] = json!(200);
        response["redirectedRequestId"] = json!("previous-hop");
        assert_eq!(response_length(&response), Err("redirect_not_allowed"));
    }
}
