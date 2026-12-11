//! Tamper-evident SHA-256 audit hash-chain construction, verification, metadata-only
//! secret redaction, and deterministic JSONL / RFC 4180 CSV export.

use std::collections::BTreeMap;
use std::fmt;

use chrono::{DateTime, SecondsFormat, Utc};
use sahasra_core::{AuditRecord, HandId};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Canonical 64-character all-zero SHA-256 hex digest anchoring sequence `0` of every audit chain.
pub const GENESIS_PREV_HASH: &str =
    "0000000000000000000000000000000000000000000000000000000000000000";

/// Replacement sentinel emitted whenever a sensitive key or inline credential is redacted.
pub const REDACTED_VALUE: &str = "[REDACTED]";

/// Canonical RFC 4180 CSV header emitted by [`export_audit_csv`].
const CSV_HEADER: &str =
    "sequence,id,timestamp,enclave,hand_id,actor,action,outcome,metadata_json,prev_hash,entry_hash";

/// Domain-separation prefix mixed into every [`SignedAuditEntry`] SHA-256 preimage.
const HASH_DOMAIN_TAG: &[u8] = b"sahasra-audit-chain-v1\0";

/// Lowercase hex alphabet used for SHA-256 digests and JSON control-character escapes.
const HEX_DIGITS: &[u8; 16] = b"0123456789abcdef";

/// Lowercase substrings identifying sensitive JSON object keys that must be redacted.
const SENSITIVE_KEY_INDICATORS: &[&str] = &[
    "password",
    "passwd",
    "secret",
    "token",
    "cookie",
    "authorization",
    "api_key",
    "apikey",
    "private_key",
    "privatekey",
    "credential",
    "totp",
    "otp",
    "session_id",
    "sessionid",
    "local_storage",
    "localstorage",
    "bearer",
    "passphrase",
];

/// FIPS 180-4 SHA-256 initial hash values (`H0..H7`).
const SHA256_INIT: [u32; 8] = [
    0x6a09_e667,
    0xbb67_ae85,
    0x3c6e_f372,
    0xa54f_f53a,
    0x510e_527f,
    0x9b05_688c,
    0x1f83_d9ab,
    0x5be0_cd19,
];

/// FIPS 180-4 SHA-256 round constants (`K[0..64]`).
const SHA256_K: [u32; 64] = [
    0x428a_2f98,
    0x7137_4491,
    0xb5c0_fbcf,
    0xe9b5_dba5,
    0x3956_c25b,
    0x59f1_11f1,
    0x923f_82a4,
    0xab1c_5ed5,
    0xd807_aa98,
    0x1283_5b01,
    0x2431_85be,
    0x550c_7dc3,
    0x72be_5d74,
    0x80de_b1fe,
    0x9bdc_06a7,
    0xc19b_f174,
    0xe49b_69c1,
    0xefbe_4786,
    0x0fc1_9dc6,
    0x240c_a1cc,
    0x2de9_2c6f,
    0x4a74_84aa,
    0x5cb0_a9dc,
    0x76f9_88da,
    0x983e_5152,
    0xa831_c66d,
    0xb003_27c8,
    0xbf59_7fc7,
    0xc6e0_0bf3,
    0xd5a7_9147,
    0x06ca_6351,
    0x1429_2967,
    0x27b7_0a85,
    0x2e1b_2138,
    0x4d2c_6dfc,
    0x5338_0d13,
    0x650a_7354,
    0x766a_0abb,
    0x81c2_c92e,
    0x9272_2c85,
    0xa2bf_e8a1,
    0xa81a_664b,
    0xc24b_8b70,
    0xc76c_51a3,
    0xd192_e819,
    0xd699_0624,
    0xf40e_3585,
    0x106a_a070,
    0x19a4_c116,
    0x1e37_6c08,
    0x2748_774c,
    0x34b0_bcb5,
    0x391c_0cb3,
    0x4ed8_aa4a,
    0x5b9c_ca4f,
    0x682e_6ff3,
    0x748f_82ee,
    0x78a5_636f,
    0x84c8_7814,
    0x8cc7_0208,
    0x90be_fffa,
    0xa450_6ceb,
    0xbef9_a3f7,
    0xc671_78f2,
];

/// Tamper-evident hash-chained wrapper around a metadata-redacted [`AuditRecord`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedAuditEntry {
    /// Zero-based monotonic chain index (`0, 1, 2, ...`).
    pub sequence: u64,
    /// SHA-256 hex digest of the preceding entry, or [`GENESIS_PREV_HASH`] for `sequence == 0`.
    pub prev_hash: String,
    /// SHA-256 hex digest of the canonical length-prefixed preimage for this entry.
    pub entry_hash: String,
    /// Metadata-redacted audit record protected by `entry_hash`.
    pub record: AuditRecord,
}

/// Detached summary checkpoint for verifying chain completeness and detecting tail truncation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditChainSummary {
    /// Total number of entries in the summarized chain.
    pub entry_count: usize,
    /// Genesis anchor hash recorded at the start of the chain.
    pub genesis_prev_hash: String,
    /// `entry_hash` of the final entry, or `None` when `entry_count == 0`.
    pub head_hash: Option<String>,
    /// Timestamp of the first entry, or `None` when empty.
    pub first_timestamp: Option<DateTime<Utc>>,
    /// Timestamp of the final entry, or `None` when empty.
    pub last_timestamp: Option<DateTime<Utc>>,
}

impl AuditChainSummary {
    /// Derives a detached [`AuditChainSummary`] from `entries`.
    pub fn from_chain(entries: &[SignedAuditEntry]) -> Self {
        let genesis_prev_hash = entries.first().map_or_else(
            || GENESIS_PREV_HASH.to_owned(),
            |first| first.prev_hash.clone(),
        );
        let head_hash = entries.last().map(|last| last.entry_hash.clone());
        let first_timestamp = entries.first().map(|first| first.record.timestamp);
        let last_timestamp = entries.last().map(|last| last.record.timestamp);

        Self {
            entry_count: entries.len(),
            genesis_prev_hash,
            head_hash,
            first_timestamp,
            last_timestamp,
        }
    }
}

/// Classification of an integrity violation detected while verifying an audit hash chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChainTamperKind {
    /// Entry `0` (or the summary checkpoint) does not anchor to [`GENESIS_PREV_HASH`].
    GenesisMismatch,
    /// An entry's `sequence` does not match its zero-based position in the chain.
    SequenceGapOrReorder,
    /// An entry's `prev_hash` does not match the preceding entry's `entry_hash`.
    PrevHashMismatch,
    /// Recomputing the canonical SHA-256 digest does not match the stored `entry_hash`.
    EntryHashMismatch,
    /// The verified chain length disagrees with the expected [`AuditChainSummary::entry_count`].
    SummaryCountMismatch,
    /// The verified head hash disagrees with the expected [`AuditChainSummary::head_hash`].
    SummaryHeadHashMismatch,
}

impl ChainTamperKind {
    /// Returns the canonical `snake_case` name of this tamper classification.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::GenesisMismatch => "genesis_mismatch",
            Self::SequenceGapOrReorder => "sequence_gap_or_reorder",
            Self::PrevHashMismatch => "prev_hash_mismatch",
            Self::EntryHashMismatch => "entry_hash_mismatch",
            Self::SummaryCountMismatch => "summary_count_mismatch",
            Self::SummaryHeadHashMismatch => "summary_head_hash_mismatch",
        }
    }
}

impl fmt::Display for ChainTamperKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Detailed diagnostic describing a single hash-chain integrity failure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChainTamperFailure {
    /// Zero-based slice index where the failure was observed.
    pub index: usize,
    /// Sequence number associated with the failing entry or expected boundary.
    pub sequence: u64,
    /// Structured failure classification.
    pub kind: ChainTamperKind,
    /// Human-readable explanation of the mismatch.
    pub detail: String,
}

/// Result returned by [`verify_hash_chain`] and [`verify_hash_chain_with_summary`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChainVerificationReport {
    /// `true` iff zero integrity failures were detected.
    pub valid: bool,
    /// Number of entries inspected.
    pub checked_entries: usize,
    /// Final entry's `entry_hash`, or `None` for an empty chain.
    pub head_hash: Option<String>,
    /// All integrity failures detected during verification.
    pub failures: Vec<ChainTamperFailure>,
}

impl ChainVerificationReport {
    /// Returns `true` when the verified chain passed all integrity checks.
    pub const fn is_valid(&self) -> bool {
        self.valid
    }
}

/// Computes the pure-Rust FIPS 180-4 SHA-256 digest of `input` as a 64-character lowercase hex
/// string.
pub fn compute_sha256_hex(input: &[u8]) -> String {
    let mut hasher = Sha256Hasher::new();
    hasher.update(input);
    hasher.finalize_hex()
}

/// Recursively redacts sensitive keys and inline credentials from audit metadata.
///
/// - Any JSON object key whose lowercased name (with `-` normalized to `_`) contains a sensitive
///   indicator (`password`, `passwd`, `secret`, `token`, `cookie`, `authorization`, `api_key`,
///   `apikey`, `private_key`, `credential`, `totp`, `otp`, `session_id`, `local_storage`,
///   `bearer`, `passphrase`) has its entire value replaced with [`REDACTED_VALUE`].
/// - String values are scrubbed for inline `Bearer <token>`, `Basic <b64>`, and URL userinfo
///   (`://user:pass@`) credentials.
/// - Guaranteed idempotent: applying this function twice yields an identical [`Value`].
pub fn redact_audit_metadata(value: &Value) -> Value {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => value.clone(),
        Value::String(text) => Value::String(scrub_inline_credentials(text)),
        Value::Array(items) => Value::Array(items.iter().map(redact_audit_metadata).collect()),
        Value::Object(map) => {
            let mut redacted = Map::with_capacity(map.len());
            for (key, item) in map {
                if is_sensitive_key(key) {
                    redacted.insert(key.clone(), Value::String(REDACTED_VALUE.to_owned()));
                } else {
                    redacted.insert(key.clone(), redact_audit_metadata(item));
                }
            }
            Value::Object(redacted)
        }
    }
}

/// Redacts `record.metadata` and constructs a single chained [`SignedAuditEntry`] at `sequence`
/// linked to `prev_hash`.
pub fn sign_audit_entry(sequence: u64, prev_hash: &str, record: &AuditRecord) -> SignedAuditEntry {
    let mut sanitized = record.clone();
    sanitized.metadata = redact_audit_metadata(&record.metadata);
    let entry_hash = compute_entry_hash(sequence, prev_hash, &sanitized);
    SignedAuditEntry {
        sequence,
        prev_hash: prev_hash.to_owned(),
        entry_hash,
        record: sanitized,
    }
}

/// Builds a tamper-evident SHA-256 hash chain from chronologically ordered `records`.
///
/// Each record's `metadata` is passed through [`redact_audit_metadata`] before hashing so that
/// exported JSONL and CSV artifacts remain metadata-only and round-trip cleanly through
/// [`verify_hash_chain`].
pub fn build_hash_chain(records: &[AuditRecord]) -> Vec<SignedAuditEntry> {
    let mut entries = Vec::with_capacity(records.len());
    let mut prev_hash = GENESIS_PREV_HASH.to_owned();

    for (idx, record) in records.iter().enumerate() {
        let sequence = u64::try_from(idx).unwrap_or(u64::MAX);
        let signed = sign_audit_entry(sequence, &prev_hash, record);
        prev_hash.clone_from(&signed.entry_hash);
        entries.push(signed);
    }

    entries
}

/// Summarizes a [`SignedAuditEntry`] chain into a detached [`AuditChainSummary`].
pub fn summarize_hash_chain(entries: &[SignedAuditEntry]) -> AuditChainSummary {
    AuditChainSummary::from_chain(entries)
}

/// Verifies sequence monotonicity, genesis anchor, `prev_hash` linkage, and per-entry SHA-256
/// integrity for `entries`.
///
/// An empty slice is treated as valid (`valid: true`, `checked_entries: 0`, `head_hash: None`).
pub fn verify_hash_chain(entries: &[SignedAuditEntry]) -> ChainVerificationReport {
    verify_hash_chain_segment(entries, true)
}

/// Verifies a contiguous [`SignedAuditEntry`] chain slice.
///
/// When `require_genesis` is `true` (the default for [`verify_hash_chain`]), entry `0` must have
/// `sequence == 0` and `prev_hash == GENESIS_PREV_HASH`. When `require_genesis` is `false`
/// (e.g. a bounded in-memory ring buffer whose earliest entries were evicted), entry `0` may begin
/// at any `sequence >= 0` (still enforcing [`GENESIS_PREV_HASH`] if `sequence == 0`), and every
/// subsequent entry must have consecutive sequence numbers, matching `prev_hash`, and valid
/// recomputed `entry_hash`.
pub fn verify_hash_chain_segment(
    entries: &[SignedAuditEntry],
    require_genesis: bool,
) -> ChainVerificationReport {
    if entries.is_empty() {
        return ChainVerificationReport {
            valid: true,
            checked_entries: 0,
            head_hash: None,
            failures: Vec::new(),
        };
    }

    let mut failures = Vec::new();
    let base_sequence = if require_genesis {
        0
    } else {
        entries[0].sequence
    };

    for (index, entry) in entries.iter().enumerate() {
        let offset = u64::try_from(index).unwrap_or(u64::MAX);
        let expected_sequence = base_sequence.saturating_add(offset);
        if entry.sequence != expected_sequence {
            failures.push(ChainTamperFailure {
                index,
                sequence: entry.sequence,
                kind: ChainTamperKind::SequenceGapOrReorder,
                detail: format!(
                    "expected sequence {expected_sequence} at index {index}, found {}",
                    entry.sequence
                ),
            });
        }

        if index == 0 {
            if (require_genesis || entry.sequence == 0) && entry.prev_hash != GENESIS_PREV_HASH {
                failures.push(ChainTamperFailure {
                    index: 0,
                    sequence: entry.sequence,
                    kind: ChainTamperKind::GenesisMismatch,
                    detail: format!(
                        "genesis entry prev_hash mismatch: expected `{GENESIS_PREV_HASH}`, found `{}`",
                        entry.prev_hash
                    ),
                });
            }
        } else {
            let previous = &entries[index - 1];
            if entry.prev_hash != previous.entry_hash {
                failures.push(ChainTamperFailure {
                    index,
                    sequence: entry.sequence,
                    kind: ChainTamperKind::PrevHashMismatch,
                    detail: format!(
                        "entry at index {index} prev_hash `{}` does not match preceding entry_hash `{}`",
                        entry.prev_hash, previous.entry_hash
                    ),
                });
            }
        }

        let expected_hash = compute_entry_hash(entry.sequence, &entry.prev_hash, &entry.record);
        if entry.entry_hash != expected_hash {
            failures.push(ChainTamperFailure {
                index,
                sequence: entry.sequence,
                kind: ChainTamperKind::EntryHashMismatch,
                detail: format!(
                    "entry at index {index} entry_hash mismatch: expected `{expected_hash}`, found `{}`",
                    entry.entry_hash
                ),
            });
        }
    }

    ChainVerificationReport {
        valid: failures.is_empty(),
        checked_entries: entries.len(),
        head_hash: entries.last().map(|last| last.entry_hash.clone()),
        failures,
    }
}

/// Verifies `entries` via [`verify_hash_chain`] and additionally validates completeness against
/// a detached [`AuditChainSummary`] to detect tail truncation or chain substitution.
pub fn verify_hash_chain_with_summary(
    entries: &[SignedAuditEntry],
    summary: &AuditChainSummary,
) -> ChainVerificationReport {
    let mut report = verify_hash_chain(entries);

    if summary.genesis_prev_hash != GENESIS_PREV_HASH {
        report.failures.push(ChainTamperFailure {
            index: 0,
            sequence: entries.first().map_or(0, |first| first.sequence),
            kind: ChainTamperKind::GenesisMismatch,
            detail: format!(
                "summary genesis_prev_hash `{}` does not match canonical `{GENESIS_PREV_HASH}`",
                summary.genesis_prev_hash
            ),
        });
    }

    if entries.len() != summary.entry_count {
        report.failures.push(ChainTamperFailure {
            index: entries.len(),
            sequence: u64::try_from(entries.len()).unwrap_or(u64::MAX),
            kind: ChainTamperKind::SummaryCountMismatch,
            detail: format!(
                "summary expected {} entries, found {}",
                summary.entry_count,
                entries.len()
            ),
        });
    }

    if report.head_hash != summary.head_hash {
        report.failures.push(ChainTamperFailure {
            index: entries.len().saturating_sub(1),
            sequence: entries.last().map_or(0, |last| last.sequence),
            kind: ChainTamperKind::SummaryHeadHashMismatch,
            detail: format!(
                "summary expected head_hash `{:?}`, found `{:?}`",
                summary.head_hash, report.head_hash
            ),
        });
    }

    report.valid = report.failures.is_empty();
    report
}

/// Exports `entries` as compact newline-delimited JSON (JSONL), terminated by `\n` per entry.
///
/// Returns an empty string when `entries` is empty. Defensively re-applies
/// [`redact_audit_metadata`] (idempotent for entries built by [`build_hash_chain`], preserving
/// `entry_hash` validity across JSONL round-trips).
pub fn export_audit_jsonl(entries: &[SignedAuditEntry]) -> String {
    if entries.is_empty() {
        return String::new();
    }

    let mut output = String::new();
    for entry in entries {
        let mut sanitized = entry.clone();
        sanitized.record.metadata = redact_audit_metadata(&entry.record.metadata);
        if let Ok(line) = serde_json::to_string(&sanitized) {
            output.push_str(&line);
            output.push('\n');
        }
    }
    output
}

/// Exports `entries` as strict RFC 4180 CSV with `\r\n` line endings and metadata-only redaction.
///
/// Always emits the header row:
/// `sequence,id,timestamp,enclave,hand_id,actor,action,outcome,metadata_json,prev_hash,entry_hash`
pub fn export_audit_csv(entries: &[SignedAuditEntry]) -> String {
    let mut output = String::with_capacity(CSV_HEADER.len() + 2 + entries.len() * 256);
    output.push_str(CSV_HEADER);
    output.push_str("\r\n");

    for entry in entries {
        let sequence = entry.sequence.to_string();
        let id = entry.record.id.to_string();
        let timestamp = format_timestamp_utc(entry.record.timestamp);
        let hand_id = entry.record.hand_id.as_ref().map_or("", HandId::as_str);
        let redacted_metadata = redact_audit_metadata(&entry.record.metadata);
        let metadata_json = canonical_json_string(&redacted_metadata);

        let columns: [&str; 11] = [
            &sequence,
            &id,
            &timestamp,
            &entry.record.enclave,
            hand_id,
            &entry.record.actor,
            &entry.record.action,
            &entry.record.outcome,
            &metadata_json,
            &entry.prev_hash,
            &entry.entry_hash,
        ];

        for (col_idx, value) in columns.iter().enumerate() {
            if col_idx > 0 {
                output.push(',');
            }
            push_csv_field(&mut output, value);
        }
        output.push_str("\r\n");
    }

    output
}

// -----------------------------------------------------------------------------
// Canonical preimage & JSON serialization
// -----------------------------------------------------------------------------

fn compute_entry_hash(sequence: u64, prev_hash: &str, record: &AuditRecord) -> String {
    let mut hasher = Sha256Hasher::new();
    hasher.update(HASH_DOMAIN_TAG);
    hasher.update(&sequence.to_be_bytes());
    hash_len_prefixed(&mut hasher, prev_hash.as_bytes());

    let id_str = record.id.to_string();
    hash_len_prefixed(&mut hasher, id_str.as_bytes());

    let ts_str = format_timestamp_utc(record.timestamp);
    hash_len_prefixed(&mut hasher, ts_str.as_bytes());

    hash_len_prefixed(&mut hasher, record.enclave.as_bytes());
    match &record.hand_id {
        None => hasher.update(&[0u8]),
        Some(hand_id) => {
            hasher.update(&[1u8]);
            hash_len_prefixed(&mut hasher, hand_id.as_str().as_bytes());
        }
    }
    hash_len_prefixed(&mut hasher, record.actor.as_bytes());
    hash_len_prefixed(&mut hasher, record.action.as_bytes());
    hash_len_prefixed(&mut hasher, record.outcome.as_bytes());

    let metadata_canonical = canonical_json_string(&record.metadata);
    hash_len_prefixed(&mut hasher, metadata_canonical.as_bytes());

    hasher.finalize_hex()
}

fn hash_len_prefixed(hasher: &mut Sha256Hasher, bytes: &[u8]) {
    let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    hasher.update(&len.to_be_bytes());
    hasher.update(bytes);
}

fn format_timestamp_utc(ts: DateTime<Utc>) -> String {
    ts.to_rfc3339_opts(SecondsFormat::Nanos, true)
}

fn canonical_json_string(value: &Value) -> String {
    let mut out = String::new();
    write_canonical_json(&mut out, value);
    out
}

fn write_canonical_json(out: &mut String, value: &Value) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Number(num) => out.push_str(&num.to_string()),
        Value::String(text) => write_json_escaped_string(out, text),
        Value::Array(items) => {
            out.push('[');
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                write_canonical_json(out, item);
            }
            out.push(']');
        }
        Value::Object(map) => {
            let sorted: BTreeMap<&str, &Value> =
                map.iter().map(|(key, item)| (key.as_str(), item)).collect();
            out.push('{');
            for (idx, (key, item)) in sorted.into_iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                write_json_escaped_string(out, key);
                out.push(':');
                write_canonical_json(out, item);
            }
            out.push('}');
        }
    }
}

fn write_json_escaped_string(out: &mut String, text: &str) {
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ctrl if ctrl < '\x20' => {
                let code = u8::try_from(u32::from(ctrl)).unwrap_or(0);
                out.push_str("\\u00");
                out.push(char::from(HEX_DIGITS[usize::from(code >> 4)]));
                out.push(char::from(HEX_DIGITS[usize::from(code & 0x0f)]));
            }
            other => out.push(other),
        }
    }
    out.push('"');
}

fn push_csv_field(out: &mut String, field: &str) {
    let needs_quoting = field
        .bytes()
        .any(|byte| matches!(byte, b',' | b'"' | b'\r' | b'\n'));
    if !needs_quoting {
        out.push_str(field);
        return;
    }

    out.push('"');
    for ch in field.chars() {
        if ch == '"' {
            out.push_str("\"\"");
        } else {
            out.push(ch);
        }
    }
    out.push('"');
}

// -----------------------------------------------------------------------------
// Secret redaction helpers
// -----------------------------------------------------------------------------

fn is_sensitive_key(key: &str) -> bool {
    let normalized = key.to_ascii_lowercase().replace('-', "_");
    SENSITIVE_KEY_INDICATORS
        .iter()
        .any(|indicator| normalized.contains(indicator))
}

fn scrub_inline_credentials(input: &str) -> String {
    let url_scrubbed = scrub_url_userinfo(input);
    scrub_auth_scheme_tokens(&url_scrubbed)
}

fn scrub_url_userinfo(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;

    while let Some(rel_sep) = input[cursor..].find("://") {
        let authority_start = cursor + rel_sep + 3;
        let authority_end = find_url_authority_end(input, authority_start);
        let authority = &input[authority_start..authority_end];

        if let Some(at_pos) = authority.rfind('@')
            && at_pos > 0
        {
            out.push_str(&input[cursor..authority_start]);
            out.push_str(REDACTED_VALUE);
            out.push_str(&authority[at_pos..]);
        } else {
            out.push_str(&input[cursor..authority_end]);
        }
        cursor = authority_end;
    }

    out.push_str(&input[cursor..]);
    out
}

fn find_url_authority_end(input: &str, start: usize) -> usize {
    for (rel, ch) in input[start..].char_indices() {
        if ch.is_whitespace()
            || matches!(
                ch,
                '/' | '?' | '#' | '"' | '\'' | '<' | '>' | ')' | '}' | ',' | ';'
            )
        {
            return start + rel;
        }
    }
    input.len()
}

fn scrub_auth_scheme_tokens(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut idx = 0usize;

    while idx < input.len() {
        if let Some(scheme_len) = match_auth_scheme_at(input, idx) {
            let prev_is_word = input[..idx]
                .chars()
                .next_back()
                .is_some_and(|ch| ch.is_alphanumeric() || ch == '_');
            if !prev_is_word {
                let after_scheme = idx + scheme_len;
                let ws_end = consume_horizontal_ws(input, after_scheme);
                if ws_end > after_scheme && ws_end < input.len() {
                    let token_len = find_auth_token_len(&input[ws_end..]);
                    if token_len > 0 {
                        out.push_str(&input[idx..ws_end]);
                        out.push_str(REDACTED_VALUE);
                        idx = ws_end + token_len;
                        continue;
                    }
                }
            }
        }

        if let Some(ch) = input[idx..].chars().next() {
            out.push(ch);
            idx += ch.len_utf8();
        } else {
            break;
        }
    }

    out
}

fn match_auth_scheme_at(input: &str, idx: usize) -> Option<usize> {
    let tail = &input[idx..];
    if tail
        .get(..6)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("bearer"))
    {
        return Some(6);
    }
    if tail
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("basic"))
    {
        return Some(5);
    }
    None
}

fn consume_horizontal_ws(input: &str, start: usize) -> usize {
    let mut pos = start;
    for (rel, ch) in input[start..].char_indices() {
        if matches!(ch, ' ' | '\t') {
            pos = start + rel + ch.len_utf8();
        } else {
            break;
        }
    }
    pos
}

fn find_auth_token_len(rest: &str) -> usize {
    let scan_offset = if rest.starts_with(REDACTED_VALUE) {
        let after = REDACTED_VALUE.len();
        if after == rest.len()
            || rest[after..]
                .chars()
                .next()
                .is_some_and(is_auth_token_terminator)
        {
            return after;
        }
        after
    } else {
        0
    };

    for (rel, ch) in rest[scan_offset..].char_indices() {
        if is_auth_token_terminator(ch) {
            return scan_offset + rel;
        }
    }
    rest.len()
}

fn is_auth_token_terminator(ch: char) -> bool {
    ch.is_whitespace() || matches!(ch, ',' | ';' | '"' | '\'' | ')' | ']' | '}' | '>' | '<')
}

// -----------------------------------------------------------------------------
// Pure-Rust FIPS 180-4 SHA-256 hasher (zero unsafe, zero external crates)
// -----------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct Sha256Hasher {
    state: [u32; 8],
    block: [u8; 64],
    block_len: usize,
    total_bytes: u64,
}

impl Sha256Hasher {
    const fn new() -> Self {
        Self {
            state: SHA256_INIT,
            block: [0u8; 64],
            block_len: 0,
            total_bytes: 0,
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_bytes = self
            .total_bytes
            .wrapping_add(u64::try_from(data.len()).unwrap_or(u64::MAX));

        if self.block_len > 0 {
            let needed = 64 - self.block_len;
            let to_copy = data.len().min(needed);
            self.block[self.block_len..self.block_len + to_copy].copy_from_slice(&data[..to_copy]);
            self.block_len += to_copy;
            data = &data[to_copy..];

            if self.block_len == 64 {
                let completed = self.block;
                compress_sha256_block(&mut self.state, &completed);
                self.block_len = 0;
            }
        }

        let mut chunks = data.chunks_exact(64);
        for chunk in &mut chunks {
            let mut full_block = [0u8; 64];
            full_block.copy_from_slice(chunk);
            compress_sha256_block(&mut self.state, &full_block);
        }

        let remainder = chunks.remainder();
        if !remainder.is_empty() {
            self.block[..remainder.len()].copy_from_slice(remainder);
            self.block_len = remainder.len();
        }
    }

    fn finalize_bytes(mut self) -> [u8; 32] {
        let bit_len = self.total_bytes.wrapping_mul(8);

        self.block[self.block_len] = 0x80;
        self.block_len += 1;

        if self.block_len > 56 {
            self.block[self.block_len..64].fill(0);
            let completed = self.block;
            compress_sha256_block(&mut self.state, &completed);
            self.block_len = 0;
        }

        self.block[self.block_len..56].fill(0);
        self.block[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let final_block = self.block;
        compress_sha256_block(&mut self.state, &final_block);

        let mut digest = [0u8; 32];
        for (word, slot) in self.state.iter().zip(digest.chunks_exact_mut(4)) {
            slot.copy_from_slice(&word.to_be_bytes());
        }
        digest
    }

    fn finalize_hex(self) -> String {
        let digest = self.finalize_bytes();
        let mut hex = String::with_capacity(64);
        for byte in digest {
            hex.push(char::from(HEX_DIGITS[usize::from(byte >> 4)]));
            hex.push(char::from(HEX_DIGITS[usize::from(byte & 0x0f)]));
        }
        hex
    }
}

fn compress_sha256_block(state: &mut [u32; 8], block: &[u8; 64]) {
    let mut schedule = [0u32; 64];
    for (slot, chunk) in schedule[..16].iter_mut().zip(block.chunks_exact(4)) {
        *slot = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
    }

    for idx in 16..64 {
        let word_15 = schedule[idx - 15];
        let word_2 = schedule[idx - 2];
        let sigma0 = word_15.rotate_right(7) ^ word_15.rotate_right(18) ^ (word_15 >> 3);
        let sigma1 = word_2.rotate_right(17) ^ word_2.rotate_right(19) ^ (word_2 >> 10);
        schedule[idx] = schedule[idx - 16]
            .wrapping_add(sigma0)
            .wrapping_add(schedule[idx - 7])
            .wrapping_add(sigma1);
    }

    let mut regs = *state;
    for idx in 0..64 {
        let sum1 = regs[4].rotate_right(6) ^ regs[4].rotate_right(11) ^ regs[4].rotate_right(25);
        let choose = (regs[4] & regs[5]) ^ ((!regs[4]) & regs[6]);
        let temp1 = regs[7]
            .wrapping_add(sum1)
            .wrapping_add(choose)
            .wrapping_add(SHA256_K[idx])
            .wrapping_add(schedule[idx]);
        let sum0 = regs[0].rotate_right(2) ^ regs[0].rotate_right(13) ^ regs[0].rotate_right(22);
        let majority = (regs[0] & regs[1]) ^ (regs[0] & regs[2]) ^ (regs[1] & regs[2]);
        let temp2 = sum0.wrapping_add(majority);

        regs[7] = regs[6];
        regs[6] = regs[5];
        regs[5] = regs[4];
        regs[4] = regs[3].wrapping_add(temp1);
        regs[3] = regs[2];
        regs[2] = regs[1];
        regs[1] = regs[0];
        regs[0] = temp1.wrapping_add(temp2);
    }

    for (dst, delta) in state.iter_mut().zip(regs.iter()) {
        *dst = dst.wrapping_add(*delta);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use chrono::Duration;
    use serde_json::json;

    use super::*;

    fn sample_record(
        offset_secs: i64,
        enclave: &str,
        hand_id: Option<&str>,
        actor: &str,
        action: &str,
        outcome: &str,
        metadata: Value,
    ) -> AuditRecord {
        let base = DateTime::parse_from_rfc3339("2026-01-15T12:00:00.123456789Z")
            .unwrap()
            .with_timezone(&Utc);
        let mut record = AuditRecord::new(
            enclave,
            hand_id.map(HandId::new),
            actor,
            action,
            outcome,
            metadata,
        );
        record.timestamp = base + Duration::seconds(offset_secs);
        record
    }

    fn sample_records() -> Vec<AuditRecord> {
        vec![
            sample_record(
                0,
                "prod-ops",
                Some("hand-01"),
                "local-user",
                "hand.create",
                "ok",
                json!({ "engine": "chromium", "port": 18443 }),
            ),
            sample_record(
                5,
                "prod-ops",
                Some("hand-01"),
                "mcp-agent",
                "net.connect",
                "allow",
                json!({ "target_host": "api.example.com", "target_port": 443 }),
            ),
            sample_record(
                10,
                "prod-ops",
                None,
                "sahasra-net",
                "net.connect",
                "block",
                json!({ "target_host": "169.254.169.254", "reason": "ssrf_blocked" }),
            ),
        ]
    }

    /// Minimal strict RFC 4180 CSV parser used to validate round-trip escaping in tests.
    fn parse_rfc4180_csv(input: &str) -> Vec<Vec<String>> {
        let mut rows = Vec::new();
        let mut row = Vec::new();
        let mut field = String::new();
        let chars: Vec<char> = input.chars().collect();
        let mut idx = 0usize;
        let mut in_quotes = false;

        while idx < chars.len() {
            let ch = chars[idx];
            if in_quotes {
                if ch == '"' {
                    if idx + 1 < chars.len() && chars[idx + 1] == '"' {
                        field.push('"');
                        idx += 2;
                    } else {
                        in_quotes = false;
                        idx += 1;
                    }
                } else {
                    field.push(ch);
                    idx += 1;
                }
            } else {
                match ch {
                    '"' => {
                        assert!(
                            field.is_empty(),
                            "unexpected quote mid-field in RFC 4180 CSV"
                        );
                        in_quotes = true;
                        idx += 1;
                    }
                    ',' => {
                        row.push(std::mem::take(&mut field));
                        idx += 1;
                    }
                    '\r' => {
                        assert_eq!(
                            chars.get(idx + 1),
                            Some(&'\n'),
                            "expected CRLF line ending in RFC 4180 CSV"
                        );
                        row.push(std::mem::take(&mut field));
                        rows.push(std::mem::take(&mut row));
                        idx += 2;
                    }
                    other => {
                        field.push(other);
                        idx += 1;
                    }
                }
            }
        }

        assert!(!in_quotes, "unterminated quoted field in CSV");
        assert!(
            row.is_empty() && field.is_empty(),
            "trailing unterminated row in RFC 4180 CSV"
        );
        rows
    }

    #[test]
    fn sha256_matches_nist_fips_180_4_test_vectors() {
        // Empty string
        assert_eq!(
            compute_sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        // "abc"
        assert_eq!(
            compute_sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        // 448-bit (56-byte) boundary forcing a second padding block
        assert_eq!(
            compute_sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        // 896-bit (112-byte) multi-block NIST vector
        assert_eq!(
            compute_sha256_hex(
                b"abcdefghbcdefghicdefghijdefghijkefghijklfghijklmghijklmnhijklmnoijklmnopjklmnopqklmnopqrlmnopqrsmnopqrstnopqrstu"
            ),
            "cf5b16a778af8380036ce59e7b0492370b249b11e8f07a51afac45037afee9d1"
        );
        // 1,000,000 repetitions of 'a'
        let million_a = vec![b'a'; 1_000_000];
        assert_eq!(
            compute_sha256_hex(&million_a),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
    }

    #[test]
    fn hash_chain_build_summarize_and_verify_empty_single_and_multi() {
        // Empty chain
        let empty = build_hash_chain(&[]);
        assert!(empty.is_empty());
        let empty_summary = summarize_hash_chain(&empty);
        assert_eq!(empty_summary.entry_count, 0);
        assert_eq!(empty_summary.genesis_prev_hash, GENESIS_PREV_HASH);
        assert_eq!(empty_summary.head_hash, None);
        assert_eq!(empty_summary.first_timestamp, None);
        assert_eq!(empty_summary.last_timestamp, None);

        let empty_report = verify_hash_chain(&empty);
        assert!(empty_report.is_valid());
        assert_eq!(empty_report.checked_entries, 0);
        assert_eq!(empty_report.head_hash, None);
        assert!(empty_report.failures.is_empty());
        assert!(verify_hash_chain_with_summary(&empty, &empty_summary).is_valid());

        // Single record chain
        let records = sample_records();
        let single = build_hash_chain(&records[..1]);
        assert_eq!(single.len(), 1);
        assert_eq!(single[0].sequence, 0);
        assert_eq!(single[0].prev_hash, GENESIS_PREV_HASH);
        assert_eq!(single[0].entry_hash.len(), 64);

        let single_summary = summarize_hash_chain(&single);
        assert_eq!(single_summary.entry_count, 1);
        assert_eq!(
            single_summary.head_hash.as_deref(),
            Some(single[0].entry_hash.as_str())
        );
        assert_eq!(single_summary.first_timestamp, Some(records[0].timestamp));
        assert_eq!(single_summary.last_timestamp, Some(records[0].timestamp));
        assert!(verify_hash_chain(&single).is_valid());
        assert!(verify_hash_chain_with_summary(&single, &single_summary).is_valid());

        // Multi-record chain
        let multi = build_hash_chain(&records);
        assert_eq!(multi.len(), 3);
        assert_eq!(multi[0].prev_hash, GENESIS_PREV_HASH);
        assert_eq!(multi[1].prev_hash, multi[0].entry_hash);
        assert_eq!(multi[2].prev_hash, multi[1].entry_hash);

        let multi_summary = summarize_hash_chain(&multi);
        assert_eq!(multi_summary.entry_count, 3);
        assert_eq!(
            multi_summary.head_hash.as_deref(),
            Some(multi[2].entry_hash.as_str())
        );
        assert_eq!(multi_summary.first_timestamp, Some(records[0].timestamp));
        assert_eq!(multi_summary.last_timestamp, Some(records[2].timestamp));

        let report = verify_hash_chain(&multi);
        assert!(report.is_valid());
        assert_eq!(report.checked_entries, 3);
        assert_eq!(report.head_hash, multi_summary.head_hash);
        assert!(report.failures.is_empty());
        assert!(verify_hash_chain_with_summary(&multi, &multi_summary).is_valid());
    }

    #[test]
    fn tamper_detection_catches_every_record_field_mutation() {
        let base_chain = build_hash_chain(&sample_records());

        // Mutate actor
        let mut mutated = base_chain.clone();
        mutated[1].record.actor = "evil-actor".to_owned();
        let report = verify_hash_chain(&mutated);
        assert!(!report.is_valid());
        assert!(
            report
                .failures
                .iter()
                .any(|f| f.index == 1 && f.kind == ChainTamperKind::EntryHashMismatch)
        );

        // Mutate action
        let mut mutated = base_chain.clone();
        mutated[1].record.action = "net.bypass".to_owned();
        assert!(
            verify_hash_chain(&mutated)
                .failures
                .iter()
                .any(|f| f.index == 1 && f.kind == ChainTamperKind::EntryHashMismatch)
        );

        // Mutate outcome
        let mut mutated = base_chain.clone();
        mutated[2].record.outcome = "allow".to_owned();
        assert!(
            verify_hash_chain(&mutated)
                .failures
                .iter()
                .any(|f| f.index == 2 && f.kind == ChainTamperKind::EntryHashMismatch)
        );

        // Mutate enclave
        let mut mutated = base_chain.clone();
        mutated[0].record.enclave = "other-enclave".to_owned();
        assert!(
            verify_hash_chain(&mutated)
                .failures
                .iter()
                .any(|f| f.index == 0 && f.kind == ChainTamperKind::EntryHashMismatch)
        );

        // Mutate hand_id (Some -> None and None -> Some(""))
        let mut mutated = base_chain.clone();
        mutated[0].record.hand_id = None;
        assert!(
            verify_hash_chain(&mutated)
                .failures
                .iter()
                .any(|f| f.index == 0 && f.kind == ChainTamperKind::EntryHashMismatch)
        );
        let mut mutated_empty_hand = base_chain.clone();
        mutated_empty_hand[2].record.hand_id = Some(HandId::new(""));
        assert!(
            verify_hash_chain(&mutated_empty_hand)
                .failures
                .iter()
                .any(|f| f.index == 2 && f.kind == ChainTamperKind::EntryHashMismatch)
        );

        // Mutate timestamp by 1 nanosecond
        let mut mutated = base_chain.clone();
        mutated[1].record.timestamp += Duration::nanoseconds(1);
        assert!(
            verify_hash_chain(&mutated)
                .failures
                .iter()
                .any(|f| f.index == 1 && f.kind == ChainTamperKind::EntryHashMismatch)
        );

        // Mutate metadata
        let mut mutated = base_chain.clone();
        mutated[1].record.metadata = json!({ "target_host": "evil.example", "target_port": 443 });
        assert!(
            verify_hash_chain(&mutated)
                .failures
                .iter()
                .any(|f| f.index == 1 && f.kind == ChainTamperKind::EntryHashMismatch)
        );
    }

    #[test]
    fn tamper_detection_catches_hash_and_linkage_mutations() {
        let base_chain = build_hash_chain(&sample_records());

        // Mutate entry_hash
        let mut bad_entry_hash = base_chain.clone();
        bad_entry_hash[1].entry_hash =
            "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff".to_owned();
        let report = verify_hash_chain(&bad_entry_hash);
        assert!(!report.is_valid());
        assert!(
            report
                .failures
                .iter()
                .any(|f| f.index == 1 && f.kind == ChainTamperKind::EntryHashMismatch)
        );
        assert!(
            report
                .failures
                .iter()
                .any(|f| f.index == 2 && f.kind == ChainTamperKind::PrevHashMismatch)
        );

        // Mutate prev_hash on genesis entry
        let mut bad_genesis = base_chain.clone();
        bad_genesis[0].prev_hash =
            "1111111111111111111111111111111111111111111111111111111111111111".to_owned();
        let report = verify_hash_chain(&bad_genesis);
        assert!(!report.is_valid());
        assert!(
            report
                .failures
                .iter()
                .any(|f| f.index == 0 && f.kind == ChainTamperKind::GenesisMismatch)
        );

        // Mutate prev_hash on middle entry
        let mut bad_prev = base_chain;
        bad_prev[1].prev_hash = GENESIS_PREV_HASH.to_owned();
        let report = verify_hash_chain(&bad_prev);
        assert!(!report.is_valid());
        assert!(
            report
                .failures
                .iter()
                .any(|f| f.index == 1 && f.kind == ChainTamperKind::PrevHashMismatch)
        );
    }

    #[test]
    fn tamper_detection_catches_reorders_and_deletions() {
        let base_chain = build_hash_chain(&sample_records());
        let summary = summarize_hash_chain(&base_chain);

        // Reorder two entries
        let mut reordered = base_chain.clone();
        reordered.swap(1, 2);
        let report = verify_hash_chain(&reordered);
        assert!(!report.is_valid());
        assert!(
            report
                .failures
                .iter()
                .any(|f| f.kind == ChainTamperKind::SequenceGapOrReorder)
        );
        assert!(
            report
                .failures
                .iter()
                .any(|f| f.kind == ChainTamperKind::PrevHashMismatch)
        );

        // Delete first entry
        let deleted_first = base_chain[1..].to_vec();
        let report = verify_hash_chain(&deleted_first);
        assert!(!report.is_valid());
        assert!(
            report
                .failures
                .iter()
                .any(|f| f.index == 0 && f.kind == ChainTamperKind::SequenceGapOrReorder)
        );
        assert!(
            report
                .failures
                .iter()
                .any(|f| f.index == 0 && f.kind == ChainTamperKind::GenesisMismatch)
        );

        // Delete middle entry
        let deleted_middle = vec![base_chain[0].clone(), base_chain[2].clone()];
        let report = verify_hash_chain(&deleted_middle);
        assert!(!report.is_valid());
        assert!(
            report
                .failures
                .iter()
                .any(|f| f.index == 1 && f.kind == ChainTamperKind::SequenceGapOrReorder)
        );
        assert!(
            report
                .failures
                .iter()
                .any(|f| f.index == 1 && f.kind == ChainTamperKind::PrevHashMismatch)
        );

        // Delete last entry (tail truncation detected by verify_hash_chain_with_summary)
        let truncated_tail = base_chain[..2].to_vec();
        assert!(verify_hash_chain(&truncated_tail).is_valid());
        let summary_report = verify_hash_chain_with_summary(&truncated_tail, &summary);
        assert!(!summary_report.is_valid());
        assert!(
            summary_report
                .failures
                .iter()
                .any(|f| f.kind == ChainTamperKind::SummaryCountMismatch)
        );
        assert!(
            summary_report
                .failures
                .iter()
                .any(|f| f.kind == ChainTamperKind::SummaryHeadHashMismatch)
        );
    }

    fn sample_secret_metadata() -> Value {
        json!({
            "enclave": "personal-bank",
            "upstream_proxy_ref": "vault://proxy/eu",
            "password": "super-secret-password",
            "user_passwd": "shadow-pw",
            "clientSecret": "my-client-secret",
            "access_token": "tok_live_999",
            "cookies": [{ "name": "sid", "value": "cookie-secret-val" }],
            "Authorization": "Bearer header-jwt-secret",
            "X-API-Key": "ak_secret_42",
            "apiKey": "ak_camel_99",
            "private_key": "-----BEGIN PRIVATE KEY-----",
            "proxy_credential": "cred-val",
            "totp": "654321",
            "mfa_otp": "987654",
            "session_id": "sess_abc123",
            "local_storage": { "jwt": "ls-secret" },
            "bearer_val": "raw-bearer",
            "passphrase": "horse-battery-staple",
            "nested": {
                "safe_host": "example.com",
                "debug_header": "Authorization: Bearer inline-jwt-secret-123, extra=ok",
                "basic_header": "Basic dXNlcjpwYXNzd29yZA==",
                "proxy_url": "socks5h://proxyuser:proxypass99@proxy.internal:1080/connect",
                "safe_url": "https://example.com/path?email=user@domain.com",
                "items": [
                    "Bearer array-token-xyz",
                    "https://alice:hunter2@bank.example/login",
                    { "nested_secret": "deep-secret-value", "status": 200 }
                ]
            }
        })
    }

    #[test]
    fn metadata_redaction_strips_nested_secrets_inline_credentials_and_is_idempotent() {
        let raw = sample_secret_metadata();
        let redacted_once = redact_audit_metadata(&raw);
        let redacted_twice = redact_audit_metadata(&redacted_once);
        assert_eq!(redacted_once, redacted_twice);

        // Non-secret fields survive intact
        assert_eq!(redacted_once["enclave"], "personal-bank");
        assert_eq!(redacted_once["upstream_proxy_ref"], "vault://proxy/eu");
        assert_eq!(redacted_once["nested"]["safe_host"], "example.com");
        assert_eq!(
            redacted_once["nested"]["safe_url"],
            "https://example.com/path?email=user@domain.com"
        );
        assert_eq!(redacted_once["nested"]["items"][2]["status"], 200);

        // Inline credentials are scrubbed deterministically
        assert_eq!(
            redacted_once["nested"]["debug_header"],
            "Authorization: Bearer [REDACTED], extra=ok"
        );
        assert_eq!(redacted_once["nested"]["basic_header"], "Basic [REDACTED]");
        assert_eq!(
            redacted_once["nested"]["proxy_url"],
            "socks5h://[REDACTED]@proxy.internal:1080/connect"
        );
        assert_eq!(redacted_once["nested"]["items"][0], "Bearer [REDACTED]");
        assert_eq!(
            redacted_once["nested"]["items"][1],
            "https://[REDACTED]@bank.example/login"
        );
    }

    #[test]
    fn exported_entries_jsonl_and_csv_never_leak_secrets() {
        let record = sample_record(
            0,
            "personal-bank",
            Some("hand-sec"),
            "local-user",
            "session.save",
            "ok",
            sample_secret_metadata(),
        );
        let chain = build_hash_chain(&[record]);
        let jsonl = export_audit_jsonl(&chain);
        let csv = export_audit_csv(&chain);
        let debug_entry = format!("{:?}", chain[0]);

        let forbidden_secrets = [
            "super-secret-password",
            "shadow-pw",
            "my-client-secret",
            "tok_live_999",
            "cookie-secret-val",
            "header-jwt-secret",
            "ak_secret_42",
            "ak_camel_99",
            "BEGIN PRIVATE KEY",
            "cred-val",
            "654321",
            "987654",
            "sess_abc123",
            "ls-secret",
            "raw-bearer",
            "horse-battery-staple",
            "inline-jwt-secret-123",
            "dXNlcjpwYXNzd29yZA==",
            "proxyuser",
            "proxypass99",
            "array-token-xyz",
            "hunter2",
            "deep-secret-value",
        ];

        for secret in forbidden_secrets {
            assert!(!jsonl.contains(secret), "JSONL leaked secret `{secret}`");
            assert!(!csv.contains(secret), "CSV leaked secret `{secret}`");
            assert!(
                !debug_entry.contains(secret),
                "SignedAuditEntry Debug leaked secret `{secret}`"
            );
        }
    }

    #[test]
    fn jsonl_export_round_trips_and_verifies_hash_chain() {
        assert_eq!(export_audit_jsonl(&[]), "");

        let mut records = sample_records();
        records.push(sample_record(
            20,
            "vault-test",
            Some("hand-99"),
            "agent",
            "auth.login",
            "ok",
            json!({
                "password": "never-exported-password",
                "note": "Authorization: Bearer secret-inline-jwt",
                "safe": true
            }),
        ));

        let chain = build_hash_chain(&records);
        let summary = summarize_hash_chain(&chain);
        let jsonl = export_audit_jsonl(&chain);

        assert!(jsonl.ends_with('\n'));
        assert!(!jsonl.contains("never-exported-password"));
        assert!(!jsonl.contains("secret-inline-jwt"));

        let parsed: Vec<SignedAuditEntry> = jsonl
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(parsed, chain);

        let report = verify_hash_chain_with_summary(&parsed, &summary);
        assert!(
            report.is_valid(),
            "unexpected failures: {:?}",
            report.failures
        );
    }

    #[test]
    fn csv_export_enforces_rfc4180_escaping_and_crlf() {
        let empty_csv = export_audit_csv(&[]);
        assert_eq!(empty_csv, format!("{CSV_HEADER}\r\n"));

        let tricky = sample_record(
            0,
            "qa-enclave",
            Some("hand,1"),
            "actor \"quoted\"",
            "action\nwith\r\nnewlines",
            "ok, \"verified\"",
            json!({
                "note": "line1\nline2, \"quoted\"",
                "password": "secret-csv-password",
                "zeta": 1,
                "alpha": 2
            }),
        );
        let chain = build_hash_chain(&[tricky]);
        let csv = export_audit_csv(&chain);

        assert!(!csv.contains("secret-csv-password"));
        assert!(csv.ends_with("\r\n"));

        let rows = parse_rfc4180_csv(&csv);
        assert_eq!(rows.len(), 2);
        assert_eq!(
            rows[0],
            vec![
                "sequence",
                "id",
                "timestamp",
                "enclave",
                "hand_id",
                "actor",
                "action",
                "outcome",
                "metadata_json",
                "prev_hash",
                "entry_hash",
            ]
        );

        let row = &rows[1];
        assert_eq!(row[0], "0");
        assert_eq!(row[1], chain[0].record.id.to_string());
        assert_eq!(row[3], "qa-enclave");
        assert_eq!(row[4], "hand,1");
        assert_eq!(row[5], "actor \"quoted\"");
        assert_eq!(row[6], "action\nwith\r\nnewlines");
        assert_eq!(row[7], "ok, \"verified\"");

        // Canonical sorted-key JSON with redacted password survives RFC 4180 CSV round-trip
        let parsed_meta: Value = serde_json::from_str(&row[8]).unwrap();
        assert_eq!(
            parsed_meta,
            json!({
                "alpha": 2,
                "note": "line1\nline2, \"quoted\"",
                "password": "[REDACTED]",
                "zeta": 1
            })
        );
        assert_eq!(row[9], GENESIS_PREV_HASH);
        assert_eq!(row[10], chain[0].entry_hash);
    }
}
