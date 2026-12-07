//! Enclave-governed structured HTTP / REST / GraphQL execution Hand ([`ApiHand`]).
//!
//! Provides a lightweight, non-browser Hand (`HandKind::Api`) that enforces Enclave domain
//! allowlist/blocklist and Fail-Closed network policies via [`DomainFilter`] before opening
//! any outbound socket, supports structured REST JSON and GraphQL payloads, enforces
//! end-to-end request deadlines, and caps buffered response payloads with explicit truncation
//! metadata.

use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

use http_body_util::{BodyExt as _, Full};
use hyper::body::{Body as _, Bytes};
use hyper::header::{CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use hyper::{Method, Request, Uri};
use sahasra_core::{EnclaveConfig, HandId, NetworkSection, SahasraError, SahasraResult};
use sahasra_net::{
    EnvProxyConfig, EnvProxyHttpsClient, NetworkDecision, NetworkPolicyEvaluator,
    apply_http_proxy_auth_if_needed, build_env_proxy_https_client,
    build_env_proxy_https_client_with_config, format_error_chain,
};
use serde::{Deserialize, Serialize};
use tokio::time::Instant;
use tracing::debug;

/// Default total request timeout (connect + headers + body streaming) in milliseconds.
pub const DEFAULT_API_TIMEOUT_MS: u64 = 30_000;

/// Default maximum response body size buffered by [`ApiHand`] (2 MiB).
pub const DEFAULT_API_MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;

/// Hard upper bound on response body size buffered by [`ApiHand`] (8 MiB).
pub const HARD_CAP_API_MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

/// Supported HTTP methods for structured [`ApiHand`] requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum ApiHttpMethod {
    /// HTTP `GET`.
    Get,
    /// HTTP `POST`.
    Post,
    /// HTTP `PUT`.
    Put,
    /// HTTP `PATCH`.
    Patch,
    /// HTTP `DELETE`.
    Delete,
    /// HTTP `HEAD`.
    Head,
}

impl ApiHttpMethod {
    /// Returns the canonical uppercase HTTP verb string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Patch => "PATCH",
            Self::Delete => "DELETE",
            Self::Head => "HEAD",
        }
    }

    /// Converts this verb into a [`hyper::Method`].
    pub fn to_hyper_method(self) -> Method {
        match self {
            Self::Get => Method::GET,
            Self::Post => Method::POST,
            Self::Put => Method::PUT,
            Self::Patch => Method::PATCH,
            Self::Delete => Method::DELETE,
            Self::Head => Method::HEAD,
        }
    }
}

impl fmt::Display for ApiHttpMethod {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Structured HTTP / REST / GraphQL request specification executed by [`ApiHand`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApiRequestSpec {
    /// HTTP method to send.
    pub method: ApiHttpMethod,
    /// Target `http://` or `https://` URL.
    pub url: String,
    /// Optional request headers to attach to the outbound request.
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    /// Optional JSON request body (used when `graphql_query` is `None`).
    #[serde(default)]
    pub body: Option<serde_json::Value>,
    /// Optional GraphQL query document; when set, builds `{"query": ..., "variables": ...}`.
    #[serde(default)]
    pub graphql_query: Option<String>,
    /// Optional GraphQL variables payload paired with `graphql_query`.
    #[serde(default)]
    pub graphql_variables: Option<serde_json::Value>,
    /// Optional per-request total deadline in milliseconds.
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    /// Optional per-request response body cap in bytes (clamped to [`HARD_CAP_API_MAX_RESPONSE_BYTES`]).
    #[serde(default)]
    pub max_response_bytes: Option<usize>,
}

impl ApiRequestSpec {
    /// Creates an HTTP `GET` request specification for `url`.
    pub fn get(url: impl Into<String>) -> Self {
        Self {
            method: ApiHttpMethod::Get,
            url: url.into(),
            headers: BTreeMap::new(),
            body: None,
            graphql_query: None,
            graphql_variables: None,
            timeout_ms: None,
            max_response_bytes: None,
        }
    }

    /// Creates an HTTP `POST` request specification with a JSON `body`.
    pub fn post_json(url: impl Into<String>, body: serde_json::Value) -> Self {
        Self {
            method: ApiHttpMethod::Post,
            url: url.into(),
            headers: BTreeMap::new(),
            body: Some(body),
            graphql_query: None,
            graphql_variables: None,
            timeout_ms: None,
            max_response_bytes: None,
        }
    }

    /// Creates an HTTP `POST` GraphQL request specification with `query` and optional `variables`.
    pub fn graphql(
        url: impl Into<String>,
        query: impl Into<String>,
        variables: Option<serde_json::Value>,
    ) -> Self {
        Self {
            method: ApiHttpMethod::Post,
            url: url.into(),
            headers: BTreeMap::new(),
            body: None,
            graphql_query: Some(query.into()),
            graphql_variables: variables,
            timeout_ms: None,
            max_response_bytes: None,
        }
    }

    /// Inserts or replaces a request header and returns `self`.
    pub fn with_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.insert(name.into(), value.into());
        self
    }

    /// Sets the per-request total deadline in milliseconds and returns `self`.
    pub fn with_timeout_ms(mut self, timeout_ms: u64) -> Self {
        self.timeout_ms = Some(timeout_ms);
        self
    }

    /// Sets the per-request maximum buffered response size in bytes and returns `self`.
    pub fn with_max_response_bytes(mut self, max_response_bytes: usize) -> Self {
        self.max_response_bytes = Some(max_response_bytes);
        self
    }
}

/// Structured HTTP response produced by [`ApiHand::execute`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApiResponseResult {
    /// Identifier of the [`ApiHand`] that executed the request.
    pub hand_id: HandId,
    /// Name of the governing Enclave.
    pub enclave: String,
    /// HTTP method executed.
    pub method: ApiHttpMethod,
    /// Executed target URL.
    pub url: String,
    /// HTTP response status code.
    pub status_code: u16,
    /// Lowercased response headers (duplicate header values joined with `", "`).
    pub headers: BTreeMap<String, String>,
    /// UTF-8 (lossy) decoded text of the buffered response body.
    pub body_text: String,
    /// Best-effort parsed JSON payload when `content-type` indicates JSON and `!truncated`.
    pub body_json: Option<serde_json::Value>,
    /// `true` when additional response bytes existed beyond the effective byte limit.
    pub truncated: bool,
    /// End-to-end request latency in milliseconds.
    pub latency_ms: u64,
}

/// Enclave-scoped outbound host policy filter wrapping [`NetworkPolicyEvaluator`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DomainFilter {
    evaluator: NetworkPolicyEvaluator,
}

impl DomainFilter {
    /// Builds a [`DomainFilter`] from an Enclave's [`NetworkSection`].
    pub fn from_network(network: NetworkSection) -> Self {
        Self {
            evaluator: NetworkPolicyEvaluator::new(network),
        }
    }

    /// Evaluates `(host, port)` against the Enclave policy and fails closed with
    /// [`SahasraError::NetworkBlocked`] when denied.
    pub fn check_host(
        &self,
        enclave: &str,
        host: &str,
        port: u16,
    ) -> SahasraResult<NetworkDecision> {
        match self.evaluator.evaluate(host, port) {
            decision @ NetworkDecision::Allow { .. } => Ok(decision),
            NetworkDecision::Block { reason, rule } => Err(SahasraError::NetworkBlocked(format!(
                "enclave `{enclave}` blocked host `{host}` ({rule}): {reason}"
            ))),
        }
    }

    /// Returns `true` when `(host, port)` is permitted by the underlying Enclave policy.
    pub fn is_allowed(&self, host: &str, port: u16) -> bool {
        self.evaluator.evaluate(host, port).is_allowed()
    }

    /// Returns a reference to the underlying [`NetworkPolicyEvaluator`].
    pub const fn evaluator(&self) -> &NetworkPolicyEvaluator {
        &self.evaluator
    }
}

/// Enclave-governed structured HTTP / REST / GraphQL execution Hand.
#[derive(Debug, Clone)]
pub struct ApiHand {
    hand_id: HandId,
    enclave: EnclaveConfig,
    domain_filter: DomainFilter,
    default_timeout: Duration,
    max_body_bytes: usize,
    proxy_config: Option<EnvProxyConfig>,
}

impl ApiHand {
    /// Creates an [`ApiHand`] with default timeout ([`DEFAULT_API_TIMEOUT_MS`]) and
    /// default response body cap ([`DEFAULT_API_MAX_RESPONSE_BYTES`]).
    pub fn new(hand_id: HandId, enclave: EnclaveConfig) -> Self {
        Self::with_limits(
            hand_id,
            enclave,
            Duration::from_millis(DEFAULT_API_TIMEOUT_MS),
            DEFAULT_API_MAX_RESPONSE_BYTES,
        )
    }

    /// Creates an [`ApiHand`] with explicit default timeout and response body cap
    /// (clamped to [`HARD_CAP_API_MAX_RESPONSE_BYTES`]).
    pub fn with_limits(
        hand_id: HandId,
        enclave: EnclaveConfig,
        default_timeout: Duration,
        max_body_bytes: usize,
    ) -> Self {
        let domain_filter = DomainFilter::from_network(enclave.network.clone());
        let clamped_timeout = if default_timeout.is_zero() {
            Duration::from_millis(1)
        } else {
            default_timeout
        };
        let clamped_max_body = max_body_bytes.min(HARD_CAP_API_MAX_RESPONSE_BYTES);
        Self {
            hand_id,
            enclave,
            domain_filter,
            default_timeout: clamped_timeout,
            max_body_bytes: clamped_max_body,
            proxy_config: None,
        }
    }

    /// Configures an explicit [`EnvProxyConfig`] for outbound HTTP/HTTPS requests made by this
    /// [`ApiHand`] instead of reading process proxy environment variables dynamically.
    pub fn with_proxy_config(mut self, proxy_config: EnvProxyConfig) -> Self {
        self.proxy_config = Some(proxy_config);
        self
    }

    /// Returns any explicit [`EnvProxyConfig`] configured on this [`ApiHand`].
    pub const fn proxy_config(&self) -> Option<&EnvProxyConfig> {
        self.proxy_config.as_ref()
    }

    /// Returns the identifier of this [`ApiHand`].
    pub const fn hand_id(&self) -> &HandId {
        &self.hand_id
    }

    /// Returns the governing [`EnclaveConfig`].
    pub const fn enclave(&self) -> &EnclaveConfig {
        &self.enclave
    }

    /// Returns the governing Enclave name.
    pub fn enclave_name(&self) -> &str {
        &self.enclave.enclave.name
    }

    /// Returns the Enclave [`DomainFilter`].
    pub const fn domain_filter(&self) -> &DomainFilter {
        &self.domain_filter
    }

    /// Returns the default total request timeout.
    pub const fn default_timeout(&self) -> Duration {
        self.default_timeout
    }

    /// Returns the default maximum response body size in bytes.
    pub const fn max_body_bytes(&self) -> usize {
        self.max_body_bytes
    }

    /// Executes a structured HTTP / REST / GraphQL request under this Enclave's network policy.
    ///
    /// Security and execution order:
    /// 1. Validates the URL scheme (`http://` or `https://`) and non-empty host.
    /// 2. Evaluates [`DomainFilter::check_host`] before opening any socket or TLS handshake.
    /// 3. Serializes GraphQL or JSON payloads and validates request headers.
    /// 4. Executes HTTP/1.1 or HTTP/2 (with native Rustls TLS 1.2/1.3 for `https://`)
    ///    under a single total deadline and bounded response frame streaming.
    pub async fn execute(&self, spec: &ApiRequestSpec) -> SahasraResult<ApiResponseResult> {
        let started = Instant::now();
        let parsed = parse_and_validate_url(&spec.url)?;

        self.domain_filter
            .check_host(&self.enclave.enclave.name, &parsed.host, parsed.port)?;

        let _is_https = parsed.is_https;

        let (body_bytes, default_json_content_type) = build_request_body(spec)?;
        let request = build_hyper_request(
            spec.method,
            parsed.uri,
            &spec.headers,
            body_bytes,
            default_json_content_type,
        )?;

        let timeout = spec
            .timeout_ms
            .map_or(self.default_timeout, Duration::from_millis);
        let timeout_ms = u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX);
        let deadline = started.checked_add(timeout).ok_or_else(|| {
            SahasraError::InvalidConfig(format!(
                "request timeout {timeout_ms} ms overflows monotonic clock"
            ))
        })?;
        let response_limit = spec
            .max_response_bytes
            .unwrap_or(self.max_body_bytes)
            .min(HARD_CAP_API_MAX_RESPONSE_BYTES);

        debug!(
            hand_id = %self.hand_id,
            enclave = %self.enclave.enclave.name,
            method = %spec.method,
            host = %parsed.host,
            port = parsed.port,
            timeout_ms,
            response_limit,
            "executing ApiHand HTTP/1.1 request"
        );

        let target_url = parsed.url;
        let (status_code, headers, collected, truncated) = match self.proxy_config.as_ref() {
            Some(proxy_cfg) => {
                execute_http_request_with_proxy(
                    request,
                    &target_url,
                    deadline,
                    timeout_ms,
                    response_limit,
                    proxy_cfg,
                )
                .await?
            }
            None => {
                execute_http_request(request, &target_url, deadline, timeout_ms, response_limit)
                    .await?
            }
        };

        let body_json = parse_best_effort_json(&headers, &collected, truncated);
        let body_text = String::from_utf8_lossy(&collected).into_owned();
        let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);

        Ok(ApiResponseResult {
            hand_id: self.hand_id.clone(),
            enclave: self.enclave.enclave.name.clone(),
            method: spec.method,
            url: target_url,
            status_code,
            headers,
            body_text,
            body_json,
            truncated,
            latency_ms,
        })
    }
}

async fn execute_http_request(
    mut request: Request<Full<Bytes>>,
    target_url: &str,
    deadline: Instant,
    timeout_ms: u64,
    response_limit: usize,
) -> SahasraResult<(u16, BTreeMap<String, String>, Vec<u8>, bool)> {
    let client = build_env_proxy_https_client::<Full<Bytes>>();
    apply_http_proxy_auth_if_needed(&mut request, None);
    send_http_request(
        &client,
        request,
        target_url,
        deadline,
        timeout_ms,
        response_limit,
    )
    .await
}

async fn execute_http_request_with_proxy(
    mut request: Request<Full<Bytes>>,
    target_url: &str,
    deadline: Instant,
    timeout_ms: u64,
    response_limit: usize,
    proxy_config: &EnvProxyConfig,
) -> SahasraResult<(u16, BTreeMap<String, String>, Vec<u8>, bool)> {
    let client = build_env_proxy_https_client_with_config::<Full<Bytes>>(proxy_config.clone());
    apply_http_proxy_auth_if_needed(&mut request, Some(proxy_config));
    send_http_request(
        &client,
        request,
        target_url,
        deadline,
        timeout_ms,
        response_limit,
    )
    .await
}

async fn send_http_request(
    client: &EnvProxyHttpsClient<Full<Bytes>>,
    request: Request<Full<Bytes>>,
    target_url: &str,
    deadline: Instant,
    timeout_ms: u64,
    response_limit: usize,
) -> SahasraResult<(u16, BTreeMap<String, String>, Vec<u8>, bool)> {
    tokio::time::timeout_at(deadline, async {
        let response = client.request(request).await.map_err(|err| {
            SahasraError::ProtocolError(format!(
                "HTTP request to `{target_url}` failed: {}",
                format_error_chain(&err)
            ))
        })?;

        let status_code = response.status().as_u16();
        let headers = collect_response_headers(response.headers());
        let (collected, truncated) =
            collect_bounded_body(response.into_body(), response_limit, target_url).await?;

        Ok::<_, SahasraError>((status_code, headers, collected, truncated))
    })
    .await
    .map_err(|_| {
        SahasraError::ProtocolError(format!(
            "HTTP request to `{target_url}` timed out after {timeout_ms} ms"
        ))
    })?
}

fn parse_best_effort_json(
    headers: &BTreeMap<String, String>,
    collected: &[u8],
    truncated: bool,
) -> Option<serde_json::Value> {
    if truncated {
        return None;
    }
    let is_json = headers
        .get("content-type")
        .is_some_and(|value| value.to_ascii_lowercase().contains("json"));
    if !is_json {
        return None;
    }
    serde_json::from_slice::<serde_json::Value>(collected).ok()
}

struct ValidatedUrl {
    url: String,
    uri: Uri,
    host: String,
    port: u16,
    is_https: bool,
}

fn parse_and_validate_url(raw_url: &str) -> SahasraResult<ValidatedUrl> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
        return Err(SahasraError::InvalidConfig(
            "API request URL must not be empty".to_owned(),
        ));
    }

    let uri: Uri = trimmed.parse().map_err(|err| {
        SahasraError::InvalidConfig(format!("invalid API request URL `{trimmed}`: {err}"))
    })?;

    let Some(scheme) = uri.scheme_str() else {
        return Err(SahasraError::InvalidConfig(format!(
            "API request URL `{trimmed}` is missing a scheme; expected `http://` or `https://`"
        )));
    };

    let (is_https, default_port) = if scheme.eq_ignore_ascii_case("http") {
        (false, 80_u16)
    } else if scheme.eq_ignore_ascii_case("https") {
        (true, 443_u16)
    } else {
        return Err(SahasraError::InvalidConfig(format!(
            "unsupported URL scheme `{scheme}` in `{trimmed}`; only `http` and `https` are permitted"
        )));
    };

    let Some(host) = uri
        .host()
        .filter(|candidate| !candidate.trim_matches(['[', ']']).is_empty())
        .map(str::to_owned)
    else {
        return Err(SahasraError::InvalidConfig(format!(
            "API request URL `{trimmed}` is missing a valid host"
        )));
    };

    let port = uri.port_u16().unwrap_or(default_port);

    Ok(ValidatedUrl {
        url: trimmed.to_owned(),
        uri,
        host,
        port,
        is_https,
    })
}

fn build_request_body(spec: &ApiRequestSpec) -> SahasraResult<(Bytes, bool)> {
    if let Some(query) = &spec.graphql_query {
        if query.trim().is_empty() {
            return Err(SahasraError::InvalidConfig(
                "GraphQL query must not be blank".to_owned(),
            ));
        }

        let payload = serde_json::json!({
            "query": query,
            "variables": spec
                .graphql_variables
                .clone()
                .unwrap_or(serde_json::Value::Null),
        });
        let encoded = serde_json::to_vec(&payload).map_err(|err| {
            SahasraError::InvalidConfig(format!("failed to serialize GraphQL payload: {err}"))
        })?;
        return Ok((Bytes::from(encoded), true));
    }

    if let Some(body) = &spec.body {
        let encoded = serde_json::to_vec(body).map_err(|err| {
            SahasraError::InvalidConfig(format!("failed to serialize JSON request body: {err}"))
        })?;
        return Ok((Bytes::from(encoded), true));
    }

    Ok((Bytes::new(), false))
}

fn build_hyper_request(
    method: ApiHttpMethod,
    uri: Uri,
    headers: &BTreeMap<String, String>,
    body_bytes: Bytes,
    default_json_content_type: bool,
) -> SahasraResult<Request<Full<Bytes>>> {
    let mut builder = Request::builder().method(method.to_hyper_method()).uri(uri);
    let mut has_content_type = false;

    for (raw_name, raw_value) in headers {
        let name = HeaderName::from_bytes(raw_name.as_bytes()).map_err(|err| {
            SahasraError::InvalidConfig(format!("invalid HTTP header name `{raw_name}`: {err}"))
        })?;
        let value = HeaderValue::from_str(raw_value).map_err(|err| {
            SahasraError::InvalidConfig(format!(
                "invalid HTTP header value for `{raw_name}`: {err}"
            ))
        })?;
        if name == CONTENT_TYPE {
            has_content_type = true;
        }
        builder = builder.header(name, value);
    }

    if default_json_content_type && !has_content_type {
        builder = builder.header(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    }

    builder.body(Full::new(body_bytes)).map_err(|err| {
        SahasraError::InvalidConfig(format!("failed to construct HTTP request: {err}"))
    })
}

fn collect_response_headers(header_map: &HeaderMap) -> BTreeMap<String, String> {
    let mut headers = BTreeMap::new();
    for (name, value) in header_map {
        let key = name.as_str().to_owned();
        let val = value.to_str().map_or_else(
            |_| String::from_utf8_lossy(value.as_bytes()).into_owned(),
            str::to_owned,
        );
        headers
            .entry(key)
            .and_modify(|existing: &mut String| {
                existing.push_str(", ");
                existing.push_str(&val);
            })
            .or_insert(val);
    }
    headers
}

async fn collect_bounded_body(
    mut body: hyper::body::Incoming,
    limit: usize,
    url: &str,
) -> SahasraResult<(Vec<u8>, bool)> {
    let initial_cap = usize::try_from(body.size_hint().lower())
        .unwrap_or(0)
        .min(limit)
        .min(64 * 1024);
    let mut collected = Vec::with_capacity(initial_cap);
    let mut truncated = false;

    while let Some(frame_result) = body.frame().await {
        let frame = frame_result.map_err(|err| {
            SahasraError::ProtocolError(format!(
                "failed reading HTTP response body from `{url}`: {err}"
            ))
        })?;

        if let Some(chunk) = frame.data_ref() {
            if chunk.is_empty() {
                continue;
            }

            let remaining = limit.saturating_sub(collected.len());
            if remaining == 0 {
                truncated = true;
                break;
            }

            if chunk.len() > remaining {
                collected.extend_from_slice(&chunk[..remaining]);
                truncated = true;
                break;
            }

            collected.extend_from_slice(chunk);

            if collected.len() >= limit && body.size_hint().lower() > 0 {
                truncated = true;
                break;
            }
        }
    }

    Ok((collected, truncated))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::net::SocketAddr;

    use sahasra_core::{ErrorCode, RoutingMode};
    use serde_json::json;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::task::JoinHandle;

    use super::*;

    #[derive(Debug)]
    struct CapturedHttpRequest {
        method: String,
        target: String,
        headers: BTreeMap<String, String>,
        body: Vec<u8>,
    }

    async fn read_http_request(stream: &mut TcpStream) -> CapturedHttpRequest {
        let mut raw = Vec::new();
        let mut buf = [0_u8; 4096];

        let header_end = loop {
            let n = stream.read(&mut buf).await.unwrap();
            assert!(n > 0, "client closed before sending HTTP headers");
            raw.extend_from_slice(&buf[..n]);
            if let Some(pos) = raw.windows(4).position(|window| window == b"\r\n\r\n") {
                break pos + 4;
            }
        };

        let header_text = String::from_utf8(raw[..header_end].to_vec()).unwrap();
        let mut lines = header_text.split("\r\n");
        let request_line = lines.next().unwrap();
        let mut parts = request_line.split_whitespace();
        let method = parts.next().unwrap().to_owned();
        let target = parts.next().unwrap().to_owned();

        let mut headers = BTreeMap::new();
        for line in lines {
            if line.is_empty() {
                continue;
            }
            if let Some((name, value)) = line.split_once(':') {
                headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
            }
        }

        let content_length = headers
            .get("content-length")
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(0);

        let mut body = raw[header_end..].to_vec();
        while body.len() < content_length {
            let n = stream.read(&mut buf).await.unwrap();
            if n == 0 {
                break;
            }
            body.extend_from_slice(&buf[..n]);
        }
        body.truncate(content_length);

        CapturedHttpRequest {
            method,
            target,
            headers,
            body,
        }
    }

    async fn spawn_single_response_server<F>(handler: F) -> (SocketAddr, JoinHandle<()>)
    where
        F: FnOnce(CapturedHttpRequest) -> Vec<u8> + Send + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let handle = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let req = read_http_request(&mut stream).await;
            let response = handler(req);
            let _ = stream.write_all(&response).await;
            let _ = stream.flush().await;
            let _ = stream.shutdown().await;
        });

        (addr, handle)
    }

    fn http_response(status: &str, content_type: &str, body: &[u8]) -> Vec<u8> {
        let mut out = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nX-Test-Server: sahasra-local\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        out.extend_from_slice(body);
        out
    }

    fn loopback_enclave(name: &str) -> EnclaveConfig {
        let mut cfg = EnclaveConfig::default_for(name);
        cfg.network.allow_domains = vec!["127.0.0.1".to_owned(), "localhost".to_owned()];
        cfg
    }

    #[tokio::test]
    async fn get_request_forwards_headers_and_parses_json_response() {
        let (addr, server) = spawn_single_response_server(|req| {
            assert_eq!(req.method, "GET");
            assert_eq!(req.target, "/v1/items?limit=2");
            assert_eq!(
                req.headers.get("authorization").map(String::as_str),
                Some("Bearer secret-token")
            );
            assert_eq!(
                req.headers.get("x-trace-id").map(String::as_str),
                Some("trace-99")
            );
            assert!(req.body.is_empty());

            let payload = br#"{"items":["alpha","beta"],"count":2}"#;
            http_response("200 OK", "application/json; charset=utf-8", payload)
        })
        .await;

        let hand = ApiHand::new(HandId::new("api-get-1"), loopback_enclave("research"));
        let url = format!("http://{addr}/v1/items?limit=2");
        let spec = ApiRequestSpec::get(&url)
            .with_header("Authorization", "Bearer secret-token")
            .with_header("X-Trace-Id", "trace-99");

        let resp = hand.execute(&spec).await.unwrap();
        server.await.unwrap();

        assert_eq!(resp.hand_id, HandId::new("api-get-1"));
        assert_eq!(resp.enclave, "research");
        assert_eq!(resp.method, ApiHttpMethod::Get);
        assert_eq!(resp.url, url);
        assert_eq!(resp.status_code, 200);
        assert_eq!(
            resp.headers.get("x-test-server").map(String::as_str),
            Some("sahasra-local")
        );
        assert_eq!(resp.body_text, r#"{"items":["alpha","beta"],"count":2}"#);
        assert_eq!(
            resp.body_json,
            Some(json!({"items": ["alpha", "beta"], "count": 2}))
        );
        assert!(!resp.truncated);
    }

    #[tokio::test]
    async fn post_json_and_malformed_json_response_best_effort() {
        // 1. Valid JSON POST + JSON response
        let (addr_ok, server_ok) = spawn_single_response_server(|req| {
            assert_eq!(req.method, "POST");
            assert_eq!(req.target, "/v1/echo");
            assert_eq!(
                req.headers.get("content-type").map(String::as_str),
                Some("application/json")
            );
            let parsed: serde_json::Value = serde_json::from_slice(&req.body).unwrap();
            assert_eq!(parsed, json!({"name": "sahasra", "active": true}));

            http_response("201 Created", "application/json", br#"{"created":true}"#)
        })
        .await;

        let hand = ApiHand::new(HandId::new("api-post-1"), loopback_enclave("ops"));
        let spec_ok = ApiRequestSpec::post_json(
            format!("http://{addr_ok}/v1/echo"),
            json!({"name": "sahasra", "active": true}),
        );
        let resp_ok = hand.execute(&spec_ok).await.unwrap();
        server_ok.await.unwrap();

        assert_eq!(resp_ok.status_code, 201);
        assert_eq!(resp_ok.body_json, Some(json!({"created": true})));
        assert!(!resp_ok.truncated);

        // 2. Malformed body with JSON content-type succeeds with body_json == None
        let (addr_bad, server_bad) = spawn_single_response_server(|req| {
            assert_eq!(req.method, "POST");
            // Explicit custom Content-Type (mixed case) is preserved and not duplicated.
            assert_eq!(
                req.headers.get("content-type").map(String::as_str),
                Some("application/merge-patch+json")
            );
            http_response(
                "200 OK",
                "application/json; charset=utf-8",
                b"{not-valid-json",
            )
        })
        .await;

        let spec_bad = ApiRequestSpec::post_json(
            format!("http://{addr_bad}/v1/bad-json"),
            json!({"patch": 1}),
        )
        .with_header("Content-Type", "application/merge-patch+json");

        let resp_bad = hand.execute(&spec_bad).await.unwrap();
        server_bad.await.unwrap();

        assert_eq!(resp_bad.status_code, 200);
        assert_eq!(resp_bad.body_text, "{not-valid-json");
        assert_eq!(resp_bad.body_json, None);
        assert!(!resp_bad.truncated);
    }

    #[tokio::test]
    async fn graphql_request_serializes_query_variables_and_content_type() {
        let (addr, server) = spawn_single_response_server(|req| {
            assert_eq!(req.method, "POST");
            assert_eq!(req.target, "/graphql");
            assert_eq!(
                req.headers.get("content-type").map(String::as_str),
                Some("application/json")
            );
            let payload: serde_json::Value = serde_json::from_slice(&req.body).unwrap();
            assert_eq!(
                payload,
                json!({
                    "query": "query Viewer($id: ID!) { viewer(id: $id) { login } }",
                    "variables": { "id": "u-42" }
                })
            );

            http_response(
                "200 OK",
                "application/json",
                br#"{"data":{"viewer":{"login":"alice"}}}"#,
            )
        })
        .await;

        let hand = ApiHand::new(HandId::new("api-gql-1"), loopback_enclave("gql"));
        let spec = ApiRequestSpec::graphql(
            format!("http://{addr}/graphql"),
            "query Viewer($id: ID!) { viewer(id: $id) { login } }",
            Some(json!({"id": "u-42"})),
        );

        let resp = hand.execute(&spec).await.unwrap();
        server.await.unwrap();

        assert_eq!(resp.status_code, 200);
        assert_eq!(
            resp.body_json,
            Some(json!({"data": {"viewer": {"login": "alice"}}}))
        );

        // Blank GraphQL query fails cleanly with InvalidConfig before opening any socket.
        let blank_spec =
            ApiRequestSpec::graphql(format!("http://{addr}/graphql"), "   \n\t ", None);
        let err = hand.execute(&blank_spec).await.unwrap_err();
        assert_eq!(err.code(), ErrorCode::InvalidConfig);
        assert!(err.to_string().contains("GraphQL query"));
    }

    #[tokio::test]
    async fn domain_policy_blocks_http_and_https_before_transport_and_rejects_bad_schemes() {
        let mut enclave = EnclaveConfig::default_for("strict-api");
        enclave.network.allow_domains =
            vec!["*.allowed.example".to_owned(), "allowed.example".to_owned()];
        enclave.network.deny_domains = vec!["secret.allowed.example".to_owned()];

        let hand = ApiHand::new(HandId::new("api-net-1"), enclave);

        // Direct DomainFilter checks
        assert!(hand.domain_filter().is_allowed("api.allowed.example", 80));
        assert!(
            !hand
                .domain_filter()
                .is_allowed("secret.allowed.example", 443)
        );
        assert!(!hand.domain_filter().is_allowed("unlisted.example", 80));

        // Unlisted HTTP host -> NetworkBlocked
        let http_err = hand
            .execute(&ApiRequestSpec::get("http://unlisted.example/v1/data"))
            .await
            .unwrap_err();
        assert_eq!(http_err.code(), ErrorCode::NetworkBlocked);
        assert!(http_err.to_string().contains("strict-api"));
        assert!(http_err.to_string().contains("unlisted.example"));

        // Unlisted HTTPS host -> NetworkBlocked (must fail closed BEFORE TLS check)
        let https_unlisted_err = hand
            .execute(&ApiRequestSpec::get("https://unlisted.example/v1/secret"))
            .await
            .unwrap_err();
        assert_eq!(https_unlisted_err.code(), ErrorCode::NetworkBlocked);
        assert!(https_unlisted_err.to_string().contains("strict-api"));

        // Explicitly denied subdomain over HTTPS -> NetworkBlocked
        let https_denied_err = hand
            .execute(&ApiRequestSpec::get("https://secret.allowed.example/admin"))
            .await
            .unwrap_err();
        assert_eq!(https_denied_err.code(), ErrorCode::NetworkBlocked);
        assert!(https_denied_err.to_string().contains("deny_domains"));

        // Allowed HTTPS host passes domain policy and reaches native Rustls transport
        // (unreachable RFC 2606 `.example` host fails cleanly at transport/DNS as ProtocolError)
        let https_allowed_err = hand
            .execute(
                &ApiRequestSpec::get("https://api.allowed.example/v1/ok").with_timeout_ms(2_000),
            )
            .await
            .unwrap_err();
        assert_eq!(https_allowed_err.code(), ErrorCode::ProtocolError);
        assert!(
            https_allowed_err
                .to_string()
                .contains("https://api.allowed.example/v1/ok")
        );

        // Fail-closed proxy mode without upstream proxy ref -> NetworkBlocked
        let mut proxy_enclave = EnclaveConfig::default_for("proxy-only");
        proxy_enclave.network.routing_mode = RoutingMode::Proxy;
        proxy_enclave.network.upstream_proxy_ref = None;
        let proxy_hand = ApiHand::new(HandId::new("api-proxy-1"), proxy_enclave);
        let proxy_err = proxy_hand
            .execute(&ApiRequestSpec::get("http://example.com/status"))
            .await
            .unwrap_err();
        assert_eq!(proxy_err.code(), ErrorCode::NetworkBlocked);
        assert!(proxy_err.to_string().contains("fail_closed"));

        // Invalid / non-HTTP schemes and missing host -> InvalidConfig
        for bad_url in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "ftp://allowed.example/pub/file.txt",
            "data:text/plain;base64,SGVsbG8=",
            "http:///missing-host",
            "https://",
            "   ",
        ] {
            let err = hand
                .execute(&ApiRequestSpec::get(bad_url))
                .await
                .unwrap_err();
            assert_eq!(
                err.code(),
                ErrorCode::InvalidConfig,
                "expected InvalidConfig for `{bad_url}`, got {err:?}"
            );
        }
    }

    #[tokio::test]
    async fn request_timeout_enforces_deadline() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let _req = read_http_request(&mut stream).await;
            // Hold the connection open longer than the client's deadline.
            tokio::time::sleep(Duration::from_millis(600)).await;
        });

        let hand = ApiHand::new(HandId::new("api-timeout-1"), loopback_enclave("slow"));
        let spec = ApiRequestSpec::get(format!("http://{addr}/slow")).with_timeout_ms(60);

        let started = Instant::now();
        let err = hand.execute(&spec).await.unwrap_err();
        let elapsed = started.elapsed();

        assert_eq!(err.code(), ErrorCode::ProtocolError);
        assert!(err.to_string().contains("timed out"));
        assert!(
            elapsed < Duration::from_millis(500),
            "expected prompt timeout, took {elapsed:?}"
        );

        server.abort();
    }

    #[tokio::test]
    async fn max_response_bytes_truncates_and_disables_json_parsing() {
        let large_bytes = format!(r#"{{"payload":"{}"}}"#, "x".repeat(512)).into_bytes();

        let (addr, server) = spawn_single_response_server(move |_req| {
            http_response("200 OK", "application/json", &large_bytes)
        })
        .await;

        let hand = ApiHand::with_limits(
            HandId::new("api-trunc-1"),
            loopback_enclave("bounded"),
            Duration::from_secs(5),
            HARD_CAP_API_MAX_RESPONSE_BYTES + 1024,
        );
        assert_eq!(hand.max_body_bytes(), HARD_CAP_API_MAX_RESPONSE_BYTES);

        let limit = 64_usize;
        let spec =
            ApiRequestSpec::get(format!("http://{addr}/large")).with_max_response_bytes(limit);
        let resp = hand.execute(&spec).await.unwrap();
        server.await.unwrap();

        assert_eq!(resp.status_code, 200);
        assert!(resp.truncated);
        assert!(resp.body_text.len() <= limit);
        assert_eq!(resp.body_text.len(), limit);
        assert_eq!(resp.body_json, None);

        // Exact-size chunked response with additional trailing chunk must also detect truncation.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let chunk_addr = listener.local_addr().unwrap();
        let chunk_server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let _req = read_http_request(&mut stream).await;
            let header = b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
            stream.write_all(header).await.unwrap();
            stream
                .write_all(b"10\r\n0123456789abcdef\r\n")
                .await
                .unwrap();
            stream.flush().await.unwrap();
            let _ = stream.write_all(b"4\r\nmore\r\n0\r\n\r\n").await;
            let _ = stream.flush().await;
            let _ = stream.shutdown().await;
        });

        let chunk_spec =
            ApiRequestSpec::get(format!("http://{chunk_addr}/stream")).with_max_response_bytes(16);
        let chunk_resp = hand.execute(&chunk_spec).await.unwrap();
        chunk_server.await.unwrap();

        assert!(chunk_resp.truncated);
        assert_eq!(chunk_resp.body_text, "0123456789abcdef");
        assert_eq!(chunk_resp.body_text.len(), 16);

        // Exact-size non-truncated response reports truncated == false.
        let (exact_addr, exact_server) = spawn_single_response_server(|_req| {
            http_response("200 OK", "application/json", br#"{"ok":123456789}"#)
        })
        .await;
        let exact_spec =
            ApiRequestSpec::get(format!("http://{exact_addr}/exact")).with_max_response_bytes(16);
        let exact_resp = hand.execute(&exact_spec).await.unwrap();
        exact_server.await.unwrap();

        assert!(!exact_resp.truncated);
        assert_eq!(exact_resp.body_text.len(), 16);
        assert_eq!(exact_resp.body_json, Some(json!({"ok": 123_456_789})));
    }

    #[test]
    fn dto_serialization_and_method_helpers_round_trip() {
        for (method, expected) in [
            (ApiHttpMethod::Get, "GET"),
            (ApiHttpMethod::Post, "POST"),
            (ApiHttpMethod::Put, "PUT"),
            (ApiHttpMethod::Patch, "PATCH"),
            (ApiHttpMethod::Delete, "DELETE"),
            (ApiHttpMethod::Head, "HEAD"),
        ] {
            assert_eq!(method.as_str(), expected);
            assert_eq!(method.to_string(), expected);
            assert_eq!(method.to_hyper_method().as_str(), expected);
            let encoded = serde_json::to_string(&method).unwrap();
            assert_eq!(encoded, format!("\"{expected}\""));
            let decoded: ApiHttpMethod = serde_json::from_str(&encoded).unwrap();
            assert_eq!(decoded, method);
        }

        let spec = ApiRequestSpec::graphql(
            "http://127.0.0.1:8080/graphql",
            "{ health }",
            Some(json!({"verbose": false})),
        )
        .with_header("X-Env", "test")
        .with_timeout_ms(2_500)
        .with_max_response_bytes(4_096);

        let raw_spec = serde_json::to_string(&spec).unwrap();
        let parsed_spec: ApiRequestSpec = serde_json::from_str(&raw_spec).unwrap();
        assert_eq!(parsed_spec, spec);

        let result = ApiResponseResult {
            hand_id: HandId::new("api-1"),
            enclave: "default".to_owned(),
            method: ApiHttpMethod::Get,
            url: "http://127.0.0.1:8080/health".to_owned(),
            status_code: 200,
            headers: BTreeMap::from([("content-type".to_owned(), "application/json".to_owned())]),
            body_text: r#"{"status":"ok"}"#.to_owned(),
            body_json: Some(json!({"status": "ok"})),
            truncated: false,
            latency_ms: 4,
        };
        let raw_result = serde_json::to_string(&result).unwrap();
        let parsed_result: ApiResponseResult = serde_json::from_str(&raw_result).unwrap();
        assert_eq!(parsed_result, result);
    }

    #[tokio::test]
    async fn http_proxy_routing_auth_and_no_proxy_bypass() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::sync::Mutex;

        let proxy_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_addr = proxy_listener.local_addr().unwrap();
        let proxy_hits = Arc::new(AtomicUsize::new(0));
        let proxy_hits_srv = Arc::clone(&proxy_hits);
        let captured_proxy_reqs = Arc::new(Mutex::new(Vec::new()));
        let captured_proxy_reqs_srv = Arc::clone(&captured_proxy_reqs);

        let proxy_server = tokio::spawn(async move {
            while let Ok((mut stream, _)) = proxy_listener.accept().await {
                proxy_hits_srv.fetch_add(1, Ordering::SeqCst);
                let req = read_http_request(&mut stream).await;
                captured_proxy_reqs_srv.lock().await.push(req);
                let resp = http_response(
                    "200 OK",
                    "application/json",
                    br#"{"via":"proxy","ok":true}"#,
                );
                let _ = stream.write_all(&resp).await;
                let _ = stream.flush().await;
                let _ = stream.shutdown().await;
            }
        });

        let mut enclave = EnclaveConfig::default_for("proxy-api");
        enclave.network.allow_domains = vec![
            "api.example.invalid".to_owned(),
            "127.0.0.1".to_owned(),
            "localhost".to_owned(),
        ];

        let proxy_cfg = EnvProxyConfig {
            http_proxy: Some(format!("http://agent:tok@{proxy_addr}")),
            https_proxy: None,
            all_proxy: None,
            no_proxy: Some("127.0.0.1,localhost".to_owned()),
        };

        let hand = ApiHand::new(HandId::new("api-proxy-route"), enclave)
            .with_proxy_config(proxy_cfg.clone());
        assert_eq!(hand.proxy_config(), Some(&proxy_cfg));

        // 1. Target not in NO_PROXY routes through the local HTTP proxy with absolute-form URI
        //    and Proxy-Authorization header.
        let proxied_spec = ApiRequestSpec::get("http://api.example.invalid/v1/proxied?mode=env")
            .with_header("X-Client", "api-hand");
        let proxied_resp = hand.execute(&proxied_spec).await.unwrap();
        assert_eq!(proxied_resp.status_code, 200);
        assert_eq!(
            proxied_resp.body_json,
            Some(json!({"via": "proxy", "ok": true}))
        );
        assert_eq!(proxy_hits.load(Ordering::SeqCst), 1);

        {
            let captured = captured_proxy_reqs.lock().await;
            assert_eq!(captured.len(), 1);
            assert_eq!(captured[0].method, "GET");
            assert_eq!(
                captured[0].target,
                "http://api.example.invalid/v1/proxied?mode=env"
            );
            assert_eq!(
                captured[0].headers.get("x-client").map(String::as_str),
                Some("api-hand")
            );
            assert_eq!(
                captured[0]
                    .headers
                    .get("proxy-authorization")
                    .map(String::as_str),
                Some("Basic YWdlbnQ6dG9r")
            );
        }

        // 2. Target matching NO_PROXY (127.0.0.1) connects directly and bypasses the proxy.
        let (direct_addr, direct_server) = spawn_single_response_server(|req| {
            assert_eq!(req.method, "GET");
            assert_eq!(req.target, "/v1/direct");
            assert!(
                !req.headers.contains_key("proxy-authorization"),
                "direct NO_PROXY request must not send Proxy-Authorization: {:?}",
                req.headers
            );
            http_response("200 OK", "application/json", br#"{"via":"direct"}"#)
        })
        .await;

        let direct_spec = ApiRequestSpec::get(format!("http://{direct_addr}/v1/direct"));
        let direct_resp = hand.execute(&direct_spec).await.unwrap();
        direct_server.await.unwrap();

        assert_eq!(direct_resp.status_code, 200);
        assert_eq!(direct_resp.body_json, Some(json!({"via": "direct"})));
        assert_eq!(
            proxy_hits.load(Ordering::SeqCst),
            1,
            "NO_PROXY target must bypass the HTTP proxy"
        );

        proxy_server.abort();
    }
}
