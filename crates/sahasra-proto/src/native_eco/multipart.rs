use std::fmt;
use std::fs::{self, File};
use std::io::Read as _;
use std::net::IpAddr;
use std::path::Path;

use hyper::{Uri, body::Bytes};
use sahasra_core::{SahasraError, SahasraResult};
use uuid::Uuid;

use super::crlf;

const MAX_FILE_BYTES: usize = 4 * 1024 * 1024;
const MAX_SELECTION_BYTES: usize = 8 * 1024 * 1024;
const MAX_SELECTION_FILES: usize = 32;
const MAX_MULTIPART_BYTES: usize = 12 * 1024 * 1024;

pub(super) struct UploadFile {
    name: String,
    bytes: Bytes,
}

impl fmt::Debug for UploadFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("UploadFile([redacted])")
    }
}

impl UploadFile {
    pub(super) fn name(&self) -> &str {
        &self.name
    }
}

pub(super) fn read_selection<'a>(
    paths: &[String],
    other_files: impl Iterator<Item = &'a UploadFile>,
) -> SahasraResult<Vec<UploadFile>> {
    let (other_count, other_bytes) = other_files.fold((0, 0), |(count, bytes), file| {
        (count + 1, bytes + file.bytes.len())
    });
    if paths.is_empty() {
        return Err(invalid_upload("upload requires at least one file path"));
    }
    if paths.len() > MAX_SELECTION_FILES - other_count {
        return Err(invalid_upload(
            "upload selection exceeds the 32-file Hand limit",
        ));
    }
    let mut available = MAX_SELECTION_BYTES - other_bytes;
    paths
        .iter()
        .map(|path| {
            let file = read_file(Path::new(path), available)?;
            available -= file.bytes.len();
            Ok(file)
        })
        .collect()
}

fn invalid_upload(reason: &str) -> SahasraError {
    SahasraError::InvalidConfig(reason.to_owned())
}

fn read_file(path: &Path, available: usize) -> SahasraResult<UploadFile> {
    let invalid_file = || invalid_upload("upload requires a readable regular local file");
    let too_large = || invalid_upload("upload exceeds the 4 MiB per-file or 8 MiB per-Hand limit");
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.trim().is_empty() && name.len() <= 255 && !name.contains('\\'))
        .ok_or_else(|| invalid_upload("upload filename is unsupported"))?;
    let limit = available.min(MAX_FILE_BYTES);
    let before = fs::symlink_metadata(path).map_err(|_| invalid_file())?;
    if !before.is_file() {
        return Err(invalid_file());
    }
    let mut file = File::open(path).map_err(|_| invalid_file())?;
    let meta = file.metadata().map_err(|_| invalid_file())?;
    if !meta.is_file() {
        return Err(invalid_file());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        if (before.dev(), before.ino()) != (meta.dev(), meta.ino()) {
            return Err(invalid_file());
        }
    }
    let expected = usize::try_from(meta.len()).map_err(|_| too_large())?;
    if expected > limit {
        return Err(too_large());
    }
    let changed = || invalid_upload("upload file changed while being read");
    let mut bytes = vec![0; expected];
    file.read_exact(&mut bytes).map_err(|err| {
        if err.kind() == std::io::ErrorKind::UnexpectedEof {
            changed()
        } else {
            invalid_file()
        }
    })?;
    match file.read_exact(&mut [0; 1]) {
        Err(err) if err.kind() == std::io::ErrorKind::UnexpectedEof => (),
        Err(_) => return Err(invalid_file()),
        Ok(()) => return Err(changed()),
    }
    Ok(UploadFile {
        name: name.to_owned(),
        bytes: Bytes::from(bytes),
    })
}

pub(super) struct UploadOrigin {
    secure: bool,
    host: String,
    port: u16,
}

impl UploadOrigin {
    pub(super) fn for_document(url: &str) -> SahasraResult<Self> {
        let wire_url = url.split('#').next().unwrap_or_default();
        let uri: Uri = wire_url.parse().map_err(|_| blocked_upload())?;
        Self::from_uri(&uri).ok_or_else(blocked_upload)
    }

    fn from_uri(uri: &Uri) -> Option<Self> {
        let authority = uri.authority()?;
        if authority.as_str().contains('@') {
            return None;
        }
        let host = uri.host()?;
        let ip = host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<IpAddr>()
            .ok();
        let secure = match uri.scheme_str()? {
            "https" => true,
            "http" if ip.is_some_and(|ip| ip.is_loopback()) => false,
            _ => return None,
        };
        let port = uri.port_u16().unwrap_or(if secure { 443 } else { 80 });
        Some(Self {
            secure,
            host: host.to_ascii_lowercase(),
            port,
        })
    }

    pub(super) fn check_destination(&self, uri: &Uri) -> SahasraResult<()> {
        let same = Self::from_uri(uri).is_some_and(|dest| {
            dest.secure == self.secure && dest.port == self.port && dest.host == self.host
        });
        if !same {
            return Err(blocked_upload());
        }
        Ok(())
    }

    pub(super) const fn is_cleartext(&self) -> bool {
        !self.secure
    }
}

fn blocked_upload() -> SahasraError {
    SahasraError::NetworkBlocked(
        "file upload requires same-origin HTTPS or direct literal-loopback HTTP".to_owned(),
    )
}

pub(super) struct MultipartForm {
    marker: String,
    body: Vec<u8>,
    has_files: bool,
}

impl MultipartForm {
    pub(super) fn new() -> Self {
        Self {
            marker: format!("--sahasra-{}", Uuid::new_v4().simple()),
            body: Vec::new(),
            has_files: false,
        }
    }

    pub(super) fn write_field(&mut self, name: &str, value: &str) -> SahasraResult<()> {
        self.start_part(name, None)?;
        if value.len() > MAX_MULTIPART_BYTES - self.body.len() {
            return Err(multipart_too_large());
        }
        if value.contains(['\r', '\n']) {
            self.write_value(crlf(value).as_bytes())
        } else {
            self.write_value(value.as_bytes())
        }
    }

    pub(super) fn write_files(&mut self, name: &str, files: &[UploadFile]) -> SahasraResult<()> {
        if files.is_empty() {
            self.start_part(name, Some(""))?;
            return self.write_value(&[]);
        }
        self.has_files = true;
        for file in files {
            self.start_part(name, Some(&file.name))?;
            self.write_value(&file.bytes)?;
        }
        Ok(())
    }

    pub(super) const fn has_files(&self) -> bool {
        self.has_files
    }

    pub(super) fn finish(mut self) -> SahasraResult<(Bytes, String)> {
        let boundary = self.marker.strip_prefix("--").unwrap_or(&self.marker);
        let content_type = format!("multipart/form-data; boundary={boundary}");
        append(&mut self.body, self.marker.as_bytes())?;
        append(&mut self.body, b"--\r\n")?;
        Ok((Bytes::from(self.body), content_type))
    }

    fn start_part(&mut self, name: &str, filename: Option<&str>) -> SahasraResult<()> {
        append(&mut self.body, self.marker.as_bytes())?;
        append(
            &mut self.body,
            b"\r\nContent-Disposition: form-data; name=\"",
        )?;
        if name.len() > MAX_MULTIPART_BYTES - self.body.len() {
            return Err(multipart_too_large());
        }
        write_parameter(&mut self.body, &crlf(name))?;
        if let Some(filename) = filename {
            append(&mut self.body, b"\"; filename=\"")?;
            write_parameter(&mut self.body, filename)?;
            append(
                &mut self.body,
                b"\"\r\nContent-Type: application/octet-stream\r\n\r\n",
            )
        } else {
            append(&mut self.body, b"\"\r\n\r\n")
        }
    }

    fn write_value(&mut self, value: &[u8]) -> SahasraResult<()> {
        let marker = self.marker.as_bytes();
        if value.windows(marker.len()).any(|bytes| bytes == marker) {
            return Err(SahasraError::ProtocolError(
                "form value collides with multipart boundary".to_owned(),
            ));
        }
        append(&mut self.body, value)?;
        append(&mut self.body, b"\r\n")
    }
}

fn write_parameter(body: &mut Vec<u8>, value: &str) -> SahasraResult<()> {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for &byte in value.as_bytes() {
        if byte.is_ascii_control() || matches!(byte, b'"' | b'\\') {
            append(
                body,
                &[
                    b'%',
                    HEX[usize::from(byte >> 4)],
                    HEX[usize::from(byte & 15)],
                ],
            )?;
        } else {
            append(body, &[byte])?;
        }
    }
    Ok(())
}

fn multipart_too_large() -> SahasraError {
    SahasraError::ProtocolError("multipart form body exceeds the 12 MiB limit".to_owned())
}

fn append(body: &mut Vec<u8>, bytes: &[u8]) -> SahasraResult<()> {
    if bytes.len() > MAX_MULTIPART_BYTES - body.len() {
        return Err(multipart_too_large());
    }
    let needed = body.len() + bytes.len();
    if needed > body.capacity() {
        let capacity = (body.capacity() * 2).max(needed).min(MAX_MULTIPART_BYTES);
        body.reserve_exact(capacity - body.len());
    }
    body.extend_from_slice(bytes);
    Ok(())
}
