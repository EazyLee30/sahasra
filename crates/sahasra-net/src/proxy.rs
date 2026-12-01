//! L1/L2 loopback HTTP/CONNECT proxy multiplexer with strict Fail-Closed upstream enforcement
//! and upstream TCP preflight checking.

use std::fmt;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use sahasra_core::{NetworkSection, RoutingMode, SahasraError, SahasraResult};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tracing::{debug, warn};

use crate::audit::{DEFAULT_AUDIT_CAPACITY, NetworkAuditEvent, NetworkAuditLog};
use crate::policy::{NetworkDecision, NetworkPolicyEvaluator};

const MAX_HEADER_BYTES: usize = 64 * 1024;
const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(15);
const DEFAULT_UPSTREAM_CONNECT_TIMEOUT_MS: u64 = 5_000;
const DEFAULT_DIRECT_CONNECT_TIMEOUT_MS: u64 = 10_000;

/// Optional HTTP Basic authentication credentials for an upstream proxy.
///
/// The [`fmt::Debug`] implementation redacts `password` so credentials are never leaked in logs.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyBasicAuth {
    pub username: String,
    pub password: String,
}

impl fmt::Debug for ProxyBasicAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProxyBasicAuth")
            .field("username", &self.username)
            .field("password", &"[REDACTED]")
            .finish()
    }
}

impl ProxyBasicAuth {
    /// Creates new HTTP Basic credentials for an upstream proxy.
    pub fn new(username: impl Into<String>, password: impl Into<String>) -> Self {
        Self {
            username: username.into(),
            password: password.into(),
        }
    }

    /// Encodes the `Proxy-Authorization` header value (`Basic <base64(user:pass)>`).
    pub fn proxy_authorization_header_value(&self) -> String {
        let raw = format!("{}:{}", self.username, self.password);
        format!("Basic {}", encode_base64(raw.as_bytes()))
    }
}

/// Resolved runtime configuration for an upstream HTTP/CONNECT proxy.
///
/// Secrets are injected in memory by the caller (for example after resolution via `sahasra-vault`);
/// `sahasra-net` never touches SQLite or OS keychains directly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpstreamProxyConfig {
    pub endpoint: SocketAddr,
    pub basic_auth: Option<ProxyBasicAuth>,
    pub fail_closed: bool,
    pub connect_timeout_ms: u64,
}

impl UpstreamProxyConfig {
    /// Creates an [`UpstreamProxyConfig`] targeting `endpoint` with `fail_closed = true`
    /// and a 5-second connect timeout.
    pub const fn new(endpoint: SocketAddr) -> Self {
        Self {
            endpoint,
            basic_auth: None,
            fail_closed: true,
            connect_timeout_ms: DEFAULT_UPSTREAM_CONNECT_TIMEOUT_MS,
        }
    }

    /// Attaches HTTP Basic authentication credentials to this upstream configuration.
    pub fn with_basic_auth(
        mut self,
        username: impl Into<String>,
        password: impl Into<String>,
    ) -> Self {
        self.basic_auth = Some(ProxyBasicAuth::new(username, password));
        self
    }

    /// Overrides the TCP connect and upstream handshake timeout in milliseconds.
    pub const fn with_connect_timeout_ms(mut self, connect_timeout_ms: u64) -> Self {
        self.connect_timeout_ms = connect_timeout_ms;
        self
    }

    /// Sets the `fail_closed` flag (note: `RoutingMode::Proxy` always forbids silent direct fallback).
    pub const fn with_fail_closed(mut self, fail_closed: bool) -> Self {
        self.fail_closed = fail_closed;
        self
    }

    /// Returns the connect timeout as a [`Duration`] (clamped to at least 1 ms).
    pub const fn connect_timeout(&self) -> Duration {
        let ms = if self.connect_timeout_ms == 0 {
            1
        } else {
            self.connect_timeout_ms
        };
        Duration::from_millis(ms)
    }
}

/// Outcome of [`preflight_check_upstream`] probing an upstream proxy before Hand launch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreflightResult {
    pub endpoint: SocketAddr,
    pub reachable: bool,
    pub latency_ms: Option<u64>,
    pub checked_at: DateTime<Utc>,
    pub error: Option<String>,
}

impl PreflightResult {
    /// Converts a failed preflight check into [`SahasraError::NetworkBlocked`].
    pub fn into_result(self) -> SahasraResult<Self> {
        if self.reachable {
            Ok(self)
        } else {
            let reason = self
                .error
                .unwrap_or_else(|| "upstream proxy unreachable".to_owned());
            Err(SahasraError::NetworkBlocked(format!(
                "upstream proxy preflight failed for {}: {reason}",
                self.endpoint
            )))
        }
    }
}

/// Performs a bounded TCP reachability and latency check against an upstream proxy endpoint
/// before launching a Hand in [`RoutingMode::Proxy`].
pub async fn preflight_check_upstream(addr: SocketAddr, timeout: Duration) -> PreflightResult {
    let start = Instant::now();
    match tokio::time::timeout(timeout, TcpStream::connect(addr)).await {
        Ok(Ok(mut stream)) => {
            let latency_ms = duration_to_ms(start.elapsed());
            let _ = stream.shutdown().await;
            PreflightResult {
                endpoint: addr,
                reachable: true,
                latency_ms: Some(latency_ms),
                checked_at: Utc::now(),
                error: None,
            }
        }
        Ok(Err(err)) => PreflightResult {
            endpoint: addr,
            reachable: false,
            latency_ms: None,
            checked_at: Utc::now(),
            error: Some(err.to_string()),
        },
        Err(_) => PreflightResult {
            endpoint: addr,
            reachable: false,
            latency_ms: None,
            checked_at: Utc::now(),
            error: Some(format!(
                "connection timed out after {}ms",
                duration_to_ms(timeout)
            )),
        },
    }
}

/// Live atomic telemetry snapshot exposed by [`LoopbackProxyServer::stats`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyStats {
    pub allowed_requests: u64,
    pub blocked_requests: u64,
    pub fail_closed_blocks: u64,
    pub active_tunnels: u64,
}

#[derive(Debug, Default)]
struct ProxyCounters {
    allowed_requests: AtomicU64,
    blocked_requests: AtomicU64,
    fail_closed_blocks: AtomicU64,
    active_tunnels: AtomicU64,
}

impl ProxyCounters {
    fn snapshot(&self) -> ProxyStats {
        ProxyStats {
            allowed_requests: self.allowed_requests.load(Ordering::Relaxed),
            blocked_requests: self.blocked_requests.load(Ordering::Relaxed),
            fail_closed_blocks: self.fail_closed_blocks.load(Ordering::Relaxed),
            active_tunnels: self.active_tunnels.load(Ordering::Relaxed),
        }
    }
}

struct ActiveTunnelGuard {
    counters: Arc<ProxyCounters>,
}

impl ActiveTunnelGuard {
    fn enter(counters: Arc<ProxyCounters>) -> Self {
        counters.active_tunnels.fetch_add(1, Ordering::Relaxed);
        Self { counters }
    }
}

impl Drop for ActiveTunnelGuard {
    fn drop(&mut self) {
        self.counters.active_tunnels.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Configuration for binding an enclave-scoped [`LoopbackProxyServer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoopbackProxyConfig {
    pub enclave: String,
    /// Port on `127.0.0.1` (`0` selects an OS-assigned ephemeral loopback port).
    pub port: u16,
    pub network: NetworkSection,
    pub upstream: Option<UpstreamProxyConfig>,
    pub initial_upstream_healthy: bool,
    pub direct_connect_timeout_ms: u64,
    pub audit_capacity: usize,
}

impl LoopbackProxyConfig {
    /// Creates a loopback proxy configuration for `enclave` bound to an ephemeral port on `127.0.0.1`.
    pub fn new(enclave: impl Into<String>, network: NetworkSection) -> Self {
        Self {
            enclave: enclave.into(),
            port: 0,
            network,
            upstream: None,
            initial_upstream_healthy: false,
            direct_connect_timeout_ms: DEFAULT_DIRECT_CONNECT_TIMEOUT_MS,
            audit_capacity: DEFAULT_AUDIT_CAPACITY,
        }
    }

    /// Sets an explicit loopback port (`0` for ephemeral OS assignment).
    pub const fn with_port(mut self, port: u16) -> Self {
        self.port = port;
        self
    }

    /// Configures an upstream proxy endpoint and marks initial upstream health as `true`.
    pub fn with_upstream(mut self, upstream: UpstreamProxyConfig) -> Self {
        self.upstream = Some(upstream);
        self.initial_upstream_healthy = true;
        self
    }

    /// Explicitly overrides the initial upstream health state.
    pub const fn with_upstream_healthy(mut self, healthy: bool) -> Self {
        self.initial_upstream_healthy = healthy;
        self
    }

    /// Overrides the TCP connect timeout for direct outbound connections.
    pub const fn with_direct_connect_timeout_ms(mut self, timeout_ms: u64) -> Self {
        self.direct_connect_timeout_ms = timeout_ms;
        self
    }

    /// Sets the capacity of the default in-memory [`NetworkAuditLog`].
    pub const fn with_audit_capacity(mut self, capacity: usize) -> Self {
        self.audit_capacity = capacity;
        self
    }
}

struct SharedProxyState {
    enclave: String,
    evaluator: NetworkPolicyEvaluator,
    upstream: Option<UpstreamProxyConfig>,
    upstream_healthy: AtomicBool,
    direct_connect_timeout: Duration,
    audit_log: Arc<NetworkAuditLog>,
    counters: Arc<ProxyCounters>,
}

/// Per-enclave L1/L2 loopback HTTP & `CONNECT` proxy server bound exclusively to `127.0.0.1`.
pub struct LoopbackProxyServer {
    local_addr: SocketAddr,
    state: Arc<SharedProxyState>,
    shutdown_tx: watch::Sender<bool>,
    accept_task: Option<JoinHandle<()>>,
}

impl fmt::Debug for LoopbackProxyServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoopbackProxyServer")
            .field("enclave", &self.state.enclave)
            .field("local_addr", &self.local_addr)
            .field("upstream_healthy", &self.is_upstream_healthy())
            .field("stats", &self.stats())
            .finish_non_exhaustive()
    }
}

impl LoopbackProxyServer {
    /// Binds exclusively to `127.0.0.1:<config.port>` with a new bounded [`NetworkAuditLog`].
    pub async fn bind(config: LoopbackProxyConfig) -> SahasraResult<Self> {
        let audit_log = Arc::new(NetworkAuditLog::with_level(
            config.audit_capacity,
            config.network.audit_log,
        ));
        Self::bind_with_audit_log(config, audit_log).await
    }

    /// Binds exclusively to `127.0.0.1:<config.port>` using a caller-supplied [`NetworkAuditLog`]
    /// (for example one wired to a live broadcast channel).
    pub async fn bind_with_audit_log(
        config: LoopbackProxyConfig,
        audit_log: Arc<NetworkAuditLog>,
    ) -> SahasraResult<Self> {
        let bind_addr = SocketAddr::from((Ipv4Addr::LOCALHOST, config.port));
        let listener = TcpListener::bind(bind_addr).await.map_err(|err| {
            SahasraError::Internal(format!(
                "failed to bind loopback proxy on {bind_addr}: {err}"
            ))
        })?;
        let local_addr = listener.local_addr().map_err(|err| {
            SahasraError::Internal(format!("failed to read loopback proxy local_addr: {err}"))
        })?;

        let upstream_configured = config.upstream.is_some();
        let initial_healthy = upstream_configured && config.initial_upstream_healthy;
        let evaluator = NetworkPolicyEvaluator::with_upstream_state(
            config.network,
            upstream_configured,
            initial_healthy,
        );
        let direct_ms = config.direct_connect_timeout_ms.max(1);

        let state = Arc::new(SharedProxyState {
            enclave: config.enclave,
            evaluator,
            upstream: config.upstream,
            upstream_healthy: AtomicBool::new(initial_healthy),
            direct_connect_timeout: Duration::from_millis(direct_ms),
            audit_log,
            counters: Arc::new(ProxyCounters::default()),
        });

        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
        let loop_state = Arc::clone(&state);

        let accept_task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    accepted = listener.accept() => {
                        match accepted {
                            Ok((stream, _peer)) => {
                                let conn_state = Arc::clone(&loop_state);
                                let conn_shutdown = shutdown_rx.clone();
                                tokio::spawn(async move {
                                    handle_client_connection(stream, conn_state, conn_shutdown).await;
                                });
                            }
                            Err(err) => {
                                warn!(enclave = %loop_state.enclave, error = %err, "loopback proxy accept failed");
                            }
                        }
                    }
                }
            }
            debug!(enclave = %loop_state.enclave, %local_addr, "loopback proxy accept loop exited");
        });

        Ok(Self {
            local_addr,
            state,
            shutdown_tx,
            accept_task: Some(accept_task),
        })
    }

    /// Returns the bound `127.0.0.1:<port>` address of this loopback proxy.
    pub const fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Returns the name of the enclave owning this loopback proxy.
    pub fn enclave(&self) -> &str {
        &self.state.enclave
    }

    /// Returns a snapshot of live request and tunnel counters.
    pub fn stats(&self) -> ProxyStats {
        self.state.counters.snapshot()
    }

    /// Returns a handle to the shared [`NetworkAuditLog`].
    pub fn audit_log(&self) -> Arc<NetworkAuditLog> {
        Arc::clone(&self.state.audit_log)
    }

    /// Returns the current atomic upstream health flag.
    pub fn is_upstream_healthy(&self) -> bool {
        self.state.upstream_healthy.load(Ordering::Acquire)
    }

    /// Atomically switches the upstream proxy health flag.
    ///
    /// Setting this to `false` under [`RoutingMode::Proxy`] immediately causes all subsequent
    /// requests to fail closed with `502 Bad Gateway` and zero direct fallback.
    pub fn set_upstream_healthy(&self, healthy: bool) {
        self.state
            .upstream_healthy
            .store(healthy, Ordering::Release);
    }

    /// Gracefully stops accepting new connections, releases the listening loopback socket,
    /// and returns the final [`ProxyStats`] snapshot.
    pub async fn shutdown(mut self) -> SahasraResult<ProxyStats> {
        let _ = self.shutdown_tx.send(true);
        if let Some(handle) = self.accept_task.take() {
            handle.await.map_err(|err| {
                SahasraError::Internal(format!("loopback proxy accept task failed: {err}"))
            })?;
        }
        Ok(self.stats())
    }
}

impl Drop for LoopbackProxyServer {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
    }
}

struct ParsedRequest {
    method: String,
    target_host: String,
    target_port: u16,
    target_authority: String,
    origin_path: String,
    headers: Vec<(String, String)>,
    is_connect: bool,
    content_length: Option<u64>,
    has_transfer_encoding: bool,
}

enum HeadReadOutcome {
    Closed,
    Ready { head: Vec<u8>, leftover: Vec<u8> },
    TooLarge,
    TimedOut,
}

async fn handle_client_connection(
    mut client: TcpStream,
    state: Arc<SharedProxyState>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let start = Instant::now();
    let read_result = tokio::select! {
        changed = shutdown_rx.changed() => {
            if changed.is_err() || *shutdown_rx.borrow() {
                return;
            }
            HeadReadOutcome::Closed
        }
        res = read_http_head(&mut client, HEADER_READ_TIMEOUT) => res,
    };

    let (head, leftover) = match read_result {
        HeadReadOutcome::Closed => return,
        HeadReadOutcome::TooLarge => {
            let _ = write_http_error(
                &mut client,
                431,
                "Request Header Fields Too Large",
                None,
                "request headers exceeded maximum allowed size",
            )
            .await;
            return;
        }
        HeadReadOutcome::TimedOut => {
            let _ = write_http_error(
                &mut client,
                408,
                "Request Timeout",
                None,
                "timed out reading HTTP proxy request headers",
            )
            .await;
            return;
        }
        HeadReadOutcome::Ready { head, leftover } => (head, leftover),
    };

    let req = match parse_http_request(&head) {
        Ok(parsed) => parsed,
        Err(reason) => {
            let _ = write_http_error(&mut client, 400, "Bad Request", None, &reason).await;
            return;
        }
    };

    let upstream_configured = state.upstream.is_some();
    let upstream_healthy = state.upstream_healthy.load(Ordering::Acquire);
    let decision = state.evaluator.evaluate_with_upstream(
        &req.target_host,
        req.target_port,
        upstream_configured,
        upstream_healthy,
    );

    match decision {
        NetworkDecision::Block { reason, rule } => {
            let is_fail_closed = rule.starts_with("fail_closed:");
            state
                .counters
                .blocked_requests
                .fetch_add(1, Ordering::Relaxed);
            if is_fail_closed {
                state
                    .counters
                    .fail_closed_blocks
                    .fetch_add(1, Ordering::Relaxed);
                let _ = write_http_error(
                    &mut client,
                    502,
                    "Bad Gateway",
                    Some("fail-closed"),
                    &reason,
                )
                .await;
            } else {
                let _ =
                    write_http_error(&mut client, 403, "Forbidden", Some("policy"), &reason).await;
            }
            record_blocked(&state, &req, reason, start);
        }
        NetworkDecision::Allow { routing, .. } => match routing {
            RoutingMode::Direct => {
                handle_direct_forward(client, &state, &req, &leftover, start).await;
            }
            RoutingMode::Proxy => {
                handle_upstream_proxy_forward(client, &state, &req, &leftover, start).await;
            }
        },
    }
}

async fn handle_direct_forward(
    mut client: TcpStream,
    state: &Arc<SharedProxyState>,
    req: &ParsedRequest,
    leftover: &[u8],
    start: Instant,
) {
    let connect_res = tokio::time::timeout(
        state.direct_connect_timeout,
        TcpStream::connect(&req.target_authority),
    )
    .await;

    let mut target = match connect_res {
        Ok(Ok(stream)) => stream,
        Ok(Err(err)) => {
            let reason = format!("direct connect to {} failed: {err}", req.target_authority);
            let _ = write_http_error(&mut client, 502, "Bad Gateway", None, &reason).await;
            record_blocked(state, req, reason, start);
            return;
        }
        Err(_) => {
            let reason = format!(
                "direct connect to {} timed out after {}ms",
                req.target_authority,
                duration_to_ms(state.direct_connect_timeout)
            );
            let _ = write_http_error(&mut client, 504, "Gateway Timeout", None, &reason).await;
            record_blocked(state, req, reason, start);
            return;
        }
    };

    state
        .counters
        .allowed_requests
        .fetch_add(1, Ordering::Relaxed);
    let _tunnel_guard = ActiveTunnelGuard::enter(Arc::clone(&state.counters));

    let (bytes_tx, bytes_rx) = if req.is_connect {
        if client
            .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
            .await
            .is_err()
        {
            return;
        }
        relay_connect_tunnel(&mut client, &mut target, leftover, &[]).await
    } else {
        let forwarded_head = build_origin_http_request(req);
        relay_http_exchange(&mut client, &mut target, &forwarded_head, leftover, req).await
    };

    record_allowed(
        state,
        req,
        Some("direct".to_owned()),
        bytes_tx,
        bytes_rx,
        start,
    );
}

async fn handle_upstream_proxy_forward(
    mut client: TcpStream,
    state: &Arc<SharedProxyState>,
    req: &ParsedRequest,
    leftover: &[u8],
    start: Instant,
) {
    // Defensive double-check: RoutingMode::Proxy NEVER falls back to direct egress.
    let Some(upstream_cfg) = &state.upstream else {
        respond_fail_closed(
            &mut client,
            state,
            req,
            "fail-closed: upstream proxy configuration missing (direct fallback forbidden)"
                .to_owned(),
            start,
        )
        .await;
        return;
    };

    let timeout = upstream_cfg.connect_timeout();
    let mut upstream = match connect_upstream(upstream_cfg, timeout).await {
        Ok(stream) => stream,
        Err(reason) => {
            respond_fail_closed(&mut client, state, req, reason, start).await;
            return;
        }
    };

    if req.is_connect {
        let upstream_leftover = match perform_upstream_connect_handshake(
            &mut upstream,
            &req.target_authority,
            upstream_cfg,
            timeout,
        )
        .await
        {
            Ok(extra) => extra,
            Err(reason) => {
                respond_fail_closed(&mut client, state, req, reason, start).await;
                return;
            }
        };

        state
            .counters
            .allowed_requests
            .fetch_add(1, Ordering::Relaxed);
        let _tunnel_guard = ActiveTunnelGuard::enter(Arc::clone(&state.counters));

        if client
            .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
            .await
            .is_err()
        {
            return;
        }

        let (bytes_tx, bytes_rx) =
            relay_connect_tunnel(&mut client, &mut upstream, leftover, &upstream_leftover).await;

        record_allowed(
            state,
            req,
            Some("proxy".to_owned()),
            bytes_tx,
            bytes_rx,
            start,
        );
    } else {
        state
            .counters
            .allowed_requests
            .fetch_add(1, Ordering::Relaxed);
        let _tunnel_guard = ActiveTunnelGuard::enter(Arc::clone(&state.counters));

        let forwarded_head = build_upstream_http_request(req, upstream_cfg);
        let (bytes_tx, bytes_rx) =
            relay_http_exchange(&mut client, &mut upstream, &forwarded_head, leftover, req).await;

        record_allowed(
            state,
            req,
            Some("proxy".to_owned()),
            bytes_tx,
            bytes_rx,
            start,
        );
    }
}

async fn connect_upstream(
    upstream_cfg: &UpstreamProxyConfig,
    timeout: Duration,
) -> Result<TcpStream, String> {
    match tokio::time::timeout(timeout, TcpStream::connect(upstream_cfg.endpoint)).await {
        Ok(Ok(stream)) => Ok(stream),
        Ok(Err(err)) => Err(format!(
            "fail-closed: upstream proxy {} unreachable ({err}); direct fallback forbidden",
            upstream_cfg.endpoint
        )),
        Err(_) => Err(format!(
            "fail-closed: upstream proxy {} connect timed out after {}ms; direct fallback forbidden",
            upstream_cfg.endpoint,
            duration_to_ms(timeout)
        )),
    }
}

async fn respond_fail_closed(
    client: &mut TcpStream,
    state: &SharedProxyState,
    req: &ParsedRequest,
    reason: String,
    start: Instant,
) {
    state
        .counters
        .blocked_requests
        .fetch_add(1, Ordering::Relaxed);
    state
        .counters
        .fail_closed_blocks
        .fetch_add(1, Ordering::Relaxed);
    let _ = write_http_error(client, 502, "Bad Gateway", Some("fail-closed"), &reason).await;
    record_blocked(state, req, reason, start);
}

async fn perform_upstream_connect_handshake(
    upstream: &mut TcpStream,
    authority: &str,
    upstream_cfg: &UpstreamProxyConfig,
    timeout: Duration,
) -> Result<Vec<u8>, String> {
    let connect_head = build_upstream_connect_request(authority, upstream_cfg);
    upstream.write_all(&connect_head).await.map_err(|err| {
        format!(
            "fail-closed: failed writing CONNECT to upstream {}: {err}",
            upstream_cfg.endpoint
        )
    })?;

    let HeadReadOutcome::Ready { head, leftover } = read_http_head(upstream, timeout).await else {
        return Err(format!(
            "fail-closed: upstream proxy {} closed or timed out during CONNECT handshake",
            upstream_cfg.endpoint
        ));
    };

    match parse_http_status_code(&head) {
        Some(code) if (200..300).contains(&code) => Ok(leftover),
        Some(code) => Err(format!(
            "fail-closed: upstream proxy {} rejected CONNECT with HTTP {code}",
            upstream_cfg.endpoint
        )),
        None => Err(format!(
            "fail-closed: upstream proxy {} returned malformed CONNECT response",
            upstream_cfg.endpoint
        )),
    }
}

async fn relay_connect_tunnel(
    client: &mut TcpStream,
    outbound: &mut TcpStream,
    client_leftover: &[u8],
    outbound_leftover: &[u8],
) -> (u64, u64) {
    let mut initial_tx = 0u64;
    let mut initial_rx = 0u64;
    if !outbound_leftover.is_empty() {
        if client.write_all(outbound_leftover).await.is_err() {
            return (0, 0);
        }
        initial_rx = u64::try_from(outbound_leftover.len()).unwrap_or(u64::MAX);
    }
    if !client_leftover.is_empty() {
        if outbound.write_all(client_leftover).await.is_err() {
            return (0, initial_rx);
        }
        initial_tx = u64::try_from(client_leftover.len()).unwrap_or(u64::MAX);
    }

    match tokio::io::copy_bidirectional(client, outbound).await {
        Ok((tx, rx)) => (initial_tx.saturating_add(tx), initial_rx.saturating_add(rx)),
        Err(_) => (initial_tx, initial_rx),
    }
}

async fn relay_http_exchange(
    client: &mut TcpStream,
    outbound: &mut TcpStream,
    forwarded_head: &[u8],
    leftover: &[u8],
    req: &ParsedRequest,
) -> (u64, u64) {
    if outbound.write_all(forwarded_head).await.is_err() {
        return (0, 0);
    }
    let mut tx = u64::try_from(forwarded_head.len()).unwrap_or(u64::MAX);

    if !leftover.is_empty() {
        if outbound.write_all(leftover).await.is_err() {
            return (tx, 0);
        }
        tx = tx.saturating_add(u64::try_from(leftover.len()).unwrap_or(u64::MAX));
    }

    if req.has_transfer_encoding {
        let _ = outbound.flush().await;
        return match tokio::io::copy_bidirectional(client, outbound).await {
            Ok((more_tx, rx)) => (tx.saturating_add(more_tx), rx),
            Err(_) => (tx, 0),
        };
    }

    if let Some(content_length) = req.content_length {
        let already_sent = u64::try_from(leftover.len()).unwrap_or(u64::MAX);
        if content_length > already_sent {
            let remaining = content_length - already_sent;
            let mut limited = AsyncReadExt::take(&mut *client, remaining);
            match tokio::io::copy(&mut limited, outbound).await {
                Ok(copied) => tx = tx.saturating_add(copied),
                Err(_) => return (tx, 0),
            }
        }
    }

    let _ = outbound.flush().await;
    let rx = tokio::io::copy(outbound, client).await.unwrap_or(0);
    let _ = client.flush().await;
    let _ = client.shutdown().await;
    (tx, rx)
}

fn record_allowed(
    state: &SharedProxyState,
    req: &ParsedRequest,
    reason: Option<String>,
    bytes_tx: u64,
    bytes_rx: u64,
    start: Instant,
) {
    let duration_ms = duration_to_ms(start.elapsed());
    debug!(
        enclave = %state.enclave,
        method = %req.method,
        target_host = %req.target_host,
        target_port = req.target_port,
        bytes_tx,
        bytes_rx,
        duration_ms,
        "loopback proxy allowed request"
    );
    state.audit_log.record(NetworkAuditEvent::allowed(
        state.enclave.clone(),
        req.method.clone(),
        req.target_host.clone(),
        req.target_port,
        reason,
        bytes_tx,
        bytes_rx,
        duration_ms,
    ));
}

fn record_blocked(state: &SharedProxyState, req: &ParsedRequest, reason: String, start: Instant) {
    let duration_ms = duration_to_ms(start.elapsed());
    debug!(
        enclave = %state.enclave,
        method = %req.method,
        target_host = %req.target_host,
        target_port = req.target_port,
        reason = %reason,
        duration_ms,
        "loopback proxy blocked request"
    );
    state.audit_log.record(NetworkAuditEvent::blocked(
        state.enclave.clone(),
        req.method.clone(),
        req.target_host.clone(),
        req.target_port,
        reason,
        duration_ms,
    ));
}

async fn read_http_head<R: AsyncRead + Unpin>(
    reader: &mut R,
    timeout: Duration,
) -> HeadReadOutcome {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 2048];

    let outcome = tokio::time::timeout(timeout, async {
        loop {
            match reader.read(&mut chunk).await {
                Ok(0) | Err(_) => return HeadReadOutcome::Closed,
                Ok(n) => {
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(pos) = find_header_end(&buf) {
                        let leftover = buf.split_off(pos + 4);
                        return HeadReadOutcome::Ready {
                            head: buf,
                            leftover,
                        };
                    }
                    if buf.len() > MAX_HEADER_BYTES {
                        return HeadReadOutcome::TooLarge;
                    }
                }
            }
        }
    })
    .await;

    outcome.unwrap_or(HeadReadOutcome::TimedOut)
}

fn find_header_end(bytes: &[u8]) -> Option<usize> {
    bytes.windows(4).position(|window| window == b"\r\n\r\n")
}

fn parse_http_request(head: &[u8]) -> Result<ParsedRequest, String> {
    let text = std::str::from_utf8(head)
        .map_err(|_| "HTTP request headers must be valid UTF-8".to_owned())?;
    let trimmed = text.strip_suffix("\r\n\r\n").unwrap_or(text);
    let mut lines = trimmed.split("\r\n");
    let request_line = lines
        .next()
        .ok_or_else(|| "empty HTTP request line".to_owned())?;

    let mut parts = request_line.split_whitespace();
    let method = parts
        .next()
        .ok_or_else(|| "missing HTTP method".to_owned())?;
    let target = parts
        .next()
        .ok_or_else(|| "missing HTTP request target".to_owned())?;
    let version = parts
        .next()
        .ok_or_else(|| "missing HTTP version".to_owned())?;
    if parts.next().is_some() {
        return Err("malformed HTTP request line".to_owned());
    }
    if !version.starts_with("HTTP/1.") {
        return Err(format!("unsupported HTTP version `{version}`"));
    }
    if method.is_empty() || !method.bytes().all(|b| b.is_ascii_alphabetic()) {
        return Err(format!("invalid HTTP method `{method}`"));
    }

    let mut headers = Vec::new();
    let mut host_header: Option<String> = None;
    let mut content_length: Option<u64> = None;
    let mut has_transfer_encoding = false;

    for line in lines {
        if line.is_empty() {
            continue;
        }
        let Some((name, value)) = line.split_once(':') else {
            return Err("malformed HTTP header line".to_owned());
        };
        let name_trimmed = name.trim();
        let value_trimmed = value.trim();
        if name_trimmed.is_empty() {
            return Err("empty HTTP header name".to_owned());
        }
        if name_trimmed.eq_ignore_ascii_case("host") {
            host_header = Some(value_trimmed.to_owned());
        } else if name_trimmed.eq_ignore_ascii_case("content-length") {
            let parsed = value_trimmed
                .parse::<u64>()
                .map_err(|_| "invalid Content-Length header".to_owned())?;
            content_length = Some(parsed);
        } else if name_trimmed.eq_ignore_ascii_case("transfer-encoding")
            && !value_trimmed.is_empty()
        {
            has_transfer_encoding = true;
        }
        headers.push((name_trimmed.to_owned(), value_trimmed.to_owned()));
    }

    let is_connect = method.eq_ignore_ascii_case("CONNECT");
    let (target_host, target_port, origin_path) = if is_connect {
        let (host, port) = parse_authority(target, 443)
            .ok_or_else(|| format!("invalid CONNECT authority `{target}`"))?;
        (host, port, String::new())
    } else if let Some(rest) = strip_http_scheme(target) {
        let (authority, path) = split_authority_and_path(rest);
        let (host, port) = parse_authority(authority, 80)
            .ok_or_else(|| format!("invalid HTTP proxy URL authority `{authority}`"))?;
        (host, port, path)
    } else if target.starts_with('/') {
        let host_hdr = host_header
            .as_deref()
            .ok_or_else(|| "origin-form HTTP request missing Host header".to_owned())?;
        let (host, port) = parse_authority(host_hdr, 80)
            .ok_or_else(|| format!("invalid Host header `{host_hdr}`"))?;
        (host, port, target.to_owned())
    } else {
        return Err(format!("unsupported HTTP request target `{target}`"));
    };

    let target_authority = format_authority(&target_host, target_port);

    Ok(ParsedRequest {
        method: method.to_ascii_uppercase(),
        target_host,
        target_port,
        target_authority,
        origin_path,
        headers,
        is_connect,
        content_length,
        has_transfer_encoding,
    })
}

fn strip_http_scheme(target: &str) -> Option<&str> {
    if target.len() >= 7 && target[..7].eq_ignore_ascii_case("http://") {
        Some(&target[7..])
    } else {
        None
    }
}

fn split_authority_and_path(rest: &str) -> (&str, String) {
    let slash_pos = rest.find('/');
    let query_pos = rest.find('?');
    match (slash_pos, query_pos) {
        (Some(s), Some(q)) if q < s => (&rest[..q], format!("/{}", &rest[q..])),
        (Some(s), _) => (&rest[..s], rest[s..].to_owned()),
        (None, Some(q)) => (&rest[..q], format!("/{}", &rest[q..])),
        (None, None) => (rest, "/".to_owned()),
    }
}

fn parse_authority(authority: &str, default_port: u16) -> Option<(String, u16)> {
    let trimmed = authority.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b.is_ascii_control() || b == b' ') {
        return None;
    }

    if let Some(after_open) = trimmed.strip_prefix('[') {
        let (ipv6_host, remainder) = after_open.split_once(']')?;
        if ipv6_host.is_empty() {
            return None;
        }
        let port = if remainder.is_empty() {
            default_port
        } else {
            let port_str = remainder.strip_prefix(':')?;
            let parsed = port_str.parse::<u16>().ok()?;
            if parsed == 0 {
                return None;
            }
            parsed
        };
        return Some((ipv6_host.to_ascii_lowercase(), port));
    }

    let (host, port) = if let Some((h, port_str)) = trimmed.rsplit_once(':') {
        if h.contains(':') {
            return None;
        }
        let parsed = port_str.parse::<u16>().ok()?;
        if parsed == 0 {
            return None;
        }
        (h, parsed)
    } else {
        (trimmed, default_port)
    };

    if host.is_empty() || host.contains('/') || host.contains('@') {
        return None;
    }
    Some((host.to_ascii_lowercase(), port))
}

fn format_authority(host: &str, port: u16) -> String {
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

fn parse_http_status_code(head: &[u8]) -> Option<u16> {
    let text = std::str::from_utf8(head).ok()?;
    let status_line = text.split("\r\n").next()?;
    let mut parts = status_line.split_whitespace();
    let version = parts.next()?;
    if !version.starts_with("HTTP/1.") {
        return None;
    }
    parts.next()?.parse::<u16>().ok()
}

fn build_upstream_connect_request(authority: &str, upstream_cfg: &UpstreamProxyConfig) -> Vec<u8> {
    let mut out = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n");
    if let Some(auth) = &upstream_cfg.basic_auth {
        out.push_str("Proxy-Authorization: ");
        out.push_str(&auth.proxy_authorization_header_value());
        out.push_str("\r\n");
    }
    out.push_str("\r\n");
    out.into_bytes()
}

fn build_origin_http_request(req: &ParsedRequest) -> Vec<u8> {
    let mut out = format!("{} {} HTTP/1.1\r\n", req.method, req.origin_path);
    let mut has_host = false;
    for (name, value) in &req.headers {
        if is_hop_by_hop_or_proxy_header(name) {
            continue;
        }
        if name.eq_ignore_ascii_case("host") {
            has_host = true;
        }
        out.push_str(name);
        out.push_str(": ");
        out.push_str(value);
        out.push_str("\r\n");
    }
    if !has_host {
        out.push_str("Host: ");
        out.push_str(&req.target_authority);
        out.push_str("\r\n");
    }
    out.push_str("Connection: close\r\n\r\n");
    out.into_bytes()
}

fn build_upstream_http_request(req: &ParsedRequest, upstream_cfg: &UpstreamProxyConfig) -> Vec<u8> {
    let mut out = format!(
        "{} http://{}{} HTTP/1.1\r\n",
        req.method, req.target_authority, req.origin_path
    );
    let mut has_host = false;
    for (name, value) in &req.headers {
        if is_hop_by_hop_or_proxy_header(name) {
            continue;
        }
        if name.eq_ignore_ascii_case("host") {
            has_host = true;
        }
        out.push_str(name);
        out.push_str(": ");
        out.push_str(value);
        out.push_str("\r\n");
    }
    if !has_host {
        out.push_str("Host: ");
        out.push_str(&req.target_authority);
        out.push_str("\r\n");
    }
    if let Some(auth) = &upstream_cfg.basic_auth {
        out.push_str("Proxy-Authorization: ");
        out.push_str(&auth.proxy_authorization_header_value());
        out.push_str("\r\n");
    }
    out.push_str("Connection: close\r\nProxy-Connection: close\r\n\r\n");
    out.into_bytes()
}

fn is_hop_by_hop_or_proxy_header(name: &str) -> bool {
    name.eq_ignore_ascii_case("connection")
        || name.eq_ignore_ascii_case("keep-alive")
        || name.eq_ignore_ascii_case("proxy-connection")
        || name.eq_ignore_ascii_case("proxy-authorization")
        || name.eq_ignore_ascii_case("proxy-authenticate")
}

async fn write_http_error(
    stream: &mut TcpStream,
    status: u16,
    reason_phrase: &str,
    block_kind: Option<&str>,
    body: &str,
) -> std::io::Result<()> {
    let mut response = format!(
        "HTTP/1.1 {status} {reason_phrase}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    if let Some(kind) = block_kind {
        response.push_str("X-Sahasra-Block: ");
        response.push_str(kind);
        response.push_str("\r\n");
    }
    response.push_str("\r\n");
    response.push_str(body);
    stream.write_all(response.as_bytes()).await?;
    stream.flush().await?;
    let _ = stream.shutdown().await;
    Ok(())
}

fn duration_to_ms(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// Pure safe RFC 4648 Base64 encoder for HTTP `Proxy-Authorization: Basic ...` headers.
fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = chunk.get(1).copied().unwrap_or(0);
        let b2 = chunk.get(2).copied().unwrap_or(0);

        let i0 = usize::from(b0 >> 2);
        let i1 = usize::from(((b0 & 0x03) << 4) | (b1 >> 4));
        let i2 = usize::from(((b1 & 0x0f) << 2) | (b2 >> 6));
        let i3 = usize::from(b2 & 0x3f);

        out.push(char::from(TABLE[i0]));
        out.push(char::from(TABLE[i1]));
        if chunk.len() > 1 {
            out.push(char::from(TABLE[i2]));
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(char::from(TABLE[i3]));
        } else {
            out.push('=');
        }
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use sahasra_core::ErrorCode;

    use super::*;
    use crate::audit::NetworkAuditDecision;

    async fn spawn_echo_server() -> (SocketAddr, Arc<AtomicUsize>, JoinHandle<()>) {
        let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = Arc::clone(&hits);

        let handle = tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                hits_clone.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(async move {
                    let mut buf = [0u8; 1024];
                    while let Ok(n) = socket.read(&mut buf).await {
                        if n == 0 {
                            break;
                        }
                        if socket.write_all(&buf[..n]).await.is_err() {
                            break;
                        }
                    }
                });
            }
        });

        (addr, hits, handle)
    }

    async fn spawn_mock_upstream_proxy(
        expected_auth: Option<String>,
    ) -> (SocketAddr, Arc<AtomicUsize>, JoinHandle<()>) {
        let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = Arc::clone(&hits);

        let handle = tokio::spawn(async move {
            while let Ok((mut client, _)) = listener.accept().await {
                hits_clone.fetch_add(1, Ordering::SeqCst);
                let expected = expected_auth.clone();
                tokio::spawn(async move {
                    let HeadReadOutcome::Ready { head, leftover } =
                        read_http_head(&mut client, Duration::from_secs(5)).await
                    else {
                        return;
                    };
                    let Ok(req) = parse_http_request(&head) else {
                        return;
                    };
                    if let Some(expected_val) = expected {
                        let actual = req
                            .headers
                            .iter()
                            .find(|(k, _)| k.eq_ignore_ascii_case("proxy-authorization"))
                            .map(|(_, v)| v.as_str());
                        if actual != Some(expected_val.as_str()) {
                            let _ = write_http_error(
                                &mut client,
                                407,
                                "Proxy Authentication Required",
                                None,
                                "missing or invalid proxy auth",
                            )
                            .await;
                            return;
                        }
                    }
                    let Ok(mut target) = TcpStream::connect(&req.target_authority).await else {
                        let _ = write_http_error(
                            &mut client,
                            502,
                            "Bad Gateway",
                            None,
                            "upstream target connect failed",
                        )
                        .await;
                        return;
                    };
                    if client
                        .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                        .await
                        .is_err()
                    {
                        return;
                    }
                    if !leftover.is_empty() && target.write_all(&leftover).await.is_err() {
                        return;
                    }
                    let _ = tokio::io::copy_bidirectional(&mut client, &mut target).await;
                });
            }
        });

        (addr, hits, handle)
    }

    async fn wait_for_audit_len(log: &NetworkAuditLog, expected: usize) {
        for _ in 0..100 {
            if log.len() >= expected {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[test]
    fn base64_rfc4648_and_debug_password_redaction() {
        assert_eq!(encode_base64(b""), "");
        assert_eq!(encode_base64(b"f"), "Zg==");
        assert_eq!(encode_base64(b"fo"), "Zm8=");
        assert_eq!(encode_base64(b"foo"), "Zm9v");
        assert_eq!(encode_base64(b"foob"), "Zm9vYg==");
        assert_eq!(encode_base64(b"fooba"), "Zm9vYmE=");
        assert_eq!(encode_base64(b"foobar"), "Zm9vYmFy");

        let auth = ProxyBasicAuth::new("alice", "s3cr3t-pass");
        assert_eq!(
            auth.proxy_authorization_header_value(),
            "Basic YWxpY2U6czNjcjN0LXBhc3M="
        );
        let dbg = format!("{auth:?}");
        assert!(dbg.contains("alice"));
        assert!(dbg.contains("[REDACTED]"));
        assert!(!dbg.contains("s3cr3t-pass"));
    }

    #[tokio::test]
    async fn connect_tunnel_to_local_echo_server_succeeds_and_logs_audit_metadata() {
        let (echo_addr, echo_hits, echo_task) = spawn_echo_server().await;
        let (audit_log, mut audit_rx) = NetworkAuditLog::with_broadcast(64, 16);
        let audit_log = Arc::new(audit_log);

        let server = LoopbackProxyServer::bind_with_audit_log(
            LoopbackProxyConfig::new("work-enclave", NetworkSection::default()),
            Arc::clone(&audit_log),
        )
        .await
        .unwrap();
        assert_eq!(server.local_addr().ip(), Ipv4Addr::LOCALHOST);

        let mut client = TcpStream::connect(server.local_addr()).await.unwrap();
        let connect_req = format!("CONNECT {echo_addr} HTTP/1.1\r\nHost: {echo_addr}\r\n\r\n");
        client.write_all(connect_req.as_bytes()).await.unwrap();

        let HeadReadOutcome::Ready { head, .. } =
            read_http_head(&mut client, Duration::from_secs(5)).await
        else {
            panic!("expected CONNECT 200 response");
        };
        assert_eq!(parse_http_status_code(&head), Some(200));

        let payload = b"hello through sahasra loopback tunnel!";
        client.write_all(payload).await.unwrap();
        let mut echoed = vec![0u8; payload.len()];
        client.read_exact(&mut echoed).await.unwrap();
        assert_eq!(echoed, payload);

        drop(client);
        wait_for_audit_len(&audit_log, 1).await;

        let stats = server.shutdown().await.unwrap();
        assert_eq!(echo_hits.load(Ordering::SeqCst), 1);
        assert_eq!(stats.allowed_requests, 1);
        assert_eq!(stats.blocked_requests, 0);
        assert_eq!(stats.fail_closed_blocks, 0);
        assert_eq!(stats.active_tunnels, 0);

        let event = audit_rx.try_recv().unwrap();
        assert_eq!(event.enclave, "work-enclave");
        assert_eq!(event.method, "CONNECT");
        assert_eq!(event.target_host, "127.0.0.1");
        assert_eq!(event.target_port, echo_addr.port());
        assert_eq!(event.decision, NetworkAuditDecision::Allow);
        assert_eq!(event.bytes_tx, u64::try_from(payload.len()).unwrap());
        assert_eq!(event.bytes_rx, u64::try_from(payload.len()).unwrap());

        echo_task.abort();
    }

    #[tokio::test]
    async fn plain_http_forward_strips_proxy_auth_and_logs_metadata_only() {
        let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
            .await
            .unwrap();
        let origin_addr = listener.local_addr().unwrap();

        let origin_task = tokio::spawn(async move {
            let (mut conn, _) = listener.accept().await.unwrap();
            let HeadReadOutcome::Ready { head, .. } =
                read_http_head(&mut conn, Duration::from_secs(5)).await
            else {
                panic!("expected HTTP request at origin");
            };
            let head_str = String::from_utf8(head).unwrap();
            assert!(head_str.starts_with("GET /v1/ping?token=secret-token HTTP/1.1\r\n"));
            assert!(
                !head_str
                    .to_ascii_lowercase()
                    .contains("proxy-authorization")
            );

            let resp = "HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\npong";
            conn.write_all(resp.as_bytes()).await.unwrap();
            let _ = conn.shutdown().await;
        });

        let server = LoopbackProxyServer::bind(LoopbackProxyConfig::new(
            "cli-enclave",
            NetworkSection::default(),
        ))
        .await
        .unwrap();

        let mut client = TcpStream::connect(server.local_addr()).await.unwrap();
        let req = format!(
            "GET http://{origin_addr}/v1/ping?token=secret-token HTTP/1.1\r\nHost: {origin_addr}\r\nProxy-Authorization: Basic dGVzdDp0ZXN0\r\n\r\n"
        );
        client.write_all(req.as_bytes()).await.unwrap();

        let mut raw_resp = Vec::new();
        client.read_to_end(&mut raw_resp).await.unwrap();
        let resp_str = String::from_utf8(raw_resp).unwrap();
        assert!(resp_str.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(resp_str.ends_with("\r\n\r\npong"));

        let audit_log = server.audit_log();
        wait_for_audit_len(&audit_log, 1).await;
        let entries = audit_log.entries();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].method, "GET");
        assert_eq!(entries[0].target_host, "127.0.0.1");
        assert_eq!(entries[0].target_port, origin_addr.port());
        assert_eq!(entries[0].decision, NetworkAuditDecision::Allow);
        // Metadata-only check: query secret must not appear anywhere in serialized audit event
        let audit_json = serde_json::to_string(&entries[0]).unwrap();
        assert!(!audit_json.contains("secret-token"));

        let stats = server.shutdown().await.unwrap();
        assert_eq!(stats.allowed_requests, 1);
        origin_task.await.unwrap();
    }

    #[tokio::test]
    async fn denied_domain_returns_403_and_increments_blocked_requests() {
        let net = NetworkSection {
            allow_domains: vec!["*.allowed.example".to_owned()],
            deny_domains: vec!["secret.allowed.example".to_owned(), "*internal*".to_owned()],
            ..NetworkSection::default()
        };
        let server = LoopbackProxyServer::bind(LoopbackProxyConfig::new("corp-qa", net))
            .await
            .unwrap();

        // 1. Explicitly denied subdomain (overrides allow_domains)
        let mut c1 = TcpStream::connect(server.local_addr()).await.unwrap();
        c1.write_all(
            b"CONNECT secret.allowed.example:443 HTTP/1.1\r\nHost: secret.allowed.example:443\r\n\r\n",
        )
        .await
        .unwrap();
        let mut resp1 = String::new();
        c1.read_to_string(&mut resp1).await.unwrap();
        assert!(resp1.starts_with("HTTP/1.1 403 Forbidden\r\n"));
        assert!(resp1.contains("X-Sahasra-Block: policy"));

        // 2. Host not in allow_domains
        let mut c2 = TcpStream::connect(server.local_addr()).await.unwrap();
        c2.write_all(
            b"GET http://unlisted.example.org/ HTTP/1.1\r\nHost: unlisted.example.org\r\n\r\n",
        )
        .await
        .unwrap();
        let mut resp2 = String::new();
        c2.read_to_string(&mut resp2).await.unwrap();
        assert!(resp2.starts_with("HTTP/1.1 403 Forbidden\r\n"));

        let audit_log = server.audit_log();
        wait_for_audit_len(&audit_log, 2).await;

        let stats = server.shutdown().await.unwrap();
        assert_eq!(stats.allowed_requests, 0);
        assert_eq!(stats.blocked_requests, 2);
        assert_eq!(stats.fail_closed_blocks, 0);

        let entries = audit_log.entries();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].decision, NetworkAuditDecision::Block);
        assert_eq!(entries[0].target_host, "secret.allowed.example");
        assert_eq!(entries[1].decision, NetworkAuditDecision::Block);
        assert_eq!(entries[1].target_host, "unlisted.example.org");
    }

    #[tokio::test]
    async fn proxy_mode_strictly_enforces_fail_closed_with_zero_direct_fallback() {
        let (echo_addr, echo_hits, echo_task) = spawn_echo_server().await;

        // Reserve and immediately close a loopback port to simulate an unreachable upstream proxy.
        let dead_listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
            .await
            .unwrap();
        let dead_upstream_addr = dead_listener.local_addr().unwrap();
        drop(dead_listener);

        let net = NetworkSection {
            routing_mode: RoutingMode::Proxy,
            upstream_proxy_ref: Some("vault://proxies/eu-strict".to_owned()),
            ..NetworkSection::default()
        };

        let server = LoopbackProxyServer::bind(
            LoopbackProxyConfig::new("strict-proxy", net.clone()).with_upstream(
                UpstreamProxyConfig::new(dead_upstream_addr).with_connect_timeout_ms(1_000),
            ),
        )
        .await
        .unwrap();

        // 1. Upstream marked healthy but TCP endpoint is unreachable -> 502 Fail-Closed, 0 direct hits!
        let mut c1 = TcpStream::connect(server.local_addr()).await.unwrap();
        let connect_req = format!("CONNECT {echo_addr} HTTP/1.1\r\nHost: {echo_addr}\r\n\r\n");
        c1.write_all(connect_req.as_bytes()).await.unwrap();
        let mut resp1 = String::new();
        c1.read_to_string(&mut resp1).await.unwrap();
        assert!(resp1.starts_with("HTTP/1.1 502 Bad Gateway\r\n"));
        assert!(resp1.contains("X-Sahasra-Block: fail-closed"));
        assert_eq!(
            echo_hits.load(Ordering::SeqCst),
            0,
            "MUST NEVER fall back to direct egress when upstream fails"
        );

        // 2. Upstream marked unhealthy atomically -> immediate 502 Fail-Closed, 0 direct hits!
        server.set_upstream_healthy(false);
        assert!(!server.is_upstream_healthy());

        let mut c2 = TcpStream::connect(server.local_addr()).await.unwrap();
        c2.write_all(connect_req.as_bytes()).await.unwrap();
        let mut resp2 = String::new();
        c2.read_to_string(&mut resp2).await.unwrap();
        assert!(resp2.starts_with("HTTP/1.1 502 Bad Gateway\r\n"));
        assert!(resp2.contains("X-Sahasra-Block: fail-closed"));
        assert_eq!(echo_hits.load(Ordering::SeqCst), 0);

        let audit_log = server.audit_log();
        wait_for_audit_len(&audit_log, 2).await;

        let stats = server.shutdown().await.unwrap();
        assert_eq!(stats.allowed_requests, 0);
        assert_eq!(stats.blocked_requests, 2);
        assert_eq!(stats.fail_closed_blocks, 2);

        // 3. Proxy mode with missing upstream configuration -> 502 Fail-Closed, 0 direct hits!
        let missing_upstream_server =
            LoopbackProxyServer::bind(LoopbackProxyConfig::new("missing-upstream", net))
                .await
                .unwrap();
        let mut c3 = TcpStream::connect(missing_upstream_server.local_addr())
            .await
            .unwrap();
        c3.write_all(connect_req.as_bytes()).await.unwrap();
        let mut resp3 = String::new();
        c3.read_to_string(&mut resp3).await.unwrap();
        assert!(resp3.starts_with("HTTP/1.1 502 Bad Gateway\r\n"));
        assert!(resp3.contains("X-Sahasra-Block: fail-closed"));
        assert_eq!(echo_hits.load(Ordering::SeqCst), 0);

        let missing_stats = missing_upstream_server.shutdown().await.unwrap();
        assert_eq!(missing_stats.fail_closed_blocks, 1);
        assert_eq!(missing_stats.blocked_requests, 1);
        assert_eq!(missing_stats.allowed_requests, 0);

        echo_task.abort();
    }

    #[tokio::test]
    async fn proxy_mode_chains_through_healthy_upstream_and_respects_atomic_health_toggle() {
        let (echo_addr, echo_hits, echo_task) = spawn_echo_server().await;
        let auth = ProxyBasicAuth::new("corp-user", "corp-secret");
        let (upstream_addr, upstream_hits, upstream_task) =
            spawn_mock_upstream_proxy(Some(auth.proxy_authorization_header_value())).await;

        let net = NetworkSection {
            routing_mode: RoutingMode::Proxy,
            upstream_proxy_ref: Some("vault://proxies/corp".to_owned()),
            ..NetworkSection::default()
        };

        let server =
            LoopbackProxyServer::bind(LoopbackProxyConfig::new("corp-eu", net).with_upstream(
                UpstreamProxyConfig::new(upstream_addr).with_basic_auth("corp-user", "corp-secret"),
            ))
            .await
            .unwrap();

        // Healthy upstream -> CONNECT succeeds via upstream with Basic auth
        let mut c1 = TcpStream::connect(server.local_addr()).await.unwrap();
        let connect_req = format!("CONNECT {echo_addr} HTTP/1.1\r\nHost: {echo_addr}\r\n\r\n");
        c1.write_all(connect_req.as_bytes()).await.unwrap();
        let HeadReadOutcome::Ready { head, .. } =
            read_http_head(&mut c1, Duration::from_secs(5)).await
        else {
            panic!("expected 200 from proxy chain");
        };
        assert_eq!(parse_http_status_code(&head), Some(200));

        let msg = b"proxied-payload";
        c1.write_all(msg).await.unwrap();
        let mut echoed = vec![0u8; msg.len()];
        c1.read_exact(&mut echoed).await.unwrap();
        assert_eq!(echoed, msg);
        drop(c1);

        assert_eq!(upstream_hits.load(Ordering::SeqCst), 1);
        assert_eq!(echo_hits.load(Ordering::SeqCst), 1);

        // Toggle unhealthy -> immediately Fail-Closed without hitting upstream or target
        server.set_upstream_healthy(false);
        let mut c2 = TcpStream::connect(server.local_addr()).await.unwrap();
        c2.write_all(connect_req.as_bytes()).await.unwrap();
        let mut resp2 = String::new();
        c2.read_to_string(&mut resp2).await.unwrap();
        assert!(resp2.starts_with("HTTP/1.1 502 Bad Gateway\r\n"));
        assert_eq!(upstream_hits.load(Ordering::SeqCst), 1);
        assert_eq!(echo_hits.load(Ordering::SeqCst), 1);

        let audit_log = server.audit_log();
        wait_for_audit_len(&audit_log, 2).await;

        let stats = server.shutdown().await.unwrap();
        assert_eq!(stats.allowed_requests, 1);
        assert_eq!(stats.blocked_requests, 1);
        assert_eq!(stats.fail_closed_blocks, 1);

        upstream_task.abort();
        echo_task.abort();
    }

    #[tokio::test]
    async fn preflight_check_upstream_passes_on_live_listener_and_fails_on_closed_port() {
        let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
            .await
            .unwrap();
        let live_addr = listener.local_addr().unwrap();

        let accept_task = tokio::spawn(async move {
            let _ = listener.accept().await;
        });

        let ok_res = preflight_check_upstream(live_addr, Duration::from_secs(2)).await;
        assert!(ok_res.reachable);
        assert!(ok_res.latency_ms.is_some());
        assert!(ok_res.error.is_none());
        assert!(ok_res.clone().into_result().is_ok());

        let _ = accept_task.await;

        // Bind then drop a fresh listener so the port is deterministically closed.
        let closed_listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
            .await
            .unwrap();
        let closed_addr = closed_listener.local_addr().unwrap();
        drop(closed_listener);

        let err_res = preflight_check_upstream(closed_addr, Duration::from_secs(2)).await;
        assert!(!err_res.reachable);
        assert!(err_res.latency_ms.is_none());
        assert!(err_res.error.is_some());
        let err = err_res.into_result().unwrap_err();
        assert_eq!(err.code(), ErrorCode::NetworkBlocked);
    }

    #[tokio::test]
    async fn active_tunnels_gauge_tracks_open_connect_tunnel_and_post_body_forward() {
        let (echo_addr, _, echo_task) = spawn_echo_server().await;
        let server = LoopbackProxyServer::bind(LoopbackProxyConfig::new(
            "telemetry",
            NetworkSection::default(),
        ))
        .await
        .unwrap();

        // Open a CONNECT tunnel and verify active_tunnels == 1 while open
        let mut tunnel = TcpStream::connect(server.local_addr()).await.unwrap();
        let req = format!("CONNECT {echo_addr} HTTP/1.1\r\nHost: {echo_addr}\r\n\r\n");
        tunnel.write_all(req.as_bytes()).await.unwrap();
        let HeadReadOutcome::Ready { head, .. } =
            read_http_head(&mut tunnel, Duration::from_secs(5)).await
        else {
            panic!("expected CONNECT 200");
        };
        assert_eq!(parse_http_status_code(&head), Some(200));
        assert_eq!(server.stats().active_tunnels, 1);

        drop(tunnel);
        let audit_log = server.audit_log();
        wait_for_audit_len(&audit_log, 1).await;
        assert_eq!(server.stats().active_tunnels, 0);

        // Plain HTTP POST with split Content-Length body
        let origin = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
            .await
            .unwrap();
        let origin_addr = origin.local_addr().unwrap();
        let origin_task = tokio::spawn(async move {
            let (mut conn, _) = origin.accept().await.unwrap();
            let HeadReadOutcome::Ready { head, mut leftover } =
                read_http_head(&mut conn, Duration::from_secs(5)).await
            else {
                panic!("expected POST headers");
            };
            let req_parsed = parse_http_request(&head).unwrap();
            assert_eq!(req_parsed.method, "POST");
            assert_eq!(req_parsed.content_length, Some(11));
            while leftover.len() < 11 {
                let mut tmp = [0u8; 64];
                let n = conn.read(&mut tmp).await.unwrap();
                assert!(n > 0);
                leftover.extend_from_slice(&tmp[..n]);
            }
            assert_eq!(&leftover[..11], b"hello-world");
            conn.write_all(
                b"HTTP/1.1 201 Created\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
            )
            .await
            .unwrap();
            let _ = conn.shutdown().await;
        });

        let mut post_client = TcpStream::connect(server.local_addr()).await.unwrap();
        let post_head = format!(
            "POST http://{origin_addr}/submit HTTP/1.1\r\nHost: {origin_addr}\r\nContent-Length: 11\r\n\r\nhello-"
        );
        post_client.write_all(post_head.as_bytes()).await.unwrap();
        post_client.flush().await.unwrap();
        tokio::time::sleep(Duration::from_millis(10)).await;
        post_client.write_all(b"world").await.unwrap();

        let mut post_resp = String::new();
        post_client.read_to_string(&mut post_resp).await.unwrap();
        assert!(post_resp.starts_with("HTTP/1.1 201 Created\r\n"));
        assert!(post_resp.ends_with("\r\n\r\nok"));

        origin_task.await.unwrap();
        let stats = server.shutdown().await.unwrap();
        assert_eq!(stats.allowed_requests, 2);
        assert_eq!(stats.active_tunnels, 0);
        echo_task.abort();
    }

    #[tokio::test]
    async fn upstream_auth_rejection_enforces_fail_closed_with_zero_direct_fallback() {
        let (echo_addr, echo_hits, echo_task) = spawn_echo_server().await;
        let expected = ProxyBasicAuth::new("valid-user", "valid-pass");
        let (upstream_addr, upstream_hits, upstream_task) =
            spawn_mock_upstream_proxy(Some(expected.proxy_authorization_header_value())).await;

        let net = NetworkSection {
            routing_mode: RoutingMode::Proxy,
            upstream_proxy_ref: Some("vault://proxies/corp".to_owned()),
            ..NetworkSection::default()
        };

        // Configure wrong password -> upstream replies 407 -> loopback proxy MUST fail closed (502, 0 direct hits)
        let server =
            LoopbackProxyServer::bind(LoopbackProxyConfig::new("auth-fail", net).with_upstream(
                UpstreamProxyConfig::new(upstream_addr).with_basic_auth("valid-user", "wrong-pass"),
            ))
            .await
            .unwrap();

        let mut client = TcpStream::connect(server.local_addr()).await.unwrap();
        let req = format!("CONNECT {echo_addr} HTTP/1.1\r\nHost: {echo_addr}\r\n\r\n");
        client.write_all(req.as_bytes()).await.unwrap();
        let mut resp = String::new();
        client.read_to_string(&mut resp).await.unwrap();
        assert!(resp.starts_with("HTTP/1.1 502 Bad Gateway\r\n"));
        assert!(resp.contains("X-Sahasra-Block: fail-closed"));
        assert_eq!(upstream_hits.load(Ordering::SeqCst), 1);
        assert_eq!(echo_hits.load(Ordering::SeqCst), 0);

        let audit_log = server.audit_log();
        wait_for_audit_len(&audit_log, 1).await;
        let stats = server.shutdown().await.unwrap();
        assert_eq!(stats.fail_closed_blocks, 1);
        assert_eq!(stats.blocked_requests, 1);
        assert_eq!(stats.allowed_requests, 0);

        upstream_task.abort();
        echo_task.abort();
    }

    #[test]
    fn parse_authority_handles_ipv4_ipv6_fqdn_and_rejects_invalid_inputs() {
        assert_eq!(
            parse_authority("Example.COM:443", 443),
            Some(("example.com".to_owned(), 443))
        );
        assert_eq!(
            parse_authority("[::1]:8443", 443),
            Some(("::1".to_owned(), 8443))
        );
        assert_eq!(parse_authority("[::1]", 80), Some(("::1".to_owned(), 80)));
        assert_eq!(parse_authority("example.com:0", 443), None);
        assert_eq!(parse_authority("bad host:443", 443), None);
        assert_eq!(parse_authority("user@example.com:443", 443), None);
        assert_eq!(parse_authority("", 443), None);
    }
}
