//! HTTP error mapping, JSON `ApiEnvelope` response helpers, and safe body decoders for `sahasrad`.

use std::fmt;

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use sahasra_core::{ApiEnvelope, ErrorCode, SahasraError};
use serde::Serialize;
use serde::de::DeserializeOwned;

/// Control-plane HTTP error wrapper that renders [`SahasraError`] as a JSON [`ApiEnvelope`].
#[derive(Debug)]
pub struct ApiError(pub SahasraError);

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for ApiError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

impl From<SahasraError> for ApiError {
    fn from(err: SahasraError) -> Self {
        Self(err)
    }
}

/// Maps a domain [`ErrorCode`] to its canonical HTTP [`StatusCode`] without panicking.
pub fn status_code_for(code: ErrorCode) -> StatusCode {
    StatusCode::from_u16(code.http_status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = status_code_for(self.0.code());
        let envelope = ApiEnvelope::<serde_json::Value>::err(&self.0);
        (status, Json(envelope)).into_response()
    }
}

/// Canonical return type for `/v1/*` JSON endpoints wrapped in [`ApiEnvelope`].
pub type ApiResult<T> = Result<(StatusCode, Json<ApiEnvelope<T>>), ApiError>;

/// Wraps `data` in a `200 OK` JSON [`ApiEnvelope`].
pub fn ok_json<T: Serialize>(data: T) -> ApiResult<T> {
    Ok((StatusCode::OK, Json(ApiEnvelope::ok(data))))
}

/// Wraps `data` in a `201 Created` JSON [`ApiEnvelope`].
pub fn created_json<T: Serialize>(data: T) -> ApiResult<T> {
    Ok((StatusCode::CREATED, Json(ApiEnvelope::ok(data))))
}

/// Decodes a required JSON request body, returning `400 INVALID_CONFIG` on empty or malformed payloads.
pub fn parse_json_body<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, ApiError> {
    if is_blank_body(bytes) {
        return Err(ApiError(SahasraError::InvalidConfig(
            "request body must not be empty".to_owned(),
        )));
    }

    serde_json::from_slice(bytes).map_err(|err| {
        ApiError(SahasraError::InvalidConfig(format!(
            "invalid JSON request body: {err}"
        )))
    })
}

/// Decodes an optional JSON request body, defaulting to `T::default()` when empty or whitespace-only.
pub fn parse_optional_json_body<T: DeserializeOwned + Default>(
    bytes: &[u8],
) -> Result<T, ApiError> {
    if is_blank_body(bytes) {
        return Ok(T::default());
    }

    parse_json_body(bytes)
}

fn is_blank_body(bytes: &[u8]) -> bool {
    std::str::from_utf8(bytes).is_ok_and(|text| text.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use axum::http::header::CONTENT_TYPE;
    use sahasra_core::{CommercialFeature, Edition, HandState, SnapshotMode, SnapshotRequest};

    use super::*;

    #[test]
    fn status_code_mapping_matches_core_error_codes() {
        let cases = [
            (ErrorCode::InvalidConfig, StatusCode::BAD_REQUEST),
            (ErrorCode::InvalidLicense, StatusCode::UNAUTHORIZED),
            (ErrorCode::LicenseRequired, StatusCode::PAYMENT_REQUIRED),
            (ErrorCode::NetworkBlocked, StatusCode::FORBIDDEN),
            (ErrorCode::PolicyDenied, StatusCode::FORBIDDEN),
            (ErrorCode::EnclaveNotFound, StatusCode::NOT_FOUND),
            (ErrorCode::HandNotFound, StatusCode::NOT_FOUND),
            (ErrorCode::InvalidStateTransition, StatusCode::CONFLICT),
            (ErrorCode::RamBudgetExceeded, StatusCode::TOO_MANY_REQUESTS),
            (ErrorCode::ProtocolError, StatusCode::BAD_GATEWAY),
            (ErrorCode::BrowserNotFound, StatusCode::SERVICE_UNAVAILABLE),
            (ErrorCode::VaultError, StatusCode::INTERNAL_SERVER_ERROR),
            (ErrorCode::Internal, StatusCode::INTERNAL_SERVER_ERROR),
        ];

        for (code, expected) in cases {
            assert_eq!(status_code_for(code), expected);
            assert_eq!(status_code_for(code).as_u16(), code.http_status());
        }
    }

    #[test]
    fn api_error_into_response_sets_status_and_json_content_type() {
        let err = ApiError::from(SahasraError::InvalidStateTransition {
            from: HandState::Paused,
            to: HandState::Paused,
        });
        let response = err.into_response();
        assert_eq!(response.status(), StatusCode::CONFLICT);
        assert_eq!(
            response
                .headers()
                .get(CONTENT_TYPE)
                .and_then(|value| value.to_str().ok()),
            Some("application/json")
        );

        let license_err = ApiError::from(SahasraError::LicenseRequired {
            feature: CommercialFeature::CloudHandPoolOverflow,
            required_edition: Edition::CloudHybrid,
            current_edition: Edition::Community,
            hint: "upgrade".to_owned(),
        });
        assert_eq!(
            license_err.into_response().status(),
            StatusCode::PAYMENT_REQUIRED
        );
    }

    #[test]
    fn ok_and_created_json_helpers_wrap_envelopes() -> Result<(), Box<dyn std::error::Error>> {
        let (ok_status, Json(ok_env)) = ok_json("ready")?;
        assert_eq!(ok_status, StatusCode::OK);
        assert!(ok_env.ok);
        assert_eq!(ok_env.data, Some("ready"));
        assert!(ok_env.error.is_none());

        let (created_status, Json(created_env)) = created_json(42_u64)?;
        assert_eq!(created_status, StatusCode::CREATED);
        assert!(created_env.ok);
        assert_eq!(created_env.data, Some(42_u64));
        assert!(created_env.error.is_none());
        Ok(())
    }

    #[test]
    fn parse_json_body_accepts_valid_json_and_rejects_empty_or_invalid()
    -> Result<(), Box<dyn std::error::Error>> {
        let parsed: SnapshotRequest = parse_json_body(br#"{"mode":"diff","since_rev":3}"#)?;
        assert_eq!(parsed.mode, SnapshotMode::Diff);
        assert_eq!(parsed.since_rev, Some(3));

        for invalid in [b"".as_slice(), b"   \n\t ", b"{broken", b"\xff\xfe"] {
            let result = parse_json_body::<SnapshotRequest>(invalid);
            match result {
                Ok(unexpected) => {
                    return Err(format!("expected invalid JSON error, got {unexpected:?}").into());
                }
                Err(api_err) => {
                    assert_eq!(api_err.0.code(), ErrorCode::InvalidConfig);
                }
            }
        }
        Ok(())
    }

    #[test]
    fn parse_optional_json_body_defaults_on_blank_and_parses_non_blank()
    -> Result<(), Box<dyn std::error::Error>> {
        let empty: SnapshotRequest = parse_optional_json_body(b"")?;
        assert_eq!(empty, SnapshotRequest::default());

        let whitespace: SnapshotRequest = parse_optional_json_body(b" \r\n\t ")?;
        assert_eq!(whitespace, SnapshotRequest::default());

        let populated: SnapshotRequest = parse_optional_json_body(br#"{"mode":"diff"}"#)?;
        assert_eq!(populated.mode, SnapshotMode::Diff);

        let err = parse_optional_json_body::<SnapshotRequest>(b"{not valid");
        match err {
            Ok(unexpected) => {
                return Err(format!("expected parse failure, got {unexpected:?}").into());
            }
            Err(api_err) => {
                assert_eq!(api_err.0.code(), ErrorCode::InvalidConfig);
            }
        }
        Ok(())
    }
}
