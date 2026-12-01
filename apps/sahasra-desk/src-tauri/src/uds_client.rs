//! Zero-dependency Unix Domain Socket HTTP/1.1 control-plane client for `sahasrad`.
//!
//! Connects directly to `~/.sahasra/sahasrad.sock` (or `SAHASRA_SOCKET` /
//! `SAHASRA_HOME/sahasrad.sock`) without exposing unauthenticated TCP ports.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[cfg(unix)]
use std::os::unix::net::UnixStream;

use serde_json::Value;

/// Socket filename within a Sahasra home directory.
pub const DEFAULT_SOCKET_FILENAME: &str = "sahasrad.sock";

/// Default request timeout for local UDS control-plane calls.
pub const DEFAULT_UDS_TIMEOUT: Duration = Duration::from_secs(5);

/// Maximum allowed HTTP header line length (8 KiB).
const MAX_LINE_BYTES: usize = 8 * 1024;

/// Maximum allowed number of HTTP response headers.
const MAX_HEADERS: usize = 128;

/// Maximum allowed interim `1xx` responses before a final response.
const MAX_INTERIM_RESPONSES: usize = 4;

/// Maximum allowed HTTP response body size (16 MiB).
const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;

/// Parsed HTTP/1.1 JSON response returned by [`UdsClient::request_json`].
#[derive(Debug, Clone, PartialEq)]
pub struct UdsHttpResponse {
    /// HTTP status code (e.g., `200`, `201`).
    pub status: u16,
    /// Lowercased response header map.
    pub headers: BTreeMap<String, String>,
    /// Unwrapped `ApiEnvelope.data` payload (or raw JSON if not wrapped in an envelope).
    pub data: Value,
    /// Full raw JSON response body before `ApiEnvelope` unwrapping.
    pub raw: Value,
}

/// Distinct failure modes when communicating with `sahasrad` over UDS.
#[derive(Debug)]
pub enum UdsClientError {
    /// Target Unix Domain Socket path does not exist.
    SocketNotFound(PathBuf),
    /// Socket file exists, but no daemon is accepting connections (stale socket or stopped daemon).
    ConnectionRefused(PathBuf),
    /// Transport I/O error (timeout, broken pipe, permissions, unsupported OS).
    Io(io::Error),
    /// Peer returned malformed HTTP/1.1 framing, headers, chunk encoding, or non-JSON 2xx body.
    InvalidHttpResponse(String),
    /// `sahasrad` returned a structured `ApiEnvelope` error or non-2xx HTTP status.
    DaemonError {
        code: String,
        message: String,
        hint: Option<String>,
    },
}

impl UdsClientError {
    /// Returns `true` when the error indicates that the target daemon or optional
    /// endpoint is absent/unavailable (used for honest fallback on optional routes
    /// such as `GET /v1/license`).
    pub fn is_endpoint_unavailable(&self) -> bool {
        match self {
            Self::SocketNotFound(_) | Self::ConnectionRefused(_) => true,
            Self::DaemonError { code, .. } => matches!(
                code.as_str(),
                "HTTP_404"
                    | "NOT_FOUND"
                    | "ROUTE_NOT_FOUND"
                    | "ENDPOINT_NOT_FOUND"
                    | "HTTP_501"
                    | "NOT_IMPLEMENTED"
                    | "HTTP_503"
                    | "SERVICE_UNAVAILABLE"
            ),
            Self::Io(_) | Self::InvalidHttpResponse(_) => false,
        }
    }

    /// Returns `true` when `sahasrad` itself could not be reached over the local socket.
    pub const fn is_unreachable(&self) -> bool {
        matches!(self, Self::SocketNotFound(_) | Self::ConnectionRefused(_))
    }
}

impl fmt::Display for UdsClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SocketNotFound(path) => write!(
                f,
                "sahasrad socket not found at {} (start the daemon with `sahasra start`)",
                path.display()
            ),
            Self::ConnectionRefused(path) => write!(
                f,
                "sahasrad refused connection at {} (stale socket or daemon stopped)",
                path.display()
            ),
            Self::Io(err) => write!(f, "sahasrad UDS I/O error: {err}"),
            Self::InvalidHttpResponse(detail) => {
                write!(f, "invalid HTTP/1.1 response from sahasrad: {detail}")
            }
            Self::DaemonError {
                code,
                message,
                hint,
            } => match hint.as_deref().map(str::trim).filter(|h| !h.is_empty()) {
                Some(hint_text) => write!(f, "{code}: {message} (hint: {hint_text})"),
                None => write!(f, "{code}: {message}"),
            },
        }
    }
}

impl std::error::Error for UdsClientError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            Self::SocketNotFound(_)
            | Self::ConnectionRefused(_)
            | Self::InvalidHttpResponse(_)
            | Self::DaemonError { .. } => None,
        }
    }
}

impl From<io::Error> for UdsClientError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

/// Resolves the `sahasrad` UDS path using environment precedence:
///
/// 1. `SAHASRA_SOCKET`
/// 2. `SAHASRA_HOME/sahasrad.sock`
/// 3. `$HOME/.sahasra/sahasrad.sock`
/// 4. `.sahasra/sahasrad.sock` (fallback when no environment variables are set)
pub fn resolve_socket_path() -> PathBuf {
    resolve_socket_path_with(|key| std::env::var_os(key))
}

/// Deterministic environment-injected variant of [`resolve_socket_path`].
pub fn resolve_socket_path_with<F>(mut get_env: F) -> PathBuf
where
    F: FnMut(&str) -> Option<OsString>,
{
    let home = non_empty_env(&mut get_env, "HOME");

    if let Some(socket_env) = non_empty_env(&mut get_env, "SAHASRA_SOCKET") {
        return expand_leading_tilde(socket_env, home.as_ref());
    }

    if let Some(sahasra_home) = non_empty_env(&mut get_env, "SAHASRA_HOME") {
        return expand_leading_tilde(sahasra_home, home.as_ref()).join(DEFAULT_SOCKET_FILENAME);
    }

    if let Some(home_dir) = home {
        return PathBuf::from(home_dir)
            .join(".sahasra")
            .join(DEFAULT_SOCKET_FILENAME);
    }

    PathBuf::from(".sahasra").join(DEFAULT_SOCKET_FILENAME)
}

fn non_empty_env<F>(get_env: &mut F, key: &str) -> Option<OsString>
where
    F: FnMut(&str) -> Option<OsString>,
{
    let raw = get_env(key)?;
    if raw.is_empty() {
        return None;
    }
    if let Some(as_str) = raw.to_str() {
        let trimmed = as_str.trim();
        if trimmed.is_empty() {
            return None;
        }
        return Some(OsString::from(trimmed));
    }
    Some(raw)
}

fn expand_leading_tilde(value: OsString, home: Option<&OsString>) -> PathBuf {
    if let Some(home_dir) = home
        && let Some(as_str) = value.to_str()
    {
        if as_str == "~" {
            return PathBuf::from(home_dir);
        }
        if let Some(rest) = as_str.strip_prefix("~/") {
            return PathBuf::from(home_dir).join(rest);
        }
    }
    PathBuf::from(value)
}

/// Lightweight HTTP/1.1 client bound to a specific `sahasrad` Unix Domain Socket path.
#[derive(Debug, Clone)]
pub struct UdsClient {
    socket_path: PathBuf,
}

impl UdsClient {
    /// Creates a client targeting an explicit socket path.
    pub fn new(socket_path: impl Into<PathBuf>) -> Self {
        Self {
            socket_path: socket_path.into(),
        }
    }

    /// Creates a client targeting the path resolved from `SAHASRA_SOCKET` /
    /// `SAHASRA_HOME` / `$HOME/.sahasra/sahasrad.sock`.
    pub fn from_env() -> Self {
        Self::new(resolve_socket_path())
    }

    /// Returns the configured socket path.
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// Sends an HTTP/1.1 JSON request over UDS and parses the response headers,
    /// body (`Content-Length` or `Transfer-Encoding: chunked`), and `ApiEnvelope`.
    pub fn request_json(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        timeout: Duration,
    ) -> Result<UdsHttpResponse, UdsClientError> {
        validate_request_target(method, path)?;
        let request_bytes = build_http_request(method, path, body)?;
        let raw_response = send_and_receive(&self.socket_path, method, &request_bytes, timeout)?;
        parse_envelope_response(raw_response)
    }
}

/// Convenience helper issuing a JSON request against the environment-resolved socket.
pub fn request_json(
    method: &str,
    path: &str,
    body: Option<&Value>,
    timeout: Duration,
) -> Result<UdsHttpResponse, UdsClientError> {
    UdsClient::from_env().request_json(method, path, body, timeout)
}

fn validate_request_target(method: &str, path: &str) -> Result<(), UdsClientError> {
    if method.is_empty()
        || !method
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err(UdsClientError::InvalidHttpResponse(format!(
            "invalid HTTP method `{method}`"
        )));
    }

    if !path.starts_with('/')
        || path
            .bytes()
            .any(|b| b == b'\r' || b == b'\n' || b == b' ' || b == 0)
    {
        return Err(UdsClientError::InvalidHttpResponse(format!(
            "invalid HTTP request path `{path}`"
        )));
    }

    Ok(())
}

fn build_http_request(
    method: &str,
    path: &str,
    body: Option<&Value>,
) -> Result<Vec<u8>, UdsClientError> {
    let body_bytes = match body {
        Some(value) => serde_json::to_vec(value).map_err(|err| {
            UdsClientError::InvalidHttpResponse(format!("failed to serialize request JSON: {err}"))
        })?,
        None => Vec::new(),
    };

    let header = format!(
        "{method} {path} HTTP/1.1\r\n\
         Host: localhost\r\n\
         Connection: close\r\n\
         Accept: application/json\r\n\
         Content-Type: application/json\r\n\
         Content-Length: {}\r\n\
         \r\n",
        body_bytes.len()
    );

    let mut request = Vec::with_capacity(header.len() + body_bytes.len());
    request.extend_from_slice(header.as_bytes());
    request.extend_from_slice(&body_bytes);
    Ok(request)
}

#[derive(Debug)]
struct RawHttpResponse {
    status: u16,
    reason: String,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

#[cfg(unix)]
fn send_and_receive(
    socket_path: &Path,
    method: &str,
    request_bytes: &[u8],
    timeout: Duration,
) -> Result<RawHttpResponse, UdsClientError> {
    if timeout.is_zero() {
        return Err(UdsClientError::Io(io::Error::new(
            io::ErrorKind::TimedOut,
            "UDS request timeout must be greater than zero",
        )));
    }

    let mut stream = UnixStream::connect(socket_path).map_err(|err| match err.kind() {
        io::ErrorKind::NotFound => UdsClientError::SocketNotFound(socket_path.to_path_buf()),
        io::ErrorKind::ConnectionRefused => {
            UdsClientError::ConnectionRefused(socket_path.to_path_buf())
        }
        _ => UdsClientError::Io(err),
    })?;

    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;

    stream.write_all(request_bytes)?;
    stream.flush()?;

    let mut reader = BufReader::new(stream);
    read_http_response(&mut reader, method)
}

#[cfg(not(unix))]
fn send_and_receive(
    _socket_path: &Path,
    _method: &str,
    _request_bytes: &[u8],
    _timeout: Duration,
) -> Result<RawHttpResponse, UdsClientError> {
    Err(UdsClientError::Io(io::Error::new(
        io::ErrorKind::Unsupported,
        "Unix Domain Socket control-plane bridge is only supported on Unix platforms",
    )))
}

fn read_http_response<R: BufRead>(
    reader: &mut R,
    method: &str,
) -> Result<RawHttpResponse, UdsClientError> {
    let mut interim_seen = 0usize;

    let (status, reason, headers) = loop {
        let status_line_bytes = read_line_bounded(reader, MAX_LINE_BYTES)?
            .ok_or_else(|| UdsClientError::InvalidHttpResponse("empty HTTP response".to_owned()))?;
        let status_line = decode_header_line(&status_line_bytes, "status line")?;
        let (status, reason) = parse_status_line(status_line)?;
        let headers = read_headers(reader)?;

        if (100..200).contains(&status) && status != 101 {
            interim_seen += 1;
            if interim_seen > MAX_INTERIM_RESPONSES {
                return Err(UdsClientError::InvalidHttpResponse(
                    "too many 1xx interim responses".to_owned(),
                ));
            }
            continue;
        }

        break (status, reason, headers);
    };

    let body = read_body(reader, method, status, &headers)?;
    Ok(RawHttpResponse {
        status,
        reason,
        headers,
        body,
    })
}

fn parse_status_line(line: &str) -> Result<(u16, String), UdsClientError> {
    let (version, rest) = line.split_once(' ').ok_or_else(|| {
        UdsClientError::InvalidHttpResponse(format!("malformed HTTP status line: `{line}`"))
    })?;

    if version != "HTTP/1.1" && version != "HTTP/1.0" {
        return Err(UdsClientError::InvalidHttpResponse(format!(
            "unsupported HTTP version `{version}`"
        )));
    }

    let rest = rest.trim_start_matches(' ');
    let (code_str, reason) = match rest.split_once(' ') {
        Some((code, phrase)) => (code, phrase.trim()),
        None => (rest.trim(), ""),
    };

    if code_str.len() != 3 || !code_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err(UdsClientError::InvalidHttpResponse(format!(
            "invalid HTTP status code `{code_str}`"
        )));
    }

    let status: u16 = code_str.parse().map_err(|_| {
        UdsClientError::InvalidHttpResponse(format!("invalid HTTP status code `{code_str}`"))
    })?;

    if !(100..=599).contains(&status) {
        return Err(UdsClientError::InvalidHttpResponse(format!(
            "HTTP status code out of range: {status}"
        )));
    }

    Ok((status, reason.to_owned()))
}

fn read_headers<R: BufRead>(reader: &mut R) -> Result<BTreeMap<String, String>, UdsClientError> {
    let mut headers = BTreeMap::new();
    let mut header_count = 0usize;
    let mut parsed_content_length: Option<usize> = None;

    loop {
        let line_bytes = read_line_bounded(reader, MAX_LINE_BYTES)?.ok_or_else(|| {
            UdsClientError::InvalidHttpResponse("unexpected EOF while reading headers".to_owned())
        })?;
        let line = decode_header_line(&line_bytes, "header")?;

        if line.is_empty() {
            return Ok(headers);
        }

        header_count += 1;
        if header_count > MAX_HEADERS {
            return Err(UdsClientError::InvalidHttpResponse(
                "HTTP response exceeded maximum header count".to_owned(),
            ));
        }

        let (raw_name, raw_value) = line.split_once(':').ok_or_else(|| {
            UdsClientError::InvalidHttpResponse(format!("malformed header line: `{line}`"))
        })?;

        let name = raw_name.trim().to_ascii_lowercase();
        if name.is_empty() || name.bytes().any(|b| b.is_ascii_whitespace()) {
            return Err(UdsClientError::InvalidHttpResponse(format!(
                "invalid header name `{raw_name}`"
            )));
        }

        let value = raw_value.trim_matches([' ', '\t']);

        if name == "content-length" {
            let parsed = parse_content_length(value)?;
            if let Some(prev) = parsed_content_length
                && prev != parsed
            {
                return Err(UdsClientError::InvalidHttpResponse(
                    "conflicting Content-Length headers".to_owned(),
                ));
            }
            parsed_content_length = Some(parsed);
            headers.insert(name, parsed.to_string());
        } else if let Some(existing) = headers.get_mut(&name) {
            existing.push_str(", ");
            existing.push_str(value);
        } else {
            headers.insert(name, value.to_owned());
        }
    }
}

fn parse_content_length(raw: &str) -> Result<usize, UdsClientError> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(UdsClientError::InvalidHttpResponse(format!(
            "invalid Content-Length header value `{raw}`"
        )));
    }
    raw.parse::<usize>().map_err(|_| {
        UdsClientError::InvalidHttpResponse(format!("Content-Length out of range: `{raw}`"))
    })
}

fn is_chunked_encoding(headers: &BTreeMap<String, String>) -> bool {
    headers.get("transfer-encoding").is_some_and(|value| {
        value
            .split(',')
            .any(|token| token.trim().eq_ignore_ascii_case("chunked"))
    })
}

fn read_body<R: BufRead>(
    reader: &mut R,
    method: &str,
    status: u16,
    headers: &BTreeMap<String, String>,
) -> Result<Vec<u8>, UdsClientError> {
    if method.eq_ignore_ascii_case("HEAD") || status == 204 || status == 304 {
        return Ok(Vec::new());
    }

    if is_chunked_encoding(headers) {
        return read_chunked_body(reader);
    }

    if let Some(raw_len) = headers.get("content-length") {
        let len = parse_content_length(raw_len)?;
        if len > MAX_BODY_BYTES {
            return Err(UdsClientError::InvalidHttpResponse(format!(
                "response body size {len} exceeds maximum limit of {MAX_BODY_BYTES} bytes"
            )));
        }
        let mut body = vec![0u8; len];
        reader.read_exact(&mut body).map_err(|err| {
            if err.kind() == io::ErrorKind::UnexpectedEof {
                UdsClientError::InvalidHttpResponse(format!(
                    "truncated HTTP response body (expected {len} bytes)"
                ))
            } else {
                UdsClientError::Io(err)
            }
        })?;
        return Ok(body);
    }

    let mut body = Vec::new();
    let limit = (MAX_BODY_BYTES as u64).saturating_add(1);
    reader.take(limit).read_to_end(&mut body)?;
    if body.len() > MAX_BODY_BYTES {
        return Err(UdsClientError::InvalidHttpResponse(format!(
            "response body exceeded maximum limit of {MAX_BODY_BYTES} bytes"
        )));
    }
    Ok(body)
}

fn read_chunked_body<R: BufRead>(reader: &mut R) -> Result<Vec<u8>, UdsClientError> {
    let mut body = Vec::new();

    loop {
        let size_line_bytes = read_line_bounded(reader, MAX_LINE_BYTES)?.ok_or_else(|| {
            UdsClientError::InvalidHttpResponse(
                "unexpected EOF while reading chunk size".to_owned(),
            )
        })?;
        let size_line = decode_header_line(&size_line_bytes, "chunk size")?;
        let size_hex = size_line
            .split_once(';')
            .map_or(size_line, |(hex, _ext)| hex)
            .trim();

        if size_hex.is_empty() || !size_hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(UdsClientError::InvalidHttpResponse(format!(
                "invalid chunk size `{size_line}`"
            )));
        }

        let chunk_size = usize::from_str_radix(size_hex, 16).map_err(|_| {
            UdsClientError::InvalidHttpResponse(format!("chunk size overflow `{size_hex}`"))
        })?;

        if chunk_size == 0 {
            let mut trailer_count = 0usize;
            loop {
                let trailer_bytes =
                    read_line_bounded(reader, MAX_LINE_BYTES)?.ok_or_else(|| {
                        UdsClientError::InvalidHttpResponse(
                            "unexpected EOF before chunked body terminator".to_owned(),
                        )
                    })?;
                let trailer = decode_header_line(&trailer_bytes, "chunk trailer")?;
                if trailer.is_empty() {
                    return Ok(body);
                }
                trailer_count += 1;
                if trailer_count > MAX_HEADERS {
                    return Err(UdsClientError::InvalidHttpResponse(
                        "chunked response exceeded maximum trailer count".to_owned(),
                    ));
                }
            }
        }

        let next_len = body.len().checked_add(chunk_size).ok_or_else(|| {
            UdsClientError::InvalidHttpResponse("chunked body size overflow".to_owned())
        })?;
        if next_len > MAX_BODY_BYTES {
            return Err(UdsClientError::InvalidHttpResponse(format!(
                "chunked response body exceeded maximum limit of {MAX_BODY_BYTES} bytes"
            )));
        }

        let start = body.len();
        body.resize(next_len, 0);
        reader
            .read_exact(&mut body[start..next_len])
            .map_err(|err| {
                if err.kind() == io::ErrorKind::UnexpectedEof {
                    UdsClientError::InvalidHttpResponse(format!(
                        "truncated chunk payload (expected {chunk_size} bytes)"
                    ))
                } else {
                    UdsClientError::Io(err)
                }
            })?;

        let mut crlf = [0u8; 2];
        reader.read_exact(&mut crlf).map_err(|err| {
            if err.kind() == io::ErrorKind::UnexpectedEof {
                UdsClientError::InvalidHttpResponse(
                    "unexpected EOF after chunk payload (missing CRLF)".to_owned(),
                )
            } else {
                UdsClientError::Io(err)
            }
        })?;
        if crlf != *b"\r\n" {
            return Err(UdsClientError::InvalidHttpResponse(
                "missing CRLF delimiter after chunk payload".to_owned(),
            ));
        }
    }
}

fn read_line_bounded<R: BufRead>(
    reader: &mut R,
    max_len: usize,
) -> Result<Option<Vec<u8>>, UdsClientError> {
    let mut line = Vec::new();
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            if line.is_empty() {
                return Ok(None);
            }
            return Err(UdsClientError::InvalidHttpResponse(
                "unexpected EOF mid-line in HTTP response".to_owned(),
            ));
        }

        if let Some(newline_idx) = available.iter().position(|&b| b == b'\n') {
            let take = newline_idx + 1;
            if line.len().saturating_add(take) > max_len {
                return Err(UdsClientError::InvalidHttpResponse(format!(
                    "HTTP line exceeded maximum length of {max_len} bytes"
                )));
            }
            line.extend_from_slice(&available[..take]);
            reader.consume(take);
            return Ok(Some(line));
        }

        let chunk_len = available.len();
        if line.len().saturating_add(chunk_len) > max_len {
            return Err(UdsClientError::InvalidHttpResponse(format!(
                "HTTP line exceeded maximum length of {max_len} bytes"
            )));
        }
        line.extend_from_slice(available);
        reader.consume(chunk_len);
    }
}

fn decode_header_line<'a>(bytes: &'a [u8], context: &str) -> Result<&'a str, UdsClientError> {
    let text = std::str::from_utf8(bytes).map_err(|_| {
        UdsClientError::InvalidHttpResponse(format!("non-UTF-8 bytes in HTTP {context}"))
    })?;
    let trimmed = text
        .strip_suffix("\r\n")
        .or_else(|| text.strip_suffix('\n'))
        .ok_or_else(|| {
            UdsClientError::InvalidHttpResponse(format!("unterminated HTTP {context} line"))
        })?;
    Ok(trimmed)
}

fn parse_envelope_response(raw: RawHttpResponse) -> Result<UdsHttpResponse, UdsClientError> {
    let is_success_status = (200..300).contains(&raw.status);
    let body_trimmed = trim_ascii_whitespace(&raw.body);

    if body_trimmed.is_empty() {
        if is_success_status {
            return Ok(UdsHttpResponse {
                status: raw.status,
                headers: raw.headers,
                data: Value::Null,
                raw: Value::Null,
            });
        }
        return Err(http_status_daemon_error(raw.status, &raw.reason, None));
    }

    let parsed: Value = match serde_json::from_slice(body_trimmed) {
        Ok(val) => val,
        Err(err) => {
            if is_success_status {
                return Err(UdsClientError::InvalidHttpResponse(format!(
                    "HTTP {} response body is not valid JSON: {err}",
                    raw.status
                )));
            }
            let snippet = String::from_utf8_lossy(body_trimmed);
            let message = snippet.trim();
            let detail = if message.is_empty() {
                None
            } else {
                Some(message.chars().take(240).collect::<String>())
            };
            return Err(http_status_daemon_error(raw.status, &raw.reason, detail));
        }
    };

    if let Some(obj) = parsed.as_object()
        && let Some(ok_flag) = obj.get("ok").and_then(Value::as_bool)
        && (obj.contains_key("data") || obj.contains_key("error"))
    {
        if !ok_flag || !is_success_status {
            return Err(extract_envelope_error(obj, raw.status, &raw.reason));
        }
        let data = obj.get("data").cloned().unwrap_or(Value::Null);
        return Ok(UdsHttpResponse {
            status: raw.status,
            headers: raw.headers,
            data,
            raw: parsed,
        });
    }

    if !is_success_status {
        if let Some(obj) = parsed.as_object() {
            return Err(extract_envelope_error(obj, raw.status, &raw.reason));
        }
        return Err(http_status_daemon_error(
            raw.status,
            &raw.reason,
            Some(parsed.to_string()),
        ));
    }

    Ok(UdsHttpResponse {
        status: raw.status,
        headers: raw.headers,
        data: parsed.clone(),
        raw: parsed,
    })
}

fn extract_envelope_error(
    obj: &serde_json::Map<String, Value>,
    status: u16,
    reason: &str,
) -> UdsClientError {
    if let Some(err_obj) = obj.get("error").and_then(Value::as_object) {
        let code = err_obj
            .get("code")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map_or_else(|| format!("HTTP_{status}"), ToOwned::to_owned);
        let message = err_obj
            .get("message")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map_or_else(
                || default_http_status_message(status, reason),
                ToOwned::to_owned,
            );
        let hint = err_obj
            .get("hint")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        return UdsClientError::DaemonError {
            code,
            message,
            hint,
        };
    }

    if let Some(err_str) = obj.get("error").and_then(Value::as_str) {
        let trimmed = err_str.trim();
        if !trimmed.is_empty() {
            return UdsClientError::DaemonError {
                code: format!("HTTP_{status}"),
                message: trimmed.to_owned(),
                hint: None,
            };
        }
    }

    let code = obj
        .get("code")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map_or_else(|| format!("HTTP_{status}"), ToOwned::to_owned);
    let message = obj
        .get("message")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map_or_else(
            || default_http_status_message(status, reason),
            ToOwned::to_owned,
        );
    let hint = obj
        .get("hint")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    UdsClientError::DaemonError {
        code,
        message,
        hint,
    }
}

fn http_status_daemon_error(status: u16, reason: &str, detail: Option<String>) -> UdsClientError {
    let message = detail.unwrap_or_else(|| default_http_status_message(status, reason));
    UdsClientError::DaemonError {
        code: format!("HTTP_{status}"),
        message,
        hint: None,
    }
}

fn default_http_status_message(status: u16, reason: &str) -> String {
    if reason.is_empty() {
        format!("daemon returned HTTP {status}")
    } else {
        format!("daemon returned HTTP {status} {reason}")
    }
}

fn trim_ascii_whitespace(bytes: &[u8]) -> &[u8] {
    let start = bytes
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .unwrap_or(bytes.len());
    let end = bytes[start..]
        .iter()
        .rposition(|b| !b.is_ascii_whitespace())
        .map_or(start, |idx| start + idx + 1);
    &bytes[start..end]
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[cfg(unix)]
    use std::os::unix::net::UnixListener;
    #[cfg(unix)]
    use std::sync::atomic::{AtomicU64, Ordering};
    #[cfg(unix)]
    use std::thread;

    #[cfg(unix)]
    static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

    #[cfg(unix)]
    struct TempSocketDir {
        dir: PathBuf,
        socket: PathBuf,
    }

    #[cfg(unix)]
    impl TempSocketDir {
        fn new(tag: &str) -> Self {
            let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let pid = std::process::id();
            let base = if std::env::temp_dir().as_os_str().len() <= 56 {
                std::env::temp_dir()
            } else {
                PathBuf::from("/tmp")
            };
            let dir = base.join(format!("sd-{tag}-{pid}-{seq}"));
            std::fs::create_dir_all(&dir).unwrap();
            let socket = dir.join("d.sock");
            Self { dir, socket }
        }
    }

    #[cfg(unix)]
    impl Drop for TempSocketDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[cfg(unix)]
    #[derive(Debug)]
    struct CapturedHttpRequest {
        request_line: String,
        headers: BTreeMap<String, String>,
        body: String,
    }

    #[cfg(unix)]
    fn read_mock_request(stream: &mut UnixStream) -> CapturedHttpRequest {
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
            let (k, v) = trimmed.split_once(':').unwrap();
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
        }

        let content_len = headers
            .get("content-length")
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(0);
        let mut body_bytes = vec![0u8; content_len];
        if content_len > 0 {
            reader.read_exact(&mut body_bytes).unwrap();
        }
        let body = String::from_utf8(body_bytes).unwrap();

        CapturedHttpRequest {
            request_line,
            headers,
            body,
        }
    }

    #[cfg(unix)]
    fn spawn_single_shot_server(
        socket_path: &Path,
        raw_response: Vec<u8>,
    ) -> thread::JoinHandle<CapturedHttpRequest> {
        let listener = UnixListener::bind(socket_path).unwrap();
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let req = read_mock_request(&mut stream);
            stream.write_all(&raw_response).unwrap();
            stream.flush().unwrap();
            req
        })
    }

    #[cfg(unix)]
    fn encode_chunked(chunks: &[&[u8]]) -> Vec<u8> {
        let mut out = Vec::new();
        for chunk in chunks {
            out.extend_from_slice(format!("{:x}\r\n", chunk.len()).as_bytes());
            out.extend_from_slice(chunk);
            out.extend_from_slice(b"\r\n");
        }
        out.extend_from_slice(b"0\r\n\r\n");
        out
    }

    #[test]
    fn socket_path_resolution_precedence() {
        // 1. SAHASRA_SOCKET wins over SAHASRA_HOME and HOME
        let env_all = HashMap::from([
            ("SAHASRA_SOCKET", "/run/sahasra/custom.sock"),
            ("SAHASRA_HOME", "/var/lib/sahasra"),
            ("HOME", "/Users/dev"),
        ]);
        let resolved = resolve_socket_path_with(|key| env_all.get(key).map(|v| OsString::from(*v)));
        assert_eq!(resolved, PathBuf::from("/run/sahasra/custom.sock"));

        // 2. SAHASRA_HOME/sahasrad.sock when SAHASRA_SOCKET is absent or blank
        let env_home = HashMap::from([
            ("SAHASRA_SOCKET", "   "),
            ("SAHASRA_HOME", "/opt/sahasra-home"),
            ("HOME", "/Users/dev"),
        ]);
        let resolved =
            resolve_socket_path_with(|key| env_home.get(key).map(|v| OsString::from(*v)));
        assert_eq!(resolved, PathBuf::from("/opt/sahasra-home/sahasrad.sock"));

        // 3. $HOME/.sahasra/sahasrad.sock when only HOME is set
        let env_default = HashMap::from([("HOME", "/Users/dev")]);
        let resolved =
            resolve_socket_path_with(|key| env_default.get(key).map(|v| OsString::from(*v)));
        assert_eq!(resolved, PathBuf::from("/Users/dev/.sahasra/sahasrad.sock"));

        // 4. Leading `~/` expansion for SAHASRA_SOCKET and SAHASRA_HOME
        let env_tilde = HashMap::from([
            ("SAHASRA_SOCKET", "~/custom/sahasrad.sock"),
            ("HOME", "/Users/dev"),
        ]);
        let resolved =
            resolve_socket_path_with(|key| env_tilde.get(key).map(|v| OsString::from(*v)));
        assert_eq!(resolved, PathBuf::from("/Users/dev/custom/sahasrad.sock"));

        let env_tilde_home = HashMap::from([
            ("SAHASRA_HOME", "~/.config/sahasra"),
            ("HOME", "/Users/dev"),
        ]);
        let resolved =
            resolve_socket_path_with(|key| env_tilde_home.get(key).map(|v| OsString::from(*v)));
        assert_eq!(
            resolved,
            PathBuf::from("/Users/dev/.config/sahasra/sahasrad.sock")
        );

        // 5. Fallback when no environment variables are set
        let resolved = resolve_socket_path_with(|_| None);
        assert_eq!(resolved, PathBuf::from(".sahasra/sahasrad.sock"));
    }

    #[cfg(unix)]
    #[test]
    fn get_health_content_length_response() {
        let tmp = TempSocketDir::new("health");
        let body = serde_json::json!({
            "ok": true,
            "data": {
                "status": "ok",
                "version": "0.1.0",
                "pid": 48210,
                "uptime_secs": 312,
                "edition": "community",
                "active_hands": 2,
                "total_rss_mb": 512,
                "max_ram_mb": 2048,
                "socket_path": tmp.socket.to_string_lossy(),
            },
            "error": null
        })
        .to_string();

        let raw_response = format!(
            "HTTP/1.1 200 OK\r\n\
             Content-Type: application/json\r\n\
             Content-Length: {}\r\n\
             Connection: close\r\n\
             \r\n\
             {body}",
            body.len()
        )
        .into_bytes();

        let server = spawn_single_shot_server(&tmp.socket, raw_response);
        let client = UdsClient::new(&tmp.socket);

        let resp = client
            .request_json("GET", "/v1/health", None, Duration::from_secs(2))
            .unwrap();

        let captured = server.join().unwrap();
        assert_eq!(captured.request_line, "GET /v1/health HTTP/1.1");
        assert_eq!(
            captured.headers.get("host").map(String::as_str),
            Some("localhost")
        );
        assert_eq!(
            captured.headers.get("connection").map(String::as_str),
            Some("close")
        );
        assert_eq!(
            captured.headers.get("content-type").map(String::as_str),
            Some("application/json")
        );
        assert_eq!(
            captured.headers.get("content-length").map(String::as_str),
            Some("0")
        );
        assert!(captured.body.is_empty());

        assert_eq!(resp.status, 200);
        assert_eq!(resp.data["status"], "ok");
        assert_eq!(resp.data["pid"], 48210);
        assert_eq!(resp.data["total_rss_mb"], 512);
        assert_eq!(resp.data["max_ram_mb"], 2048);
        assert_eq!(resp.raw["ok"], true);
    }

    #[cfg(unix)]
    #[test]
    fn post_takeover_verifies_request_body_and_decodes_chunked_response() {
        let tmp = TempSocketDir::new("chunk");
        let payload = serde_json::json!({
            "ok": true,
            "data": {
                "hand_id": "h1",
                "state": "Paused",
                "pause_reason": "Takeover",
                "takeover_token": "tk_live_h1_01",
                "agent_queue_frozen": true,
                "zero_restart": true
            },
            "error": null
        })
        .to_string();

        let mid = payload.len() / 2;
        let chunked_body =
            encode_chunked(&[&payload.as_bytes()[..mid], &payload.as_bytes()[mid..]]);
        let mut raw_response = b"HTTP/1.1 200 OK\r\n\
             Content-Type: application/json\r\n\
             Transfer-Encoding: chunked\r\n\
             X-Sahasra-Test: chunked-ok\r\n\
             \r\n"
            .to_vec();
        raw_response.extend_from_slice(&chunked_body);

        let server = spawn_single_shot_server(&tmp.socket, raw_response);
        let client = UdsClient::new(&tmp.socket);
        let req_body = serde_json::json!({ "reason": "2FA login required" });

        let resp = client
            .request_json(
                "POST",
                "/v1/hands/h1/takeover",
                Some(&req_body),
                Duration::from_secs(2),
            )
            .unwrap();

        let captured = server.join().unwrap();
        assert_eq!(captured.request_line, "POST /v1/hands/h1/takeover HTTP/1.1");
        assert_eq!(
            captured.headers.get("host").map(String::as_str),
            Some("localhost")
        );
        assert_eq!(
            captured.headers.get("connection").map(String::as_str),
            Some("close")
        );
        assert_eq!(
            captured.headers.get("content-type").map(String::as_str),
            Some("application/json")
        );
        let sent_json: Value = serde_json::from_str(&captured.body).unwrap();
        assert_eq!(sent_json, req_body);

        assert_eq!(resp.status, 200);
        assert_eq!(
            resp.headers.get("x-sahasra-test").map(String::as_str),
            Some("chunked-ok")
        );
        assert_eq!(resp.data["hand_id"], "h1");
        assert_eq!(resp.data["takeover_token"], "tk_live_h1_01");
        assert_eq!(resp.data["zero_restart"], true);
    }

    #[cfg(unix)]
    #[test]
    fn api_envelope_error_mapping_policy_denied_and_hand_not_found() {
        // 403 POLICY_DENIED with hint
        let tmp_403 = TempSocketDir::new("err403");
        let body_403 = serde_json::json!({
            "ok": false,
            "data": null,
            "error": {
                "code": "POLICY_DENIED",
                "message": "enclave `banking` is configured as human_only",
                "hint": "Switch enclave policy or operate directly in desktop mode.",
                "retryable": false
            }
        })
        .to_string();
        let raw_403 = format!(
            "HTTP/1.1 403 Forbidden\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body_403}",
            body_403.len()
        )
        .into_bytes();
        let server_403 = spawn_single_shot_server(&tmp_403.socket, raw_403);
        let client_403 = UdsClient::new(&tmp_403.socket);

        let err_403 = client_403
            .request_json(
                "POST",
                "/v1/hands/h9/takeover",
                None,
                Duration::from_secs(2),
            )
            .unwrap_err();
        server_403.join().unwrap();

        match err_403 {
            UdsClientError::DaemonError {
                code,
                message,
                hint,
            } => {
                assert_eq!(code, "POLICY_DENIED");
                assert_eq!(message, "enclave `banking` is configured as human_only");
                assert_eq!(
                    hint.as_deref(),
                    Some("Switch enclave policy or operate directly in desktop mode.")
                );
            }
            other => panic!("expected DaemonError for 403 POLICY_DENIED, got {other:?}"),
        }

        // 404 HAND_NOT_FOUND without hint
        let tmp_404 = TempSocketDir::new("err404");
        let body_404 = serde_json::json!({
            "ok": false,
            "data": null,
            "error": {
                "code": "HAND_NOT_FOUND",
                "message": "hand not found: h99",
                "retryable": false
            }
        })
        .to_string();
        let raw_404 = format!(
            "HTTP/1.1 404 Not Found\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body_404}",
            body_404.len()
        )
        .into_bytes();
        let server_404 = spawn_single_shot_server(&tmp_404.socket, raw_404);
        let client_404 = UdsClient::new(&tmp_404.socket);

        let err_404 = client_404
            .request_json("DELETE", "/v1/hands/h99", None, Duration::from_secs(2))
            .unwrap_err();
        server_404.join().unwrap();

        match err_404 {
            UdsClientError::DaemonError {
                code,
                message,
                hint,
            } => {
                assert_eq!(code, "HAND_NOT_FOUND");
                assert_eq!(message, "hand not found: h99");
                assert_eq!(hint, None);
            }
            other => panic!("expected DaemonError for 404 HAND_NOT_FOUND, got {other:?}"),
        }
    }

    #[cfg(unix)]
    #[test]
    fn missing_socket_returns_socket_not_found_and_stale_socket_returns_connection_refused() {
        let tmp = TempSocketDir::new("miss");
        let missing_path = tmp.dir.join("does-not-exist.sock");
        let client = UdsClient::new(&missing_path);

        let err = client
            .request_json("GET", "/v1/health", None, Duration::from_secs(1))
            .unwrap_err();
        match err {
            UdsClientError::SocketNotFound(path) => assert_eq!(path, missing_path),
            other => panic!("expected SocketNotFound, got {other:?}"),
        }

        // Bind then drop listener so the socket file remains stale on disk
        let stale_path = tmp.dir.join("stale.sock");
        {
            let _listener = UnixListener::bind(&stale_path).unwrap();
        }
        let stale_client = UdsClient::new(&stale_path);
        let stale_err = stale_client
            .request_json("GET", "/v1/health", None, Duration::from_secs(1))
            .unwrap_err();
        match stale_err {
            UdsClientError::ConnectionRefused(path) => assert_eq!(path, stale_path),
            other => panic!("expected ConnectionRefused for stale socket, got {other:?}"),
        }
    }

    #[cfg(unix)]
    #[test]
    fn malformed_http_responses_return_invalid_http_response() {
        let cases: &[(&str, &[u8])] = &[
            ("garbage_status", b"NOT_HTTP_AT_ALL\r\n\r\n"),
            ("bad_status_code", b"HTTP/1.1 abc OK\r\n\r\n"),
            ("empty_response", b""),
            (
                "truncated_content_length",
                b"HTTP/1.1 200 OK\r\nContent-Length: 50\r\n\r\n{\"ok\":true}",
            ),
            (
                "malformed_chunk_size",
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nZZZZ\r\nhello\r\n0\r\n\r\n",
            ),
            (
                "invalid_json_on_200",
                b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\n\r\n{not-json!!",
            ),
        ];

        for (label, raw) in cases {
            let tmp = TempSocketDir::new("bad");
            let server = spawn_single_shot_server(&tmp.socket, raw.to_vec());
            let client = UdsClient::new(&tmp.socket);

            let err = client
                .request_json("GET", "/v1/health", None, Duration::from_secs(2))
                .unwrap_err();
            server.join().unwrap();

            assert!(
                matches!(err, UdsClientError::InvalidHttpResponse(_)),
                "case `{label}` expected InvalidHttpResponse, got {err:?}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn chunk_extensions_trailers_and_interim_100_continue_decode_cleanly() {
        let tmp = TempSocketDir::new("ext");
        let payload = serde_json::json!({
            "ok": true,
            "data": { "ready": true },
            "error": null
        })
        .to_string();

        let split = payload.len() / 2;
        let part_a = &payload.as_bytes()[..split];
        let part_b = &payload.as_bytes()[split..];
        let mut raw_response = b"HTTP/1.1 100 Continue\r\n\r\n\
             HTTP/1.1 200 OK\r\n\
             Content-Type: application/json\r\n\
             Transfer-Encoding: Chunked\r\n\
             \r\n"
            .to_vec();
        raw_response.extend_from_slice(format!("{:X};ext=demo\r\n", part_a.len()).as_bytes());
        raw_response.extend_from_slice(part_a);
        raw_response.extend_from_slice(b"\r\n");
        raw_response.extend_from_slice(format!("{:x}\r\n", part_b.len()).as_bytes());
        raw_response.extend_from_slice(part_b);
        raw_response.extend_from_slice(b"\r\n0\r\nX-Trailer: done\r\n\r\n");

        let server = spawn_single_shot_server(&tmp.socket, raw_response);
        let client = UdsClient::new(&tmp.socket);

        let resp = client
            .request_json("GET", "/v1/health", None, Duration::from_secs(2))
            .unwrap();
        server.join().unwrap();

        assert_eq!(resp.status, 200);
        assert_eq!(resp.data["ready"], true);
    }

    #[cfg(unix)]
    #[test]
    fn read_timeout_maps_to_io_error_and_rejects_crlf_injection() {
        let tmp = TempSocketDir::new("tmo");
        let listener = UnixListener::bind(&tmp.socket).unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _req = read_mock_request(&mut stream);
            // Hold stream open past the client's 100ms timeout without writing a response.
            thread::sleep(Duration::from_millis(250));
        });

        let client = UdsClient::new(&tmp.socket);
        let err = client
            .request_json("GET", "/v1/health", None, Duration::from_millis(100))
            .unwrap_err();
        server.join().unwrap();

        match err {
            UdsClientError::Io(io_err) => assert!(
                matches!(
                    io_err.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ),
                "expected timeout Io error, got {io_err:?}"
            ),
            other => panic!("expected UdsClientError::Io on timeout, got {other:?}"),
        }

        // Request target validation rejects CRLF / whitespace smuggling before dialing
        let bad_path = client
            .request_json(
                "GET",
                "/v1/health\r\nX-Injected: yes",
                None,
                Duration::from_secs(1),
            )
            .unwrap_err();
        assert!(matches!(bad_path, UdsClientError::InvalidHttpResponse(_)));
    }
}
