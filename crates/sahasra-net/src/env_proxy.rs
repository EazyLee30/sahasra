//! Environment-aware HTTP/HTTPS/SOCKS5 proxy connector for outbound Rust HTTP clients.
//!
//! Honors standard proxy environment variables (`HTTPS_PROXY` / `https_proxy`,
//! `HTTP_PROXY` / `http_proxy`, `ALL_PROXY` / `all_proxy`, and `NO_PROXY` / `no_proxy`)
//! across `ApiHand`, `NativeHttpEcoDriver`, OTA downloads, protocol pipelines, and
//! scheduler webhooks without introducing third-party proxy crates.

use std::error::Error as StdError;
use std::future::Future;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use hyper::body::Body;
use hyper::header::{HeaderValue, PROXY_AUTHORIZATION};
use hyper::rt::{Read, ReadBufCursor, Write};
use hyper::{Request, Uri};
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::{Connected, Connection};
use hyper_util::rt::{TokioExecutor, TokioIo};
use rustls::pki_types::pem::PemObject as _;
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{ClientConfig, RootCertStore};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use tower::Service;

const MAX_CONNECT_RESPONSE_BYTES: usize = 16 * 1024;
const DEFAULT_POOL_IDLE_TIMEOUT_SECS: u64 = 60;
const EXTRA_CA_FILE_ENV_VARS: [&str; 4] = [
    "SSL_CERT_FILE",
    "CURL_CA_BUNDLE",
    "REQUESTS_CA_BUNDLE",
    "NODE_EXTRA_CA_CERTS",
];
const SYSTEM_CA_BUNDLE_PATHS: [&str; 6] = [
    "/etc/ssl/certs/ca-certificates.crt",
    "/etc/pki/tls/certs/ca-bundle.crt",
    "/etc/ssl/ca-bundle.pem",
    "/etc/ssl/cert.pem",
    "/etc/pki/ca-trust/extracted/pem/tls-ca-bundle.pem",
    "/etc/ssl/certs/ca-bundle.crt",
];

/// Type alias for an outbound HTTP/HTTPS `hyper-util` client backed by [`EnvProxyConnector`].
pub type EnvProxyHttpsClient<B> = Client<HttpsConnector<EnvProxyConnector>, B>;

/// Snapshot of proxy environment settings (`HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY`, `NO_PROXY`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EnvProxyConfig {
    pub http_proxy: Option<String>,
    pub https_proxy: Option<String>,
    pub all_proxy: Option<String>,
    pub no_proxy: Option<String>,
}

impl EnvProxyConfig {
    /// Reads proxy settings from process environment variables following standard curl precedence
    /// (lowercase variable preferred over uppercase when both are set).
    pub fn from_env() -> Self {
        Self {
            http_proxy: env_first_nonempty(&["http_proxy", "HTTP_PROXY"]),
            https_proxy: env_first_nonempty(&["https_proxy", "HTTPS_PROXY"]),
            all_proxy: env_first_nonempty(&["all_proxy", "ALL_PROXY"]),
            no_proxy: env_first_nonempty(&["no_proxy", "NO_PROXY"]),
        }
    }

    /// Resolves the proxy endpoint applicable to `uri`, returning `Ok(None)` when direct
    /// connection should be used (no proxy configured or matched by `NO_PROXY`).
    pub fn resolve_proxy_for(&self, uri: &Uri) -> Result<Option<ParsedEnvProxy>, io::Error> {
        let scheme = uri.scheme_str().unwrap_or("http").to_ascii_lowercase();
        let Some(raw_host) = uri.host() else {
            return Ok(None);
        };
        let host = strip_ipv6_brackets(raw_host);
        let port = uri.port_u16().unwrap_or_else(|| default_port(&scheme));

        if let Some(no_proxy) = self.no_proxy.as_deref()
            && host_matches_no_proxy(host, port, no_proxy)
        {
            return Ok(None);
        }

        let selected = match scheme.as_str() {
            "https" => self.https_proxy.as_deref().or(self.all_proxy.as_deref()),
            "http" => self.http_proxy.as_deref().or(self.all_proxy.as_deref()),
            _ => None,
        };

        let Some(raw_proxy) = selected.map(str::trim).filter(|val| !val.is_empty()) else {
            return Ok(None);
        };

        ParsedEnvProxy::parse(raw_proxy).map(Some)
    }
}

/// Supported upstream proxy transport protocols.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnvProxyProtocol {
    /// HTTP forward proxy (plain `http://` absolute-form or `CONNECT` tunnel for `https://`).
    Http,
    /// HTTPS (TLS-to-proxy) forward proxy (`https://` proxy URL with TLS before HTTP/`CONNECT`).
    Https,
    /// SOCKS5 / SOCKS5h proxy (RFC 1928 TCP CONNECT with remote DNS resolution).
    Socks5,
}

/// Parsed upstream proxy specification derived from environment variables.
#[derive(Clone, PartialEq, Eq)]
pub struct ParsedEnvProxy {
    pub protocol: EnvProxyProtocol,
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
    pub password: Option<String>,
}

impl std::fmt::Debug for ParsedEnvProxy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ParsedEnvProxy")
            .field("protocol", &self.protocol)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("username", &self.username)
            .field("password", &self.password.as_ref().map(|_| "[REDACTED]"))
            .finish()
    }
}

impl ParsedEnvProxy {
    /// Parses an HTTP or SOCKS5 proxy URL (for example `http://127.0.0.1:8080`,
    /// `http://user:pass@proxy.corp:3128`, `127.0.0.1:8080`, or `socks5h://127.0.0.1:1080`).
    pub fn parse(raw: &str) -> Result<Self, io::Error> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "proxy URL must not be empty",
            ));
        }

        let (protocol, rest) = if let Some((scheme, after)) = trimmed.split_once("://") {
            let lower = scheme.to_ascii_lowercase();
            match lower.as_str() {
                "http" => (EnvProxyProtocol::Http, after),
                "https" => (EnvProxyProtocol::Https, after),
                "socks5" | "socks5h" => (EnvProxyProtocol::Socks5, after),
                other => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!(
                            "unsupported proxy scheme `{other}` in `{trimmed}`; expected `http://`, `https://`, `socks5://`, or `socks5h://`"
                        ),
                    ));
                }
            }
        } else {
            (EnvProxyProtocol::Http, trimmed)
        };

        let authority = rest.split('/').next().unwrap_or(rest).trim();
        if authority.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("proxy URL `{trimmed}` missing host"),
            ));
        }

        let (userinfo, hostport) = match authority.rsplit_once('@') {
            Some((ui, hp)) => (Some(ui), hp),
            None => (None, authority),
        };

        let (username, password) = match userinfo {
            Some(ui) => match ui.split_once(':') {
                Some((user, pass)) => (Some(percent_decode(user)), Some(percent_decode(pass))),
                None => (Some(percent_decode(ui)), Some(String::new())),
            },
            None => (None, None),
        };

        let default_proxy_port = match protocol {
            EnvProxyProtocol::Http => 8080,
            EnvProxyProtocol::Https => 443,
            EnvProxyProtocol::Socks5 => 1080,
        };
        let (host, port) = split_host_and_port(hostport, default_proxy_port)?;

        Ok(Self {
            protocol,
            host,
            port,
            username,
            password,
        })
    }

    /// Formats the `Basic <base64>` `Proxy-Authorization` value when credentials are present.
    pub fn basic_auth_header_value(&self) -> Option<String> {
        let user = self.username.as_deref()?;
        let pass = self.password.as_deref().unwrap_or("");
        let encoded = BASE64_STANDARD.encode(format!("{user}:{pass}"));
        Some(format!("Basic {encoded}"))
    }
}

#[derive(Debug)]
enum ProxyTransport {
    Plain(TokioIo<TcpStream>),
    Tls(Box<TokioIo<TlsStream<TcpStream>>>),
}

/// Transport stream returned by [`EnvProxyConnector`], carrying Hyper proxy metadata so
/// `http://` forward-proxied requests automatically use absolute-form request URIs.
#[derive(Debug)]
pub struct EnvProxyStream {
    inner: ProxyTransport,
    is_proxied: bool,
}

impl Read for EnvProxyStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: ReadBufCursor<'_>,
    ) -> Poll<io::Result<()>> {
        match &mut self.inner {
            ProxyTransport::Plain(stream) => Pin::new(stream).poll_read(cx, buf),
            ProxyTransport::Tls(stream) => Pin::new(stream.as_mut()).poll_read(cx, buf),
        }
    }
}

impl Write for EnvProxyStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match &mut self.inner {
            ProxyTransport::Plain(stream) => Pin::new(stream).poll_write(cx, buf),
            ProxyTransport::Tls(stream) => Pin::new(stream.as_mut()).poll_write(cx, buf),
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match &mut self.inner {
            ProxyTransport::Plain(stream) => Pin::new(stream).poll_flush(cx),
            ProxyTransport::Tls(stream) => Pin::new(stream.as_mut()).poll_flush(cx),
        }
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match &mut self.inner {
            ProxyTransport::Plain(stream) => Pin::new(stream).poll_shutdown(cx),
            ProxyTransport::Tls(stream) => Pin::new(stream.as_mut()).poll_shutdown(cx),
        }
    }

    fn is_write_vectored(&self) -> bool {
        match &self.inner {
            ProxyTransport::Plain(stream) => stream.is_write_vectored(),
            ProxyTransport::Tls(stream) => stream.is_write_vectored(),
        }
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        match &mut self.inner {
            ProxyTransport::Plain(stream) => Pin::new(stream).poll_write_vectored(cx, bufs),
            ProxyTransport::Tls(stream) => Pin::new(stream.as_mut()).poll_write_vectored(cx, bufs),
        }
    }
}

impl Connection for EnvProxyStream {
    fn connected(&self) -> Connected {
        let mut connected = Connected::new();
        if self.is_proxied {
            connected = connected.proxy(true);
        }
        connected
    }
}

/// `tower::Service<Uri>` TCP connector supporting direct connections, HTTP forward proxies,
/// HTTPS `CONNECT` tunneling, SOCKS5/SOCKS5h proxies, and `NO_PROXY` rules.
#[derive(Debug, Clone, Default)]
pub struct EnvProxyConnector {
    explicit_config: Option<EnvProxyConfig>,
}

impl EnvProxyConnector {
    /// Creates a connector that reads `HTTP_PROXY`/`HTTPS_PROXY`/`ALL_PROXY`/`NO_PROXY`
    /// dynamically from the process environment on each outbound connection.
    pub const fn from_env() -> Self {
        Self {
            explicit_config: None,
        }
    }

    /// Creates a connector pinned to an explicit [`EnvProxyConfig`] (useful in tests and
    /// isolated enclave configurations).
    pub const fn with_config(config: EnvProxyConfig) -> Self {
        Self {
            explicit_config: Some(config),
        }
    }

    fn active_config(&self) -> EnvProxyConfig {
        self.explicit_config
            .clone()
            .unwrap_or_else(EnvProxyConfig::from_env)
    }
}

impl Service<Uri> for EnvProxyConnector {
    type Response = EnvProxyStream;
    type Error = io::Error;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send>>;

    fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, dst: Uri) -> Self::Future {
        let config = self.active_config();
        Box::pin(async move { connect_with_proxy(dst, &config).await })
    }
}

/// Builds a `hyper-util` HTTP/HTTPS client using `webpki-roots` and dynamic environment proxy
/// discovery (`HTTP_PROXY`/`HTTPS_PROXY`/`ALL_PROXY`/`NO_PROXY`).
pub fn build_env_proxy_https_client<B>() -> EnvProxyHttpsClient<B>
where
    B: Body + Send + 'static,
    B::Data: Send,
    B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    build_env_proxy_https_client_inner(EnvProxyConnector::from_env())
}

/// Builds a `hyper-util` HTTP/HTTPS client bound to an explicit [`EnvProxyConfig`].
pub fn build_env_proxy_https_client_with_config<B>(config: EnvProxyConfig) -> EnvProxyHttpsClient<B>
where
    B: Body + Send + 'static,
    B::Data: Send,
    B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    build_env_proxy_https_client_inner(EnvProxyConnector::with_config(config))
}

/// Formats an error together with its nested [`StdError::source`] chain so
/// Hyper connect/proxy/TLS failures expose their actionable root cause.
pub fn format_error_chain(err: &(dyn StdError + 'static)) -> String {
    let mut parts = vec![err.to_string()];
    let mut current = err.source();
    while let Some(source) = current {
        let text = source.to_string();
        if !text.is_empty() && parts.last().is_none_or(|prev| prev != &text) {
            parts.push(text);
        }
        current = source.source();
    }
    parts.join(": ")
}

/// Builds a `rustls` root store combining Mozilla WebPKI roots with system CA
/// bundles and environment CA overrides (`SSL_CERT_FILE`, `SSL_CERT_DIR`,
/// `CURL_CA_BUNDLE`, `REQUESTS_CA_BUNDLE`, `NODE_EXTRA_CA_CERTS`).
pub fn build_root_cert_store() -> RootCertStore {
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());

    for var in EXTRA_CA_FILE_ENV_VARS {
        if let Ok(path) = std::env::var(var) {
            let trimmed = path.trim();
            if !trimmed.is_empty() {
                load_pem_certs_into_store(&mut roots, Path::new(trimmed));
            }
        }
    }

    if let Ok(dir_list) = std::env::var("SSL_CERT_DIR") {
        for dir in std::env::split_paths(&dir_list) {
            load_pem_dir_into_store(&mut roots, &dir);
        }
    }

    for bundle_path in SYSTEM_CA_BUNDLE_PATHS {
        load_pem_certs_into_store(&mut roots, Path::new(bundle_path));
    }

    roots
}

fn load_pem_certs_into_store(roots: &mut RootCertStore, path: &Path) -> usize {
    let Ok(iter) = CertificateDer::pem_file_iter(path) else {
        return 0;
    };
    let certs: Vec<CertificateDer<'static>> = iter.filter_map(Result::ok).collect();
    if certs.is_empty() {
        return 0;
    }
    let (added, _ignored) = roots.add_parsable_certificates(certs);
    added
}

fn load_pem_dir_into_store(roots: &mut RootCertStore, dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let is_cert = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("pem") || ext.eq_ignore_ascii_case("crt"));
        if is_cert && path.is_file() {
            load_pem_certs_into_store(roots, &path);
        }
    }
}

fn build_tls_client_config(alpn_protocols: &[&[u8]]) -> ClientConfig {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let mut config = ClientConfig::builder()
        .with_root_certificates(build_root_cert_store())
        .with_no_client_auth();
    config.alpn_protocols = alpn_protocols.iter().map(|p| (*p).to_vec()).collect();
    config
}

fn build_env_proxy_https_client_inner<B>(connector: EnvProxyConnector) -> EnvProxyHttpsClient<B>
where
    B: Body + Send + 'static,
    B::Data: Send,
    B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    let tls_config = build_tls_client_config(&[]);
    let https = HttpsConnectorBuilder::new()
        .with_tls_config(tls_config)
        .https_or_http()
        .enable_http1()
        .enable_http2()
        .wrap_connector(connector);
    Client::builder(TokioExecutor::new())
        .pool_idle_timeout(Duration::from_secs(DEFAULT_POOL_IDLE_TIMEOUT_SECS))
        .build(https)
}

/// Attaches `Proxy-Authorization: Basic ...` to plain `http://` requests routed through an
/// authenticated HTTP proxy (for `https://` requests, credentials are sent during `CONNECT`).
pub fn apply_http_proxy_auth_if_needed<B>(
    request: &mut Request<B>,
    config: Option<&EnvProxyConfig>,
) {
    let is_plain_http = request
        .uri()
        .scheme_str()
        .is_some_and(|s| s.eq_ignore_ascii_case("http"));
    if !is_plain_http || request.headers().contains_key(PROXY_AUTHORIZATION) {
        return;
    }

    let resolved = match config {
        Some(cfg) => cfg.resolve_proxy_for(request.uri()),
        None => EnvProxyConfig::from_env().resolve_proxy_for(request.uri()),
    };

    if let Ok(Some(proxy)) = resolved
        && matches!(
            proxy.protocol,
            EnvProxyProtocol::Http | EnvProxyProtocol::Https
        )
        && let Some(auth_val) = proxy.basic_auth_header_value()
        && let Ok(header_val) = HeaderValue::from_str(&auth_val)
    {
        request
            .headers_mut()
            .insert(PROXY_AUTHORIZATION, header_val);
    }
}

async fn connect_with_proxy(dst: Uri, config: &EnvProxyConfig) -> io::Result<EnvProxyStream> {
    let scheme = dst.scheme_str().unwrap_or("http").to_ascii_lowercase();
    let raw_host = dst.host().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("target URI `{dst}` is missing host"),
        )
    })?;
    let target_host = strip_ipv6_brackets(raw_host);
    let target_port = dst.port_u16().unwrap_or_else(|| default_port(&scheme));

    let Some(proxy) = config.resolve_proxy_for(&dst)? else {
        let stream = TcpStream::connect((target_host, target_port)).await?;
        let _ = stream.set_nodelay(true);
        return Ok(EnvProxyStream {
            inner: ProxyTransport::Plain(TokioIo::new(stream)),
            is_proxied: false,
        });
    };

    let mut stream = TcpStream::connect((proxy.host.as_str(), proxy.port))
        .await
        .map_err(|err| {
            io::Error::new(
                err.kind(),
                format!(
                    "failed connecting to proxy `{}:{}` for `{dst}`: {err}",
                    proxy.host, proxy.port
                ),
            )
        })?;
    let _ = stream.set_nodelay(true);

    match proxy.protocol {
        EnvProxyProtocol::Socks5 => {
            socks5_connect_handshake(&mut stream, &proxy, target_host, target_port).await?;
            Ok(EnvProxyStream {
                inner: ProxyTransport::Plain(TokioIo::new(stream)),
                is_proxied: false,
            })
        }
        EnvProxyProtocol::Http => {
            if scheme == "https" {
                http_connect_tunnel(&mut stream, &proxy, target_host, target_port).await?;
                Ok(EnvProxyStream {
                    inner: ProxyTransport::Plain(TokioIo::new(stream)),
                    is_proxied: false,
                })
            } else {
                Ok(EnvProxyStream {
                    inner: ProxyTransport::Plain(TokioIo::new(stream)),
                    is_proxied: true,
                })
            }
        }
        EnvProxyProtocol::Https => {
            let server_name = ServerName::try_from(proxy.host.clone()).map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("invalid TLS server name for HTTPS proxy `{}`", proxy.host),
                )
            })?;
            let tls_connector =
                TlsConnector::from(Arc::new(build_tls_client_config(&[b"http/1.1"])));
            let mut tls_stream =
                tls_connector
                    .connect(server_name, stream)
                    .await
                    .map_err(|err| {
                        io::Error::other(format!(
                            "TLS handshake with HTTPS proxy `{}:{}` failed: {err}",
                            proxy.host, proxy.port
                        ))
                    })?;
            if scheme == "https" {
                http_connect_tunnel(&mut tls_stream, &proxy, target_host, target_port).await?;
                Ok(EnvProxyStream {
                    inner: ProxyTransport::Tls(Box::new(TokioIo::new(tls_stream))),
                    is_proxied: false,
                })
            } else {
                Ok(EnvProxyStream {
                    inner: ProxyTransport::Tls(Box::new(TokioIo::new(tls_stream))),
                    is_proxied: true,
                })
            }
        }
    }
}

async fn http_connect_tunnel<S>(
    stream: &mut S,
    proxy: &ParsedEnvProxy,
    target_host: &str,
    target_port: u16,
) -> io::Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let authority = format_authority(target_host, target_port);
    let mut req = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n");
    if let Some(auth_val) = proxy.basic_auth_header_value() {
        req.push_str("Proxy-Authorization: ");
        req.push_str(&auth_val);
        req.push_str("\r\n");
    }
    req.push_str("\r\n");

    stream.write_all(req.as_bytes()).await?;
    stream.flush().await?;

    // Read header block byte-by-byte so zero TLS bytes following the header terminator are consumed.
    let mut header_buf = Vec::with_capacity(256);
    let mut byte = [0_u8; 1];
    while !header_buf.ends_with(b"\r\n\r\n") && !header_buf.ends_with(b"\n\n") {
        let n = stream.read(&mut byte).await?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                format!(
                    "proxy `{}:{}` closed connection during CONNECT",
                    proxy.host, proxy.port
                ),
            ));
        }
        header_buf.push(byte[0]);
        if header_buf.len() > MAX_CONNECT_RESPONSE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "HTTP proxy CONNECT response header exceeded 16 KiB limit",
            ));
        }
    }

    let header_text = String::from_utf8_lossy(&header_buf);
    let status_line = header_text.lines().next().unwrap_or("");
    let status_code = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);

    if !(200..300).contains(&status_code) {
        return Err(io::Error::other(format!(
            "HTTP proxy `{}:{}` rejected CONNECT {authority}: `{}`",
            proxy.host,
            proxy.port,
            status_line.trim()
        )));
    }

    Ok(())
}

async fn socks5_authenticate(stream: &mut TcpStream, proxy: &ParsedEnvProxy) -> io::Result<()> {
    let has_auth = proxy.username.is_some();
    if has_auth {
        stream.write_all(&[0x05, 0x02, 0x00, 0x02]).await?;
    } else {
        stream.write_all(&[0x05, 0x01, 0x00]).await?;
    }
    stream.flush().await?;

    let mut greeting_resp = [0_u8; 2];
    stream.read_exact(&mut greeting_resp).await?;
    if greeting_resp[0] != 0x05 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid SOCKS5 version from proxy",
        ));
    }

    match greeting_resp[1] {
        0x00 => Ok(()),
        0x02 => {
            let user = proxy.username.as_deref().unwrap_or("").as_bytes();
            let pass = proxy.password.as_deref().unwrap_or("").as_bytes();
            let user_len = u8::try_from(user.len()).map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "SOCKS5 username exceeds 255 bytes",
                )
            })?;
            let pass_len = u8::try_from(pass.len()).map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "SOCKS5 password exceeds 255 bytes",
                )
            })?;
            let mut auth_msg = Vec::with_capacity(3 + user.len() + pass.len());
            auth_msg.push(0x01);
            auth_msg.push(user_len);
            auth_msg.extend_from_slice(user);
            auth_msg.push(pass_len);
            auth_msg.extend_from_slice(pass);
            stream.write_all(&auth_msg).await?;
            stream.flush().await?;

            let mut auth_resp = [0_u8; 2];
            stream.read_exact(&mut auth_resp).await?;
            if auth_resp[1] != 0x00 {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "SOCKS5 proxy username/password authentication failed",
                ));
            }
            Ok(())
        }
        0xFF => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "SOCKS5 proxy rejected all offered authentication methods",
        )),
        other => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("unsupported SOCKS5 authentication method 0x{other:02x}"),
        )),
    }
}

async fn socks5_connect_handshake(
    stream: &mut TcpStream,
    proxy: &ParsedEnvProxy,
    target_host: &str,
    target_port: u16,
) -> io::Result<()> {
    socks5_authenticate(stream, proxy).await?;

    let mut req = Vec::with_capacity(7 + target_host.len());
    req.extend_from_slice(&[0x05, 0x01, 0x00]);
    if let Ok(ip) = target_host.parse::<IpAddr>() {
        match ip {
            IpAddr::V4(v4) => {
                req.push(0x01);
                req.extend_from_slice(&v4.octets());
            }
            IpAddr::V6(v6) => {
                req.push(0x04);
                req.extend_from_slice(&v6.octets());
            }
        }
    } else {
        let host_bytes = target_host.as_bytes();
        let host_len = u8::try_from(host_bytes.len()).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "target hostname exceeds 255 bytes",
            )
        })?;
        req.push(0x03);
        req.push(host_len);
        req.extend_from_slice(host_bytes);
    }
    req.extend_from_slice(&target_port.to_be_bytes());
    stream.write_all(&req).await?;
    stream.flush().await?;

    let mut head = [0_u8; 4];
    stream.read_exact(&mut head).await?;
    if head[0] != 0x05 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid SOCKS5 CONNECT reply version",
        ));
    }
    if head[1] != 0x00 {
        return Err(io::Error::other(format!(
            "SOCKS5 proxy CONNECT failed with reply code 0x{:02x}",
            head[1]
        )));
    }

    match head[3] {
        0x01 => {
            let mut skip = [0_u8; 6];
            stream.read_exact(&mut skip).await?;
        }
        0x04 => {
            let mut skip = [0_u8; 18];
            stream.read_exact(&mut skip).await?;
        }
        0x03 => {
            let mut len = [0_u8; 1];
            stream.read_exact(&mut len).await?;
            let mut skip = vec![0_u8; usize::from(len[0]) + 2];
            stream.read_exact(&mut skip).await?;
        }
        other => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unsupported SOCKS5 reply address type 0x{other:02x}"),
            ));
        }
    }

    Ok(())
}

/// Evaluates standard `NO_PROXY` comma-separated rules against `(host, port)`.
pub fn host_matches_no_proxy(host: &str, port: u16, no_proxy: &str) -> bool {
    let normalized_host = strip_ipv6_brackets(host)
        .trim_end_matches('.')
        .to_ascii_lowercase();
    let parsed_ip = normalized_host.parse::<IpAddr>().ok();

    for raw_entry in no_proxy.split(',') {
        let entry = raw_entry.trim();
        if entry.is_empty() {
            continue;
        }
        if entry == "*" {
            return true;
        }

        if let Some((cidr_ip, prefix_len)) = parse_cidr(entry) {
            if let Some(ip) = parsed_ip
                && ip_in_cidr(ip, cidr_ip, prefix_len)
            {
                return true;
            }
            continue;
        }

        let (rule_host, rule_port) = split_no_proxy_rule(entry);
        if let Some(expected_port) = rule_port
            && expected_port != port
        {
            continue;
        }

        let normalized_rule = strip_ipv6_brackets(rule_host)
            .trim_start_matches("*.")
            .trim_start_matches('.')
            .trim_end_matches('.')
            .to_ascii_lowercase();
        if normalized_rule.is_empty() {
            continue;
        }

        if normalized_host == normalized_rule
            || normalized_host.ends_with(&format!(".{normalized_rule}"))
        {
            return true;
        }
    }

    false
}

fn env_first_nonempty(names: &[&str]) -> Option<String> {
    for name in names {
        if let Ok(val) = std::env::var(name) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

fn default_port(scheme: &str) -> u16 {
    if scheme.eq_ignore_ascii_case("https") {
        443
    } else {
        80
    }
}

fn strip_ipv6_brackets(host: &str) -> &str {
    host.strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host)
}

fn format_authority(host: &str, port: u16) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

fn split_host_and_port(hostport: &str, default_port: u16) -> Result<(String, u16), io::Error> {
    let trimmed = hostport.trim();
    if let Some(rest) = trimmed.strip_prefix('[') {
        let Some((ipv6, after_bracket)) = rest.split_once(']') else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("unterminated IPv6 host in proxy `{trimmed}`"),
            ));
        };
        let port = if let Some(port_str) = after_bracket.strip_prefix(':') {
            port_str.parse::<u16>().map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("invalid proxy port `{port_str}`"),
                )
            })?
        } else if after_bracket.is_empty() {
            default_port
        } else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("unexpected trailing characters `{after_bracket}` in proxy `{trimmed}`"),
            ));
        };
        return Ok((ipv6.to_owned(), port));
    }

    if let Some((host, port_str)) = trimmed.rsplit_once(':')
        && !host.contains(':')
    {
        if host.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("proxy `{trimmed}` missing host"),
            ));
        }
        let port = port_str.parse::<u16>().map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("invalid proxy port `{port_str}`"),
            )
        })?;
        return Ok((host.to_owned(), port));
    }

    if trimmed.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "proxy host must not be empty",
        ));
    }
    Ok((trimmed.to_owned(), default_port))
}

fn split_no_proxy_rule(entry: &str) -> (&str, Option<u16>) {
    if let Some(rest) = entry.strip_prefix('[')
        && let Some((host, after)) = rest.split_once(']')
    {
        let port = after.strip_prefix(':').and_then(|p| p.parse::<u16>().ok());
        return (host, port);
    }
    if let Some((host, port_str)) = entry.rsplit_once(':')
        && !host.contains(':')
        && let Ok(port) = port_str.parse::<u16>()
    {
        return (host, Some(port));
    }
    (entry, None)
}

fn parse_cidr(entry: &str) -> Option<(IpAddr, u8)> {
    let (ip_str, prefix_str) = entry.split_once('/')?;
    let ip: IpAddr = ip_str.parse().ok()?;
    let prefix: u8 = prefix_str.parse().ok()?;
    let max_bits = match ip {
        IpAddr::V4(_) => 32,
        IpAddr::V6(_) => 128,
    };
    if prefix <= max_bits {
        Some((ip, prefix))
    } else {
        None
    }
}

fn ip_in_cidr(ip: IpAddr, network: IpAddr, prefix_len: u8) -> bool {
    match (ip, network) {
        (IpAddr::V4(a), IpAddr::V4(b)) => ipv4_in_cidr(a, b, prefix_len),
        (IpAddr::V6(a), IpAddr::V6(b)) => ipv6_in_cidr(a, b, prefix_len),
        _ => false,
    }
}

fn ipv4_in_cidr(ip: Ipv4Addr, net: Ipv4Addr, prefix_len: u8) -> bool {
    if prefix_len == 0 {
        return true;
    }
    let mask = u32::MAX
        .checked_shl(32_u32.saturating_sub(u32::from(prefix_len)))
        .unwrap_or(0);
    (u32::from(ip) & mask) == (u32::from(net) & mask)
}

fn ipv6_in_cidr(ip: Ipv6Addr, net: Ipv6Addr, prefix_len: u8) -> bool {
    if prefix_len == 0 {
        return true;
    }
    let mask = u128::MAX
        .checked_shl(128_u32.saturating_sub(u32::from(prefix_len)))
        .unwrap_or(0);
    (u128::from(ip) & mask) == (u128::from(net) & mask)
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

const fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use http_body_util::{BodyExt as _, Empty};
    use hyper::body::Bytes;
    use tokio::net::TcpListener;

    use super::*;

    #[test]
    fn no_proxy_matches_exact_suffix_wildcard_port_and_cidr() {
        let rules =
            "localhost, .corp.internal, 127.0.0.0/8, 10.0.0.0/8, api.example.com:8443, ::1/128";
        assert!(host_matches_no_proxy("localhost", 80, rules));
        assert!(host_matches_no_proxy("git.corp.internal", 443, rules));
        assert!(host_matches_no_proxy("corp.internal", 443, rules));
        assert!(!host_matches_no_proxy("evilcorp.internal", 443, rules));
        assert!(host_matches_no_proxy("127.0.0.1", 8080, rules));
        assert!(host_matches_no_proxy("10.42.1.5", 443, rules));
        assert!(!host_matches_no_proxy("192.168.1.5", 443, rules));
        assert!(host_matches_no_proxy("api.example.com", 8443, rules));
        assert!(!host_matches_no_proxy("api.example.com", 443, rules));
        assert!(host_matches_no_proxy("::1", 80, rules));
        assert!(host_matches_no_proxy("anything.example.com", 443, "*"));
    }

    #[test]
    fn resolve_proxy_prefers_scheme_specific_and_parses_credentials() {
        let cfg = EnvProxyConfig {
            http_proxy: Some("http://alice:p%40ss@127.0.0.1:8080".to_owned()),
            https_proxy: Some("http://127.0.0.1:8443".to_owned()),
            all_proxy: Some("socks5h://127.0.0.1:1080".to_owned()),
            no_proxy: Some("localhost,127.0.0.1".to_owned()),
        };

        let plain_uri: Uri = "http://example.com/hello".parse().unwrap();
        let plain_proxy = cfg.resolve_proxy_for(&plain_uri).unwrap().unwrap();
        assert_eq!(plain_proxy.protocol, EnvProxyProtocol::Http);
        assert_eq!(plain_proxy.host, "127.0.0.1");
        assert_eq!(plain_proxy.port, 8080);
        assert_eq!(plain_proxy.username.as_deref(), Some("alice"));
        assert_eq!(plain_proxy.password.as_deref(), Some("p@ss"));
        assert!(plain_proxy.basic_auth_header_value().is_some());

        let tls_uri: Uri = "https://example.com/hello".parse().unwrap();
        let tls_proxy = cfg.resolve_proxy_for(&tls_uri).unwrap().unwrap();
        assert_eq!(tls_proxy.port, 8443);

        let bypassed_uri: Uri = "http://127.0.0.1:9000/status".parse().unwrap();
        assert!(cfg.resolve_proxy_for(&bypassed_uri).unwrap().is_none());
    }

    #[tokio::test]
    async fn http_forward_proxy_routes_absolute_uri_and_proxy_authorization() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_addr = listener.local_addr().unwrap();

        let proxy_task = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = vec![0_u8; 4096];
            let n = sock.read(&mut buf).await.unwrap();
            let req_text = String::from_utf8_lossy(&buf[..n]).into_owned();
            let body = "proxied-ok";
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
            sock.shutdown().await.unwrap();
            req_text
        });

        let cfg = EnvProxyConfig {
            http_proxy: Some(format!("http://bot:secret@{proxy_addr}")),
            https_proxy: None,
            all_proxy: None,
            no_proxy: None,
        };
        let client = build_env_proxy_https_client_with_config::<Empty<Bytes>>(cfg.clone());
        let mut req = Request::builder()
            .method("GET")
            .uri("http://example.invalid/test-path?q=1")
            .body(Empty::<Bytes>::new())
            .unwrap();
        apply_http_proxy_auth_if_needed(&mut req, Some(&cfg));

        let resp = client.request(req).await.unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        let body = resp.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(&body[..], b"proxied-ok");

        let captured = proxy_task.await.unwrap();
        assert!(
            captured.starts_with("GET http://example.invalid/test-path?q=1 HTTP/1.1\r\n"),
            "expected absolute-form proxy request line, got: {captured}"
        );
        let expected_auth = format!(
            "proxy-authorization: Basic {}",
            BASE64_STANDARD.encode("bot:secret")
        );
        assert!(
            captured
                .to_ascii_lowercase()
                .contains(&expected_auth.to_ascii_lowercase()),
            "expected Proxy-Authorization header in: {captured}"
        );
    }

    #[tokio::test]
    async fn https_connect_tunnel_sends_connect_and_proxy_auth_to_proxy() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_addr = listener.local_addr().unwrap();

        let proxy_task = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = vec![0_u8; 4096];
            let n = sock.read(&mut buf).await.unwrap();
            let req_text = String::from_utf8_lossy(&buf[..n]).into_owned();
            // Reject CONNECT with 407 so we verify CONNECT wire format deterministically without live TLS
            let resp = "HTTP/1.1 407 Proxy Authentication Required\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            sock.write_all(resp.as_bytes()).await.unwrap();
            sock.shutdown().await.unwrap();
            req_text
        });

        let cfg = EnvProxyConfig {
            http_proxy: None,
            https_proxy: Some(format!("http://corp:tok@{proxy_addr}")),
            all_proxy: None,
            no_proxy: None,
        };
        let mut connector = EnvProxyConnector::with_config(cfg);
        let err = connector
            .call("https://example.invalid:443/".parse().unwrap())
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("407"),
            "expected 407 proxy rejection error, got: {err}"
        );

        let captured = proxy_task.await.unwrap();
        assert!(
            captured.starts_with("CONNECT example.invalid:443 HTTP/1.1\r\n"),
            "expected CONNECT request line, got: {captured}"
        );
        assert!(captured.contains(&format!(
            "Proxy-Authorization: Basic {}",
            BASE64_STANDARD.encode("corp:tok")
        )));
    }

    #[test]
    fn parses_https_proxy_scheme_and_builds_merged_root_store() {
        let parsed = ParsedEnvProxy::parse("https://corp-user:secret@proxy.corp.local").unwrap();
        assert_eq!(parsed.protocol, EnvProxyProtocol::Https);
        assert_eq!(parsed.host, "proxy.corp.local");
        assert_eq!(parsed.port, 443);
        assert_eq!(parsed.username.as_deref(), Some("corp-user"));
        assert_eq!(parsed.password.as_deref(), Some("secret"));

        let parsed_port = ParsedEnvProxy::parse("https://proxy.corp.local:8443/").unwrap();
        assert_eq!(parsed_port.protocol, EnvProxyProtocol::Https);
        assert_eq!(parsed_port.port, 8443);

        let roots = build_root_cert_store();
        assert!(
            !roots.is_empty(),
            "merged root cert store must include at least WebPKI roots"
        );
    }

    #[test]
    fn format_error_chain_preserves_nested_root_cause() {
        let inner = io::Error::new(
            io::ErrorKind::PermissionDenied,
            "HTTP proxy 127.0.0.1:8080 rejected CONNECT: 407",
        );
        let outer = io::Error::new(io::ErrorKind::ConnectionRefused, inner);
        let formatted = format_error_chain(&outer);
        assert!(formatted.contains("407"), "got: {formatted}");
    }
}
