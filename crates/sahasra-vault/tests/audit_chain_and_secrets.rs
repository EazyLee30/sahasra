//! End-to-end integration tests for SQLite WAL audit persistence, SHA-256 tamper-evident
//! hash chains, metadata-only JSONL/RFC 4180 CSV export, and per-enclave `SecretStore`
//! template hydration with strict zero-leak isolation.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::{Duration, TimeZone, Utc};
use sahasra_core::{AuditRecord, AuditSink, HandId, SahasraError};
use sahasra_vault::{
    ChainTamperKind, ENCLAVES_SECRET_SCOPE, EnvSecretStore, GENESIS_PREV_HASH, LayeredSecretStore,
    MemorySecretStore, REDACTED_VALUE, SecretStore, SignedAuditEntry, VaultRef, VaultStore,
    build_hash_chain, export_audit_csv, export_audit_jsonl, summarize_hash_chain,
    verify_hash_chain, verify_hash_chain_with_summary,
};
use serde_json::json;
use tempfile::TempDir;

/// Minimal strict RFC 4180 CSV parser handling CRLF records, quoted fields, doubled quotes,
/// and embedded commas/newlines inside quoted fields.
fn parse_rfc4180_csv(raw: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut chars = raw.chars().peekable();
    let mut in_quotes = false;

    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    let _ = chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(ch);
            }
        } else {
            match ch {
                '"' => in_quotes = true,
                ',' => {
                    row.push(std::mem::take(&mut field));
                }
                '\r' => {
                    if chars.peek() == Some(&'\n') {
                        let _ = chars.next();
                    }
                    row.push(std::mem::take(&mut field));
                    rows.push(std::mem::take(&mut row));
                }
                '\n' => {
                    row.push(std::mem::take(&mut field));
                    rows.push(std::mem::take(&mut row));
                }
                other => field.push(other),
            }
        }
    }

    assert!(!in_quotes, "unclosed RFC 4180 CSV quote");
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }

    rows
}

fn sample_audit_records() -> (Vec<AuditRecord>, Vec<&'static str>) {
    let base = Utc.with_ymd_and_hms(2026, 6, 1, 10, 0, 0).unwrap();

    let pw_secret = "SuperSecretPass!9876";
    let bearer_secret = "tok_live_bearer_alpha_4422";
    let cookie_secret = "sid=cookie_value_xyz_9911";
    let url_pass = "proxyPassInline77";

    let mut r0 = AuditRecord::new(
        "alpha",
        Some(HandId::new("hand-01")),
        "operator",
        "hand.launch",
        "allowed",
        json!({
            "isolation": "l2",
            "host": "app.example.com"
        }),
    );
    r0.timestamp = base;

    let mut r1 = AuditRecord::new(
        "alpha",
        Some(HandId::new("hand-01")),
        "proxy-mux",
        "net.connect",
        "allowed",
        json!({
            "password": pw_secret,
            "authorization": format!("Bearer {bearer_secret}"),
            "cookie": cookie_secret,
            "nested": {
                "upstream_url": format!("https://alice:{url_pass}@proxy.example.net:8443/connect"),
                "status_code": 200
            }
        }),
    );
    r1.timestamp = base + Duration::seconds(10);

    let mut r2 = AuditRecord::new(
        "alpha",
        None,
        "policy, \"strict\"\nreviewer",
        "policy.evaluate",
        "blocked, \"fail-closed\"",
        json!({
            "note": "line1\nline2, \"quoted\"",
            "rule": "deny_domain"
        }),
    );
    r2.timestamp = base + Duration::seconds(20);

    let mut r3 = AuditRecord::new(
        "alpha",
        Some(HandId::new("hand-02")),
        "operator",
        "hand.close",
        "ok",
        json!({
            "elapsed_ms": 420
        }),
    );
    r3.timestamp = base + Duration::seconds(30);

    (
        vec![r0, r1, r2, r3],
        vec![pw_secret, bearer_secret, cookie_secret, url_pass],
    )
}

#[tokio::test]
async fn sqlite_wal_audit_sink_hash_chain_and_exports_redact_secrets_and_round_trip() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("vault.db");
    let store = VaultStore::open(&db_path).await.unwrap();
    assert_eq!(
        store.journal_mode().await.unwrap().to_ascii_lowercase(),
        "wal"
    );

    let sink = store.audit_sink();
    let (records, synthetic_secrets) = sample_audit_records();
    for record in &records {
        sink.record(record).await.unwrap();
    }

    // `list_audit_records` returns newest-first; sort chronologically before chaining.
    let mut persisted = store.list_audit_records(Some("alpha"), 50).await.unwrap();
    assert_eq!(persisted.len(), records.len());
    persisted.reverse();
    assert!(
        persisted
            .windows(2)
            .all(|pair| pair[0].timestamp <= pair[1].timestamp)
    );

    let chain = build_hash_chain(&persisted);
    assert_eq!(chain.len(), 4);
    assert_eq!(chain[0].prev_hash, GENESIS_PREV_HASH);
    assert_eq!(chain[1].record.metadata["password"], json!(REDACTED_VALUE));
    assert_eq!(
        chain[1].record.metadata["authorization"],
        json!(REDACTED_VALUE)
    );
    assert_eq!(chain[1].record.metadata["cookie"], json!(REDACTED_VALUE));

    let summary = summarize_hash_chain(&chain);
    assert_eq!(summary.entry_count, 4);
    assert_eq!(summary.genesis_prev_hash, GENESIS_PREV_HASH);
    assert_eq!(summary.head_hash, Some(chain[3].entry_hash.clone()));
    assert_eq!(summary.first_timestamp, Some(chain[0].record.timestamp));
    assert_eq!(summary.last_timestamp, Some(chain[3].record.timestamp));

    let report = verify_hash_chain(&chain);
    assert!(report.is_valid());
    assert_eq!(report.checked_entries, 4);
    assert!(report.failures.is_empty());

    let summary_report = verify_hash_chain_with_summary(&chain, &summary);
    assert!(summary_report.is_valid());
    assert!(summary_report.failures.is_empty());

    // JSONL export: zero secret leakage + round-trip deserialization passes verification.
    let jsonl = export_audit_jsonl(&chain);
    for secret in &synthetic_secrets {
        assert!(!jsonl.contains(secret), "JSONL leaked secret `{secret}`");
    }
    assert!(jsonl.ends_with('\n'));
    let parsed_entries: Vec<SignedAuditEntry> = jsonl
        .lines()
        .map(|line| serde_json::from_str::<SignedAuditEntry>(line).unwrap())
        .collect();
    assert_eq!(parsed_entries.len(), chain.len());
    assert!(verify_hash_chain(&parsed_entries).is_valid());
    assert!(verify_hash_chain_with_summary(&parsed_entries, &summary).is_valid());

    // CSV export: RFC 4180 header, CRLF endings, escaping of commas/quotes/newlines, zero secrets.
    let csv = export_audit_csv(&chain);
    assert!(csv.starts_with(
        "sequence,id,timestamp,enclave,hand_id,actor,action,outcome,metadata_json,prev_hash,entry_hash\r\n"
    ));
    assert!(csv.ends_with("\r\n"));
    for secret in &synthetic_secrets {
        assert!(!csv.contains(secret), "CSV leaked secret `{secret}`");
    }

    let parsed_csv = parse_rfc4180_csv(&csv);
    assert_eq!(parsed_csv.len(), 1 + chain.len());
    assert_eq!(parsed_csv[0].len(), 11);
    assert_eq!(parsed_csv[3][5], "policy, \"strict\"\nreviewer");
    assert_eq!(parsed_csv[3][7], "blocked, \"fail-closed\"");
    let row1_meta: serde_json::Value = serde_json::from_str(&parsed_csv[2][8]).unwrap();
    assert_eq!(row1_meta["password"], json!(REDACTED_VALUE));
    assert_eq!(row1_meta["authorization"], json!(REDACTED_VALUE));
    assert_eq!(row1_meta["cookie"], json!(REDACTED_VALUE));

    store.close().await;
}

#[test]
fn tamper_detection_catches_field_mutations() {
    let (records, _) = sample_audit_records();
    let chain = build_hash_chain(&records);

    let mut bad_outcome = chain.clone();
    bad_outcome[1].record.outcome = "tampered".to_owned();
    let report = verify_hash_chain(&bad_outcome);
    assert!(!report.is_valid());
    assert!(
        report
            .failures
            .iter()
            .any(|f| f.index == 1 && f.kind == ChainTamperKind::EntryHashMismatch)
    );

    let mut bad_metadata = chain.clone();
    bad_metadata[2].record.metadata = json!({"rule": "allow_all"});
    let report = verify_hash_chain(&bad_metadata);
    assert!(!report.is_valid());
    assert!(
        report
            .failures
            .iter()
            .any(|f| f.index == 2 && f.kind == ChainTamperKind::EntryHashMismatch)
    );

    let mut bad_actor = chain;
    bad_actor[0].record.actor = "impostor".to_owned();
    let report = verify_hash_chain(&bad_actor);
    assert!(!report.is_valid());
    assert!(
        report
            .failures
            .iter()
            .any(|f| f.index == 0 && f.kind == ChainTamperKind::EntryHashMismatch)
    );
}

#[test]
fn tamper_detection_catches_reorders_deletions_and_tail_truncation() {
    let (records, _) = sample_audit_records();
    let chain = build_hash_chain(&records);
    let summary = summarize_hash_chain(&chain);

    // Reorder entries.
    let mut reordered = chain.clone();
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

    // Delete first entry.
    let report = verify_hash_chain(&chain[1..]);
    assert!(!report.is_valid());
    assert!(
        report
            .failures
            .iter()
            .any(|f| f.index == 0 && f.kind == ChainTamperKind::GenesisMismatch)
    );
    assert!(
        report
            .failures
            .iter()
            .any(|f| f.index == 0 && f.kind == ChainTamperKind::SequenceGapOrReorder)
    );

    // Delete middle entry.
    let deleted_mid = vec![chain[0].clone(), chain[2].clone(), chain[3].clone()];
    let report = verify_hash_chain(&deleted_mid);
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

    // Truncate last entry (detected via summary checkpoint).
    let truncated = &chain[..chain.len() - 1];
    let report = verify_hash_chain_with_summary(truncated, &summary);
    assert!(!report.is_valid());
    assert!(
        report
            .failures
            .iter()
            .any(|f| f.kind == ChainTamperKind::SummaryCountMismatch)
    );
    assert!(
        report
            .failures
            .iter()
            .any(|f| f.kind == ChainTamperKind::SummaryHeadHashMismatch)
    );
}

async fn build_populated_secret_stores() -> (MemorySecretStore, EnvSecretStore, [&'static str; 5]) {
    let alpha_mem_email = "alpha-mem-only-secret@example.test";
    let alpha_env_email = "alpha-env-override-secret@example.test";
    let alpha_totp = "JBSWY3DPEHPK3PXP-ALPHA-TOTP";
    let beta_email = "beta-isolated-secret@example.test";
    let alpha2_email = "alpha2-prefix-isolated-secret@example.test";

    let memory = MemorySecretStore::new();
    for (uri, val) in [
        ("vault://enclaves/alpha/email", alpha_mem_email),
        ("vault://enclaves/alpha/totp", alpha_totp),
        ("vault://enclaves/beta/email", beta_email),
        ("vault://enclaves/alpha-2/email", alpha2_email),
    ] {
        memory
            .set(&VaultRef::parse(uri).unwrap(), val)
            .await
            .unwrap();
    }

    let env_store = EnvSecretStore::from_map(BTreeMap::from([
        (
            "SAHASRA_SECRET_ENCLAVES_ALPHA_EMAIL".to_owned(),
            alpha_env_email.to_owned(),
        ),
        (
            "SAHASRA_SECRET_ENCLAVES_BETA_EMAIL".to_owned(),
            beta_email.to_owned(),
        ),
    ]));

    (
        memory,
        env_store,
        [
            alpha_mem_email,
            alpha_env_email,
            alpha_totp,
            beta_email,
            alpha2_email,
        ],
    )
}

#[tokio::test]
async fn secret_store_enclave_templates_isolation_and_layering() {
    assert_eq!(ENCLAVES_SECRET_SCOPE, "enclaves");
    let (memory, env_store, secrets) = build_populated_secret_stores().await;
    let [alpha_mem_email, alpha_env_email, alpha_totp, _, _] = secrets;

    // MemorySecretStore: strict enclave key listing (no values, no beta or alpha-2 bleed).
    assert_eq!(
        memory.list_enclave_secret_keys("alpha").await.unwrap(),
        vec!["email".to_owned(), "totp".to_owned()]
    );
    assert_eq!(
        memory.list_enclave_secret_keys("beta").await.unwrap(),
        vec!["email".to_owned()]
    );
    let mem_resolved = memory
        .resolve_enclave_templates("alpha", &["email", "totp"])
        .await
        .unwrap();
    assert_eq!(
        mem_resolved.get("email").map(String::as_str),
        Some(alpha_mem_email)
    );
    assert_eq!(
        mem_resolved.get("totp").map(String::as_str),
        Some(alpha_totp)
    );

    // EnvSecretStore: isolated listing & direct resolution.
    assert_eq!(
        env_store.list_enclave_secret_keys("alpha").await.unwrap(),
        vec!["email".to_owned()]
    );

    // LayeredSecretStore: EnvSecretStore overrides MemorySecretStore for `email`,
    // while `totp` falls through to MemorySecretStore.
    let layered = LayeredSecretStore::env_over_memory(env_store, memory);
    assert_eq!(
        layered.list_enclave_secret_keys("alpha").await.unwrap(),
        vec!["email".to_owned(), "totp".to_owned()]
    );
    let layered_resolved = layered
        .resolve_enclave_templates("alpha", &["email", "totp"])
        .await
        .unwrap();
    assert_eq!(
        layered_resolved.get("email").map(String::as_str),
        Some(alpha_env_email)
    );
    assert_eq!(
        layered_resolved.get("totp").map(String::as_str),
        Some(alpha_totp)
    );

    // Object safety: resolve and list through `&dyn SecretStore` and `Arc<dyn SecretStore>`.
    let dyn_ref: &dyn SecretStore = &layered;
    assert_eq!(
        dyn_ref.list_enclave_secret_keys("alpha").await.unwrap(),
        vec!["email".to_owned(), "totp".to_owned()]
    );
    let dyn_arc: Arc<dyn SecretStore> = Arc::new(layered);
    assert_eq!(
        dyn_arc
            .resolve_enclave_templates("alpha", &["email", "totp"])
            .await
            .unwrap(),
        layered_resolved
    );
}

#[tokio::test]
async fn secret_store_missing_key_error_and_debug_never_leak_secrets() {
    let (memory, env_store, secrets) = build_populated_secret_stores().await;
    let mem_debug = format!("{memory:?}");
    let env_debug = format!("{env_store:?}");
    let layered = LayeredSecretStore::env_over_memory(env_store, memory);
    let layered_debug = format!("{layered:?}");

    let dyn_ref: &dyn SecretStore = &layered;
    let missing_err = dyn_ref
        .resolve_enclave_templates("alpha", &["email", "totp", "missing_slot"])
        .await
        .unwrap_err();
    assert!(matches!(missing_err, SahasraError::VaultError(_)));
    let err_display = missing_err.to_string();
    let err_debug = format!("{missing_err:?}");

    for secret in secrets {
        assert!(!err_display.contains(secret));
        assert!(!err_debug.contains(secret));
        assert!(!mem_debug.contains(secret));
        assert!(!env_debug.contains(secret));
        assert!(!layered_debug.contains(secret));
    }

    let invalid_enclave = dyn_ref.list_enclave_secret_keys("../escape").await;
    assert!(matches!(
        invalid_enclave,
        Err(SahasraError::InvalidConfig(_))
    ));
}
