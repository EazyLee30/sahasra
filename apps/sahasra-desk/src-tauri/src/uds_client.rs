//! Pure-`std` HTTP/1.1 client over a local Unix Domain Socket (`sahasrad.sock`).
//!
//! Designed specifically for the `apps/sahasra-desk` Tauri v2 desktop bridge so
//! it requires zero extra Cargo dependencies, uses zero `unsafe` code, and
//! fails cleanly when `sahasrad` is offline.

use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, BufRead, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

/// Default socket read/write timeout for local UDS daemon calls.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_millis(2_500);

const DEFAULT_SOCKET_REL: &str = "~/.sahasra/sahasrad.sock";
const MAX_HEADER_LINE_BYTES: usize = 16 * 1024;
const MAX_HEADER_COUNT: usize = 128;
const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;

/// Resolves the `sahasrad` Unix Domain Socket path from `SAHASRA_SOCKET`
/// (expanding leading `~/` via `HOME`), defaulting to `~/.sahasra/sahasrad.sock`.
pub fn resolve_socket_path() -> PathBuf {
    let socket_env = std::env::var("SAHASRA_SOCKET").ok();
    let home_dir = std::env::var("HOME")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| {
            std::env::var("USERPROFILE")
                .ok()
                .filter(|value| !value.trim().is_empty())
        });

    resolve_socket_path_from(socket_env.as_deref(), home_dir.as_deref())
}

/// Pure helper resolving socket path and expanding leading `~/` without reading global env.
pub fn resolve_socket_path_from(socket_env: Option<&str>, home_dir: Option<&str>) -> PathBuf {
    let raw = socket_env
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(DEFAULT_SOCKET_REL);

    expand_tilde(raw, home_dir)
}

fn expand_tilde(path: &str, home_dir: Option<&str>) -> PathBuf {
    let Some(home) = home_dir.map(str::trim).filter(|value| !value.is_empty()) else {
        return PathBuf::from(path);
    };

    if path == "~" {
        return PathBuf::from(home);
    }
    if let Some(rest) = path.strip_prefix("~/") {
        return PathBuf::from(home).join(rest);
    }
    PathBuf::from(path)
}

/// Supported HTTP/1.1 verbs for control-plane UDS calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HttpMethod {
    Get,
    Post,
    Delete,
}

impl HttpMethod {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Delete => "DELETE",
        }
    }
}

/// Structured error body nested inside [`ApiEnvelope`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiErrorBody {
    #[serde(default)]
    pub code: String,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub hint: Option<String>,
    #[serde(default)]
    pub retryable: bool,
}

/// Canonical `/v1/*` JSON envelope returned by `sahasrad`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiEnvelope<T> {
    pub ok: bool,
    #[serde(default)]
    pub data: Option<T>,
    #[serde(default)]
    pub error: Option<ApiErrorBody>,
}

/// Raw parsed HTTP/1.1 response returned from the UDS transport.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub reason: String,
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
}

/// Structured error type for UDS transport, HTTP parsing, and daemon API failures.
#[derive(Debug)]
pub enum UdsError {
    /// Host operating system does not support Unix Domain Sockets.
    UnsupportedPlatform,
    /// Socket path does not exist on disk.
    NotFound(PathBuf),
    /// Socket exists or was rejected because no daemon is actively listening.
    ConnectionRefused(PathBuf),
    /// I/O operation exceeded the configured timeout.
    Timeout(String),
    /// Underlying socket/stream I/O error.
    Io {
        context: String,
        kind: io::ErrorKind,
        message: String,
    },
    /// Outgoing HTTP request parameters were invalid.
    InvalidRequest(String),
    /// Incoming HTTP/1.1 response could not be parsed.
    InvalidResponse(String),
    /// Response JSON could not be deserialized into the target DTO.
    InvalidJson(String),
    /// Daemon returned an explicit `ApiEnvelope` error (`ok == false`).
    ApiError {
        status: u16,
        code: String,
        message: String,
        hint: Option<String>,
        retryable: bool,
    },
    /// Daemon returned a non-2xx HTTP status without a structured error envelope.
    HttpStatus {
        status: u16,
        reason: String,
        body: String,
    },
}

impl UdsError {
    /// Returns `true` when the failure indicates the local daemon socket is unreachable
    /// or unsupported on this platform.
    pub fn is_offline(&self) -> bool {
        matches!(
            self,
            Self::NotFound(_)
                | Self::ConnectionRefused(_)
                | Self::UnsupportedPlatform
                | Self::Io {
                    kind: io::ErrorKind::NotFound
                        | io::ErrorKind::ConnectionRefused
                        | io::ErrorKind::NotConnected,
                    ..
                }
        )
    }

    /// Returns `true` when the daemon responded with HTTP 404 Not Found.
    pub fn is_http_not_found(&self) -> bool {
        matches!(
            self,
            Self::ApiError { status: 404, .. } | Self::HttpStatus { status: 404, .. }
        )
    }

    /// Returns the HTTP status code when the error originated from an HTTP response.
    pub fn http_status(&self) -> Option<u16> {
        match self {
            Self::ApiError { status, .. } | Self::HttpStatus { status, .. } => Some(*status),
            _ => None,
        }
    }
}

impl fmt::Display for UdsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedPlatform => {
                write!(
                    f,
                    "Unix Domain Socket transport is not supported on this platform"
                )
            }
            Self::NotFound(path) => {
                write!(f, "sahasrad socket not found at {}", path.display())
            }
            Self::ConnectionRefused(path) => {
                write!(f, "sahasrad refused connection at {}", path.display())
            }
            Self::Timeout(detail) => write!(f, "sahasrad UDS request timed out: {detail}"),
            Self::Io {
                context, message, ..
            } => write!(f, "sahasrad UDS I/O error ({context}): {message}"),
            Self::InvalidRequest(msg) => write!(f, "invalid UDS HTTP request: {msg}"),
            Self::InvalidResponse(msg) => write!(f, "invalid HTTP response from sahasrad: {msg}"),
            Self::InvalidJson(msg) => write!(f, "failed to decode JSON from sahasrad: {msg}"),
            Self::ApiError {
                status,
                code,
                message,
                hint,
                ..
            } => {
                if let Some(hint_text) = hint.as_deref().filter(|h| !h.trim().is_empty()) {
                    write!(
                        f,
                        "sahasrad API error (HTTP {status}, {code}): {message} (hint: {hint_text})"
                    )
                } else {
                    write!(f, "sahasrad API error (HTTP {status}, {code}): {message}")
                }
            }
            Self::HttpStatus {
                status,
                reason,
                body,
            } => {
                let snippet = body.trim();
                if snippet.is_empty() {
                    write!(f, "sahasrad returned HTTP {status} {reason}")
                } else {
                    write!(f, "sahasrad returned HTTP {status} {reason}: {snippet}")
                }
            }
        }
    }
}

impl std::error::Error for UdsError {}

/// Synchronous pure-`std` HTTP/1.1 client speaking to `sahasrad` over a Unix Domain Socket.
#[derive(Debug, Clone)]
pub struct UdsClient {
    socket_path: PathBuf,
    timeout: Duration,
}

impl UdsClient {
    /// Builds a client using [`resolve_socket_path`] and [`DEFAULT_TIMEOUT`].
    pub fn from_env() -> Self {
        Self::new(resolve_socket_path())
    }

    /// Builds a client for a specific socket path using [`DEFAULT_TIMEOUT`].
    pub fn new(socket_path: impl Into<PathBuf>) -> Self {
        Self {
            socket_path: socket_path.into(),
            timeout: DEFAULT_TIMEOUT,
        }
    }

    /// Builds a client with a custom read/write timeout.
    pub fn with_timeout(socket_path: impl Into<PathBuf>, timeout: Duration) -> Self {
        Self {
            socket_path: socket_path.into(),
            timeout,
        }
    }

    /// Returns the configured socket path.
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// Returns the socket path formatted as a lossy UTF-8 string for DTOs.
    pub fn socket_path_display(&self) -> String {
        self.socket_path.to_string_lossy().into_owned()
    }

    /// Sends a `GET` request and decodes the JSON payload (unwrapping `ApiEnvelope<T>` if present).
    pub fn get_json<T: DeserializeOwned>(&self, path: &str) -> Result<T, UdsError> {
        let response = self.request_raw(HttpMethod::Get, path, None)?;
        decode_json_response(&response)
    }

    /// Sends a `POST` request with a JSON body and decodes the JSON payload.
    pub fn post_json<B: Serialize, T: DeserializeOwned>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<T, UdsError> {
        let encoded =
            serde_json::to_vec(body).map_err(|err| UdsError::InvalidRequest(err.to_string()))?;
        let response = self.request_raw(HttpMethod::Post, path, Some(&encoded))?;
        decode_json_response(&response)
    }

    /// Sends a `DELETE` request and decodes the JSON payload.
    pub fn delete_json<T: DeserializeOwned>(&self, path: &str) -> Result<T, UdsError> {
        let response = self.request_raw(HttpMethod::Delete, path, None)?;
        decode_json_response(&response)
    }

    /// Executes a raw HTTP/1.1 request over the configured Unix Domain Socket.
    #[cfg(unix)]
    pub fn request_raw(
        &self,
        method: HttpMethod,
        path: &str,
        json_body: Option<&[u8]>,
    ) -> Result<HttpResponse, UdsError> {
        use std::io::{BufReader, Write};
        use std::os::unix::net::UnixStream;

        let request_bytes = build_http_request(method, path, json_body)?;

        let mut stream = UnixStream::connect(&self.socket_path)
            .map_err(|err| map_connect_error(&self.socket_path, err))?;

        stream
            .set_read_timeout(Some(self.timeout))
            .map_err(|err| map_io_error("set read timeout", err))?;
        stream
            .set_write_timeout(Some(self.timeout))
            .map_err(|err| map_io_error("set write timeout", err))?;

        stream
            .write_all(&request_bytes)
            .map_err(|err| map_io_error("write HTTP request", err))?;
        stream
            .flush()
            .map_err(|err| map_io_error("flush HTTP request", err))?;

        let mut reader = BufReader::new(stream);
        read_http_response(&mut reader)
    }

    /// Clean non-Unix fallback returning [`UdsError::UnsupportedPlatform`].
    #[cfg(not(unix))]
    pub fn request_raw(
        &self,
        _method: HttpMethod,
        _path: &str,
        _json_body: Option<&[u8]>,
    ) -> Result<HttpResponse, UdsError> {
        Err(UdsError::UnsupportedPlatform)
    }
}

/// Formats an HTTP/1.1 request with `Host: localhost`, `Accept: application/json`,
/// `Connection: close`, and JSON body framing headers when a payload is supplied.
pub fn build_http_request(
    method: HttpMethod,
    path: &str,
    json_body: Option<&[u8]>,
) -> Result<Vec<u8>, UdsError> {
    if !path.starts_with('/') {
        return Err(UdsError::InvalidRequest(format!(
            "HTTP target path must start with `/`, got `{path}`"
        )));
    }
    if path
        .bytes()
        .any(|b| b == b'\r' || b == b'\n' || b == b' ' || b == 0)
    {
        return Err(UdsError::InvalidRequest(
            "HTTP target path contains illegal control or whitespace characters".to_owned(),
        ));
    }

    let mut head = format!(
        "{} {} HTTP/1.1\r\nHost: localhost\r\nAccept: application/json\r\nConnection: close\r\n",
        method.as_str(),
        path
    );
    if let Some(payload) = json_body {
        head.push_str("Content-Type: application/json\r\n");
        head.push_str(&format!("Content-Length: {}\r\n", payload.len()));
    }
    head.push_str("\r\n");

    let mut out = head.into_bytes();
    if let Some(payload) = json_body {
        out.extend_from_slice(payload);
    }
    Ok(out)
}

/// Parses an HTTP/1.1 response from any buffered reader, handling `Content-Length`,
/// `Transfer-Encoding: chunked`, and read-to-EOF framing.
pub fn read_http_response<R: BufRead>(reader: &mut R) -> Result<HttpResponse, UdsError> {
    let Some(status_line_bytes) = read_limited_line(reader, MAX_HEADER_LINE_BYTES)? else {
        return Err(UdsError::InvalidResponse(
            "empty HTTP response from daemon".to_owned(),
        ));
    };
    let status_line = std::str::from_utf8(trim_line_end(&status_line_bytes))
        .map_err(|_| UdsError::InvalidResponse("status line is not valid UTF-8".to_owned()))?;

    let (version, rest) = status_line.split_once(' ').ok_or_else(|| {
        UdsError::InvalidResponse(format!("malformed HTTP status line `{status_line}`"))
    })?;
    if !version.starts_with("HTTP/1.") {
        return Err(UdsError::InvalidResponse(format!(
            "unsupported HTTP protocol version `{version}`"
        )));
    }

    let rest = rest.trim_start();
    let (status_str, reason) = rest
        .split_once(' ')
        .map_or((rest, ""), |(code, msg)| (code, msg.trim()));
    if status_str.len() != 3 {
        return Err(UdsError::InvalidResponse(format!(
            "invalid HTTP status code `{status_str}`"
        )));
    }
    let status = status_str.parse::<u16>().map_err(|_| {
        UdsError::InvalidResponse(format!("non-numeric HTTP status code `{status_str}`"))
    })?;

    let mut headers: BTreeMap<String, String> = BTreeMap::new();
    let mut header_end_reached = false;
    for _ in 0..=MAX_HEADER_COUNT {
        let Some(line_bytes) = read_limited_line(reader, MAX_HEADER_LINE_BYTES)? else {
            return Err(UdsError::InvalidResponse(
                "unexpected EOF while reading HTTP headers".to_owned(),
            ));
        };
        let trimmed = trim_line_end(&line_bytes);
        if trimmed.is_empty() {
            header_end_reached = true;
            break;
        }

        let line_text = String::from_utf8_lossy(trimmed);
        let Some((raw_name, raw_value)) = line_text.split_once(':') else {
            return Err(UdsError::InvalidResponse(format!(
                "malformed HTTP header `{line_text}`"
            )));
        };
        let name = raw_name.trim().to_ascii_lowercase();
        if name.is_empty() {
            return Err(UdsError::InvalidResponse(
                "HTTP header name must not be empty".to_owned(),
            ));
        }
        let value = raw_value.trim().to_owned();
        headers
            .entry(name)
            .and_modify(|existing| {
                existing.push_str(", ");
                existing.push_str(&value);
            })
            .or_insert(value);
    }

    if !header_end_reached {
        return Err(UdsError::InvalidResponse(
            "HTTP response exceeded maximum header count".to_owned(),
        ));
    }

    let body = if (100..200).contains(&status) || status == 204 || status == 304 {
        Vec::new()
    } else if is_chunked(&headers) {
        read_chunked_body(reader)?
    } else if let Some(raw_len) = headers.get("content-length") {
        let content_len = parse_content_length(raw_len)?;
        if content_len > MAX_BODY_BYTES {
            return Err(UdsError::InvalidResponse(
                "HTTP Content-Length exceeded maximum allowed size".to_owned(),
            ));
        }
        let mut buf = vec![0_u8; content_len];
        reader
            .read_exact(&mut buf)
            .map_err(|err| map_io_error("read HTTP body", err))?;
        buf
    } else {
        let mut buf = Vec::new();
        let mut limited = reader.take((MAX_BODY_BYTES as u64).saturating_add(1));
        limited
            .read_to_end(&mut buf)
            .map_err(|err| map_io_error("read HTTP body to EOF", err))?;
        if buf.len() > MAX_BODY_BYTES {
            return Err(UdsError::InvalidResponse(
                "HTTP response body exceeded maximum allowed size".to_owned(),
            ));
        }
        buf
    };

    Ok(HttpResponse {
        status,
        reason: reason.to_owned(),
        headers,
        body,
    })
}

/// Decodes a JSON response body, unwrapping `ApiEnvelope<T>` when present and falling back
/// to direct JSON deserialization otherwise.
pub fn decode_json_response<T: DeserializeOwned>(response: &HttpResponse) -> Result<T, UdsError> {
    let is_success = (200..300).contains(&response.status);
    let body_trimmed = std::str::from_utf8(&response.body)
        .map(str::trim)
        .unwrap_or("");

    if body_trimmed.is_empty() {
        if is_success {
            return serde_json::from_value(serde_json::Value::Null)
                .map_err(|err| UdsError::InvalidJson(err.to_string()));
        }
        return Err(UdsError::HttpStatus {
            status: response.status,
            reason: response.reason.clone(),
            body: String::new(),
        });
    }

    let parsed: serde_json::Value = match serde_json::from_slice(&response.body) {
        Ok(val) => val,
        Err(err) => {
            if !is_success {
                return Err(UdsError::HttpStatus {
                    status: response.status,
                    reason: response.reason.clone(),
                    body: String::from_utf8_lossy(&response.body).into_owned(),
                });
            }
            return Err(UdsError::InvalidJson(err.to_string()));
        }
    };

    if let Some(obj) = parsed.as_object()
        && let Some(ok_flag) = obj.get("ok").and_then(serde_json::Value::as_bool)
        && (obj.contains_key("data") || obj.contains_key("error"))
    {
        if !ok_flag {
            let error_body = obj
                .get("error")
                .filter(|value| !value.is_null())
                .and_then(|value| serde_json::from_value::<ApiErrorBody>(value.clone()).ok());

            let (code, message, hint, retryable) = match error_body {
                Some(body) => {
                    let code = if body.code.trim().is_empty() {
                        format!("HTTP_{}", response.status)
                    } else {
                        body.code
                    };
                    let message = if body.message.trim().is_empty() {
                        format!("HTTP {} {}", response.status, response.reason)
                    } else {
                        body.message
                    };
                    (code, message, body.hint, body.retryable)
                }
                None => (
                    format!("HTTP_{}", response.status),
                    obj.get("error")
                        .and_then(serde_json::Value::as_str)
                        .map(ToOwned::to_owned)
                        .unwrap_or_else(|| {
                            if response.reason.is_empty() {
                                format!("daemon returned error envelope (HTTP {})", response.status)
                            } else {
                                format!("HTTP {} {}", response.status, response.reason)
                            }
                        }),
                    None,
                    false,
                ),
            };

            return Err(UdsError::ApiError {
                status: response.status,
                code,
                message,
                hint,
                retryable,
            });
        }

        if !is_success {
            return Err(UdsError::HttpStatus {
                status: response.status,
                reason: response.reason.clone(),
                body: String::from_utf8_lossy(&response.body).into_owned(),
            });
        }

        let data_value = obj.get("data").cloned().unwrap_or(serde_json::Value::Null);
        return serde_json::from_value(data_value)
            .map_err(|err| UdsError::InvalidJson(err.to_string()));
    }

    if !is_success {
        return Err(UdsError::HttpStatus {
            status: response.status,
            reason: response.reason.clone(),
            body: String::from_utf8_lossy(&response.body).into_owned(),
        });
    }

    serde_json::from_value(parsed).map_err(|err| UdsError::InvalidJson(err.to_string()))
}

fn is_chunked(headers: &BTreeMap<String, String>) -> bool {
    headers.get("transfer-encoding").is_some_and(|value| {
        value
            .split(',')
            .any(|token| token.trim().eq_ignore_ascii_case("chunked"))
    })
}

fn parse_content_length(raw: &str) -> Result<usize, UdsError> {
    let mut parsed_len: Option<usize> = None;
    for part in raw.split(',') {
        let trimmed = part.trim();
        let value = trimmed.parse::<usize>().map_err(|_| {
            UdsError::InvalidResponse(format!("invalid Content-Length header `{raw}`"))
        })?;
        match parsed_len {
            Some(prev) if prev != value => {
                return Err(UdsError::InvalidResponse(format!(
                    "conflicting Content-Length values `{raw}`"
                )));
            }
            None => parsed_len = Some(value),
            Some(_) => {}
        }
    }
    parsed_len
        .ok_or_else(|| UdsError::InvalidResponse("empty Content-Length header value".to_owned()))
}

fn read_chunked_body<R: BufRead>(reader: &mut R) -> Result<Vec<u8>, UdsError> {
    let mut body = Vec::new();
    loop {
        let Some(size_line) = read_limited_line(reader, MAX_HEADER_LINE_BYTES)? else {
            return Err(UdsError::InvalidResponse(
                "unexpected EOF while reading chunk size".to_owned(),
            ));
        };
        let line_str = std::str::from_utf8(trim_line_end(&size_line)).map_err(|_| {
            UdsError::InvalidResponse("chunk size line is not valid UTF-8".to_owned())
        })?;
        let hex_part = line_str.split(';').next().unwrap_or("").trim();
        if hex_part.is_empty() {
            return Err(UdsError::InvalidResponse("empty chunk size".to_owned()));
        }
        let chunk_size = usize::from_str_radix(hex_part, 16).map_err(|_| {
            UdsError::InvalidResponse(format!("invalid hex chunk size `{hex_part}`"))
        })?;

        if chunk_size == 0 {
            for _ in 0..=MAX_HEADER_COUNT {
                let Some(trailer_line) = read_limited_line(reader, MAX_HEADER_LINE_BYTES)? else {
                    break;
                };
                if trim_line_end(&trailer_line).is_empty() {
                    break;
                }
            }
            break;
        }

        if body.len().saturating_add(chunk_size) > MAX_BODY_BYTES {
            return Err(UdsError::InvalidResponse(
                "chunked HTTP body exceeded maximum allowed size".to_owned(),
            ));
        }

        let start = body.len();
        body.resize(start + chunk_size, 0);
        reader
            .read_exact(&mut body[start..])
            .map_err(|err| map_io_error("read chunk data", err))?;

        let Some(crlf) = read_limited_line(reader, 16)? else {
            return Err(UdsError::InvalidResponse(
                "unexpected EOF after chunk payload".to_owned(),
            ));
        };
        if !trim_line_end(&crlf).is_empty() {
            return Err(UdsError::InvalidResponse(
                "missing CRLF delimiter after chunk payload".to_owned(),
            ));
        }
    }
    Ok(body)
}

fn read_limited_line<R: BufRead>(
    reader: &mut R,
    max_len: usize,
) -> Result<Option<Vec<u8>>, UdsError> {
    let mut out = Vec::new();
    loop {
        let buf = match reader.fill_buf() {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(map_io_error("read HTTP line", err)),
        };

        if buf.is_empty() {
            return if out.is_empty() {
                Ok(None)
            } else {
                Ok(Some(out))
            };
        }

        if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            let take_len = pos + 1;
            if out.len().saturating_add(take_len) > max_len {
                return Err(UdsError::InvalidResponse(
                    "HTTP header or chunk line exceeded maximum length".to_owned(),
                ));
            }
            out.extend_from_slice(&buf[..take_len]);
            reader.consume(take_len);
            return Ok(Some(out));
        }

        let avail = buf.len();
        if out.len().saturating_add(avail) > max_len {
            return Err(UdsError::InvalidResponse(
                "HTTP header or chunk line exceeded maximum length".to_owned(),
            ));
        }
        out.extend_from_slice(buf);
        reader.consume(avail);
    }
}

fn trim_line_end(line: &[u8]) -> &[u8] {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    line.strip_suffix(b"\r").unwrap_or(line)
}

#[cfg(unix)]
fn map_connect_error(path: &Path, err: io::Error) -> UdsError {
    match err.kind() {
        io::ErrorKind::NotFound => UdsError::NotFound(path.to_path_buf()),
        io::ErrorKind::ConnectionRefused => UdsError::ConnectionRefused(path.to_path_buf()),
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => {
            UdsError::Timeout(format!("connect to {}: {err}", path.display()))
        }
        kind => UdsError::Io {
            context: format!("connect to {}", path.display()),
            kind,
            message: err.to_string(),
        },
    }
}

fn map_io_error(context: &str, err: io::Error) -> UdsError {
    match err.kind() {
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => {
            UdsError::Timeout(format!("{context}: {err}"))
        }
        kind => UdsError::Io {
            context: context.to_owned(),
            kind,
            message: err.to_string(),
        },
    }
}

#[cfg(all(test, unix))]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::thread;

    use super::*;

    static NEXT_SOCKET_ID: AtomicU64 = AtomicU64::new(1);

    struct TempSocketGuard {
        path: PathBuf,
    }

    impl TempSocketGuard {
        fn unique(label: &str) -> Self {
            let seq = NEXT_SOCKET_ID.fetch_add(1, Ordering::Relaxed);
            let pid = std::process::id();
            let path = std::env::temp_dir().join(format!("shs-{label}-{pid}-{seq}.sock"));
            let _ = std::fs::remove_file(&path);
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempSocketGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    #[derive(Debug)]
    struct CapturedRequest {
        request_line: String,
        headers: BTreeMap<String, String>,
        body: Vec<u8>,
    }

    fn read_server_request(stream: &mut UnixStream) -> CapturedRequest {
        let mut reader = BufReader::new(stream);
        let mut request_line = String::new();
        reader.read_line(&mut request_line).unwrap();
        let request_line = request_line.trim_end_matches(['\r', '\n']).to_owned();

        let mut headers = BTreeMap::new();
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let trimmed = line.trim_end_matches(['\r', '\n']);
            if trimmed.is_empty() {
                break;
            }
            let (name, value) = trimmed.split_once(':').unwrap();
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
        }

        let content_len = headers
            .get("content-length")
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(0);
        let mut body = vec![0_u8; content_len];
        if content_len > 0 {
            reader.read_exact(&mut body).unwrap();
        }

        CapturedRequest {
            request_line,
            headers,
            body,
        }
    }

    fn spawn_single_response_server(
        guard: &TempSocketGuard,
        raw_response: Vec<u8>,
    ) -> thread::JoinHandle<CapturedRequest> {
        let listener = UnixListener::bind(guard.path()).unwrap();
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let req = read_server_request(&mut stream);
            stream.write_all(&raw_response).unwrap();
            stream.flush().unwrap();
            req
        })
    }

    #[test]
    fn get_post_delete_framing_and_envelope_unwrapping() {
        // (1) GET + ApiEnvelope unwrapping
        let guard = TempSocketGuard::unique("get");
        let resp_body = r#"{"ok":true,"data":{"status":"ok","version":"0.1.0"},"error":null}"#;
        let raw_resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
            resp_body.len(),
            resp_body
        );
        let handle = spawn_single_response_server(&guard, raw_resp.into_bytes());

        let client = UdsClient::new(guard.path());
        let health: serde_json::Value = client.get_json("/v1/health").unwrap();
        let captured = handle.join().unwrap();

        assert_eq!(captured.request_line, "GET /v1/health HTTP/1.1");
        assert_eq!(
            captured.headers.get("host").map(String::as_str),
            Some("localhost")
        );
        assert_eq!(
            captured.headers.get("accept").map(String::as_str),
            Some("application/json")
        );
        assert_eq!(
            captured.headers.get("connection").map(String::as_str),
            Some("close")
        );
        assert!(captured.body.is_empty());
        assert_eq!(health["status"], "ok");
        assert_eq!(health["version"], "0.1.0");

        // (2) POST + JSON body + Content-Length + ApiEnvelope unwrapping
        let guard = TempSocketGuard::unique("post");
        let resp_body = r#"{"ok":true,"data":{"hand_id":"h7","state":"Running"},"error":null}"#;
        let raw_resp = format!(
            "HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
            resp_body.len(),
            resp_body
        );
        let handle = spawn_single_response_server(&guard, raw_resp.into_bytes());

        let client = UdsClient::new(guard.path());
        let payload = serde_json::json!({ "name": "alpha", "enclave": "research" });
        let created: serde_json::Value = client.post_json("/v1/hands", &payload).unwrap();
        let captured = handle.join().unwrap();

        assert_eq!(captured.request_line, "POST /v1/hands HTTP/1.1");
        assert_eq!(
            captured.headers.get("host").map(String::as_str),
            Some("localhost")
        );
        assert_eq!(
            captured.headers.get("content-type").map(String::as_str),
            Some("application/json")
        );
        let expected_body = serde_json::to_vec(&payload).unwrap();
        assert_eq!(
            captured.headers.get("content-length").map(String::as_str),
            Some(expected_body.len().to_string().as_str())
        );
        assert_eq!(captured.body, expected_body);
        assert_eq!(created["hand_id"], "h7");

        // (3) DELETE + raw non-envelope JSON fallback
        let guard = TempSocketGuard::unique("del");
        let resp_body = r#"{"hand_id":"h7","deleted":true}"#;
        let raw_resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{}",
            resp_body.len(),
            resp_body
        );
        let handle = spawn_single_response_server(&guard, raw_resp.into_bytes());

        let client = UdsClient::new(guard.path());
        let deleted: serde_json::Value = client.delete_json("/v1/hands/h7").unwrap();
        let captured = handle.join().unwrap();

        assert_eq!(captured.request_line, "DELETE /v1/hands/h7 HTTP/1.1");
        assert_eq!(
            captured.headers.get("host").map(String::as_str),
            Some("localhost")
        );
        assert_eq!(deleted["hand_id"], "h7");
        assert_eq!(deleted["deleted"], true);
    }

    #[test]
    fn http_error_status_with_error_envelope_and_plain_status() {
        // 404 with ApiEnvelope error
        let guard = TempSocketGuard::unique("err404");
        let resp_body = r#"{"ok":false,"data":null,"error":{"code":"HAND_NOT_FOUND","message":"hand h99 does not exist","hint":"check sahasra ps","retryable":false}}"#;
        let raw_resp = format!(
            "HTTP/1.1 404 Not Found\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
            resp_body.len(),
            resp_body
        );
        let handle = spawn_single_response_server(&guard, raw_resp.into_bytes());

        let client = UdsClient::new(guard.path());
        let err = client
            .get_json::<serde_json::Value>("/v1/hands/h99")
            .unwrap_err();
        let _ = handle.join().unwrap();

        assert!(!err.is_offline());
        assert!(err.is_http_not_found());
        assert_eq!(err.http_status(), Some(404));
        match &err {
            UdsError::ApiError {
                status,
                code,
                message,
                hint,
                retryable,
            } => {
                assert_eq!(*status, 404);
                assert_eq!(code, "HAND_NOT_FOUND");
                assert_eq!(message, "hand h99 does not exist");
                assert_eq!(hint.as_deref(), Some("check sahasra ps"));
                assert!(!retryable);
            }
            other => panic!("expected ApiError, got {other:?}"),
        }

        // 409 Conflict with ApiEnvelope error
        let guard = TempSocketGuard::unique("err409");
        let resp_body = r#"{"ok":false,"data":null,"error":{"code":"TAKEOVER_CONFLICT","message":"hand h3 is already taken over","retryable":true}}"#;
        let raw_resp = format!(
            "HTTP/1.1 409 Conflict\r\nContent-Length: {}\r\n\r\n{}",
            resp_body.len(),
            resp_body
        );
        let handle = spawn_single_response_server(&guard, raw_resp.into_bytes());

        let client = UdsClient::new(guard.path());
        let err = client
            .post_json::<_, serde_json::Value>("/v1/hands/h3/takeover", &serde_json::json!({}))
            .unwrap_err();
        let _ = handle.join().unwrap();

        assert!(!err.is_offline());
        assert!(!err.is_http_not_found());
        assert_eq!(err.http_status(), Some(409));
        match err {
            UdsError::ApiError {
                status,
                code,
                retryable,
                ..
            } => {
                assert_eq!(status, 409);
                assert_eq!(code, "TAKEOVER_CONFLICT");
                assert!(retryable);
            }
            other => panic!("expected ApiError, got {other:?}"),
        }
    }

    #[test]
    fn chunked_transfer_encoding_multi_chunk_and_eof_fallback() {
        // Multi-chunk with mixed-case header name, uppercase/lowercase hex sizes, chunk extensions, and trailer
        let guard = TempSocketGuard::unique("chunk");
        let part1 = r#"{"ok":true,"data":{"#;
        let part2 = r#""hands":[{"hand_id":"h1"}, "#;
        let part3 = r#"{"hand_id":"h2"}]},"error":null}"#;
        let raw_resp = format!(
            "HTTP/1.1 200 OK\r\n\
             cOnTeNt-TyPe: application/json\r\n\
             tRaNsFeR-eNcOdInG: Chunked\r\n\r\n\
             {:x};ext=alpha\r\n{}\r\n\
             {:X};foo=bar;baz=1\r\n{}\r\n\
             {:x}\r\n{}\r\n\
             0;final=true\r\n\
             X-Trailer-Check: ok\r\n\r\n",
            part1.len(),
            part1,
            part2.len(),
            part2,
            part3.len(),
            part3,
        );
        let handle = spawn_single_response_server(&guard, raw_resp.into_bytes());

        let client = UdsClient::new(guard.path());
        let val: serde_json::Value = client.get_json("/v1/hands").unwrap();
        let _ = handle.join().unwrap();

        let hands = val["hands"].as_array().unwrap();
        assert_eq!(hands.len(), 2);
        assert_eq!(hands[0]["hand_id"], "h1");
        assert_eq!(hands[1]["hand_id"], "h2");

        // Read-to-EOF fallback (neither Content-Length nor Transfer-Encoding)
        let guard = TempSocketGuard::unique("eof");
        let raw_resp = "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{\"mode\":\"eof\"}";
        let handle = spawn_single_response_server(&guard, raw_resp.as_bytes().to_vec());

        let client = UdsClient::new(guard.path());
        let val: serde_json::Value = client.get_json("/v1/health").unwrap();
        let _ = handle.join().unwrap();

        assert_eq!(val["mode"], "eof");
    }

    #[test]
    fn missing_socket_and_connection_refused_report_offline() {
        // 1. Missing socket path -> NotFound -> is_offline() == true
        let guard = TempSocketGuard::unique("missing");
        let client = UdsClient::new(guard.path());
        let err = client
            .get_json::<serde_json::Value>("/v1/health")
            .unwrap_err();
        assert!(matches!(err, UdsError::NotFound(_)));
        assert!(err.is_offline());

        // 2. Stale socket file with closed listener -> ConnectionRefused -> is_offline() == true
        let stale_guard = TempSocketGuard::unique("refused");
        {
            let _listener = UnixListener::bind(stale_guard.path()).unwrap();
            // Listener drops at end of block while socket file remains on disk.
        }
        let client = UdsClient::new(stale_guard.path());
        let err = client
            .get_json::<serde_json::Value>("/v1/health")
            .unwrap_err();
        assert!(matches!(err, UdsError::ConnectionRefused(_)));
        assert!(err.is_offline());

        // 3. UnsupportedPlatform is also classified as offline
        assert!(UdsError::UnsupportedPlatform.is_offline());
    }

    #[test]
    fn resolve_socket_path_expands_tilde_and_defaults() {
        // Explicit env var with ~/ expansion
        assert_eq!(
            resolve_socket_path_from(Some("~/custom/sahasrad.sock"), Some("/Users/alice")),
            PathBuf::from("/Users/alice/custom/sahasrad.sock")
        );

        // Explicit absolute env var is kept verbatim
        assert_eq!(
            resolve_socket_path_from(Some("/var/run/sahasrad.sock"), Some("/Users/alice")),
            PathBuf::from("/var/run/sahasrad.sock")
        );

        // Blank or unset env var falls back to ~/.sahasra/sahasrad.sock expanded via HOME
        assert_eq!(
            resolve_socket_path_from(None, Some("/Users/alice")),
            PathBuf::from("/Users/alice/.sahasra/sahasrad.sock")
        );
        assert_eq!(
            resolve_socket_path_from(Some("   "), Some("/Users/alice")),
            PathBuf::from("/Users/alice/.sahasra/sahasrad.sock")
        );

        // Missing HOME gracefully preserves unexpanded tilde path
        assert_eq!(
            resolve_socket_path_from(None, None),
            PathBuf::from("~/.sahasra/sahasrad.sock")
        );
    }
}
