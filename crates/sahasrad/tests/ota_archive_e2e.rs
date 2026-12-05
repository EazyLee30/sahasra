//! End-to-end tests for pure-Rust `.tar.gz` and `.zip` OTA archive extraction,
//! dual-binary (`sahasrad` + `sahasra`) Windows-safe atomic swap & rollback,
//! smooth `restart_after_apply` shutdown handoff, and archive security hardening.

use std::fs;
use std::io::{Cursor, Write as _};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::response::Json;
use axum::routing::get;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use ed25519_dalek::{Signer as _, SigningKey};
use flate2::Compression;
use flate2::write::GzEncoder;
use http_body_util::BodyExt as _;
use sahasra_core::{ApiEnvelope, GlobalConfig, sha256_hex};
use sahasrad::{
    AppState, ControlPlaneBackend, LocalDaemonBackend, OtaApplyRequest, OtaApplyResponse,
    OtaChannel, OtaCheckRequest, OtaCheckResponse, OtaManager, OtaRollbackResponse,
    OtaStageRequest, OtaStageResponse, OtaState, ScheduleManager, build_router,
    canonical_ota_signing_message,
};
use serde::de::DeserializeOwned;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt as _;
use zip::CompressionMethod;
use zip::write::SimpleFileOptions;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

enum TarSpec<'a> {
    Regular { path: &'a str, data: &'a [u8] },
    RawHeaderPath { raw_name: &'a [u8], data: &'a [u8] },
    Symlink { path: &'a str, target: &'a str },
}

enum ZipSpec<'a> {
    File {
        path: &'a str,
        data: &'a [u8],
        unix_mode: Option<u32>,
    },
    Symlink {
        path: &'a str,
        target: &'a str,
    },
}

fn test_err(msg: impl Into<String>) -> Box<dyn std::error::Error + Send + Sync> {
    std::io::Error::other(msg.into()).into()
}

async fn call_json<Resp: DeserializeOwned>(
    router: &Router,
    method: Method,
    uri: &str,
    body: Option<serde_json::Value>,
) -> TestResult<(StatusCode, ApiEnvelope<Resp>)> {
    let mut builder = Request::builder().method(method).uri(uri);
    let payload = if let Some(val) = body {
        builder = builder.header("content-type", "application/json");
        serde_json::to_vec(&val)?
    } else {
        Vec::new()
    };
    let req = builder.body(Body::from(payload))?;
    let resp = router.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let env: ApiEnvelope<Resp> = serde_json::from_slice(&bytes)?;
    Ok((status, env))
}

fn build_tar_gz(entries: &[TarSpec<'_>]) -> TestResult<Vec<u8>> {
    let encoder = GzEncoder::new(Vec::new(), Compression::default());
    let mut builder = tar::Builder::new(encoder);

    for entry in entries {
        match entry {
            TarSpec::Regular { path, data } => {
                let mut header = tar::Header::new_gnu();
                header.set_size(u64::try_from(data.len())?);
                header.set_entry_type(tar::EntryType::Regular);
                header.set_mode(0o755);
                header.set_cksum();
                builder.append_data(&mut header, path, *data)?;
            }
            TarSpec::RawHeaderPath { raw_name, data } => {
                let mut header = tar::Header::new_ustar();
                let name_buf = &mut header.as_old_mut().name;
                if raw_name.len() > name_buf.len() {
                    return Err(test_err("raw tar header name exceeds ustar name field"));
                }
                name_buf.fill(0);
                name_buf[..raw_name.len()].copy_from_slice(raw_name);
                header.set_size(u64::try_from(data.len())?);
                header.set_entry_type(tar::EntryType::Regular);
                header.set_mode(0o755);
                header.set_cksum();
                builder.append(&header, *data)?;
            }
            TarSpec::Symlink { path, target } => {
                let mut header = tar::Header::new_ustar();
                header.set_entry_type(tar::EntryType::Symlink);
                header.set_mode(0o777);
                builder.append_link(&mut header, path, target)?;
            }
        }
    }

    let encoder = builder.into_inner()?;
    Ok(encoder.finish()?)
}

fn build_zip(entries: &[ZipSpec<'_>]) -> TestResult<Vec<u8>> {
    let cursor = Cursor::new(Vec::new());
    let mut writer = zip::ZipWriter::new(cursor);

    for entry in entries {
        match entry {
            ZipSpec::File {
                path,
                data,
                unix_mode,
            } => {
                let mut opts =
                    SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
                if let Some(mode) = unix_mode {
                    if *mode & !0o777 != 0 {
                        opts = opts.external_attributes(*mode << 16);
                    } else {
                        opts = opts.unix_permissions(*mode);
                    }
                }
                writer.start_file(*path, opts)?;
                writer.write_all(data)?;
            }
            ZipSpec::Symlink { path, target } => {
                writer.add_symlink(*path, *target, SimpleFileOptions::default())?;
            }
        }
    }

    Ok(writer.finish()?.into_inner())
}

fn sign_artifact(signing_key: &SigningKey, version: &str, bytes: &[u8]) -> (String, String) {
    let sha = sha256_hex(bytes);
    let msg = canonical_ota_signing_message(version, &sha);
    let sig_b64 = STANDARD.encode(signing_key.sign(msg.as_bytes()).to_bytes());
    (sha, sig_b64)
}

async fn spawn_ota_server(
    manifest: serde_json::Value,
    artifacts: Vec<(&'static str, Vec<u8>)>,
) -> TestResult<(SocketAddr, tokio::task::JoinHandle<()>)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let mut router = Router::new().route(
        "/manifest.json",
        get(move || {
            let body = manifest.clone();
            async move { Json(body) }
        }),
    );
    for (route_path, payload) in artifacts {
        router = router.route(
            route_path,
            get(move || {
                let bytes = payload.clone();
                async move { bytes }
            }),
        );
    }
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    Ok((addr, handle))
}

fn setup_router(
    base_dir: &Path,
    target_binary: PathBuf,
    pubkey_b64: &str,
    shutdown: Option<CancellationToken>,
) -> (Router, PathBuf) {
    let ota_dir = base_dir.join("ota");
    let backend: Arc<dyn ControlPlaneBackend> = Arc::new(LocalDaemonBackend::new(
        GlobalConfig::default(),
        "mem://ota-archive-e2e",
    ));
    let scheduler = Arc::new(ScheduleManager::with_state_path(
        Arc::clone(&backend),
        base_dir.join("schedules_state.json"),
    ));
    let ota_manager = Arc::new(
        OtaManager::new(
            Arc::clone(&backend),
            Arc::clone(&scheduler),
            ota_dir.clone(),
        )
        .with_target_binary(target_binary)
        .with_trusted_public_key_b64(pubkey_b64),
    );
    let mut state = AppState::new(backend)
        .with_scheduler(scheduler)
        .with_ota_manager(ota_manager);
    if let Some(token) = shutdown {
        state = state.with_shutdown_token(token);
    }
    (build_router(state), ota_dir)
}

async fn spawn_single_archive_server(
    version: &str,
    archive_sha: &str,
    sig_b64: &str,
    archive_bytes: Vec<u8>,
) -> TestResult<(SocketAddr, tokio::task::JoinHandle<()>)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let manifest = serde_json::json!({
        "version": version,
        "channel": "stable",
        "artifact_url": format!("http://{addr}/release-archive"),
        "sha256": archive_sha,
        "signature_b64": sig_b64,
    });
    let app = Router::new()
        .route(
            "/manifest.json",
            get(move || {
                let body = manifest.clone();
                async move { Json(body) }
            }),
        )
        .route(
            "/release-archive",
            get(move || {
                let payload = archive_bytes.clone();
                async move { payload }
            }),
        );
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((addr, server))
}

struct DualBinarySpec<'a> {
    bin_dir: &'a Path,
    version: &'a str,
    daemon_name: &'a str,
    cli_name: &'a str,
    initial_daemon: &'a [u8],
    initial_cli: &'a [u8],
}

async fn assert_dual_binary_apply_and_rollback(
    router: &Router,
    ota_dir: &Path,
    spec: &DualBinarySpec<'_>,
) -> TestResult {
    let target_daemon = spec.bin_dir.join(spec.daemon_name);
    let target_cli = spec.bin_dir.join(spec.cli_name);

    let (app_st, app_env) = call_json::<OtaApplyResponse>(
        router,
        Method::POST,
        "/v1/system/update/apply",
        Some(serde_json::to_value(OtaApplyRequest::default())?),
    )
    .await?;
    assert_eq!(app_st, StatusCode::OK);
    let applied = app_env.data.ok_or_else(|| test_err("missing apply data"))?;
    assert!(applied.applied);
    assert!(!applied.restart_scheduled);
    assert_eq!(applied.active_version, spec.version);
    assert!(ota_dir.join("hot_upgrade_checkpoint.json").is_file());

    assert_ne!(fs::read(&target_daemon)?, spec.initial_daemon);
    assert_ne!(fs::read(&target_cli)?, spec.initial_cli);
    assert_eq!(
        fs::read(&target_daemon)?,
        fs::read(ota_dir.join("staged").join(spec.version).join("sahasrad"))?
    );
    assert_eq!(
        fs::read(&target_cli)?,
        fs::read(ota_dir.join("staged").join(spec.version).join("sahasra"))?
    );
    assert_eq!(
        fs::read(spec.bin_dir.join(format!("{}.prev", spec.daemon_name)))?,
        spec.initial_daemon
    );
    assert_eq!(
        fs::read(spec.bin_dir.join(format!("{}.prev", spec.cli_name)))?,
        spec.initial_cli
    );

    let (rb_st, rb_env) =
        call_json::<OtaRollbackResponse>(router, Method::POST, "/v1/system/update/rollback", None)
            .await?;
    assert_eq!(rb_st, StatusCode::OK);
    let rolled_back = rb_env
        .data
        .ok_or_else(|| test_err("missing rollback data"))?;
    assert!(rolled_back.rolled_back);
    assert_eq!(rolled_back.status.state, OtaState::RolledBack);
    assert_eq!(fs::read(&target_daemon)?, spec.initial_daemon);
    assert_eq!(fs::read(&target_cli)?, spec.initial_cli);
    Ok(())
}

async fn verify_dual_binary_archive_lifecycle(
    base_dir: &Path,
    version: &str,
    daemon_name: &str,
    cli_name: &str,
    archive_bytes: Vec<u8>,
) -> TestResult {
    let bin_dir = base_dir.join("bin");
    fs::create_dir_all(&bin_dir)?;
    let target_daemon = bin_dir.join(daemon_name);
    let target_cli = bin_dir.join(cli_name);
    let initial_daemon = b"initial-sahasrad-v1.3.0-binary-bytes";
    let initial_cli = b"initial-sahasra-cli-v1.3.0-binary-bytes";
    fs::write(&target_daemon, initial_daemon)?;
    fs::write(&target_cli, initial_cli)?;

    let signing_key = SigningKey::from_bytes(&[0x6A_u8; 32]);
    let pubkey_b64 = STANDARD.encode(signing_key.verifying_key().to_bytes());
    let (archive_sha, sig_b64) = sign_artifact(&signing_key, version, &archive_bytes);
    let (addr, server) =
        spawn_single_archive_server(version, &archive_sha, &sig_b64, archive_bytes).await?;

    let (router, ota_dir) = setup_router(base_dir, target_daemon, &pubkey_b64, None);

    let (chk_st, chk_env) = call_json::<OtaCheckResponse>(
        &router,
        Method::POST,
        "/v1/system/update/check",
        Some(serde_json::to_value(OtaCheckRequest {
            channel: Some(OtaChannel::Stable),
            manifest_url: Some(format!("http://{addr}/manifest.json")),
        })?),
    )
    .await?;
    assert_eq!(chk_st, StatusCode::OK);
    let chk = chk_env.data.ok_or_else(|| test_err("missing check data"))?;
    assert!(chk.update_available);
    assert_eq!(chk.latest_version, version);

    let (stg_st, stg_env) = call_json::<OtaStageResponse>(
        &router,
        Method::POST,
        "/v1/system/update/stage",
        Some(serde_json::to_value(OtaStageRequest::default())?),
    )
    .await?;
    assert_eq!(stg_st, StatusCode::OK);
    let staged = stg_env.data.ok_or_else(|| test_err("missing stage data"))?;
    assert_eq!(staged.staged_version, version);
    assert_eq!(staged.sha256, archive_sha);
    assert!(staged.signature_verified);
    assert_eq!(staged.status.state, OtaState::Staged);
    assert!(
        ota_dir
            .join("staged")
            .join(version)
            .join("sahasrad")
            .is_file()
    );
    assert!(
        ota_dir
            .join("staged")
            .join(version)
            .join("sahasra")
            .is_file()
    );

    assert_dual_binary_apply_and_rollback(
        &router,
        &ota_dir,
        &DualBinarySpec {
            bin_dir: &bin_dir,
            version,
            daemon_name,
            cli_name,
            initial_daemon,
            initial_cli,
        },
    )
    .await?;

    server.abort();
    Ok(())
}

#[tokio::test]
async fn tar_gz_prefixed_archive_dual_binary_check_stage_apply_rollback_e2e() -> TestResult {
    let temp = tempfile::tempdir()?;
    let archive = build_tar_gz(&[
        TarSpec::Regular {
            path: "sahasra-v99.1.0/README.md",
            data: b"Sahasra v99.1.0 release notes",
        },
        TarSpec::Regular {
            path: "sahasra-v99.1.0/sahasrad",
            data: b"upgraded-daemon-v99.1.0-elf-payload",
        },
        TarSpec::Regular {
            path: "sahasra-v99.1.0/sahasra",
            data: b"upgraded-cli-v99.1.0-elf-payload",
        },
    ])?;

    verify_dual_binary_archive_lifecycle(temp.path(), "99.1.0", "sahasrad", "sahasra", archive)
        .await?;
    assert_eq!(
        fs::read(temp.path().join("bin").join("sahasrad"))?,
        b"initial-sahasrad-v1.3.0-binary-bytes"
    );
    assert_eq!(
        fs::read(temp.path().join("bin").join("sahasra"))?,
        b"initial-sahasra-cli-v1.3.0-binary-bytes"
    );
    Ok(())
}

#[tokio::test]
async fn zip_archive_root_and_prefixed_dual_binary_e2e() -> TestResult {
    let temp_root = tempfile::tempdir()?;
    let root_zip = build_zip(&[
        ZipSpec::File {
            path: "sahasrad",
            data: b"zip-root-daemon-v99.2.0",
            unix_mode: Some(0o100_755),
        },
        ZipSpec::File {
            path: "sahasra",
            data: b"zip-root-cli-v99.2.0",
            unix_mode: Some(0o100_755),
        },
        ZipSpec::File {
            path: "README.md",
            data: b"readme",
            unix_mode: None,
        },
    ])?;
    verify_dual_binary_archive_lifecycle(
        temp_root.path(),
        "99.2.0",
        "sahasrad",
        "sahasra",
        root_zip,
    )
    .await?;

    let temp_win = tempfile::tempdir()?;
    let prefixed_win_zip = build_zip(&[
        ZipSpec::File {
            path: "sahasra-v99.3.0-windows-x86_64/sahasrad.exe",
            data: b"MZ-upgraded-sahasrad-v99.3.0",
            unix_mode: None,
        },
        ZipSpec::File {
            path: "sahasra-v99.3.0-windows-x86_64/sahasra.exe",
            data: b"MZ-upgraded-sahasra-v99.3.0",
            unix_mode: None,
        },
    ])?;
    verify_dual_binary_archive_lifecycle(
        temp_win.path(),
        "99.3.0",
        "sahasrad.exe",
        "sahasra.exe",
        prefixed_win_zip,
    )
    .await?;
    Ok(())
}

#[tokio::test]
async fn restart_after_apply_cancels_shutdown_token_cleanly() -> TestResult {
    let temp = tempfile::tempdir()?;
    let bin_dir = temp.path().join("bin");
    fs::create_dir_all(&bin_dir)?;
    let target_daemon = bin_dir.join("sahasrad");
    fs::write(&target_daemon, b"original-daemon")?;

    let archive = build_tar_gz(&[TarSpec::Regular {
        path: "sahasrad",
        data: b"upgraded-daemon-v99.4.0",
    }])?;
    let signing_key = SigningKey::from_bytes(&[0x7B_u8; 32]);
    let pubkey_b64 = STANDARD.encode(signing_key.verifying_key().to_bytes());
    let (archive_sha, sig_b64) = sign_artifact(&signing_key, "99.4.0", &archive);

    let archive_path = temp.path().join("release.tar.gz");
    fs::write(&archive_path, &archive)?;

    let shutdown = CancellationToken::new();
    let (router, ota_dir) = setup_router(
        temp.path(),
        target_daemon.clone(),
        &pubkey_b64,
        Some(shutdown.clone()),
    );

    let (stg_st, _) = call_json::<OtaStageResponse>(
        &router,
        Method::POST,
        "/v1/system/update/stage",
        Some(serde_json::to_value(OtaStageRequest {
            version: Some("99.4.0".to_owned()),
            artifact_url: Some(format!("file://{}", archive_path.display())),
            sha256: Some(archive_sha),
            signature_b64: Some(sig_b64),
            manifest_url: None,
            public_key_b64: None,
        })?),
    )
    .await?;
    assert_eq!(stg_st, StatusCode::OK);

    // Dry-run MUST NOT schedule or trigger shutdown even when restart_after_apply = true.
    let (dry_st, dry_env) = call_json::<OtaApplyResponse>(
        &router,
        Method::POST,
        "/v1/system/update/apply",
        Some(serde_json::to_value(OtaApplyRequest {
            defer_while_busy: true,
            force: false,
            dry_run: true,
            restart_after_apply: true,
        })?),
    )
    .await?;
    assert_eq!(dry_st, StatusCode::OK);
    let dry_resp = dry_env
        .data
        .ok_or_else(|| test_err("missing dry_run data"))?;
    assert!(!dry_resp.applied);
    assert!(!dry_resp.restart_scheduled);
    assert!(!shutdown.is_cancelled());

    // Live apply with restart_after_apply = true swaps binary, writes checkpoint, and cancels token.
    let (app_st, app_env) = call_json::<OtaApplyResponse>(
        &router,
        Method::POST,
        "/v1/system/update/apply",
        Some(serde_json::to_value(OtaApplyRequest {
            defer_while_busy: true,
            force: false,
            dry_run: false,
            restart_after_apply: true,
        })?),
    )
    .await?;
    assert_eq!(app_st, StatusCode::OK);
    let app_resp = app_env.data.ok_or_else(|| test_err("missing apply data"))?;
    assert!(app_resp.applied);
    assert!(app_resp.restart_scheduled);
    assert!(ota_dir.join("hot_upgrade_checkpoint.json").is_file());
    assert_eq!(fs::read(&target_daemon)?, b"upgraded-daemon-v99.4.0");

    tokio::time::timeout(Duration::from_secs(2), shutdown.cancelled()).await?;
    assert!(shutdown.is_cancelled());
    Ok(())
}

async fn assert_stage_rejected(
    router: &Router,
    version: &str,
    url: String,
    sha256: String,
    sig_b64: String,
    expected_status: StatusCode,
) -> TestResult {
    let (status, env) = call_json::<OtaStageResponse>(
        router,
        Method::POST,
        "/v1/system/update/stage",
        Some(serde_json::to_value(OtaStageRequest {
            version: Some(version.to_owned()),
            artifact_url: Some(url),
            sha256: Some(sha256),
            signature_b64: Some(sig_b64),
            manifest_url: None,
            public_key_b64: None,
        })?),
    )
    .await?;
    assert_eq!(status, expected_status, "unexpected stage status: {env:?}");
    assert!(!env.ok);
    Ok(())
}

fn build_malicious_test_archives() -> TestResult<Vec<(&'static str, Vec<u8>)>> {
    let tar_traversal = build_tar_gz(&[
        TarSpec::RawHeaderPath {
            raw_name: b"../../evil",
            data: b"pwned",
        },
        TarSpec::Regular {
            path: "sahasrad",
            data: b"daemon",
        },
    ])?;
    let zip_traversal = build_zip(&[
        ZipSpec::File {
            path: "../../evil",
            data: b"pwned",
            unix_mode: None,
        },
        ZipSpec::File {
            path: "sahasrad",
            data: b"daemon",
            unix_mode: None,
        },
    ])?;
    let tar_symlink = build_tar_gz(&[
        TarSpec::Symlink {
            path: "evil-link",
            target: "/etc/passwd",
        },
        TarSpec::Regular {
            path: "sahasrad",
            data: b"daemon",
        },
    ])?;
    let zip_symlink = build_zip(&[
        ZipSpec::Symlink {
            path: "evil-link",
            target: "/etc/passwd",
        },
        ZipSpec::File {
            path: "sahasrad",
            data: b"daemon",
            unix_mode: None,
        },
    ])?;
    let zip_mode_symlink = build_zip(&[ZipSpec::File {
        path: "sahasrad",
        data: b"/etc/passwd",
        unix_mode: Some(0o120_777),
    }])?;
    let missing_daemon_tar = build_tar_gz(&[TarSpec::Regular {
        path: "sahasra",
        data: b"cli-only",
    }])?;
    let missing_daemon_zip = build_zip(&[ZipSpec::File {
        path: "README.md",
        data: b"no-daemon",
        unix_mode: None,
    }])?;

    Ok(vec![
        ("/tar-traversal", tar_traversal),
        ("/zip-traversal", zip_traversal),
        ("/tar-symlink", tar_symlink),
        ("/zip-symlink", zip_symlink),
        ("/zip-mode-symlink", zip_mode_symlink),
        ("/missing-daemon-tar", missing_daemon_tar),
        ("/missing-daemon-zip", missing_daemon_zip),
    ])
}

#[tokio::test]
async fn security_rejects_traversal_symlinks_missing_daemon_tampered_and_disk_tamper() -> TestResult
{
    let temp = tempfile::tempdir()?;
    let bin_dir = temp.path().join("bin");
    fs::create_dir_all(&bin_dir)?;
    let target_daemon = bin_dir.join("sahasrad");
    let target_cli = bin_dir.join("sahasra");
    fs::write(&target_daemon, b"live-daemon")?;
    fs::write(&target_cli, b"live-cli")?;

    let signing_key = SigningKey::from_bytes(&[0x8C_u8; 32]);
    let pubkey_b64 = STANDARD.encode(signing_key.verifying_key().to_bytes());
    let ver = "99.5.0";

    let bad_archives = build_malicious_test_archives()?;
    let valid_tar = build_tar_gz(&[
        TarSpec::Regular {
            path: "sahasrad",
            data: b"clean-daemon-99.5.0",
        },
        TarSpec::Regular {
            path: "sahasra",
            data: b"clean-cli-99.5.0",
        },
    ])?;
    let (valid_sha, valid_sig) = sign_artifact(&signing_key, ver, &valid_tar);
    let bad_sig = STANDARD.encode(signing_key.sign(b"forged-message").to_bytes());

    let mut endpoints = bad_archives.clone();
    endpoints.push(("/valid-tar", valid_tar));
    endpoints.push((
        "/tampered-tar",
        b"\x1f\x8btampered-archive-payload".to_vec(),
    ));

    let (addr, server) = spawn_ota_server(serde_json::json!({ "version": ver }), endpoints).await?;
    let (router, ota_dir) = setup_router(temp.path(), target_daemon.clone(), &pubkey_b64, None);

    for (route, bytes) in &bad_archives {
        let (sha, sig) = sign_artifact(&signing_key, ver, bytes);
        assert_stage_rejected(
            &router,
            ver,
            format!("http://{addr}{route}"),
            sha,
            sig,
            StatusCode::BAD_REQUEST,
        )
        .await?;
        assert!(!ota_dir.join("staged").join(ver).join("sahasrad").exists());
    }

    assert_stage_rejected(
        &router,
        ver,
        format!("http://{addr}/tampered-tar"),
        valid_sha.clone(),
        valid_sig.clone(),
        StatusCode::BAD_REQUEST,
    )
    .await?;

    assert_stage_rejected(
        &router,
        ver,
        format!("http://{addr}/valid-tar"),
        valid_sha.clone(),
        bad_sig,
        StatusCode::FORBIDDEN,
    )
    .await?;

    let (stg_st, _) = call_json::<OtaStageResponse>(
        &router,
        Method::POST,
        "/v1/system/update/stage",
        Some(serde_json::to_value(OtaStageRequest {
            version: Some(ver.to_owned()),
            artifact_url: Some(format!("http://{addr}/valid-tar")),
            sha256: Some(valid_sha),
            signature_b64: Some(valid_sig),
            manifest_url: None,
            public_key_b64: None,
        })?),
    )
    .await?;
    assert_eq!(stg_st, StatusCode::OK);

    fs::write(
        ota_dir.join("staged").join(ver).join("sahasra"),
        b"evil-cli",
    )?;
    let (app_st, app_env) = call_json::<OtaApplyResponse>(
        &router,
        Method::POST,
        "/v1/system/update/apply",
        Some(serde_json::to_value(OtaApplyRequest::default())?),
    )
    .await?;
    assert_eq!(app_st, StatusCode::FORBIDDEN);
    assert!(!app_env.ok);
    assert_eq!(fs::read(&target_daemon)?, b"live-daemon");
    assert_eq!(fs::read(&target_cli)?, b"live-cli");

    server.abort();
    Ok(())
}
