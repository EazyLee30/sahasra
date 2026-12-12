//! Page target discovery and switching for a live Full Chromium Hand.

use sahasra_core::tabs::{BrowserTab, HandTabs, TabRequest};

use super::{
    Arc, AuditRecord, BrowserDriver, CdpClient, ChromiumCdpDriver, DaemonEvent, Duration,
    EngineMode, HandId, HashSet, LiveBrowserRuntime, LiveChromiumBackend, PolicyAction,
    RequestAuthContext, SahasraError, SahasraResult, SharedChromiumHost, Utc, Value,
    fetch_cdp_json_version, json, require_inspectable_state, require_running_state,
    wait_for_page_ready,
};

const RPC_TIMEOUT: Duration = Duration::from_secs(5);
const BLANK: &str = "about:blank";

pub(super) struct ChromiumTabs {
    browser: Option<Arc<CdpClient>>,
    port: u16,
    root: String,
    active: String,
    scope: TabScope,
}

enum TabScope {
    Pooled(String),
    Dedicated {
        context: DedicatedContext,
        owned: HashSet<String>,
    },
}

enum DedicatedContext {
    Unknown,
    Established(Option<String>),
}

impl ChromiumTabs {
    pub(super) fn pooled(host: &SharedChromiumHost, context: &str, root: &str) -> Self {
        Self {
            browser: Some(Arc::clone(&host.browser_cdp)),
            port: host.debug_port,
            root: root.to_owned(),
            active: root.to_owned(),
            scope: TabScope::Pooled(context.to_owned()),
        }
    }

    pub(super) fn dedicated(port: u16, driver: &ChromiumCdpDriver) -> Self {
        let root = driver
            .client()
            .ws_url()
            .rsplit_once("/devtools/page/")
            .map_or("", |(_, id)| id)
            .to_owned();
        Self {
            browser: None,
            port,
            active: root.clone(),
            scope: TabScope::Dedicated {
                context: DedicatedContext::Unknown,
                owned: HashSet::from([root.clone()]),
            },
            root,
        }
    }

    async fn browser(&mut self) -> SahasraResult<Arc<CdpClient>> {
        if let Some(browser) = &self.browser {
            return Ok(Arc::clone(browser));
        }
        let url = fetch_cdp_json_version(self.port, RPC_TIMEOUT).await?;
        let browser = Arc::new(CdpClient::connect_with_timeout(url, RPC_TIMEOUT).await?);
        self.browser = Some(Arc::clone(&browser));
        Ok(browser)
    }

    async fn inventory(&mut self) -> SahasraResult<Vec<BrowserTab>> {
        let browser = self.browser().await?;
        let reply = browser
            .call_with_timeout("Target.getTargets", json!({}), RPC_TIMEOUT)
            .await?;
        let targets = reply["targetInfos"].as_array().ok_or_else(|| {
            SahasraError::ProtocolError("Chromium did not return its page targets".to_owned())
        })?;

        let mut tabs = match &mut self.scope {
            TabScope::Pooled(context) => targets
                .iter()
                .filter(|target| target_context(target) == Some(context.as_str()))
                .filter_map(page_tab)
                .collect::<Vec<_>>(),
            TabScope::Dedicated { context, owned } => {
                if matches!(context, DedicatedContext::Unknown) {
                    let root = targets
                        .iter()
                        .find(|target| page_id(target) == Some(self.root.as_str()))
                        .ok_or_else(|| {
                            SahasraError::ProtocolError(
                                "could not identify the Hand's original Chromium page target"
                                    .to_owned(),
                            )
                        })?;
                    *context =
                        DedicatedContext::Established(target_context(root).map(ToOwned::to_owned));
                }
                let DedicatedContext::Established(context) = context else {
                    unreachable!("context established from the root page above");
                };
                let context = context.as_deref();
                let same_context = || {
                    targets
                        .iter()
                        .filter(|target| target_context(target) == context)
                };
                // Resolve descendants even if Chromium returns the newest popup first.
                loop {
                    let children = same_context()
                        .filter(|target| {
                            target["openerId"]
                                .as_str()
                                .is_some_and(|id| owned.contains(id))
                        })
                        .filter_map(page_id)
                        .filter(|id| !owned.contains(*id))
                        .map(ToOwned::to_owned)
                        .collect::<Vec<_>>();
                    if children.is_empty() {
                        break;
                    }
                    owned.extend(children);
                }
                same_context()
                    .filter_map(page_tab)
                    .filter(|tab| owned.contains(&tab.tab_id))
                    .collect()
            }
        };
        tabs.sort_unstable_by(|a, b| {
            (a.tab_id != self.root, &a.tab_id).cmp(&(b.tab_id != self.root, &b.tab_id))
        });
        Ok(tabs)
    }

    async fn create(&mut self) -> SahasraResult<String> {
        let mut params = json!({ "url": BLANK });
        if let TabScope::Pooled(context) = &self.scope {
            params["browserContextId"] = json!(context);
        }
        let result = self
            .browser()
            .await?
            .call_with_timeout("Target.createTarget", params, RPC_TIMEOUT)
            .await?;
        let id = target_id(&result).ok_or_else(|| {
            SahasraError::ProtocolError("Chromium did not return a new page target ID".to_owned())
        })?;
        if let TabScope::Dedicated { owned, .. } = &mut self.scope {
            owned.insert(id.to_owned());
        }
        Ok(id.to_owned())
    }

    async fn activate(&mut self, id: &str) -> SahasraResult<()> {
        self.browser()
            .await?
            .call_with_timeout(
                "Target.activateTarget",
                json!({ "targetId": id }),
                RPC_TIMEOUT,
            )
            .await?;
        Ok(())
    }

    async fn close(&mut self, id: &str) -> SahasraResult<()> {
        let browser = self.browser().await?;
        let reply = browser
            .call_with_timeout("Target.closeTarget", json!({ "targetId": id }), RPC_TIMEOUT)
            .await?;
        if reply["success"].as_bool() != Some(true) {
            return Err(SahasraError::ProtocolError(
                "Chromium could not close the page tab".to_owned(),
            ));
        }

        // Chromium can acknowledge the close before tearing down the page.
        // Keep the Hand operation lock until that page can no longer be selected.
        let deadline = tokio::time::Instant::now() + RPC_TIMEOUT;
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err(SahasraError::ProtocolError(
                    "Chromium did not finish closing the page tab".to_owned(),
                ));
            }
            let result = browser
                .call_with_timeout("Target.getTargets", json!({}), remaining)
                .await?;
            let targets = result["targetInfos"].as_array().ok_or_else(|| {
                SahasraError::ProtocolError("Chromium did not return its page targets".to_owned())
            })?;
            if targets.iter().all(|target| target_id(target) != Some(id)) {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(25).min(remaining)).await;
        }
    }

    async fn connect(&self, tab: &BrowserTab) -> SahasraResult<Arc<ChromiumCdpDriver>> {
        let url = format!("ws://127.0.0.1:{}/devtools/page/{}", self.port, tab.tab_id);
        Ok(Arc::new(ChromiumCdpDriver::connect(url).await?))
    }
}

fn target_context(target: &Value) -> Option<&str> {
    target["browserContextId"]
        .as_str()
        .filter(|id| !id.is_empty())
}

fn target_id(target: &Value) -> Option<&str> {
    target["targetId"]
        .as_str()
        .filter(|id| !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_alphanumeric()))
}

fn page_id(target: &Value) -> Option<&str> {
    if target["type"].as_str() != Some("page")
        || target["subtype"]
            .as_str()
            .is_some_and(|subtype| !subtype.is_empty())
    {
        return None;
    }
    target_id(target)
}

fn page_tab(target: &Value) -> Option<BrowserTab> {
    let id = page_id(target)?;
    let url = target["url"].as_str()?;
    if !controlled_url(url) {
        return None;
    }
    Some(BrowserTab {
        tab_id: id.to_owned(),
        url: url.to_owned(),
        title: target["title"].as_str().unwrap_or_default().to_owned(),
    })
}

fn controlled_url(url: &str) -> bool {
    if url == BLANK {
        return true;
    }
    // Reject Chromium-specific URL parsing ambiguities before applying the network policy.
    if url.contains('\\') || url.chars().any(char::is_whitespace) {
        return false;
    }
    let Ok(uri) = url.parse::<hyper::Uri>() else {
        return false;
    };
    matches!(uri.scheme_str(), Some("http" | "https"))
        && uri.host().is_some_and(|host| !host.is_empty())
        && uri
            .authority()
            .is_some_and(|authority| !authority.as_str().contains('@'))
}

fn find_tab<'a>(tabs: &'a [BrowserTab], id: &str) -> SahasraResult<&'a BrowserTab> {
    tabs.iter().find(|tab| tab.tab_id == id).ok_or_else(|| {
        SahasraError::InvalidConfig(
            "tab ID does not identify an available page owned by this Hand".to_owned(),
        )
    })
}

struct TabOperation<'a> {
    auth: &'a RequestAuthContext,
    hand: &'a HandId,
    enclave: &'a str,
}

impl LiveChromiumBackend {
    #[allow(clippy::too_many_lines)]
    pub(super) async fn hand_tabs_inner(
        &self,
        hand_id: HandId,
        request: Option<TabRequest>,
    ) -> SahasraResult<HandTabs> {
        let auth = self.resolve_request_auth().await?;
        let entry = self.get_hand_entry(&hand_id).await?;
        let _guard = entry.op_lock.lock().await;
        let hand = &entry.hand_id;
        if entry.cancel.is_cancelled() {
            return Err(SahasraError::HandNotFound(hand.to_string()));
        }
        let (enclave, engine_mode, state, frozen) = {
            let meta = entry.meta.read().await;
            (
                meta.summary.enclave.clone(),
                meta.summary.engine_mode,
                meta.summary.state,
                meta.agent_queue_frozen,
            )
        };
        self.check_enclave_access(&auth, &enclave, None).await?;
        if request.is_some() {
            require_running_state(state)?;
            if frozen {
                return Err(SahasraError::PolicyDenied(
                    "Hand input is frozen".to_owned(),
                ));
            }
        } else {
            require_inspectable_state(state)?;
        }
        let op = TabOperation {
            auth: &auth,
            hand,
            enclave: &enclave,
        };
        let unsupported = || {
            SahasraError::InvalidConfig(
                "tab management requires a live Full Chromium Hand".to_owned(),
            )
        };
        if engine_mode != EngineMode::Full {
            return Err(unsupported());
        }

        let mut runtime = entry.runtime.write().await;
        let Some(
            LiveBrowserRuntime::Chromium { driver, tabs, .. }
            | LiveBrowserRuntime::PooledChromium { driver, tabs, .. },
        ) = runtime.as_mut()
        else {
            return Err(unsupported());
        };
        // Replacing the page driver would detach its dialog listener before a decision.
        // A tab that has already closed must still allow switching to a surviving page.
        if request.is_some() && !driver.client().is_closed() && driver.pending_dialog()?.is_some() {
            return Err(SahasraError::ProtocolError(
                "resolve the pending JavaScript dialog before changing tabs".to_owned(),
            ));
        }
        let mut inventory = tabs.inventory().await?;
        let mut selection = None;
        let mut audit = None;
        match request {
            Some(TabRequest::Select { tab_id }) => {
                let target = find_tab(&inventory, &tab_id)?;
                let prepared = self.prepare_tab(&op, tabs, target, driver).await?;
                tabs.activate(&tab_id).await?;
                selection = Some(prepared);
                audit = Some(("hand.tab.select", tab_id));
            }
            Some(TabRequest::Open { url }) => {
                let url = url.as_deref().map_or(BLANK, str::trim);
                let prepared = self.open_page_tab(&op, tabs, url).await?;
                audit = Some(("hand.tab.open", prepared.0.tab_id.clone()));
                inventory.push(prepared.0.clone());
                selection = Some(prepared);
            }
            Some(TabRequest::Close { tab_id }) => {
                let target = find_tab(&inventory, &tab_id)?;
                self.check_tab_action(&op, "tab.close", &target.url).await?;
                let closing_active = tab_id == tabs.active;
                if closing_active {
                    let fallback = inventory
                        .iter()
                        .find(|tab| tab.tab_id != tab_id)
                        .ok_or_else(last_tab)?;
                    let prepared = self.prepare_tab(&op, tabs, fallback, driver).await?;
                    // Recheck live page count after attaching the fallback.
                    let fallback_id = fallback.tab_id.clone();
                    inventory = tabs.inventory().await?;
                    find_tab(&inventory, &fallback_id)?;
                    tabs.activate(&fallback_id).await?;
                    selection = Some(prepared);
                } else {
                    inventory = tabs.inventory().await?;
                }
                find_tab(&inventory, &tab_id)?;
                if inventory.len() < 2 {
                    return Err(last_tab());
                }
                tabs.close(&tab_id).await?;
                inventory.retain(|tab| tab.tab_id != tab_id);
                audit = Some(("hand.tab.close", tab_id));
            }
            None => {}
        }

        let mut summary = None;
        let mut retired = None;
        if let Some((page, new_driver)) = selection {
            if !Arc::ptr_eq(driver, &new_driver) {
                new_driver.inherit_snapshot_sequence(driver).await;
                retired = Some(std::mem::replace(driver, new_driver));
            }
            tabs.active.clone_from(&page.tab_id);
            let mut meta = entry.meta.write().await;
            meta.summary.url = Some(page.url.clone());
            meta.summary.title = Some(page.title.clone());
            meta.summary.updated_at = Utc::now();
            summary = Some(meta.summary.clone());
            if let Some(listed) = inventory.iter_mut().find(|tab| tab.tab_id == page.tab_id) {
                *listed = page;
            }
        }
        let active_tab_id = inventory
            .iter()
            .find(|tab| tab.tab_id == tabs.active)
            .map(|tab| tab.tab_id.clone());
        drop(runtime);
        if let Some(previous) = retired {
            let _ = previous.close().await;
        }

        if let Some((action, tab_id)) = audit {
            if let Some(summary) = summary {
                let effective_url = summary.url.as_deref().unwrap_or(BLANK);
                self.emit_event(DaemonEvent::HandStateChanged {
                    hand_id: hand.clone(),
                    from: summary.state,
                    to: summary.state,
                    interaction_mode: summary.interaction_mode,
                    url: summary.url.clone(),
                    rss_mb: summary.rss_mb,
                    reason: Some(action.to_owned()),
                    timestamp: summary.updated_at,
                });
                self.persist_hand_and_checkpoint(
                    &summary,
                    effective_url,
                    json!({ "event": action }),
                )
                .await?;
            }
            self.record_audit(AuditRecord::new(
                &enclave,
                Some(hand.clone()),
                &auth.auth.principal,
                action,
                "ok",
                json!({ "tab_id": tab_id }),
            ))
            .await?;
        }
        Ok(HandTabs {
            hand_id: hand.clone(),
            active_tab_id,
            tabs: inventory,
        })
    }

    async fn check_tab_action(
        &self,
        op: &TabOperation<'_>,
        action: &str,
        url: &str,
    ) -> SahasraResult<()> {
        self.check_enclave_access(
            op.auth,
            op.enclave,
            Some(&PolicyAction::ExecuteAction {
                action_name: action.to_owned(),
                url: Some(url.to_owned()),
            }),
        )
        .await?;
        Ok(())
    }

    async fn check_tab_url(&self, op: &TabOperation<'_>, url: &str) -> SahasraResult<()> {
        if !controlled_url(url) {
            return Err(SahasraError::InvalidConfig(
                "tab URL must be HTTP, HTTPS, or about:blank, without credentials".to_owned(),
            ));
        }
        self.check_enclave_access(
            op.auth,
            op.enclave,
            Some(&PolicyAction::Navigate {
                url: url.to_owned(),
            }),
        )
        .await?;
        self.enforce_network_url(
            op.enclave,
            url,
            Some(op.hand.clone()),
            &op.auth.auth.principal,
        )
        .await
    }

    async fn prepare_tab(
        &self,
        op: &TabOperation<'_>,
        tabs: &ChromiumTabs,
        target: &BrowserTab,
        current: &Arc<ChromiumCdpDriver>,
    ) -> SahasraResult<(BrowserTab, Arc<ChromiumCdpDriver>)> {
        self.check_tab_action(op, "tab.select", &target.url).await?;
        self.check_tab_url(op, &target.url).await?;
        let driver = if target.tab_id == tabs.active && !current.client().is_closed() {
            Arc::clone(current)
        } else {
            tabs.connect(target).await?
        };
        let page = read_page(target.tab_id.clone(), &driver).await?;
        if page.url != target.url {
            self.check_tab_action(op, "tab.select", &page.url).await?;
            self.check_tab_url(op, &page.url).await?;
        }
        Ok((page, driver))
    }

    async fn open_page_tab(
        &self,
        op: &TabOperation<'_>,
        tabs: &mut ChromiumTabs,
        url: &str,
    ) -> SahasraResult<(BrowserTab, Arc<ChromiumCdpDriver>)> {
        self.check_tab_action(op, "tab.open", url).await?;
        self.check_tab_url(op, url).await?;
        let id = tabs.create().await?;
        let opened = async {
            let initial = tabs.inventory().await?;
            let driver = tabs.connect(find_tab(&initial, &id)?).await?;
            if url != BLANK {
                let mut events = driver.client().subscribe_events();
                driver.navigate(url).await?;
                wait_for_page_ready(&driver, &mut events, Some(BLANK), Some(url)).await?;
            }
            let page = read_page(id.clone(), &driver).await?;
            if page.url != url {
                self.check_tab_action(op, "tab.open", &page.url).await?;
                self.check_tab_url(op, &page.url).await?;
            }
            tabs.activate(&id).await?;
            Ok((page, driver))
        }
        .await;
        if opened.is_err() {
            // The daemon created this exact target, regardless of its current URL.
            let _ = tabs.close(&id).await;
        }
        opened
    }
}

async fn read_page(id: String, driver: &ChromiumCdpDriver) -> SahasraResult<BrowserTab> {
    let (url, title) = tokio::try_join!(driver.current_url(), driver.title())?;
    Ok(BrowserTab {
        tab_id: id,
        url,
        title,
    })
}

fn last_tab() -> SahasraError {
    SahasraError::InvalidConfig("cannot close the last page tab of a Hand".to_owned())
}
