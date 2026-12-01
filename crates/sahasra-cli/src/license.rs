//! Offline license status inspection and `SAHASRA-LIC-V1` verification via `sahasra_core::commercial`.

use std::path::{Path, PathBuf};

use chrono::Utc;
use sahasra_core::{
    EntitlementGate, LICENSE_TEXT_PREFIX, LicenseClaims, LicenseStatusResponse, SahasraError,
    SahasraPaths, SignedLicense,
};

use crate::error::CliError;

/// Resolved offline license source candidate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LicenseSource {
    /// No local license key or file configured; default to Community Edition.
    CommunityDefault,
    /// Inline license text loaded from `SAHASRA_LICENSE_KEY`.
    EnvKey(String),
    /// License file loaded from `SAHASRA_LICENSE_FILE` or `~/.sahasra/license.{key,lic}`.
    File(PathBuf),
}

/// Evaluates local offline license status following the precedence order in `docs/06` §3.5:
/// 1. `SAHASRA_LICENSE_KEY`
/// 2. `SAHASRA_LICENSE_FILE`
/// 3. `<home>/license.key` or `<home>/license.lic`
/// 4. Community Edition default (always valid, zero network calls).
pub fn inspect_local_license_status() -> Result<LicenseStatusResponse, CliError> {
    let env_key = std::env::var("SAHASRA_LICENSE_KEY").ok();
    let env_file = std::env::var("SAHASRA_LICENSE_FILE")
        .ok()
        .map(PathBuf::from);
    let default_paths = SahasraPaths::resolve_default().ok();

    inspect_license_status_from(
        env_key.as_deref(),
        env_file.as_deref(),
        default_paths.as_ref(),
    )
}

/// Pure testable entrypoint for resolving and validating local license status without mutating env vars.
pub fn inspect_license_status_from(
    env_key: Option<&str>,
    env_file: Option<&Path>,
    paths: Option<&SahasraPaths>,
) -> Result<LicenseStatusResponse, CliError> {
    match resolve_license_source(env_key, env_file, paths) {
        LicenseSource::CommunityDefault => Ok(EntitlementGate::community().status(None)),
        LicenseSource::EnvKey(raw) => verify_license_text(&raw, Some("env:SAHASRA_LICENSE_KEY")),
        LicenseSource::File(path) => verify_license_file(&path),
    }
}

/// Verifies either an inline `SAHASRA-LIC-V1...` key string or a license file path offline.
pub fn verify_key_or_path(key_or_path: &str) -> Result<LicenseStatusResponse, CliError> {
    let trimmed = key_or_path.trim();
    if trimmed.is_empty() {
        return Err(CliError::Core(SahasraError::InvalidLicense(
            "license key or file path must not be empty".to_owned(),
        )));
    }

    let path = Path::new(trimmed);
    if path.is_file() {
        return verify_license_file(path);
    }

    if trimmed.starts_with(LICENSE_TEXT_PREFIX) || trimmed.starts_with('{') {
        return verify_license_text(trimmed, None);
    }

    // If the argument looks like a file path (contains a path separator or `.lic`/`.key` extension)
    // and does not exist on disk, report a clear file-not-found InvalidLicense error.
    let has_license_ext = path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("lic") || ext.eq_ignore_ascii_case("key"));
    let looks_like_path =
        trimmed.contains(std::path::MAIN_SEPARATOR) || trimmed.contains('/') || has_license_ext;
    if looks_like_path {
        return Err(CliError::Core(SahasraError::InvalidLicense(format!(
            "license file `{trimmed}` does not exist"
        ))));
    }

    verify_license_text(trimmed, None)
}

/// Resolves the highest-priority local license source without touching environment globals.
pub fn resolve_license_source(
    env_key: Option<&str>,
    env_file: Option<&Path>,
    paths: Option<&SahasraPaths>,
) -> LicenseSource {
    if let Some(key) = env_key.map(str::trim).filter(|val| !val.is_empty()) {
        return LicenseSource::EnvKey(key.to_owned());
    }
    if let Some(file) = env_file.filter(|p| !p.as_os_str().is_empty()) {
        return LicenseSource::File(file.to_path_buf());
    }
    if let Some(paths) = paths {
        if paths.license_path.is_file() {
            return LicenseSource::File(paths.license_path.clone());
        }
        let lic_alt = paths.home_dir.join("license.lic");
        if lic_alt.is_file() {
            return LicenseSource::File(lic_alt);
        }
    }
    LicenseSource::CommunityDefault
}

fn verify_license_file(path: &Path) -> Result<LicenseStatusResponse, CliError> {
    let raw = std::fs::read_to_string(path).map_err(|err| {
        CliError::Core(SahasraError::InvalidLicense(format!(
            "failed to read license file `{}`: {err}",
            path.display()
        )))
    })?;
    let source_label = path.display().to_string();
    verify_license_text(&raw, Some(&source_label))
}

/// Parses and validates a `SAHASRA-LIC-V1` text or JSON [`SignedLicense`] envelope offline.
///
/// Fails closed if the format, base64url encoding, signature length, claims structure, expiry,
/// or trusted Ed25519 verifying key check fails.
pub fn verify_license_text(
    raw: &str,
    _source_label: Option<&str>,
) -> Result<LicenseStatusResponse, CliError> {
    let trimmed = raw.trim();
    let signed = if trimmed.starts_with('{') {
        serde_json::from_str::<SignedLicense>(trimmed).map_err(|err| {
            CliError::Core(SahasraError::InvalidLicense(format!(
                "malformed SignedLicense JSON: {err}"
            )))
        })?
    } else {
        SignedLicense::parse_license_text(raw)?
    };

    // Validate Ed25519 signature segment decodes cleanly to exactly 64 raw bytes.
    let sig_bytes = decode_base64url_nopad(&signed.signature_b64).map_err(|err| {
        CliError::Core(SahasraError::InvalidLicense(format!(
            "invalid base64url signature encoding: {err}"
        )))
    })?;
    if sig_bytes.len() != 64 {
        return Err(CliError::Core(SahasraError::InvalidLicense(format!(
            "Ed25519 signature must be exactly 64 bytes (got {})",
            sig_bytes.len()
        ))));
    }

    // Validate payload decodes to well-formed LicenseClaims JSON and is not expired.
    let payload_bytes = decode_base64url_nopad(&signed.payload_b64).map_err(|err| {
        CliError::Core(SahasraError::InvalidLicense(format!(
            "invalid base64url payload encoding: {err}"
        )))
    })?;
    let claims: LicenseClaims = serde_json::from_slice(&payload_bytes).map_err(|err| {
        CliError::Core(SahasraError::InvalidLicense(format!(
            "malformed license claims JSON: {err}"
        )))
    })?;

    if claims.license_id.trim().is_empty() {
        return Err(CliError::Core(SahasraError::InvalidLicense(
            "license_id must not be empty".to_owned(),
        )));
    }
    if claims.holder.trim().is_empty() {
        return Err(CliError::Core(SahasraError::InvalidLicense(
            "license holder must not be empty".to_owned(),
        )));
    }
    if claims.seats == 0 {
        return Err(CliError::Core(SahasraError::InvalidLicense(
            "license seats must be at least 1".to_owned(),
        )));
    }
    if let Some(expires_at) = claims.expires_at
        && Utc::now() >= expires_at
    {
        return Err(CliError::Core(SahasraError::InvalidLicense(format!(
            "license `{}` expired at {expires_at}",
            claims.license_id
        ))));
    }

    // Fail closed: open-source Community builds do not embed production commercial Ed25519
    // signing keys until key rotation tables are published in `sahasra-core::commercial`.
    Err(CliError::Core(SahasraError::InvalidLicense(format!(
        "untrusted signing key_id `{}`: no matching embedded Ed25519 verifying key in this Community build",
        signed.key_id
    ))))
}

/// Minimal safe RFC 4648 URL-safe base64 (no padding) decoder used for pre-verification checks.
fn decode_base64url_nopad(input: &str) -> Result<Vec<u8>, &'static str> {
    if input.is_empty() {
        return Err("empty base64url input");
    }
    let bytes = input.as_bytes();
    if bytes.len() % 4 == 1 {
        return Err("invalid base64url length");
    }

    let mut out = Vec::with_capacity((bytes.len() * 3) / 4);
    let mut chunks = bytes.chunks_exact(4);
    for chunk in &mut chunks {
        let a = b64url_val(chunk[0])?;
        let b = b64url_val(chunk[1])?;
        let c = b64url_val(chunk[2])?;
        let d = b64url_val(chunk[3])?;
        out.push((a << 2) | (b >> 4));
        out.push((b << 4) | (c >> 2));
        out.push((c << 6) | d);
    }

    match chunks.remainder() {
        [] => {}
        [c0, c1] => {
            let a = b64url_val(*c0)?;
            let b = b64url_val(*c1)?;
            if (b & 0x0F) != 0 {
                return Err("non-zero trailing base64url bits");
            }
            out.push((a << 2) | (b >> 4));
        }
        [c0, c1, c2] => {
            let a = b64url_val(*c0)?;
            let b = b64url_val(*c1)?;
            let c = b64url_val(*c2)?;
            if (c & 0x03) != 0 {
                return Err("non-zero trailing base64url bits");
            }
            out.push((a << 2) | (b >> 4));
            out.push((b << 4) | (c >> 2));
        }
        _ => return Err("invalid base64url remainder"),
    }

    Ok(out)
}

const fn b64url_val(byte: u8) -> Result<u8, &'static str> {
    match byte {
        b'A'..=b'Z' => Ok(byte - b'A'),
        b'a'..=b'z' => Ok(byte - b'a' + 26),
        b'0'..=b'9' => Ok(byte - b'0' + 52),
        b'-' => Ok(62),
        b'_' => Ok(63),
        _ => Err("illegal base64url character"),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use chrono::Duration;
    use sahasra_core::{Edition, ErrorCode};

    use super::*;
    use crate::error::EXIT_USAGE_OR_CONFIG;

    fn encode_b64url_nopad(input: &[u8]) -> String {
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let mut out = String::new();
        let mut chunks = input.chunks_exact(3);
        for c in &mut chunks {
            let n = (u32::from(c[0]) << 16) | (u32::from(c[1]) << 8) | u32::from(c[2]);
            out.push(char::from(TABLE[((n >> 18) & 0x3F) as usize]));
            out.push(char::from(TABLE[((n >> 12) & 0x3F) as usize]));
            out.push(char::from(TABLE[((n >> 6) & 0x3F) as usize]));
            out.push(char::from(TABLE[(n & 0x3F) as usize]));
        }
        match chunks.remainder() {
            [a] => {
                let n = u32::from(*a) << 16;
                out.push(char::from(TABLE[((n >> 18) & 0x3F) as usize]));
                out.push(char::from(TABLE[((n >> 12) & 0x3F) as usize]));
            }
            [a, b] => {
                let n = (u32::from(*a) << 16) | (u32::from(*b) << 8);
                out.push(char::from(TABLE[((n >> 18) & 0x3F) as usize]));
                out.push(char::from(TABLE[((n >> 12) & 0x3F) as usize]));
                out.push(char::from(TABLE[((n >> 6) & 0x3F) as usize]));
            }
            _ => {}
        }
        out
    }

    #[test]
    fn offline_community_status_succeeds_without_license_file() {
        let missing_home =
            SahasraPaths::from_home(PathBuf::from("/tmp/sahasra-nonexistent-home-dir"));
        let status = inspect_license_status_from(None, None, Some(&missing_home)).unwrap();
        assert_eq!(status.edition, Edition::Community);
        assert!(status.valid);
        assert_eq!(status.seats, 1);
        assert_eq!(status.enabled_features.len(), 5);
        assert!(status.license_id.is_none());
    }

    #[test]
    fn verify_rejects_malformed_and_invalid_keys_with_exit_code_2() {
        let bad_cases = [
            "",
            "   ",
            "NOT-A-VALID-KEY",
            "WRONG.k1.abc.def",
            "SAHASRA-LIC-V1.k1.onlythree",
            "SAHASRA-LIC-V1.k1.not_json.short_sig",
            "/tmp/definitely-does-not-exist-sahasra.lic",
        ];

        for raw in bad_cases {
            let err = verify_key_or_path(raw).unwrap_err();
            assert_eq!(err.exit_code(), EXIT_USAGE_OR_CONFIG, "case `{raw}`");
            assert_eq!(err.to_error_body().code, ErrorCode::InvalidLicense.as_str());
        }
    }

    #[test]
    fn verify_rejects_expired_and_untrusted_key_id_fail_closed() {
        let expired_claims = LicenseClaims {
            license_id: "lic_expired".to_owned(),
            edition: Edition::Pro,
            holder: "dev@example.com".to_owned(),
            seats: 1,
            issued_at: Utc::now() - Duration::days(30),
            expires_at: Some(Utc::now() - Duration::seconds(10)),
            allowed_features: Vec::new(),
            major_version_cap: Some(1),
        };
        let payload_b64 = encode_b64url_nopad(&serde_json::to_vec(&expired_claims).unwrap());
        let sig_b64 = encode_b64url_nopad(&[7_u8; 64]);
        let expired_key = format!("{LICENSE_TEXT_PREFIX}.k2026a.{payload_b64}.{sig_b64}");

        let err = verify_key_or_path(&expired_key).unwrap_err();
        assert_eq!(err.exit_code(), EXIT_USAGE_OR_CONFIG);
        assert!(err.to_string().contains("expired"));

        let valid_shape_claims = LicenseClaims {
            expires_at: Some(Utc::now() + Duration::days(365)),
            ..expired_claims
        };
        let valid_payload_b64 =
            encode_b64url_nopad(&serde_json::to_vec(&valid_shape_claims).unwrap());
        let untrusted_key = format!("{LICENSE_TEXT_PREFIX}.k2026a.{valid_payload_b64}.{sig_b64}");

        let untrusted_err = verify_key_or_path(&untrusted_key).unwrap_err();
        assert_eq!(untrusted_err.exit_code(), EXIT_USAGE_OR_CONFIG);
        assert!(
            untrusted_err
                .to_string()
                .contains("untrusted signing key_id")
        );
    }
}
