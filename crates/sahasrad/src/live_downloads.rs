use sahasra_core::downloads::{
    BrowserDownload, BrowserDownloadCommand, BrowserDownloadContent, BrowserDownloadList,
};
use sahasra_proto::BrowserDriver as _;

use super::{
    AuditRecord, EngineMode, HandId, LiveBrowserRuntime, LiveChromiumBackend, LiveHandDriver,
    LiveHandEntry, PolicyAction, SahasraError, SahasraResult, json, poll_browser_ws_url,
    require_inspectable_state, require_running_state,
};
use crate::backend::downloads_unsupported;
use crate::downloads::{HandDownloads, attachment_url};
use std::sync::Arc;
use std::time::Duration;

fn missing_download() -> SahasraError {
    SahasraError::HandNotFound("download does not belong to this Hand or has expired".to_owned())
}

impl LiveBrowserRuntime {
    pub(super) fn downloads(&self) -> SahasraResult<Option<&HandDownloads>> {
        match self {
            Self::Chromium { downloads, .. } | Self::PooledChromium { downloads, .. } => {
                Ok(downloads.as_ref())
            }
            _ => Err(downloads_unsupported()),
        }
    }

    async fn open_downloads(
        &mut self,
        hand_id: HandId,
        events: tokio::sync::broadcast::Sender<sahasra_core::DaemonEvent>,
    ) -> SahasraResult<&HandDownloads> {
        let slot = match self {
            Self::Chromium {
                downloads,
                profile_dir,
                debug_port,
                process,
                driver,
                ..
            } => {
                if let Some(session) = downloads {
                    session.bind_page(driver.client().ws_url()).await?;
                } else {
                    let ws =
                        poll_browser_ws_url(*debug_port, process.as_ref(), Duration::from_secs(3))
                            .await
                            .map_err(|_| {
                                SahasraError::ProtocolError(
                                    "could not discover the controlled download session".to_owned(),
                                )
                            })?;
                    *downloads = Some(
                        HandDownloads::open(
                            hand_id,
                            events,
                            profile_dir,
                            &ws,
                            driver.client().ws_url(),
                            None,
                        )
                        .await?,
                    );
                }
                downloads
            }
            Self::PooledChromium {
                downloads,
                host,
                browser_context_id,
                driver,
                ..
            } => {
                if let Some(session) = downloads {
                    session.bind_page(driver.client().ws_url()).await?;
                } else {
                    *downloads = Some(
                        HandDownloads::open(
                            hand_id,
                            events,
                            &host.profile_dir,
                            host.browser_cdp.ws_url(),
                            driver.client().ws_url(),
                            Some(browser_context_id.clone()),
                        )
                        .await?,
                    );
                }
                downloads
            }
            _ => return Err(downloads_unsupported()),
        };
        slot.as_ref().ok_or_else(downloads_unsupported)
    }
}

impl LiveChromiumBackend {
    async fn inspect_downloads_entry(&self, hand_id: &HandId) -> SahasraResult<Arc<LiveHandEntry>> {
        let req_auth = self.resolve_request_auth().await?;
        let entry = self.get_hand_entry(hand_id).await?;
        let enclave = {
            let meta = entry.meta.read().await;
            require_inspectable_state(meta.summary.state)?;
            if meta.summary.engine_mode != EngineMode::Full {
                return Err(downloads_unsupported());
            }
            meta.summary.enclave.clone()
        };
        self.check_enclave_access(&req_auth, &enclave, None).await?;
        if entry.cancel.is_cancelled() {
            return Err(SahasraError::HandNotFound(entry.hand_id.to_string()));
        }
        Ok(entry)
    }

    pub(super) async fn downloads_list_inner(
        &self,
        hand_id: HandId,
    ) -> SahasraResult<BrowserDownloadList> {
        let entry = self.inspect_downloads_entry(&hand_id).await?;
        let runtime = entry.runtime.read().await;
        let entries = match runtime
            .as_ref()
            .ok_or_else(downloads_unsupported)?
            .downloads()?
        {
            Some(downloads) => downloads.list().await,
            None => Vec::new(),
        };
        Ok(BrowserDownloadList {
            hand_id: entry.hand_id.clone(),
            entries,
        })
    }

    pub(super) async fn download_status_inner(
        &self,
        hand_id: HandId,
        id: String,
    ) -> SahasraResult<BrowserDownload> {
        let entry = self.inspect_downloads_entry(&hand_id).await?;
        let runtime = entry.runtime.read().await;
        runtime
            .as_ref()
            .ok_or_else(downloads_unsupported)?
            .downloads()?
            .ok_or_else(missing_download)?
            .status(&id)
            .await
    }

    pub(super) async fn download_content_inner(
        &self,
        hand_id: HandId,
        id: String,
    ) -> SahasraResult<BrowserDownloadContent> {
        let entry = self.inspect_downloads_entry(&hand_id).await?;
        let runtime = entry.runtime.read().await;
        runtime
            .as_ref()
            .ok_or_else(downloads_unsupported)?
            .downloads()?
            .ok_or_else(missing_download)?
            .content(&id)
            .await
    }

    pub(super) async fn download_control_inner(
        &self,
        hand_id: HandId,
        command: BrowserDownloadCommand,
    ) -> SahasraResult<BrowserDownload> {
        let req_auth = self.resolve_request_auth().await?;
        let entry = self.get_hand_entry(&hand_id).await?;
        let op_guard = entry.op_lock.lock().await;
        if entry.cancel.is_cancelled() {
            return Err(SahasraError::HandNotFound(entry.hand_id.to_string()));
        }
        let (enclave, current_url) = {
            let meta = entry.meta.read().await;
            require_running_state(meta.summary.state)?;
            if meta.summary.engine_mode != EngineMode::Full {
                return Err(downloads_unsupported());
            }
            (meta.summary.enclave.clone(), meta.summary.url.clone())
        };
        let action_name = match &command {
            BrowserDownloadCommand::Enable { .. } => "download_enable",
            BrowserDownloadCommand::Cancel { .. } => "download_cancel",
        };
        self.check_enclave_access(
            &req_auth,
            &enclave,
            Some(&PolicyAction::ExecuteAction {
                action_name: action_name.to_owned(),
                url: current_url,
            }),
        )
        .await
        .map_err(|error| match error {
            SahasraError::PolicyDenied(_) => SahasraError::PolicyDenied(
                "download action was denied by enclave policy".to_owned(),
            ),
            _ => SahasraError::Internal("could not evaluate download policy".to_owned()),
        })?;
        let approved_url = if let BrowserDownloadCommand::Enable { url } = &command {
            let LiveHandDriver::Chromium(driver) = entry.current_driver().await? else {
                return Err(downloads_unsupported());
            };
            let page_url = driver.current_url().await.map_err(|_| {
                SahasraError::ProtocolError("could not inspect the download page".to_owned())
            })?;
            let url = attachment_url(&page_url, url)?;
            self.enforce_network_url(
                &enclave,
                &url.origin().ascii_serialization(),
                Some(entry.hand_id.clone()),
                &req_auth.auth.principal,
            )
            .await?;
            driver.hide_controlled_download_url(url.as_str())?;
            Some(url)
        } else {
            None
        };
        let info = {
            let mut runtime = entry.runtime.write().await;
            let runtime = runtime.as_mut().ok_or_else(downloads_unsupported)?;
            match command {
                BrowserDownloadCommand::Enable { .. } => {
                    let url = approved_url.ok_or_else(downloads_unsupported)?;
                    runtime
                        .open_downloads(entry.hand_id.clone(), self.events.clone())
                        .await?
                        .enable(url)
                        .await?
                }
                BrowserDownloadCommand::Cancel { download_id } => {
                    runtime
                        .downloads()?
                        .ok_or_else(missing_download)?
                        .cancel(&download_id)
                        .await?
                }
            }
        };
        drop(op_guard);
        self.record_audit(AuditRecord::new(
            &enclave,
            Some(entry.hand_id.clone()),
            &req_auth.auth.principal,
            format!("hand.{action_name}"),
            "ok",
            json!({ "download_id": info.download_id }),
        ))
        .await?;
        Ok(info)
    }
}
