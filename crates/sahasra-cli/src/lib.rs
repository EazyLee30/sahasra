//! Library-testable core of the `sahasra` CLI, UDS HTTP client, Enclave CLI executor,
//! MCP stdio bridge, offline license verifier, and Ratatui terminal dashboard (`sahasra top`).

pub mod cli;
pub mod client;
mod downloads;
pub mod enclave_clone;
pub mod enclave_exec;
pub mod error;
mod hand_execution;
pub mod license;
pub mod mcp;
pub mod output;
mod tabs;
pub mod top;

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use base64::Engine as _;
use sahasra_core::browser_dialogs::{BrowserDialogAction, ResolveBrowserDialog};
use sahasra_core::network_detail::NetworkDetailQuery;
use sahasra_core::{
    ActKind, ActRequest, ConsoleQuery, CreateHandRequest, EngineMode, NavigateAction,
    NavigateRequest, NetworkQuery, PdfExportRequest, SahasraError, SahasraPaths, ScreenshotRequest,
    SnapshotMode, SnapshotRequest, SwarmRunRequest, SwarmRunStatus, SwarmTaskFile, SwarmTaskState,
    TakeoverRequest,
};
use tokio::process::Command as TokioCommand;

use crate::cli::{
    ApiArgs, AuditCommand, Cli, CliShellKind, Command, DagCommand, DagRunArgs, DesktopArgs,
    DesktopCommand, EnclaveCommand, EnvArgs, ExecArgs, FleetAddArgs, FleetCommand, FleetPlanArgs,
    HandCommand, HandConsoleArgs, HandCreateArgs, HandDialogCommand, HandNetworkArgs, HandPdfArgs,
    HandScreenshotArgs, LicenseCommand, McpArgs, McpSubcommand, RbacCommand, RbacMintArgs,
    ReloadArgs, ScheduleCommand, ScriptCommand, ScriptRecordCommand, ScriptRecordStartArgs,
    ScriptRecordStopArgs, ScriptRunArgs, ScriptSaveArgs, StartArgs, StopArgs, SwarmArgs,
    SyncCommand, UpdateCommand, UpdatePolicyArgs, WatchArgs,
};
use crate::client::{
    ApiRequestSpec, CompleteScheduleRequestDto, ConfigReloadRequest, CreateScheduleRequestDto,
    CreateSyncGroupRequest, DaemonClient, DagApproveRequest, DagRunRequest, DesktopAction,
    DesktopActionRequest, FleetPlanRequest, InvokeApiHandRequest, LicenseVerifyResponse,
    MigrateHandRequest, MintTokenRequest, OtaApplyRequest, OtaCheckRequest, OtaStageRequest,
    ProtocolActionDto, ProtocolProbeDto, RegisterFleetNodeRequest, ResumeRequest, ScriptKindDto,
    ScriptRunRequest, StartScriptRecordingRequest, StopScriptRecordingRequest,
    SyncBroadcastRequest, UpsertScriptRequest, WatchActionStepDto, WatchConditionDto,
    WatchTriggerDto, validate_hand_path_segment, validate_token_path_segment,
};
use crate::enclave_exec::ShellKind;
use crate::error::{
    CliError, EXIT_ENGINE_TIMEOUT, EXIT_OK, EXIT_RUNTIME_ERR, EXIT_USAGE_OR_CONFIG,
};
use crate::mcp::McpConfig;
use crate::output::OutputConfig;

/// Initializes structured `tracing` logs directed strictly to `stderr`.
///
/// Keeping diagnostics exclusively on `stderr` preserves clean machine-readable `--json` output
/// and prevents polluting the JSON-RPC 2.0 `stdout` framing of `sahasra mcp`.
pub fn init_tracing(verbose: u8, quiet: bool) {
    let default_level = if quiet && verbose == 0 {
        "error"
    } else {
        match verbose {
            0 => "warn",
            1 => "debug",
            _ => "trace",
        }
    };

    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new(default_level));

    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_target(false)
        .try_init();
}

/// Resolves the `sahasrad` Unix Domain Socket path from `--socket` / `SAHASRA_SOCKET` or defaults.
pub fn resolve_socket_path(explicit: Option<&Path>) -> Result<PathBuf, CliError> {
    if let Some(path) = explicit {
        return Ok(path.to_path_buf());
    }
    let paths = SahasraPaths::resolve_default()?;
    Ok(paths.socket_path)
}

/// Returns `true` if `--json` appears in raw CLI arguments before any `--` terminator.
pub fn has_json_flag<I, T>(args: I) -> bool
where
    I: IntoIterator<Item = T>,
    T: AsRef<OsStr>,
{
    for arg in args.into_iter().skip(1) {
        let s = arg.as_ref();
        if s == OsStr::new("--") {
            break;
        }
        if s == OsStr::new("--json") {
            return true;
        }
    }
    false
}

/// Formats a `clap` argument-parsing error into the canonical `sahasra --json` error envelope.
pub fn format_clap_json_error(err: &clap::Error) -> String {
    let message = err.to_string();
    let trimmed = message.trim();
    let cli_err = CliError::usage(
        "INVALID_CONFIG",
        if trimmed.is_empty() {
            "invalid CLI arguments".to_owned()
        } else {
            trimmed.to_owned()
        },
        None,
    );
    output::format_error(OutputConfig::new(true, false, true), &cli_err)
}

/// Executes a parsed [`Cli`] command, printing formatted output or errors, and returns the exit code.
pub async fn run(cli: Cli) -> i32 {
    let out_cfg = OutputConfig::new(cli.json, cli.quiet, cli.no_color);
    match execute(cli, out_cfg).await {
        Ok(outcome) => {
            if !outcome.stdout.is_empty() {
                println!("{}", outcome.stdout);
            }
            outcome.exit_code
        }
        Err(err) => {
            let formatted = output::format_error(out_cfg, &err);
            if out_cfg.json {
                println!("{formatted}");
            } else {
                eprintln!("{formatted}");
            }
            err.exit_code()
        }
    }
}

/// Captured command execution result returned by [`execute`] for clean library testing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutcome {
    pub stdout: String,
    pub exit_code: i32,
}

impl CommandOutcome {
    const fn ok(stdout: String) -> Self {
        Self {
            stdout,
            exit_code: EXIT_OK,
        }
    }

    const fn silent_ok() -> Self {
        Self {
            stdout: String::new(),
            exit_code: EXIT_OK,
        }
    }
}

fn build_daemon_client(socket_path: impl Into<PathBuf>, token: Option<&str>) -> DaemonClient {
    DaemonClient::new(socket_path).with_bearer_token(token.map(ToOwned::to_owned))
}

/// Dispatches a parsed [`Cli`] command and returns its [`CommandOutcome`] or [`CliError`].
pub async fn execute(cli: Cli, out_cfg: OutputConfig) -> Result<CommandOutcome, CliError> {
    let token = cli.token.as_deref();
    match cli.command {
        Command::Exec(exec_args) => {
            execute_exec(&exec_args, cli.socket.as_deref(), token, out_cfg).await
        }
        Command::Env(env_args) => {
            execute_env(&env_args, cli.socket.as_deref(), token, out_cfg).await
        }
        Command::Enclave(enclave_args) => {
            execute_enclave(enclave_args.command, cli.socket.as_deref(), token, out_cfg).await
        }
        Command::License(license_args) => {
            execute_license(license_args.command, cli.socket.as_deref(), token, out_cfg).await
        }
        Command::Mcp(mcp_args) => {
            execute_mcp(mcp_args, cli.socket.as_deref(), token, out_cfg).await
        }
        Command::Start(start_args) => {
            let socket_path = resolve_socket_path(cli.socket.as_deref())?;
            execute_start(&start_args, &socket_path, token, out_cfg).await
        }
        other => {
            let socket_path = resolve_socket_path(cli.socket.as_deref())?;
            let client = build_daemon_client(socket_path, token);
            execute_daemon_command(other, &client, out_cfg).await
        }
    }
}

const fn to_exec_shell(shell: CliShellKind) -> ShellKind {
    match shell {
        CliShellKind::Bash => ShellKind::Bash,
        CliShellKind::Zsh => ShellKind::Zsh,
        CliShellKind::Fish => ShellKind::Fish,
        CliShellKind::Powershell => ShellKind::Powershell,
    }
}

async fn resolve_enclave_proxy_addr(
    enclave: &str,
    explicit_proxy: Option<&str>,
    socket: Option<&Path>,
    token: Option<&str>,
) -> Option<String> {
    if let Some(raw) = explicit_proxy {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }

    let Ok(socket_path) = resolve_socket_path(socket) else {
        return None;
    };
    let client = build_daemon_client(socket_path, token);
    match client.enclave_proxy_status(enclave).await {
        Ok(status) if status.running => status
            .listen_addr
            .as_deref()
            .map(str::trim)
            .filter(|addr| !addr.is_empty())
            .map(ToOwned::to_owned),
        Ok(_) | Err(_) => None,
    }
}

async fn execute_exec(
    args: &ExecArgs,
    socket: Option<&Path>,
    token: Option<&str>,
    out_cfg: OutputConfig,
) -> Result<CommandOutcome, CliError> {
    let Some((program, rest_args)) = args.command.split_first() else {
        return Err(CliError::usage(
            "INVALID_CONFIG",
            "`sahasra exec` requires a command after `--`",
            Some("Example: `sahasra exec --enclave dev -- env`".to_owned()),
        ));
    };
    if program.trim().is_empty() {
        return Err(CliError::usage(
            "INVALID_CONFIG",
            "`sahasra exec` command must not be empty",
            None,
        ));
    }
    if args.timeout_secs == Some(0) {
        return Err(CliError::usage(
            "INVALID_CONFIG",
            "`--timeout-secs` must be at least 1",
            None,
        ));
    }

    let proxy_addr =
        resolve_enclave_proxy_addr(&args.enclave, args.proxy.as_deref(), socket, token).await;
    let result = enclave_exec::run_enclave_exec(
        &args.enclave,
        program,
        rest_args,
        proxy_addr.as_deref(),
        args.timeout_secs,
        args.dry_run,
    )
    .await?;

    let rendered = output::format_success(out_cfg, &result, output::format_exec_result);
    let exit_code = if result.timed_out {
        EXIT_ENGINE_TIMEOUT
    } else {
        result.exit_code
    };
    Ok(CommandOutcome {
        stdout: rendered,
        exit_code,
    })
}

async fn execute_env(
    args: &EnvArgs,
    socket: Option<&Path>,
    token: Option<&str>,
    out_cfg: OutputConfig,
) -> Result<CommandOutcome, CliError> {
    let proxy_addr =
        resolve_enclave_proxy_addr(&args.enclave, args.proxy.as_deref(), socket, token).await;
    let export = enclave_exec::build_env_export(
        &args.enclave,
        to_exec_shell(args.shell),
        proxy_addr.as_deref(),
    )?;
    let rendered = output::format_success(out_cfg, &export, output::format_env_export);
    Ok(CommandOutcome::ok(rendered))
}

async fn execute_enclave(
    cmd: EnclaveCommand,
    socket: Option<&Path>,
    token: Option<&str>,
    out_cfg: OutputConfig,
) -> Result<CommandOutcome, CliError> {
    match cmd {
        EnclaveCommand::Clone {
            source,
            destination,
            data_dir,
        } => {
            let report =
                enclave_clone::clone_enclave_profile(&source, &destination, data_dir.as_deref())?;
            Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &report,
                output::format_enclave_clone,
            )))
        }
        EnclaveCommand::List => {
            let socket_path = resolve_socket_path(socket)?;
            let client = build_daemon_client(socket_path, token);
            let enclaves = client.list_enclaves().await?;
            Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &enclaves,
                |list| output::format_enclaves(list),
            )))
        }
        EnclaveCommand::Isolation { name } => {
            let trimmed = name.trim();
            if trimmed.is_empty() {
                return Err(CliError::usage(
                    "INVALID_CONFIG",
                    "enclave `name` must not be empty",
                    None,
                ));
            }
            let socket_path = resolve_socket_path(socket)?;
            let client = build_daemon_client(socket_path, token);
            let report = client.get_enclave_isolation(trimmed).await?;
            Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &report,
                output::format_enclave_isolation,
            )))
        }
    }
}

async fn execute_license(
    cmd: LicenseCommand,
    socket: Option<&Path>,
    token: Option<&str>,
    out_cfg: OutputConfig,
) -> Result<CommandOutcome, CliError> {
    match cmd {
        LicenseCommand::IssueDev {
            edition,
            holder,
            seats,
            days,
            out,
        } => {
            let issued =
                license::issue_dev_license(edition.into(), &holder, seats, days, out.as_deref())?;
            let rendered =
                output::format_success(out_cfg, &issued, output::format_issued_dev_license);
            Ok(CommandOutcome::ok(rendered))
        }
        LicenseCommand::Activate { key } => {
            let raw_key = resolve_license_key_text(&key)?;
            let socket_path = resolve_socket_path(socket)?;
            let client = build_daemon_client(socket_path, token);
            let status = client.activate_license(&raw_key).await?;
            let rendered = output::format_success(out_cfg, &status, output::format_license_status);
            Ok(CommandOutcome::ok(rendered))
        }
        LicenseCommand::Verify { key } => {
            let raw_key = resolve_license_key_text(&key)?;
            let resp = if let Some(explicit_socket) = socket {
                let client = build_daemon_client(explicit_socket, token);
                client.verify_license(&raw_key).await?
            } else if let Ok(default_socket) = resolve_socket_path(None) {
                let client = build_daemon_client(default_socket, token);
                match client.verify_license(&raw_key).await {
                    Ok(verified) => verified,
                    Err(CliError::DaemonUnreachable { .. }) => offline_verify_license(&key)?,
                    Err(err) => return Err(err),
                }
            } else {
                offline_verify_license(&key)?
            };
            let rendered = output::format_success(out_cfg, &resp, output::format_license_verify);
            let exit_code = if resp.valid {
                EXIT_OK
            } else {
                EXIT_USAGE_OR_CONFIG
            };
            Ok(CommandOutcome {
                stdout: rendered,
                exit_code,
            })
        }
        LicenseCommand::Status => {
            let status = if let Some(explicit_socket) = socket {
                let client = build_daemon_client(explicit_socket, token);
                client.get_license_status().await?
            } else if let Ok(default_socket) = resolve_socket_path(None) {
                let client = build_daemon_client(default_socket, token);
                match client.get_license_status().await {
                    Ok(status) => status,
                    Err(CliError::DaemonUnreachable { .. }) => {
                        license::inspect_local_license_status()?
                    }
                    Err(err) => return Err(err),
                }
            } else {
                license::inspect_local_license_status()?
            };
            let rendered = output::format_success(out_cfg, &status, output::format_license_status);
            Ok(CommandOutcome::ok(rendered))
        }
    }
}

fn resolve_license_key_text(key_or_path: &str) -> Result<String, CliError> {
    let trimmed = key_or_path.trim();
    if trimmed.is_empty() {
        return Err(CliError::Core(SahasraError::InvalidLicense(
            "license key or file path must not be empty".to_owned(),
        )));
    }
    let path = Path::new(trimmed);
    if path.is_file() {
        let raw = std::fs::read_to_string(path).map_err(|err| {
            CliError::Core(SahasraError::InvalidLicense(format!(
                "failed to read license file `{}`: {err}",
                path.display()
            )))
        })?;
        let content = raw.trim();
        if content.is_empty() {
            return Err(CliError::Core(SahasraError::InvalidLicense(format!(
                "license file `{}` is empty",
                path.display()
            ))));
        }
        Ok(content.to_owned())
    } else {
        Ok(trimmed.to_owned())
    }
}

fn offline_verify_license(key_or_path: &str) -> Result<LicenseVerifyResponse, CliError> {
    match license::verify_key_or_path(key_or_path) {
        Ok(status) => Ok(LicenseVerifyResponse {
            valid: status.valid,
            edition: Some(status.edition),
            license_id: status.license_id,
            holder: status.holder,
            seats: Some(status.seats),
            expires_at: status.expires_at.map(|dt| dt.to_rfc3339()),
            enabled_features: status.enabled_features,
            error: None,
        }),
        Err(CliError::Core(SahasraError::InvalidLicense(msg))) => Ok(LicenseVerifyResponse {
            valid: false,
            edition: None,
            license_id: None,
            holder: None,
            seats: None,
            expires_at: None,
            enabled_features: Vec::new(),
            error: Some(msg),
        }),
        Err(err) => Err(err),
    }
}

async fn execute_mcp(
    args: McpArgs,
    socket: Option<&Path>,
    token: Option<&str>,
    out_cfg: OutputConfig,
) -> Result<CommandOutcome, CliError> {
    let normalized_enclave_allow = mcp::normalize_enclave_allow(&args.enclave_allow);
    if let Some(McpSubcommand::PrintConfig(cfg_args)) = args.subcommand {
        let config_json = mcp::build_client_config_json_with_profile(
            cfg_args.client,
            socket,
            &normalized_enclave_allow,
            args.read_only,
            args.profile,
        );
        let rendered = if out_cfg.json {
            output::format_success(out_cfg, &config_json, |_| String::new())
        } else {
            serde_json::to_string_pretty(&config_json).map_err(|err| {
                CliError::Runtime(format!("failed serializing MCP client config: {err}"))
            })?
        };
        return Ok(CommandOutcome::ok(rendered));
    }

    let socket_path = resolve_socket_path(socket)?;
    let client = build_daemon_client(socket_path, token);
    let mcp_cfg = McpConfig {
        enclave_allow: normalized_enclave_allow,
        read_only: args.read_only,
        client_name: args.client_name,
        profile: args.profile,
    };
    mcp::run_stdio(mcp_cfg, &client).await?;
    Ok(CommandOutcome::silent_ok())
}

async fn execute_daemon_command(
    command: Command,
    client: &DaemonClient,
    out_cfg: OutputConfig,
) -> Result<CommandOutcome, CliError> {
    match command {
        Command::Status => {
            let health = client.health().await?;
            Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &health,
                output::format_health,
            )))
        }
        Command::Stop(args) => execute_stop(&args, client, out_cfg).await,
        Command::Engines => {
            let matrix = client.get_engine_matrix().await?;
            Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &matrix,
                output::format_engine_matrix,
            )))
        }
        Command::Audit(args) => execute_audit_command(args.command, client, out_cfg).await,
        Command::Api(args) => execute_api_command(args, client, out_cfg).await,
        Command::Desktop(args) => execute_desktop_command(args, client, out_cfg).await,
        Command::Fleet(args) => execute_fleet_command(args.command, client, out_cfg).await,
        Command::Rbac(args) => execute_rbac_command(args.command, client, out_cfg).await,
        Command::Watch(args) => execute_watch_command(*args, client, out_cfg).await,
        Command::Schedule(args) => execute_schedule_command(args.command, client, out_cfg).await,
        Command::Update(args) => execute_update_command(args.command, client, out_cfg).await,
        Command::Reload(args) => execute_reload_command(args, client, out_cfg).await,
        Command::Script(args) => execute_script_command(args.command, client, out_cfg).await,
        Command::Hand(args) => execute_hand_command(args.command, client, out_cfg).await,
        Command::Console(args) => execute_hand_console(args, client, out_cfg).await,
        Command::Network(args) => execute_hand_network(args, client, out_cfg).await,
        Command::Screenshot(args) => execute_hand_screenshot(args, client, out_cfg).await,
        Command::Pdf(args) => execute_hand_pdf(args, client, out_cfg).await,
        Command::Swarm(args) => execute_swarm(&args, client, out_cfg).await,
        Command::Dag(args) => execute_dag_command(args.command, client, out_cfg).await,
        Command::Sync(args) => execute_sync_command(args.command, client, out_cfg).await,
        Command::Top(args) => execute_top(&args, client, out_cfg).await,
        Command::Open(_)
        | Command::Snapshot(_)
        | Command::Act(_)
        | Command::Takeover(_)
        | Command::Resume(_) => execute_hand_operation(command, client, out_cfg).await,
        Command::Start(_)
        | Command::Enclave(_)
        | Command::License(_)
        | Command::Mcp(_)
        | Command::Exec(_)
        | Command::Env(_) => Err(CliError::Runtime(
            "unexpected command dispatched to daemon handler".to_owned(),
        )),
    }
}

async fn execute_top(
    args: &crate::cli::TopArgs,
    client: &DaemonClient,
    out_cfg: OutputConfig,
) -> Result<CommandOutcome, CliError> {
    if out_cfg.json {
        let snapshot = top::fetch_snapshot(client, args.filter.as_deref()).await?;
        Ok(CommandOutcome::ok(output::format_success(
            out_cfg,
            &snapshot,
            |_| String::new(),
        )))
    } else {
        top::run_interactive(client, args).await?;
        Ok(CommandOutcome::silent_ok())
    }
}

fn resolve_upload_paths(files: Vec<String>) -> Result<Vec<String>, CliError> {
    let mut cwd: Option<PathBuf> = None;
    let mut resolved = Vec::with_capacity(files.len());
    for raw in files {
        if raw.trim().is_empty() {
            return Err(CliError::usage(
                "INVALID_CONFIG",
                "upload file path must not be empty",
                None,
            ));
        }
        let path = Path::new(&raw);
        if path.is_absolute() {
            resolved.push(raw);
        } else {
            let base = if let Some(dir) = cwd.as_ref() {
                dir
            } else {
                let dir = std::env::current_dir().map_err(|err| {
                    CliError::Runtime(format!(
                        "failed determining current working directory for upload path `{raw}`: {err}"
                    ))
                })?;
                cwd.insert(dir)
            };
            resolved.push(join_relative_upload_path(base, path));
        }
    }
    Ok(resolved)
}

fn join_relative_upload_path(base: &Path, rel: &Path) -> String {
    let mut joined = base.to_path_buf();
    for component in rel.components() {
        if component != std::path::Component::CurDir {
            joined.push(component.as_os_str());
        }
    }
    joined.to_string_lossy().into_owned()
}

async fn execute_hand_operation(
    command: Command,
    client: &DaemonClient,
    out_cfg: OutputConfig,
) -> Result<CommandOutcome, CliError> {
    match command {
        Command::Open(args) => {
            let req = ActRequest {
                actions: vec![ActKind::Navigate { url: args.url }],
            };
            let resp = client.act_hand(&args.hand, &req).await?;
            Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &resp,
                output::format_act_response,
            )))
        }
        Command::Snapshot(args) => {
            let selector = normalize_optional_nonempty(args.selector, "`--selector`")?;
            let req = SnapshotRequest {
                mode: if args.diff {
                    SnapshotMode::Diff
                } else {
                    SnapshotMode::Full
                },
                since_rev: args.since_rev,
                max_nodes: args.max_nodes,
                include_text: args.include_text,
                selector,
                include_iframes: args.include_iframes,
            };
            let snap = client.snapshot_hand(&args.hand, &req).await?;
            Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &snap,
                output::format_snapshot,
            )))
        }
        Command::Act(args) => {
            let mut action = ActKind::from(args.action);
            hand_execution::prepare_action(&mut action)?;
            let req = ActRequest {
                actions: vec![action],
            };
            let resp = client.act_hand(&args.hand, &req).await?;
            Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &resp,
                output::format_act_response,
            )))
        }
        Command::Takeover(args) => {
            let resp = client
                .takeover_hand(
                    &args.hand,
                    &TakeoverRequest {
                        reason: args.reason,
                    },
                )
                .await?;
            Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &resp,
                output::format_takeover_response,
            )))
        }
        Command::Resume(args) => {
            let req = ResumeRequest {
                note: args.note,
                snapshot: !args.no_snapshot,
            };
            let resp = client.resume_hand(&args.hand, &req).await?;
            Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &resp,
                output::format_resume_response,
            )))
        }
        _ => Err(CliError::Runtime(
            "unexpected command dispatched to hand operation handler".to_owned(),
        )),
    }
}

async fn execute_hand_history(
    hand: &str,
    action: NavigateAction,
    client: &DaemonClient,
    out_cfg: OutputConfig,
) -> Result<CommandOutcome, CliError> {
    let resp = client
        .navigate_hand(hand, &NavigateRequest { action, url: None })
        .await?;
    Ok(CommandOutcome::ok(output::format_success(
        out_cfg,
        &resp,
        |nav| {
            format!(
                "Hand {} at {}\n  title        : {}\n  snapshot_rev : {}",
                nav.hand_id, nav.url, nav.title, nav.snapshot_rev
            )
        },
    )))
}

async fn execute_hand_command(
    cmd: HandCommand,
    client: &DaemonClient,
    out_cfg: OutputConfig,
) -> Result<CommandOutcome, CliError> {
    match cmd {
        HandCommand::Execute(args) => hand_execution::execute(args, client, out_cfg).await,
        HandCommand::Operation { hand, operation_id } => {
            hand_execution::inspect(&hand, &operation_id, client, out_cfg).await
        }
        HandCommand::Back(args) => {
            execute_hand_history(&args.hand, NavigateAction::Back, client, out_cfg).await
        }
        HandCommand::Forward(args) => {
            execute_hand_history(&args.hand, NavigateAction::Forward, client, out_cfg).await
        }
        HandCommand::Reload(args) => {
            execute_hand_history(&args.hand, NavigateAction::Reload, client, out_cfg).await
        }
        HandCommand::Create(args) => {
            let req = build_create_hand_request(&args)?;
            let hand = client.create_hand(&req).await?;
            Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &hand,
                |h| output::format_hand_detail("created", h),
            )))
        }
        HandCommand::List(args) => {
            let hands = client
                .list_hands(args.state.as_deref(), args.enclave.as_deref())
                .await?;
            Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &hands,
                |list| output::format_hands_table(list),
            )))
        }
        HandCommand::Inspect { hand } => {
            let summary = client.get_hand(&hand).await?;
            Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &summary,
                |h| output::format_hand_detail("inspected", h),
            )))
        }
        HandCommand::Hibernate { hand, reason } => {
            let resp = client
                .hibernate_hand_with_reason(&hand, reason.as_deref())
                .await?;
            Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &resp,
                output::format_hibernate_response,
            )))
        }
        HandCommand::Migrate(args) => {
            if args.hand.trim().is_empty() {
                return Err(CliError::usage(
                    "INVALID_CONFIG",
                    "hand identifier must not be empty",
                    None,
                ));
            }
            let req = MigrateHandRequest {
                target_mode: args.to.into(),
                target_engine: args.engine,
                reason: args.reason,
            };
            let resp = client.migrate_hand(&args.hand, &req).await?;
            Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &resp,
                output::format_migrate_response,
            )))
        }
        HandCommand::Close { hand } => {
            let summary = client.delete_hand(&hand).await?;
            Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &summary,
                |h| output::format_hand_detail("closed", h),
            )))
        }
        HandCommand::Console(args) => execute_hand_console(args, client, out_cfg).await,
        HandCommand::Dialog { command } => execute_hand_dialog(command, client, out_cfg).await,
        HandCommand::Tabs { command } => tabs::execute(command, client, out_cfg).await,
        HandCommand::Network(args) => execute_hand_network(args, client, out_cfg).await,
        HandCommand::Downloads(args) => downloads::execute(args, client, out_cfg).await,
        HandCommand::Screenshot(args) => execute_hand_screenshot(args, client, out_cfg).await,
        HandCommand::Pdf(args) => execute_hand_pdf(args, client, out_cfg).await,
    }
}

async fn execute_hand_dialog(
    command: HandDialogCommand,
    client: &DaemonClient,
    out_cfg: OutputConfig,
) -> Result<CommandOutcome, CliError> {
    let (hand, dialog_id, action, text) = match command {
        HandDialogCommand::Status { hand } => {
            let status = client.browser_dialog(&hand).await?;
            return Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &status,
                |status| match &status.pending {
                    Some(dialog) => {
                        let default = dialog
                            .default_prompt
                            .as_ref()
                            .map_or_else(String::new, |text| {
                                format!("\nDefault prompt text {text:?}")
                            });
                        format!(
                            "{:?} {} at {:?}\n{:?}{default}",
                            dialog.kind, dialog.id, dialog.url, dialog.message
                        )
                    }
                    None => format!("No pending dialog for {}", status.hand_id),
                },
            )));
        }
        HandDialogCommand::Accept {
            hand,
            dialog_id,
            text,
        } => (hand, dialog_id, BrowserDialogAction::Accept, text),
        HandDialogCommand::Dismiss { hand, dialog_id } => {
            (hand, dialog_id, BrowserDialogAction::Dismiss, None)
        }
    };
    let resolved = client
        .resolve_browser_dialog(
            &hand,
            &ResolveBrowserDialog {
                dialog_id,
                action,
                text,
            },
        )
        .await?;
    Ok(CommandOutcome::ok(output::format_success(
        out_cfg,
        &resolved,
        |resolved| {
            let verb = match resolved.action {
                BrowserDialogAction::Accept => "Accepted",
                BrowserDialogAction::Dismiss => "Dismissed",
            };
            format!(
                "{verb} dialog {} for {}",
                resolved.dialog_id, resolved.hand_id
            )
        },
    )))
}

async fn execute_hand_console(
    args: HandConsoleArgs,
    client: &DaemonClient,
    out_cfg: OutputConfig,
) -> Result<CommandOutcome, CliError> {
    let valid_hand = validate_hand_path_segment(&args.hand)?.to_owned();
    if args.limit == Some(0) {
        return Err(CliError::usage(
            "INVALID_CONFIG",
            "`--limit` must be at least 1",
            None,
        ));
    }
    let level = normalize_optional_nonempty(args.level, "`--level`")?;
    let query = ConsoleQuery {
        level,
        limit: args.limit,
        clear: args.clear,
    };
    let resp = client.console_logs(&valid_hand, &query).await?;
    Ok(CommandOutcome::ok(output::format_success(
        out_cfg,
        &resp,
        output::format_console_logs,
    )))
}

async fn execute_hand_network(
    args: HandNetworkArgs,
    client: &DaemonClient,
    out_cfg: OutputConfig,
) -> Result<CommandOutcome, CliError> {
    let valid_hand = validate_hand_path_segment(&args.hand)?.to_owned();
    if let Some(request_id) = args.request_id {
        let query = NetworkDetailQuery {
            request_id,
            include_body: args.include_body,
        };
        let resp = client.network_detail(&valid_hand, &query).await?;
        return Ok(CommandOutcome::ok(output::format_success(
            out_cfg,
            &resp,
            output::format_network_detail,
        )));
    }
    validate_optional_http_status(args.status_min, "`--status-min`")?;
    if args.limit == Some(0) {
        return Err(CliError::usage(
            "INVALID_CONFIG",
            "`--limit` must be at least 1",
            None,
        ));
    }
    let url_contains = normalize_optional_nonempty(args.url_contains, "`--url-contains`")?;
    let query = NetworkQuery {
        status_min: args.status_min,
        url_contains,
        failed_only: args.failed_only,
        limit: args.limit,
        clear: args.clear,
    };
    let resp = client.network_logs(&valid_hand, &query).await?;
    Ok(CommandOutcome::ok(output::format_success(
        out_cfg,
        &resp,
        output::format_network_logs,
    )))
}

async fn execute_hand_screenshot(
    args: HandScreenshotArgs,
    client: &DaemonClient,
    out_cfg: OutputConfig,
) -> Result<CommandOutcome, CliError> {
    let valid_hand = validate_hand_path_segment(&args.hand)?.to_owned();
    if let Some(ref out_path) = args.out
        && (out_path.as_os_str().is_empty() || out_path.to_string_lossy().trim().is_empty())
    {
        return Err(CliError::usage(
            "INVALID_CONFIG",
            "`--out` path must not be empty",
            None,
        ));
    }
    let selector = normalize_optional_nonempty(args.selector, "`--selector`")?;
    let req = ScreenshotRequest {
        full_page: args.full_page,
        format: args.format.as_str().to_owned(),
        quality: args.quality,
        selector,
    };
    let resp = client.capture_screenshot(&valid_hand, &req).await?;

    if let Some(ref out_path) = args.out {
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(resp.data_b64.trim())
            .map_err(|err| {
                CliError::Runtime(format!(
                    "failed to decode screenshot base64 payload for `{}`: {err}",
                    out_path.display()
                ))
            })?;
        if let Some(parent) = out_path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(|err| {
                CliError::Runtime(format!(
                    "failed to create screenshot output directory `{}`: {err}",
                    parent.display()
                ))
            })?;
        }
        std::fs::write(out_path, &decoded).map_err(|err| {
            CliError::Runtime(format!(
                "failed writing screenshot image to `{}`: {err}",
                out_path.display()
            ))
        })?;
    }

    let out_ref = args.out.as_deref();
    Ok(CommandOutcome::ok(output::format_success(
        out_cfg,
        &resp,
        |r| output::format_screenshot_response(r, out_ref),
    )))
}

async fn execute_hand_pdf(
    args: HandPdfArgs,
    client: &DaemonClient,
    out_cfg: OutputConfig,
) -> Result<CommandOutcome, CliError> {
    let valid_hand = validate_hand_path_segment(&args.hand)?.to_owned();
    if let Some(ref out_path) = args.out
        && (out_path.as_os_str().is_empty() || out_path.to_string_lossy().trim().is_empty())
    {
        return Err(CliError::usage(
            "INVALID_CONFIG",
            "`--out` path must not be empty",
            None,
        ));
    }
    if let Some(scale) = args.scale
        && (!scale.is_finite() || !(0.1..=2.0).contains(&scale))
    {
        return Err(CliError::usage(
            "INVALID_CONFIG",
            "`--scale` must be a finite number between 0.1 and 2.0",
            None,
        ));
    }
    let page_ranges = normalize_optional_nonempty(args.page_ranges, "`--page-ranges`")?;
    let req = PdfExportRequest {
        landscape: args.landscape,
        print_background: !args.no_background,
        scale: args.scale,
        page_ranges,
        prefer_css_page_size: args.prefer_css_page_size,
    };
    let resp = client.capture_pdf(&valid_hand, &req).await?;

    if let Some(ref out_path) = args.out {
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(resp.data_b64.trim())
            .map_err(|err| {
                CliError::Runtime(format!(
                    "failed to decode PDF base64 payload for `{}`: {err}",
                    out_path.display()
                ))
            })?;
        if let Some(parent) = out_path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(|err| {
                CliError::Runtime(format!(
                    "failed to create PDF output directory `{}`: {err}",
                    parent.display()
                ))
            })?;
        }
        std::fs::write(out_path, &decoded).map_err(|err| {
            CliError::Runtime(format!(
                "failed writing PDF to `{}`: {err}",
                out_path.display()
            ))
        })?;
    }

    let out_ref = args.out.as_deref();
    Ok(CommandOutcome::ok(output::format_success(
        out_cfg,
        &resp,
        |r| output::format_pdf_response(r, out_ref),
    )))
}

async fn execute_dag_command(
    cmd: DagCommand,
    client: &DaemonClient,
    out_cfg: OutputConfig,
) -> Result<CommandOutcome, CliError> {
    match cmd {
        DagCommand::Run(run_args) => {
            let req = load_dag_run_request(&run_args)?;
            let summary = client.create_dag_run(&req).await?;
            Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &summary,
                output::format_dag_run,
            )))
        }
        DagCommand::Status { run_id } => {
            if run_id.trim().is_empty() {
                return Err(CliError::usage(
                    "INVALID_CONFIG",
                    "DAG `run_id` must not be empty",
                    None,
                ));
            }
            let summary = client.get_dag_run(&run_id).await?;
            Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &summary,
                output::format_dag_run,
            )))
        }
        DagCommand::List => {
            let runs = client.list_dag_runs().await?;
            Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &runs,
                |list| output::format_dag_runs_table(list),
            )))
        }
        DagCommand::Approve(app_args) => {
            if app_args.run_id.trim().is_empty() {
                return Err(CliError::usage(
                    "INVALID_CONFIG",
                    "DAG `run_id` must not be empty",
                    None,
                ));
            }
            if app_args.node.trim().is_empty() {
                return Err(CliError::usage(
                    "INVALID_CONFIG",
                    "DAG `--node` must not be empty",
                    None,
                ));
            }
            let req = DagApproveRequest {
                node_id: app_args.node,
                approved: !app_args.reject,
                note: app_args.note,
            };
            let summary = client.approve_dag_node(&app_args.run_id, &req).await?;
            Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &summary,
                output::format_dag_run,
            )))
        }
        DagCommand::Resume {
            run_id,
            concurrency,
        } => {
            let trimmed_id = run_id.trim();
            if trimmed_id.is_empty() {
                return Err(CliError::usage(
                    "INVALID_CONFIG",
                    "DAG `run_id` must not be empty",
                    None,
                ));
            }
            if concurrency == Some(0) {
                return Err(CliError::usage(
                    "INVALID_CONFIG",
                    "`--concurrency` must be at least 1",
                    None,
                ));
            }
            let summary = client.resume_dag_run(trimmed_id, concurrency).await?;
            Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &summary,
                output::format_dag_run,
            )))
        }
    }
}

async fn execute_audit_command(
    cmd: AuditCommand,
    client: &DaemonClient,
    out_cfg: OutputConfig,
) -> Result<CommandOutcome, CliError> {
    match cmd {
        AuditCommand::Export {
            format,
            enclave,
            limit,
            out,
        } => {
            if limit == Some(0) {
                return Err(CliError::usage(
                    "INVALID_CONFIG",
                    "`--limit` must be at least 1",
                    None,
                ));
            }
            let enclave_opt = normalize_optional_nonempty(enclave, "`--enclave`")?;
            if let Some(ref out_path) = out
                && out_path.as_os_str().is_empty()
            {
                return Err(CliError::usage(
                    "INVALID_CONFIG",
                    "`--out` path must not be empty",
                    None,
                ));
            }

            let resp = client
                .export_audit(format.as_str(), enclave_opt.as_deref(), limit)
                .await?;
            if let Some(out_path) = out {
                if let Some(parent) = out_path.parent()
                    && !parent.as_os_str().is_empty()
                {
                    std::fs::create_dir_all(parent).map_err(|err| {
                        CliError::Runtime(format!(
                            "failed to create audit export directory `{}`: {err}",
                            parent.display()
                        ))
                    })?;
                }
                std::fs::write(&out_path, &resp.content).map_err(|err| {
                    CliError::Runtime(format!(
                        "failed writing audit export to `{}`: {err}",
                        out_path.display()
                    ))
                })?;
            }
            Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &resp,
                output::format_audit_export,
            )))
        }
    }
}

async fn execute_api_command(
    args: ApiArgs,
    client: &DaemonClient,
    out_cfg: OutputConfig,
) -> Result<CommandOutcome, CliError> {
    let url = args.url.trim();
    if url.is_empty() {
        return Err(CliError::usage(
            "INVALID_CONFIG",
            "`sahasra api` URL must not be empty",
            None,
        ));
    }
    if args.timeout_ms == Some(0) {
        return Err(CliError::usage(
            "INVALID_CONFIG",
            "`--timeout-ms` must be at least 1",
            None,
        ));
    }
    if args.max_response_bytes == Some(0) {
        return Err(CliError::usage(
            "INVALID_CONFIG",
            "`--max-response-bytes` must be at least 1",
            None,
        ));
    }

    let enclave = normalize_optional_nonempty(args.enclave, "`--enclave`")?;
    let hand_id = normalize_optional_nonempty(args.hand_id, "`--hand-id`")?;
    let headers = parse_cli_headers(&args.headers)?;

    let body = match args.body {
        Some(raw) => Some(
            serde_json::from_str::<serde_json::Value>(&raw).map_err(|err| {
                CliError::usage(
                    "INVALID_CONFIG",
                    format!("invalid `--body` JSON: {err}"),
                    Some("Pass valid JSON to `--body` / `--json-body` / `--data`.".to_owned()),
                )
            })?,
        ),
        None => None,
    };

    let graphql_query = match args.graphql {
        Some(raw) => {
            if raw.trim().is_empty() {
                return Err(CliError::usage(
                    "INVALID_CONFIG",
                    "`--graphql` query must not be empty",
                    None,
                ));
            }
            Some(raw)
        }
        None => None,
    };

    let graphql_variables = match args.graphql_vars {
        Some(raw) => Some(
            serde_json::from_str::<serde_json::Value>(&raw).map_err(|err| {
                CliError::usage(
                    "INVALID_CONFIG",
                    format!("invalid `--graphql-vars` JSON: {err}"),
                    Some("Pass valid JSON to `--graphql-vars`.".to_owned()),
                )
            })?,
        ),
        None => None,
    };

    let req = InvokeApiHandRequest {
        enclave,
        hand_id,
        request: ApiRequestSpec {
            method: args.method.into(),
            url: url.to_owned(),
            headers,
            body,
            graphql_query,
            graphql_variables,
            timeout_ms: args.timeout_ms,
            max_response_bytes: args.max_response_bytes,
        },
    };
    let resp = client.invoke_api_hand(&req).await?;
    Ok(CommandOutcome::ok(output::format_success(
        out_cfg,
        &resp,
        output::format_api_response,
    )))
}

fn parse_cli_headers(raw_headers: &[String]) -> Result<BTreeMap<String, String>, CliError> {
    parse_cli_headers_for_flag(
        raw_headers,
        "`--header`",
        "Example: `-H 'Authorization: Bearer <token>'`",
    )
}

fn parse_cli_headers_for_flag(
    raw_headers: &[String],
    flag_label: &str,
    hint: &str,
) -> Result<BTreeMap<String, String>, CliError> {
    let mut headers = BTreeMap::new();
    for raw in raw_headers {
        let Some((key, value)) = raw.split_once(':') else {
            return Err(CliError::usage(
                "INVALID_CONFIG",
                format!("invalid {flag_label} `{raw}`; expected `KEY:VALUE`"),
                Some(hint.to_owned()),
            ));
        };
        let trimmed_key = key.trim();
        if trimmed_key.is_empty() {
            return Err(CliError::usage(
                "INVALID_CONFIG",
                format!("invalid {flag_label} `{raw}`; header name must not be empty"),
                None,
            ));
        }
        headers.insert(trimmed_key.to_owned(), value.trim().to_owned());
    }
    Ok(headers)
}

async fn execute_desktop_command(
    args: DesktopArgs,
    client: &DaemonClient,
    out_cfg: OutputConfig,
) -> Result<CommandOutcome, CliError> {
    let enclave = normalize_optional_nonempty(args.enclave, "`--enclave`")?;
    let hand_id = normalize_optional_nonempty(args.hand_id, "`--hand-id`")?;
    let action = build_desktop_action(args.command)?;
    let req = DesktopActionRequest {
        enclave,
        hand_id,
        approved: args.approved.then_some(true),
        use_mock: args.mock.then_some(true),
        action,
    };
    let resp = client.run_desktop_action(&req).await?;
    Ok(CommandOutcome::ok(output::format_success(
        out_cfg,
        &resp,
        output::format_desktop_action,
    )))
}

fn build_desktop_action(cmd: DesktopCommand) -> Result<DesktopAction, CliError> {
    match cmd {
        DesktopCommand::ListWindows => Ok(DesktopAction::ListWindows),
        DesktopCommand::Focus { app_name } => {
            let trimmed = app_name.trim();
            if trimmed.is_empty() {
                return Err(CliError::usage(
                    "INVALID_CONFIG",
                    "desktop focus `app_name` must not be empty",
                    None,
                ));
            }
            Ok(DesktopAction::FocusWindow {
                app_name: trimmed.to_owned(),
            })
        }
        DesktopCommand::Click { x, y, button } => {
            let trimmed = button.trim();
            if trimmed.is_empty() {
                return Err(CliError::usage(
                    "INVALID_CONFIG",
                    "`--button` must not be empty",
                    None,
                ));
            }
            Ok(DesktopAction::Click {
                x,
                y,
                button: trimmed.to_owned(),
            })
        }
        DesktopCommand::Type { text } => {
            if text.is_empty() {
                return Err(CliError::usage(
                    "INVALID_CONFIG",
                    "desktop type `text` must not be empty",
                    None,
                ));
            }
            Ok(DesktopAction::TypeText { text })
        }
        DesktopCommand::Key { key, modifiers } => {
            let trimmed = key.trim();
            if trimmed.is_empty() {
                return Err(CliError::usage(
                    "INVALID_CONFIG",
                    "desktop key `key` must not be empty",
                    None,
                ));
            }
            let cleaned_modifiers: Vec<String> = modifiers
                .into_iter()
                .map(|m| m.trim().to_owned())
                .filter(|m| !m.is_empty())
                .collect();
            Ok(DesktopAction::PressKey {
                key: trimmed.to_owned(),
                modifiers: cleaned_modifiers,
            })
        }
        DesktopCommand::ReadAccessibilityTree {
            app_name,
            max_depth,
        } => {
            let trimmed = app_name.trim();
            if trimmed.is_empty() {
                return Err(CliError::usage(
                    "INVALID_CONFIG",
                    "desktop accessibility tree `app_name` must not be empty",
                    None,
                ));
            }
            if max_depth == 0 {
                return Err(CliError::usage(
                    "INVALID_CONFIG",
                    "`--max-depth` must be at least 1",
                    None,
                ));
            }
            Ok(DesktopAction::ReadAccessibilityTree {
                app_name: trimmed.to_owned(),
                max_depth,
            })
        }
    }
}

async fn execute_fleet_command(
    cmd: FleetCommand,
    client: &DaemonClient,
    out_cfg: OutputConfig,
) -> Result<CommandOutcome, CliError> {
    match cmd {
        FleetCommand::List => {
            let snap = client.get_fleet_nodes().await?;
            Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &snap,
                output::format_fleet_snapshot,
            )))
        }
        FleetCommand::Add(add_args) => execute_fleet_add(add_args, client, out_cfg).await,
        FleetCommand::Remove { node_id } => {
            let trimmed = node_id.trim();
            if trimmed.is_empty() {
                return Err(CliError::usage(
                    "INVALID_CONFIG",
                    "fleet `node_id` must not be empty",
                    None,
                ));
            }
            let resp = client.remove_fleet_node(trimmed).await?;
            Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &resp,
                output::format_fleet_remove,
            )))
        }
        FleetCommand::Plan(plan_args) => execute_fleet_plan(plan_args, client, out_cfg).await,
    }
}

async fn execute_fleet_add(
    add_args: FleetAddArgs,
    client: &DaemonClient,
    out_cfg: OutputConfig,
) -> Result<CommandOutcome, CliError> {
    let node_id = add_args.node_id.trim();
    if node_id.is_empty() {
        return Err(CliError::usage(
            "INVALID_CONFIG",
            "`--node-id` must not be empty",
            None,
        ));
    }
    let region = add_args.region.trim();
    if region.is_empty() {
        return Err(CliError::usage(
            "INVALID_CONFIG",
            "`--region` must not be empty",
            None,
        ));
    }
    let endpoint_url = add_args.endpoint.trim();
    if endpoint_url.is_empty() {
        return Err(CliError::usage(
            "INVALID_CONFIG",
            "`--endpoint` must not be empty",
            None,
        ));
    }
    if add_args.total_ram_mb == 0 {
        return Err(CliError::usage(
            "INVALID_CONFIG",
            "`--total-ram-mb` must be at least 1",
            None,
        ));
    }
    if add_args.max_hands == 0 {
        return Err(CliError::usage(
            "INVALID_CONFIG",
            "`--max-hands` must be at least 1",
            None,
        ));
    }

    let labels = parse_cli_labels(&add_args.labels)?;
    let req = RegisterFleetNodeRequest {
        node_id: node_id.to_owned(),
        region: region.to_owned(),
        endpoint_url: endpoint_url.to_owned(),
        total_ram_mb: add_args.total_ram_mb,
        used_ram_mb: add_args.used_ram_mb,
        active_hands: add_args.active_hands,
        max_hands: add_args.max_hands,
        supported_engines: add_args.engines.into_iter().map(Into::into).collect(),
        health: add_args.health.map(Into::into),
        labels,
    };
    let node = client.register_fleet_node(&req).await?;
    Ok(CommandOutcome::ok(output::format_success(
        out_cfg,
        &node,
        |registered| output::format_cloud_node("registered", registered),
    )))
}

async fn execute_fleet_plan(
    plan_args: FleetPlanArgs,
    client: &DaemonClient,
    out_cfg: OutputConfig,
) -> Result<CommandOutcome, CliError> {
    if plan_args.estimated_ram_mb == 0 {
        return Err(CliError::usage(
            "INVALID_CONFIG",
            "`--estimated-ram-mb` must be at least 1",
            None,
        ));
    }
    let enclave = normalize_optional_nonempty(plan_args.enclave, "`--enclave`")?;
    let preferred_region =
        normalize_optional_nonempty(plan_args.preferred_region, "`--preferred-region`")?;
    let req = FleetPlanRequest {
        enclave,
        estimated_ram_mb: plan_args.estimated_ram_mb,
        mode: plan_args.mode.map(Into::into),
        preferred_region,
    };
    let decision = client.plan_fleet_placement(&req).await?;
    Ok(CommandOutcome::ok(output::format_success(
        out_cfg,
        &decision,
        output::format_fleet_placement,
    )))
}

fn parse_cli_labels(raw_labels: &[String]) -> Result<BTreeMap<String, String>, CliError> {
    let mut labels = BTreeMap::new();
    for raw in raw_labels {
        let Some((key, value)) = raw.split_once('=') else {
            return Err(CliError::usage(
                "INVALID_CONFIG",
                format!("invalid `--label` `{raw}`; expected `KEY=VALUE`"),
                Some("Example: `--label tier=gpu`".to_owned()),
            ));
        };
        let trimmed_key = key.trim();
        if trimmed_key.is_empty() {
            return Err(CliError::usage(
                "INVALID_CONFIG",
                format!("invalid `--label` `{raw}`; label key must not be empty"),
                None,
            ));
        }
        labels.insert(trimmed_key.to_owned(), value.trim().to_owned());
    }
    Ok(labels)
}

async fn execute_rbac_command(
    cmd: RbacCommand,
    client: &DaemonClient,
    out_cfg: OutputConfig,
) -> Result<CommandOutcome, CliError> {
    match cmd {
        RbacCommand::Status => {
            let status = client.get_rbac_status().await?;
            Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &status,
                output::format_rbac_status,
            )))
        }
        RbacCommand::Mint(mint_args) => execute_rbac_mint(mint_args, client, out_cfg).await,
        RbacCommand::Revoke { token_id } => {
            let valid_id = validate_token_path_segment(&token_id)?;
            let resp = client.revoke_rbac_token(valid_id).await?;
            Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &resp,
                output::format_revoked_token,
            )))
        }
    }
}

async fn execute_rbac_mint(
    mint_args: RbacMintArgs,
    client: &DaemonClient,
    out_cfg: OutputConfig,
) -> Result<CommandOutcome, CliError> {
    let principal = mint_args.principal.trim();
    if principal.is_empty() {
        return Err(CliError::usage(
            "INVALID_CONFIG",
            "`--principal` must not be empty",
            None,
        ));
    }
    if mint_args.ttl_secs == Some(0) {
        return Err(CliError::usage(
            "INVALID_CONFIG",
            "`--ttl-secs` must be at least 1",
            None,
        ));
    }
    let allowed_enclaves: Vec<String> = mint_args
        .enclaves
        .into_iter()
        .map(|item| item.trim().to_owned())
        .filter(|item| !item.is_empty())
        .collect();
    let req = MintTokenRequest {
        principal: principal.to_owned(),
        role: mint_args.role.into(),
        allowed_enclaves,
        ttl_secs: mint_args.ttl_secs,
    };
    let minted = client.mint_rbac_token(&req).await?;
    Ok(CommandOutcome::ok(output::format_success(
        out_cfg,
        &minted,
        output::format_minted_token,
    )))
}

async fn execute_watch_command(
    args: WatchArgs,
    client: &DaemonClient,
    out_cfg: OutputConfig,
) -> Result<CommandOutcome, CliError> {
    let req = build_watch_schedule_request(args)?;
    let created = client.create_schedule(&req).await?;
    Ok(CommandOutcome::ok(output::format_success(
        out_cfg,
        &created,
        output::format_schedule_task,
    )))
}

fn build_watch_schedule_request(args: WatchArgs) -> Result<CreateScheduleRequestDto, CliError> {
    let trigger = build_watch_trigger(&args)?;
    let (protocol_probe, protocol_action) = build_watch_protocol_specs(&args)?;
    let script_name = normalize_optional_nonempty(args.script, "`--script`")?;
    let script_pipeline = match args.pipeline_file {
        Some(path) => Some(load_pipeline_file_value(&path)?),
        None => None,
    };
    let script_vars = parse_cli_vars(&args.vars)?;
    let pre_payment_actions = args
        .clicks
        .into_iter()
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
        .map(|name_contains| WatchActionStepDto::ClickText {
            name_contains,
            role: None,
        })
        .collect();

    Ok(CreateScheduleRequestDto {
        name: args.name,
        enclave: Some(args.enclave),
        url: args.url,
        existing_hand_id: normalize_optional_nonempty(args.hand_id, "--hand-id")?,
        trigger,
        pre_payment_actions,
        handoff_mode: "wait_for_human_payment".to_owned(),
        notify_desktop: args.notify,
        captcha_guard_keywords: Vec::new(),
        execution_profile: Some(args.profile.into()),
        calibrate_server_clock: args.calibrate_clock.then_some(true),
        protocol_probe,
        protocol_action,
        script_name,
        script_pipeline,
        script_vars,
    })
}

fn build_watch_trigger(args: &WatchArgs) -> Result<WatchTriggerDto, CliError> {
    if let Some(run_at) = normalize_optional_nonempty(args.at.clone(), "--at")? {
        return Ok(WatchTriggerDto::At {
            run_at,
            prewarm_secs: args.prewarm_secs,
        });
    }

    let condition = if let Some(needle) =
        normalize_optional_nonempty(args.until_text.clone(), "--until-text")?
    {
        WatchConditionDto::TextContains {
            needle,
            case_sensitive: false,
        }
    } else if let Some(needle) =
        normalize_optional_nonempty(args.until_absent.clone(), "--until-absent")?
    {
        WatchConditionDto::TextAbsent {
            needle,
            case_sensitive: false,
        }
    } else if let Some(name_contains) =
        normalize_optional_nonempty(args.until_button.clone(), "--until-button")?
    {
        WatchConditionDto::ElementPresent {
            role: None,
            name_contains,
        }
    } else {
        WatchConditionDto::Always
    };

    Ok(WatchTriggerDto::Poll {
        interval_ms: args.interval_ms,
        max_attempts: args.max_attempts,
        watch_mode: args.engine.into(),
        condition,
    })
}

fn build_watch_protocol_specs(
    args: &WatchArgs,
) -> Result<(Option<ProtocolProbeDto>, Option<ProtocolActionDto>), CliError> {
    let protocol_headers = parse_cli_headers_for_flag(
        &args.protocol_headers,
        "`--protocol-header`",
        "Example: `--protocol-header 'Authorization: Bearer <token>'`",
    )?;
    let protocol_probe_url =
        normalize_optional_nonempty(args.protocol_probe_url.clone(), "--protocol-probe-url")?;
    let protocol_probe_json_path = normalize_optional_nonempty(
        args.protocol_probe_json_path.clone(),
        "--protocol-probe-json-path",
    )?;
    let protocol_probe_contains = normalize_optional_nonempty(
        args.protocol_probe_contains.clone(),
        "--protocol-probe-contains",
    )?;
    if protocol_probe_url.is_none()
        && (protocol_probe_json_path.is_some() || protocol_probe_contains.is_some())
    {
        return Err(CliError::usage(
            "INVALID_CONFIG",
            "`--protocol-probe-url` is required when specifying `--protocol-probe-json-path` or `--protocol-probe-contains`",
            None,
        ));
    }

    let protocol_url = normalize_optional_nonempty(args.protocol_url.clone(), "--protocol-url")?;
    let protocol_body = match &args.protocol_body {
        Some(raw) => {
            if raw.trim().is_empty() {
                return Err(CliError::usage(
                    "INVALID_CONFIG",
                    "`--protocol-body` must not be empty",
                    None,
                ));
            }
            Some(raw.clone())
        }
        None => None,
    };
    let checkout_json_path =
        normalize_optional_nonempty(args.checkout_json_path.clone(), "--checkout-json-path")?;
    let order_id_json_path =
        normalize_optional_nonempty(args.order_id_json_path.clone(), "--order-id-json-path")?;
    if protocol_url.is_none()
        && (protocol_body.is_some() || checkout_json_path.is_some() || order_id_json_path.is_some())
    {
        return Err(CliError::usage(
            "INVALID_CONFIG",
            "`--protocol-url` is required when specifying `--protocol-body`, `--checkout-json-path`, or `--order-id-json-path`",
            None,
        ));
    }

    let protocol_method = args.protocol_method.trim().to_ascii_uppercase();
    if protocol_method.is_empty() {
        return Err(CliError::usage(
            "INVALID_CONFIG",
            "`--protocol-method` must not be empty",
            None,
        ));
    }

    let protocol_probe = protocol_probe_url.map(|url| ProtocolProbeDto {
        url,
        method: None,
        headers: protocol_headers.clone(),
        match_json_path: protocol_probe_json_path,
        match_contains: protocol_probe_contains,
        absent_contains: None,
        respect_etag: None,
    });
    let protocol_action = protocol_url.map(|url| ProtocolActionDto {
        url,
        method: Some(protocol_method),
        headers: protocol_headers,
        body: protocol_body,
        extract_checkout_url_json_path: checkout_json_path,
        extract_order_id_json_path: order_id_json_path,
        expected_status_min: None,
        expected_status_max: None,
    });
    Ok((protocol_probe, protocol_action))
}

async fn execute_schedule_command(
    command: ScheduleCommand,
    client: &DaemonClient,
    out_cfg: OutputConfig,
) -> Result<CommandOutcome, CliError> {
    match command {
        ScheduleCommand::Run(args) => {
            let raw = std::fs::read_to_string(&args.manifest).map_err(|err| {
                CliError::usage(
                    "INVALID_CONFIG",
                    format!(
                        "failed to read schedule manifest `{}`: {err}",
                        args.manifest.display()
                    ),
                    None,
                )
            })?;
            let is_json = args
                .manifest
                .extension()
                .and_then(OsStr::to_str)
                .is_some_and(|ext| ext.eq_ignore_ascii_case("json"));
            let req: CreateScheduleRequestDto = if is_json {
                serde_json::from_str(&raw).map_err(|err| {
                    CliError::usage(
                        "INVALID_CONFIG",
                        format!("invalid JSON manifest: {err}"),
                        None,
                    )
                })?
            } else {
                toml::from_str(&raw).map_err(|err| {
                    CliError::usage(
                        "INVALID_CONFIG",
                        format!("invalid TOML manifest: {err}"),
                        None,
                    )
                })?
            };
            let created = client.create_schedule(&req).await?;
            Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &created,
                output::format_schedule_task,
            )))
        }
        ScheduleCommand::List => {
            let tasks = client.list_schedules().await?;
            Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &tasks,
                |items| output::format_schedule_list(items),
            )))
        }
        ScheduleCommand::Get(args) => {
            let task = client.get_schedule(&args.schedule_id).await?;
            Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &task,
                output::format_schedule_task,
            )))
        }
        ScheduleCommand::Trigger(args) => {
            let task = client.trigger_schedule(&args.schedule_id).await?;
            Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &task,
                output::format_schedule_task,
            )))
        }
        ScheduleCommand::Complete(args) => {
            let task = client
                .complete_schedule(
                    &args.schedule_id,
                    &CompleteScheduleRequestDto {
                        note: normalize_optional_nonempty(args.note, "--note")?,
                        resume_after_verification: args.resume_after_verification,
                    },
                )
                .await?;
            Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &task,
                output::format_schedule_task,
            )))
        }
        ScheduleCommand::Cancel(args) => {
            let resp = client.cancel_schedule(&args.schedule_id).await?;
            Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &resp,
                output::format_schedule_cancel,
            )))
        }
    }
}

async fn execute_update_command(
    command: UpdateCommand,
    client: &DaemonClient,
    out_cfg: OutputConfig,
) -> Result<CommandOutcome, CliError> {
    match command {
        UpdateCommand::Status => {
            let status = client.ota_status().await?;
            Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &status,
                output::format_ota_status,
            )))
        }
        UpdateCommand::Check(args) => {
            let req = OtaCheckRequest {
                channel: args.channel.map(Into::into),
                manifest_url: normalize_optional_nonempty(args.manifest_url, "--manifest-url")?,
            };
            let resp = client.ota_check(&req).await?;
            Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &resp,
                output::format_ota_check,
            )))
        }
        UpdateCommand::Stage(args) => {
            let req = OtaStageRequest {
                version: normalize_optional_nonempty(args.version, "--version")?,
                artifact_url: normalize_optional_nonempty(args.artifact_url, "--artifact-url")?,
                sha256: normalize_optional_nonempty(args.sha256, "--sha256")?,
                signature_b64: normalize_optional_nonempty(args.signature, "--signature")?,
                manifest_url: normalize_optional_nonempty(args.manifest_url, "--manifest-url")?,
                public_key_b64: normalize_optional_nonempty(args.public_key, "--public-key")?,
            };
            let resp = client.ota_stage(&req).await?;
            Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &resp,
                output::format_ota_stage,
            )))
        }
        UpdateCommand::Apply(args) => {
            let req = OtaApplyRequest {
                defer_while_busy: args.defer_while_busy,
                force: args.force.then_some(true),
                dry_run: args.dry_run.then_some(true),
            };
            let resp = client.ota_apply(&req).await?;
            Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &resp,
                output::format_ota_apply,
            )))
        }
        UpdateCommand::Rollback => {
            let resp = client.ota_rollback().await?;
            Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &resp,
                output::format_ota_rollback,
            )))
        }
        UpdateCommand::Policy(args) => execute_update_policy(args, client, out_cfg).await,
    }
}

async fn execute_update_policy(
    args: UpdatePolicyArgs,
    client: &DaemonClient,
    out_cfg: OutputConfig,
) -> Result<CommandOutcome, CliError> {
    if args.interval_secs == Some(0) {
        return Err(CliError::usage(
            "INVALID_CONFIG",
            "`--interval-secs` must be at least 1",
            None,
        ));
    }

    if !args.has_overrides() {
        let policy = client.ota_get_policy().await?;
        return Ok(CommandOutcome::ok(output::format_success(
            out_cfg,
            &policy,
            output::format_ota_policy,
        )));
    }

    let mut policy = client.ota_get_policy().await?;
    if args.enable {
        policy.enabled = true;
    } else if args.disable {
        policy.enabled = false;
    }
    if let Some(interval) = args.interval_secs {
        policy.check_interval_secs = interval;
    }
    if let Some(auto_stage) = args.auto_stage {
        policy.auto_stage = auto_stage;
    }
    if let Some(auto_apply) = args.auto_apply_when_idle {
        policy.auto_apply_when_idle = auto_apply;
    }
    if let Some(channel) = args.channel {
        policy.channel = channel.into();
    }
    if let Some(manifest_url) = args.manifest_url {
        let trimmed = manifest_url.trim();
        policy.manifest_url = (!trimmed.is_empty()).then(|| trimmed.to_owned());
    }
    if let Some(require_sig) = args.require_signature {
        policy.require_ed25519_signature = require_sig;
    }

    let updated = client.ota_set_policy(&policy).await?;
    Ok(CommandOutcome::ok(output::format_success(
        out_cfg,
        &updated,
        output::format_ota_policy,
    )))
}

async fn execute_script_command(
    command: ScriptCommand,
    client: &DaemonClient,
    out_cfg: OutputConfig,
) -> Result<CommandOutcome, CliError> {
    match command {
        ScriptCommand::List => {
            let scripts = client.list_scripts().await?;
            Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &scripts,
                |items| output::format_scripts_table(items),
            )))
        }
        ScriptCommand::Get { name } => {
            let trimmed = name.trim();
            if trimmed.is_empty() {
                return Err(CliError::usage(
                    "INVALID_CONFIG",
                    "script `name` must not be empty",
                    None,
                ));
            }
            let record = client.get_script(trimmed).await?;
            Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &record,
                output::format_script_record,
            )))
        }
        ScriptCommand::Save(args) => execute_script_save(args, client, out_cfg).await,
        ScriptCommand::Delete { name } => {
            let trimmed = name.trim();
            if trimmed.is_empty() {
                return Err(CliError::usage(
                    "INVALID_CONFIG",
                    "script `name` must not be empty",
                    None,
                ));
            }
            let resp = client.delete_script(trimmed).await?;
            Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &resp,
                output::format_script_delete,
            )))
        }
        ScriptCommand::Run(args) => execute_script_run(args, client, out_cfg).await,
        ScriptCommand::Record(args) => {
            execute_script_record_command(args.command, client, out_cfg).await
        }
    }
}

async fn execute_script_record_command(
    cmd: ScriptRecordCommand,
    client: &DaemonClient,
    out_cfg: OutputConfig,
) -> Result<CommandOutcome, CliError> {
    match cmd {
        ScriptRecordCommand::Start(args) => {
            execute_script_record_start(args, client, out_cfg).await
        }
        ScriptRecordCommand::Status { hand_id } => {
            let valid_hand = validate_hand_path_segment(&hand_id)?;
            let status = client.get_script_recording_status(valid_hand).await?;
            Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &status,
                output::format_script_recording_status,
            )))
        }
        ScriptRecordCommand::Stop(args) => execute_script_record_stop(args, client, out_cfg).await,
    }
}

async fn execute_script_record_start(
    args: ScriptRecordStartArgs,
    client: &DaemonClient,
    out_cfg: OutputConfig,
) -> Result<CommandOutcome, CliError> {
    let valid_hand = validate_hand_path_segment(&args.hand_id)?.to_owned();
    if args.max_entries == Some(0) {
        return Err(CliError::usage(
            "INVALID_CONFIG",
            "`--max-entries` must be at least 1",
            None,
        ));
    }

    let include_hosts: Vec<String> = args
        .hosts
        .into_iter()
        .map(|host| host.trim().to_owned())
        .filter(|host| !host.is_empty())
        .collect();

    let req = StartScriptRecordingRequest {
        include_hosts,
        ignore_static_assets: !args.include_static,
        max_entries: args.max_entries,
    };
    let status = client.start_script_recording(&valid_hand, &req).await?;
    Ok(CommandOutcome::ok(output::format_success(
        out_cfg,
        &status,
        output::format_script_recording_status,
    )))
}

async fn execute_script_record_stop(
    args: ScriptRecordStopArgs,
    client: &DaemonClient,
    out_cfg: OutputConfig,
) -> Result<CommandOutcome, CliError> {
    let valid_hand = validate_hand_path_segment(&args.hand_id)?.to_owned();
    let script_name = normalize_optional_nonempty(args.name, "`--name`")?;
    let description = normalize_optional_nonempty(args.description, "`--description`")?;
    let vault_session_key =
        normalize_optional_nonempty(args.vault_session_key, "`--vault-session-key`")?;

    validate_optional_http_status(args.min_status, "`--min-status`")?;
    validate_optional_http_status(args.max_status, "`--max-status`")?;
    if let (Some(min), Some(max)) = (args.min_status, args.max_status)
        && min > max
    {
        return Err(CliError::usage(
            "INVALID_CONFIG",
            "`--min-status` must not exceed `--max-status`",
            None,
        ));
    }
    if let Some(ref out_path) = args.out
        && (out_path.as_os_str().is_empty() || out_path.to_string_lossy().trim().is_empty())
    {
        return Err(CliError::usage(
            "INVALID_CONFIG",
            "`--out` path must not be empty",
            None,
        ));
    }

    let req = StopScriptRecordingRequest {
        script_name,
        description,
        save_script: args.save_script,
        save_cookies_to_vault: !args.no_save_cookies,
        vault_session_key,
        min_status: args.min_status,
        max_status: args.max_status,
    };
    let resp = client.stop_script_recording(&valid_hand, &req).await?;

    if let Some(ref out_path) = args.out {
        if let Some(parent) = out_path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(|err| {
                CliError::Runtime(format!(
                    "failed to create pipeline output directory `{}`: {err}",
                    parent.display()
                ))
            })?;
        }
        std::fs::write(out_path, &resp.pipeline_toml).map_err(|err| {
            CliError::Runtime(format!(
                "failed writing recorded pipeline TOML to `{}`: {err}",
                out_path.display()
            ))
        })?;
    }

    let out_ref = args.out.as_deref();
    Ok(CommandOutcome::ok(output::format_success(
        out_cfg,
        &resp,
        |r| output::format_script_recording_stop(r, out_ref),
    )))
}

fn validate_optional_http_status(code: Option<u16>, flag_label: &str) -> Result<(), CliError> {
    if let Some(val) = code
        && !(100..=599).contains(&val)
    {
        return Err(CliError::usage(
            "INVALID_CONFIG",
            format!("{flag_label} must be an HTTP status code between 100 and 599"),
            None,
        ));
    }
    Ok(())
}

async fn execute_script_save(
    args: ScriptSaveArgs,
    client: &DaemonClient,
    out_cfg: OutputConfig,
) -> Result<CommandOutcome, CliError> {
    let name = args.name.trim();
    if name.is_empty() {
        return Err(CliError::usage(
            "INVALID_CONFIG",
            "script `name` must not be empty",
            None,
        ));
    }

    let (content, pipeline) = match (args.file, args.pipeline_file) {
        (Some(file_path), None) => (Some(read_script_file_content(&file_path)?), None),
        (None, Some(pipeline_path)) => (None, Some(load_pipeline_file_value(&pipeline_path)?)),
        (None, None) => {
            return Err(CliError::usage(
                "INVALID_CONFIG",
                "`sahasra script save` requires either `--file <PATH>` or `--pipeline-file <TOML_OR_JSON>`",
                Some("Pass `--pipeline-file pipeline.toml` or `--file script.py`.".to_owned()),
            ));
        }
        (Some(_), Some(_)) => {
            return Err(CliError::usage(
                "INVALID_CONFIG",
                "`--file` and `--pipeline-file` cannot be combined",
                None,
            ));
        }
    };

    let description = normalize_optional_nonempty(args.description, "`--description`")?;
    let tags: Vec<String> = args
        .tags
        .into_iter()
        .map(|tag| tag.trim().to_owned())
        .filter(|tag| !tag.is_empty())
        .collect();

    let req = UpsertScriptRequest {
        name: name.to_owned(),
        kind: args.kind.into(),
        description,
        content,
        pipeline,
        tags,
    };
    let saved = client.save_script(&req).await?;
    Ok(CommandOutcome::ok(output::format_success(
        out_cfg,
        &saved,
        output::format_script_record,
    )))
}

async fn execute_script_run(
    args: ScriptRunArgs,
    client: &DaemonClient,
    out_cfg: OutputConfig,
) -> Result<CommandOutcome, CliError> {
    if args.file.is_some() && args.pipeline_file.is_some() {
        return Err(CliError::usage(
            "INVALID_CONFIG",
            "`--file` and `--pipeline-file` cannot be combined on `sahasra script run`",
            None,
        ));
    }
    if args.timeout_ms == Some(0) {
        return Err(CliError::usage(
            "INVALID_CONFIG",
            "`--timeout-ms` must be at least 1",
            None,
        ));
    }

    let script_name = normalize_optional_nonempty(args.name, "script `name`")?;
    let enclave = normalize_optional_nonempty(args.enclave, "`--enclave`")?;
    let source_hand_id = normalize_optional_nonempty(args.source_hand, "`--source-hand`")?;
    let vars = parse_cli_vars(&args.vars)?;

    let (kind, content, pipeline) = if let Some(pipeline_path) = args.pipeline_file {
        let parsed = load_pipeline_file_value(&pipeline_path)?;
        let effective_kind = args
            .kind
            .map(Into::into)
            .or(Some(ScriptKindDto::ProtocolPipeline));
        (effective_kind, None, Some(parsed))
    } else if let Some(file_path) = args.file {
        let raw = read_script_file_content(&file_path)?;
        let effective_kind = args
            .kind
            .map(Into::into)
            .or_else(|| infer_script_kind_from_path(&file_path));
        (effective_kind, Some(raw), None)
    } else if script_name.is_some() {
        (args.kind.map(Into::into), None, None)
    } else {
        return Err(CliError::usage(
            "INVALID_CONFIG",
            "`sahasra script run` requires a script `<NAME>`, `--file <PATH>`, or `--pipeline-file <TOML_OR_JSON>`",
            Some("Example: `sahasra script run my-drop --enclave shop --var sku=5090`.".to_owned()),
        ));
    };

    let req = ScriptRunRequest {
        script_name,
        kind,
        content,
        pipeline,
        enclave,
        source_hand_id,
        vars,
        timeout_ms: args.timeout_ms,
        materialize_browser_on_handoff: Some(!args.no_handoff),
        notify_desktop: Some(!args.no_notify),
    };
    let result = client.run_script(&req).await?;
    let rendered = output::format_success(out_cfg, &result, output::format_script_run);
    let exit_code = if result.ok { EXIT_OK } else { EXIT_RUNTIME_ERR };
    Ok(CommandOutcome {
        stdout: rendered,
        exit_code,
    })
}

fn read_script_file_content(path: &Path) -> Result<String, CliError> {
    if path.as_os_str().is_empty() {
        return Err(CliError::usage(
            "INVALID_CONFIG",
            "`--file` path must not be empty",
            None,
        ));
    }
    std::fs::read_to_string(path).map_err(|err| {
        CliError::usage(
            "INVALID_CONFIG",
            format!("failed to read script file `{}`: {err}", path.display()),
            Some("Verify the file path passed to `--file`.".to_owned()),
        )
    })
}

fn infer_script_kind_from_path(path: &Path) -> Option<ScriptKindDto> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "py" => Some(ScriptKindDto::Python),
        "ts" | "tsx" => Some(ScriptKindDto::Bun),
        "js" | "mjs" | "cjs" => Some(ScriptKindDto::Node),
        "sh" | "bash" | "zsh" => Some(ScriptKindDto::Shell),
        "toml" | "json" => Some(ScriptKindDto::ProtocolPipeline),
        _ => None,
    }
}

fn load_pipeline_file_value(path: &Path) -> Result<serde_json::Value, CliError> {
    if path.as_os_str().is_empty() {
        return Err(CliError::usage(
            "INVALID_CONFIG",
            "`--pipeline-file` path must not be empty",
            None,
        ));
    }
    let raw = std::fs::read_to_string(path).map_err(|err| {
        CliError::usage(
            "INVALID_CONFIG",
            format!("failed to read pipeline file `{}`: {err}", path.display()),
            Some("Verify the `.toml` or `.json` path passed to `--pipeline-file`.".to_owned()),
        )
    })?;
    let is_json_ext = path
        .extension()
        .and_then(OsStr::to_str)
        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"));

    let val = if is_json_ext {
        serde_json::from_str::<serde_json::Value>(&raw).map_err(|err| {
            CliError::usage(
                "INVALID_CONFIG",
                format!(
                    "failed to parse JSON pipeline file `{}`: {err}",
                    path.display()
                ),
                Some("Provide a valid JSON protocol pipeline specification.".to_owned()),
            )
        })?
    } else {
        match toml::from_str::<toml::Value>(&raw) {
            Ok(toml_val) => serde_json::to_value(toml_val).map_err(|err| {
                CliError::usage(
                    "INVALID_CONFIG",
                    format!(
                        "failed to convert TOML pipeline file `{}` to JSON: {err}",
                        path.display()
                    ),
                    None,
                )
            })?,
            Err(toml_err) => serde_json::from_str::<serde_json::Value>(&raw).map_err(|_| {
                CliError::usage(
                    "INVALID_CONFIG",
                    format!(
                        "failed to parse TOML pipeline file `{}`: {toml_err}",
                        path.display()
                    ),
                    Some("Provide a valid `.toml` or `.json` protocol pipeline file.".to_owned()),
                )
            })?,
        }
    };

    if !val.is_object() {
        return Err(CliError::usage(
            "INVALID_CONFIG",
            format!(
                "pipeline file `{}` must contain a TOML table or JSON object",
                path.display()
            ),
            None,
        ));
    }
    Ok(val)
}

fn parse_cli_vars(raw_vars: &[String]) -> Result<BTreeMap<String, String>, CliError> {
    let mut vars = BTreeMap::new();
    for raw in raw_vars {
        let Some((key, value)) = raw.split_once('=') else {
            return Err(CliError::usage(
                "INVALID_CONFIG",
                format!("invalid `--var` `{raw}`; expected `KEY=VALUE`"),
                Some("Example: `--var sku=gpu-5090`".to_owned()),
            ));
        };
        let trimmed_key = key.trim();
        if trimmed_key.is_empty() {
            return Err(CliError::usage(
                "INVALID_CONFIG",
                format!("invalid `--var` `{raw}`; variable key must not be empty"),
                None,
            ));
        }
        vars.insert(trimmed_key.to_owned(), value.to_owned());
    }
    Ok(vars)
}

async fn execute_reload_command(
    args: ReloadArgs,
    client: &DaemonClient,
    out_cfg: OutputConfig,
) -> Result<CommandOutcome, CliError> {
    let config_path = normalize_optional_path(args.config, "`--config`")?;
    let enclaves_dir = normalize_optional_path(args.enclaves_dir, "`--enclaves-dir`")?;
    let req = ConfigReloadRequest {
        config_path,
        enclaves_dir,
    };
    let resp = client.system_reload(&req).await?;
    Ok(CommandOutcome::ok(output::format_success(
        out_cfg,
        &resp,
        output::format_config_reload,
    )))
}

fn normalize_optional_path(
    raw: Option<PathBuf>,
    flag_label: &str,
) -> Result<Option<String>, CliError> {
    match raw {
        Some(path) => {
            if path.as_os_str().is_empty() {
                return Err(CliError::usage(
                    "INVALID_CONFIG",
                    format!("{flag_label} path must not be empty"),
                    None,
                ));
            }
            let rendered = path.to_string_lossy();
            let trimmed = rendered.trim();
            if trimmed.is_empty() {
                return Err(CliError::usage(
                    "INVALID_CONFIG",
                    format!("{flag_label} path must not be empty"),
                    None,
                ));
            }
            Ok(Some(trimmed.to_owned()))
        }
        None => Ok(None),
    }
}

fn normalize_optional_nonempty(
    raw: Option<String>,
    flag_label: &str,
) -> Result<Option<String>, CliError> {
    match raw {
        Some(value) => {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                return Err(CliError::usage(
                    "INVALID_CONFIG",
                    format!("{flag_label} must not be empty"),
                    None,
                ));
            }
            Ok(Some(trimmed.to_owned()))
        }
        None => Ok(None),
    }
}

fn load_dag_run_request(args: &DagRunArgs) -> Result<DagRunRequest, CliError> {
    if args.max_parallel == Some(0) {
        return Err(CliError::usage(
            "INVALID_CONFIG",
            "`--max-parallel` must be at least 1",
            None,
        ));
    }
    if let Some(enclave) = &args.enclave
        && enclave.trim().is_empty()
    {
        return Err(CliError::usage(
            "INVALID_CONFIG",
            "`--enclave` must not be empty",
            None,
        ));
    }

    let raw = std::fs::read_to_string(&args.manifest).map_err(|err| {
        CliError::usage(
            "INVALID_CONFIG",
            format!(
                "failed to read DAG manifest `{}`: {err}",
                args.manifest.display()
            ),
            Some("Check the manifest path passed to `sahasra dag run <FILE>`.".to_owned()),
        )
    })?;

    let val = parse_dag_manifest_value(&args.manifest, &raw)?;
    let workflow = val.get("workflow");

    let name = manifest_str_field(&val, workflow, "name")
        .or_else(|| {
            args.manifest
                .file_stem()
                .and_then(OsStr::to_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or("workflow")
        .to_owned();

    let enclave = args
        .enclave
        .clone()
        .or_else(|| manifest_str_field(&val, workflow, "enclave").map(ToOwned::to_owned));

    let max_parallel = match args.max_parallel {
        Some(override_mp) => Some(override_mp),
        None => parse_manifest_max_parallel(&val, workflow)?,
    };

    let nodes = val
        .get("nodes")
        .and_then(serde_json::Value::as_array)
        .filter(|arr| !arr.is_empty())
        .cloned()
        .ok_or_else(|| {
            CliError::usage(
                "INVALID_CONFIG",
                "DAG manifest requires a non-empty `nodes` array",
                Some(
                    "Define at least one node in `[[nodes]]` (TOML) or `\"nodes\": [...]` (JSON)."
                        .to_owned(),
                ),
            )
        })?;

    Ok(DagRunRequest {
        name,
        enclave,
        max_parallel,
        nodes,
    })
}

fn parse_manifest_max_parallel(
    val: &serde_json::Value,
    workflow: Option<&serde_json::Value>,
) -> Result<Option<usize>, CliError> {
    let Some(raw_mp) = val
        .get("max_parallel")
        .or_else(|| workflow.and_then(|wf| wf.get("max_parallel")))
        .filter(|v| !v.is_null())
    else {
        return Ok(None);
    };
    let parsed = raw_mp
        .as_u64()
        .and_then(|v| usize::try_from(v).ok())
        .ok_or_else(|| {
            CliError::usage(
                "INVALID_CONFIG",
                "DAG manifest `max_parallel` must be a positive integer",
                None,
            )
        })?;
    if parsed == 0 {
        return Err(CliError::usage(
            "INVALID_CONFIG",
            "DAG manifest `max_parallel` must be at least 1",
            None,
        ));
    }
    Ok(Some(parsed))
}

fn manifest_str_field<'a>(
    val: &'a serde_json::Value,
    workflow: Option<&'a serde_json::Value>,
    key: &str,
) -> Option<&'a str> {
    val.get(key)
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            workflow
                .and_then(|wf| wf.get(key))
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
}

fn parse_dag_manifest_value(path: &Path, raw: &str) -> Result<serde_json::Value, CliError> {
    let is_json_ext = path
        .extension()
        .and_then(OsStr::to_str)
        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"));

    if is_json_ext {
        return serde_json::from_str::<serde_json::Value>(raw).map_err(|err| {
            CliError::usage(
                "INVALID_CONFIG",
                format!(
                    "failed to parse JSON DAG manifest `{}`: {err}",
                    path.display()
                ),
                Some("Ensure the file is valid JSON matching the Sahasra DAG schema.".to_owned()),
            )
        });
    }

    match toml::from_str::<toml::Value>(raw) {
        Ok(toml_val) => serde_json::to_value(toml_val).map_err(|err| {
            CliError::usage(
                "INVALID_CONFIG",
                format!(
                    "failed to convert TOML DAG manifest `{}` to JSON: {err}",
                    path.display()
                ),
                None,
            )
        }),
        Err(toml_err) => serde_json::from_str::<serde_json::Value>(raw).map_err(|_| {
            CliError::usage(
                "INVALID_CONFIG",
                format!(
                    "failed to parse TOML DAG manifest `{}`: {toml_err}",
                    path.display()
                ),
                Some("Provide a valid `.toml` or `.json` DAG workflow manifest.".to_owned()),
            )
        }),
    }
}

async fn execute_sync_command(
    cmd: SyncCommand,
    client: &DaemonClient,
    out_cfg: OutputConfig,
) -> Result<CommandOutcome, CliError> {
    match cmd {
        SyncCommand::Create(create_args) => {
            let leader = create_args.leader.trim();
            if leader.is_empty() {
                return Err(CliError::usage(
                    "INVALID_CONFIG",
                    "`--leader` must not be empty",
                    None,
                ));
            }
            let followers: Vec<String> = create_args
                .followers
                .into_iter()
                .map(|item| item.trim().to_owned())
                .filter(|item| !item.is_empty())
                .collect();
            if followers.is_empty() {
                return Err(CliError::usage(
                    "INVALID_CONFIG",
                    "`--followers` must contain at least one non-empty Hand ID",
                    None,
                ));
            }
            let req = CreateSyncGroupRequest {
                leader: leader.to_owned(),
                followers,
                jitter_ms: create_args.jitter_ms,
            };
            let group = client.create_sync_group(&req).await?;
            Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &group,
                output::format_sync_group,
            )))
        }
        SyncCommand::List => {
            let groups = client.list_sync_groups().await?;
            Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &groups,
                |list| output::format_sync_groups_table(list),
            )))
        }
        SyncCommand::Broadcast(bc_args) => {
            let group_id = bc_args.group_id.trim();
            if group_id.is_empty() {
                return Err(CliError::usage(
                    "INVALID_CONFIG",
                    "sync `group_id` must not be empty",
                    None,
                ));
            }
            let action = bc_args.action.trim();
            if action.is_empty() {
                return Err(CliError::usage(
                    "INVALID_CONFIG",
                    "`--action` must not be empty",
                    None,
                ));
            }
            let req = SyncBroadcastRequest {
                action: action.to_owned(),
                target: bc_args.target,
                template: bc_args.template,
            };
            let resp = client.broadcast_sync_action(group_id, &req).await?;
            Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &resp,
                output::format_sync_broadcast,
            )))
        }
    }
}

/// Validates [`HandCreateArgs`] and builds a [`CreateHandRequest`].
pub fn build_create_hand_request(args: &HandCreateArgs) -> Result<CreateHandRequest, CliError> {
    if args.name.trim().is_empty() {
        return Err(CliError::usage(
            "INVALID_CONFIG",
            "hand `--name` must not be empty",
            None,
        ));
    }
    Ok(CreateHandRequest {
        name: args.name.clone(),
        enclave: args.enclave.clone(),
        url: args.url.clone(),
        engine_mode: EngineMode::from(args.engine),
        engine: args.driver.map(Into::into),
        interaction_mode: args.interaction.into(),
    })
}

async fn execute_swarm(
    args: &SwarmArgs,
    client: &DaemonClient,
    out_cfg: OutputConfig,
) -> Result<CommandOutcome, CliError> {
    let raw = std::fs::read_to_string(&args.task).map_err(|err| {
        CliError::usage(
            "INVALID_CONFIG",
            format!(
                "failed to read swarm manifest `{}`: {err}",
                args.task.display()
            ),
            Some("Check the path passed to `--task <FILE.toml>`.".to_owned()),
        )
    })?;

    let manifest = SwarmTaskFile::from_toml_str(&raw)?;

    let concurrency = args.concurrency.unwrap_or(manifest.swarm.concurrency);
    if concurrency == 0 {
        return Err(CliError::usage(
            "INVALID_CONFIG",
            "`--concurrency` must be at least 1",
            None,
        ));
    }

    let req = SwarmRunRequest {
        concurrency,
        enclave: args
            .enclave
            .clone()
            .unwrap_or(manifest.swarm.default_enclave),
        tasks: manifest.tasks,
    };

    let mut status = client.run_swarm(&req).await?;
    if !args.no_watch {
        status = wait_for_swarm(client, status).await?;
    }

    if let Some(out_path) = &args.out {
        let serialized = serde_json::to_string_pretty(&status)
            .map_err(|err| CliError::Runtime(format!("failed serializing swarm output: {err}")))?;
        std::fs::write(out_path, serialized).map_err(|err| {
            CliError::Runtime(format!(
                "failed writing swarm results to `{}`: {err}",
                out_path.display()
            ))
        })?;
    }

    let rendered = output::format_success(out_cfg, &status, output::format_swarm_status);
    let exit_code = if !args.no_watch && status.failed > 0 {
        EXIT_RUNTIME_ERR
    } else {
        EXIT_OK
    };
    Ok(CommandOutcome {
        stdout: rendered,
        exit_code,
    })
}

async fn wait_for_swarm(
    client: &DaemonClient,
    mut status: SwarmRunStatus,
) -> Result<SwarmRunStatus, CliError> {
    while !is_swarm_terminal(&status) {
        tokio::select! {
            () = tokio::time::sleep(Duration::from_millis(250)) => {}
            ctrl_c = tokio::signal::ctrl_c() => {
                let _ = ctrl_c;
                return Err(CliError::Interrupted);
            }
        }
        status = client.get_swarm(&status.swarm_id).await?;
    }
    Ok(status)
}

fn is_swarm_terminal(status: &SwarmRunStatus) -> bool {
    if status.total == 0 {
        return true;
    }
    if status.completed.saturating_add(status.failed) >= status.total && status.running == 0 {
        return true;
    }
    !status.results.is_empty()
        && status.results.len() >= status.total
        && status.results.iter().all(|item| {
            matches!(
                item.state,
                SwarmTaskState::Succeeded | SwarmTaskState::Failed | SwarmTaskState::Cancelled
            )
        })
}

async fn execute_start(
    args: &StartArgs,
    socket_path: &Path,
    token: Option<&str>,
    out_cfg: OutputConfig,
) -> Result<CommandOutcome, CliError> {
    let client = build_daemon_client(socket_path, token);
    if let Ok(health) = client.health().await {
        if args.foreground {
            return Err(CliError::Runtime(format!(
                "sahasrad is already running (pid {}) on `{}`",
                health.pid,
                socket_path.display()
            )));
        }
        return Ok(CommandOutcome::ok(output::format_success(
            out_cfg,
            &health,
            output::format_health,
        )));
    }

    let bin_path = locate_sahasrad_binary();
    let mut cmd = TokioCommand::new(&bin_path);
    cmd.args(build_sahasrad_start_args(args, socket_path));

    if args.foreground {
        let mut child = cmd.spawn().map_err(|err| {
            CliError::Runtime(format!(
                "failed to launch `{}` in foreground: {err}",
                bin_path.display()
            ))
        })?;

        tokio::select! {
            status = child.wait() => {
                let exit = status.map_err(|err| {
                    CliError::Runtime(format!("failed waiting on sahasrad process: {err}"))
                })?;
                if exit.success() {
                    return Ok(CommandOutcome::silent_ok());
                }
                return Err(CliError::Runtime(format!(
                    "sahasrad exited with status {exit}"
                )));
            }
            ctrl_c = tokio::signal::ctrl_c() => {
                let _ = ctrl_c;
                let _ = child.kill().await;
                return Err(CliError::Interrupted);
            }
        }
    }

    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    let mut child = cmd.spawn().map_err(|err| {
        CliError::Runtime(format!("failed to spawn `{}`: {err}", bin_path.display()))
    })?;

    for _ in 0..50 {
        if let Ok(health) = client.health().await {
            return Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &health,
                output::format_health,
            )));
        }
        if let Ok(Some(exit_status)) = child.try_wait() {
            return Err(CliError::Runtime(format!(
                "sahasrad exited before becoming healthy (status: {exit_status})"
            )));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    Err(CliError::DaemonUnreachable {
        socket: socket_path.to_path_buf(),
        message: "timed out waiting for sahasrad health check after launch".to_owned(),
    })
}

async fn execute_stop(
    args: &StopArgs,
    client: &DaemonClient,
    out_cfg: OutputConfig,
) -> Result<CommandOutcome, CliError> {
    let resp = client.shutdown(args.force).await?;
    if resp
        .get("shutting_down")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(true)
    {
        wait_for_daemon_shutdown(client.socket_path()).await;
    }
    let msg = if args.force {
        "sahasrad force shutdown requested."
    } else {
        "sahasrad graceful shutdown requested."
    };
    Ok(CommandOutcome::ok(output::format_success(
        out_cfg,
        &resp,
        |_| msg.to_owned(),
    )))
}

async fn wait_for_daemon_shutdown(socket_path: &Path) {
    const POLL_ATTEMPTS: usize = 80;
    const POLL_INTERVAL: Duration = Duration::from_millis(25);

    if let Some(tcp_addr) = client::resolve_tcp_endpoint(socket_path) {
        for _ in 0..POLL_ATTEMPTS {
            if tokio::net::TcpStream::connect(&tcp_addr).await.is_err() {
                return;
            }
            tokio::time::sleep(POLL_INTERVAL).await;
        }
        return;
    }

    #[cfg(unix)]
    {
        for _ in 0..POLL_ATTEMPTS {
            match tokio::fs::symlink_metadata(socket_path).await {
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => return,
                Ok(_) | Err(_) => {}
            }
            tokio::time::sleep(POLL_INTERVAL).await;
        }
    }
}

/// Builds the CLI argument vector forwarded to `sahasrad` by `sahasra start`.
pub fn build_sahasrad_start_args(args: &StartArgs, socket_path: &Path) -> Vec<std::ffi::OsString> {
    let mut flags = vec![
        std::ffi::OsString::from("--socket"),
        socket_path.as_os_str().to_os_string(),
    ];
    if let Some(driver) = args.driver {
        flags.push(std::ffi::OsString::from("--driver"));
        flags.push(std::ffi::OsString::from(driver.as_str()));
    }
    if let Some(ram_mb) = args.ram_budget {
        flags.push(std::ffi::OsString::from("--ram-budget"));
        flags.push(std::ffi::OsString::from(ram_mb.to_string()));
    }
    if let Some(max_hands) = args.max_hands {
        flags.push(std::ffi::OsString::from("--max-hands"));
        flags.push(std::ffi::OsString::from(max_hands.to_string()));
    }
    if let Some(cfg) = &args.config {
        flags.push(std::ffi::OsString::from("--config"));
        flags.push(cfg.as_os_str().to_os_string());
    }
    flags
}

/// Resolves the `sahasrad` binary next to the current `sahasra` executable, falling back to `PATH`.
pub fn locate_sahasrad_binary() -> PathBuf {
    let bin_name = if cfg!(windows) {
        "sahasrad.exe"
    } else {
        "sahasrad"
    };
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join(bin_name);
        if sibling.is_file() {
            return sibling;
        }
    }
    PathBuf::from(bin_name)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use clap::Parser as _;
    use sahasra_core::ApiEnvelope;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::TcpListener;

    use super::*;
    use crate::client::RevokeTokenResponse;

    async fn read_http_req(stream: &mut tokio::net::TcpStream) -> (String, Option<String>) {
        let mut buf = Vec::with_capacity(2048);
        let mut chunk = [0_u8; 1024];
        let header_end = loop {
            let n = stream.read(&mut chunk).await.unwrap();
            assert!(n > 0, "unexpected EOF while reading HTTP headers");
            buf.extend_from_slice(&chunk[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
        };

        let header_text = String::from_utf8_lossy(&buf[..header_end]).into_owned();
        let mut lines = header_text.lines();
        let request_line = lines.next().unwrap_or_default().trim_end().to_owned();
        let mut auth = None;
        for line in lines {
            if let Some((name, val)) = line.split_once(':')
                && name.trim().eq_ignore_ascii_case("authorization")
            {
                auth = Some(val.trim().to_owned());
            }
        }
        (request_line, auth)
    }

    #[tokio::test]
    async fn execute_rbac_revoke_with_global_token_human_and_json() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let mut captured = Vec::new();
            for _ in 0..2 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let (req_line, auth) = read_http_req(&mut sock).await;
                captured.push((req_line, auth));

                let body = serde_json::to_string(&ApiEnvelope::ok(RevokeTokenResponse {
                    token_id: "tok-7".to_owned(),
                    revoked: true,
                }))
                .unwrap();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                sock.write_all(resp.as_bytes()).await.unwrap();
                sock.shutdown().await.unwrap();
            }
            captured
        });

        let endpoint = format!("http://{addr}");

        let cli_human = Cli::try_parse_from([
            "sahasra", "--socket", &endpoint, "--token", "shs_abc", "rbac", "revoke", "tok-7",
        ])
        .unwrap();
        let outcome_human = execute(cli_human, OutputConfig::new(false, false, true))
            .await
            .unwrap();
        assert_eq!(outcome_human.exit_code, EXIT_OK);
        assert_eq!(outcome_human.stdout, "Revoked RBAC API token tok-7");

        let cli_json = Cli::try_parse_from([
            "sahasra", "--socket", &endpoint, "--token", "shs_abc", "--json", "rbac", "revoke",
            "tok-7",
        ])
        .unwrap();
        let outcome_json = execute(cli_json, OutputConfig::new(true, false, true))
            .await
            .unwrap();
        assert_eq!(outcome_json.exit_code, EXIT_OK);
        let env: ApiEnvelope<RevokeTokenResponse> =
            serde_json::from_str(&outcome_json.stdout).unwrap();
        assert!(env.ok);
        assert_eq!(
            env.data,
            Some(RevokeTokenResponse {
                token_id: "tok-7".to_owned(),
                revoked: true,
            })
        );

        let captured = server.await.unwrap();
        assert_eq!(
            captured,
            vec![
                (
                    "DELETE /v1/rbac/tokens/tok-7 HTTP/1.1".to_owned(),
                    Some("Bearer shs_abc".to_owned()),
                ),
                (
                    "DELETE /v1/rbac/tokens/tok-7 HTTP/1.1".to_owned(),
                    Some("Bearer shs_abc".to_owned()),
                ),
            ]
        );

        let client = DaemonClient::new(endpoint);
        let err = execute_rbac_command(
            RbacCommand::Revoke {
                token_id: "   ".to_owned(),
            },
            &client,
            OutputConfig::new(false, false, true),
        )
        .await
        .unwrap_err();
        assert_eq!(err.exit_code(), EXIT_USAGE_OR_CONFIG);
    }

    #[test]
    fn build_create_hand_request_accepts_eco_and_start_args_forward_driver() {
        let create_req = build_create_hand_request(&HandCreateArgs {
            name: "eco-reader".to_owned(),
            enclave: "research".to_owned(),
            engine: crate::cli::CliEngineMode::Eco,
            driver: Some(crate::cli::CliBrowserEngine::NativeHttpEco),
            interaction: crate::cli::CliInteractionMode::Headless,
            url: Some("https://example.com".to_owned()),
        })
        .unwrap();
        assert_eq!(create_req.engine_mode, EngineMode::Eco);
        assert_eq!(
            create_req.engine,
            Some(sahasra_core::BrowserEngine::NativeHttpEco)
        );
        assert_eq!(create_req.name, "eco-reader");
        assert_eq!(create_req.enclave, "research");

        let start_args = StartArgs {
            foreground: false,
            driver: Some(crate::cli::CliDaemonDriverKind::Simulated),
            ram_budget: Some(2048),
            max_hands: Some(6),
            config: Some(PathBuf::from("/tmp/sahasra.toml")),
        };
        let argv: Vec<String> =
            build_sahasrad_start_args(&start_args, Path::new("/tmp/sahasrad.sock"))
                .into_iter()
                .map(|s| s.to_string_lossy().into_owned())
                .collect();
        assert_eq!(
            argv,
            vec![
                "--socket",
                "/tmp/sahasrad.sock",
                "--driver",
                "simulated",
                "--ram-budget",
                "2048",
                "--max-hands",
                "6",
                "--config",
                "/tmp/sahasra.toml",
            ]
        );

        let default_start_args = StartArgs {
            foreground: false,
            driver: None,
            ram_budget: None,
            max_hands: None,
            config: None,
        };
        let default_argv: Vec<String> =
            build_sahasrad_start_args(&default_start_args, Path::new("/tmp/sahasrad.sock"))
                .into_iter()
                .map(|s| s.to_string_lossy().into_owned())
                .collect();
        assert_eq!(default_argv, vec!["--socket", "/tmp/sahasrad.sock"]);
    }

    #[test]
    fn has_json_flag_respects_double_dash_terminator_and_upload_paths_join_relative() {
        assert!(has_json_flag(["sahasra", "--json", "status"]));
        assert!(has_json_flag(["sahasra", "hand", "inspect", "--json"]));
        assert!(!has_json_flag(["sahasra", "status"]));
        assert!(!has_json_flag(["sahasra", "exec", "--", "echo", "--json"]));

        let base = Path::new("/tmp/fixtures");
        assert_eq!(
            join_relative_upload_path(base, Path::new("doc1.txt")),
            "/tmp/fixtures/doc1.txt"
        );
        assert_eq!(
            join_relative_upload_path(base, Path::new("./nested/doc2.txt")),
            "/tmp/fixtures/nested/doc2.txt"
        );
        assert_eq!(
            resolve_upload_paths(vec!["/abs/already.pdf".to_owned()]).unwrap(),
            vec!["/abs/already.pdf".to_owned()]
        );
        assert_eq!(
            resolve_upload_paths(vec!["   ".to_owned()])
                .unwrap_err()
                .exit_code(),
            EXIT_USAGE_OR_CONFIG
        );
    }
}
