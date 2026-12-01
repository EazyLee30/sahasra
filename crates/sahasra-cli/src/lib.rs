//! Library-testable core of the `sahasra` CLI, UDS HTTP client, MCP stdio bridge,
//! offline license verifier, and Ratatui terminal dashboard (`sahasra top`).

pub mod cli;
pub mod client;
pub mod error;
pub mod license;
pub mod mcp;
pub mod output;
pub mod top;

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use sahasra_core::{
    ActKind, ActRequest, CreateHandRequest, EngineMode, SahasraPaths, SnapshotMode,
    SnapshotRequest, SwarmRunRequest, SwarmRunStatus, SwarmTaskFile, SwarmTaskState,
    TakeoverRequest,
};
use tokio::process::Command as TokioCommand;

use crate::cli::{
    Cli, CliEngineMode, Command, EnclaveCommand, HandCommand, HandCreateArgs, LicenseCommand,
    McpArgs, McpSubcommand, StartArgs, SwarmArgs,
};
use crate::client::{DaemonClient, ResumeRequest};
use crate::error::{CliError, EXIT_OK, EXIT_RUNTIME_ERR};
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

/// Dispatches a parsed [`Cli`] command and returns its [`CommandOutcome`] or [`CliError`].
pub async fn execute(cli: Cli, out_cfg: OutputConfig) -> Result<CommandOutcome, CliError> {
    match cli.command {
        Command::Orchestrate(_) => Err(CliError::reserved_command(
            "orchestrate",
            "Phase 4 (Weeks 7-8)",
            "petgraph DAG Browser + CLI workflow orchestration",
        )),
        Command::Exec(_) => Err(CliError::reserved_command(
            "exec",
            "Phase 4 (Weeks 7-8)",
            "Enclave-bound CLI Hand execution",
        )),
        Command::Env(_) => Err(CliError::reserved_command(
            "env",
            "Phase 4 (Weeks 7-8)",
            "Enclave shell environment export",
        )),
        Command::Sync(_) => Err(CliError::reserved_command(
            "sync",
            "Phase 6 (Weeks 11-12+)",
            "semantic Human Multi-Cursor multi-window sync",
        )),
        Command::License(license_args) => execute_license(license_args.command, out_cfg),
        Command::Mcp(mcp_args) => execute_mcp(mcp_args, cli.socket.as_deref(), out_cfg).await,
        Command::Start(start_args) => {
            let socket_path = resolve_socket_path(cli.socket.as_deref())?;
            execute_start(&start_args, &socket_path, out_cfg).await
        }
        other => {
            let socket_path = resolve_socket_path(cli.socket.as_deref())?;
            let client = DaemonClient::new(socket_path);
            execute_daemon_command(other, &client, out_cfg).await
        }
    }
}

fn execute_license(cmd: LicenseCommand, out_cfg: OutputConfig) -> Result<CommandOutcome, CliError> {
    let status = match cmd {
        LicenseCommand::Status => license::inspect_local_license_status()?,
        LicenseCommand::Verify { key_or_path } => license::verify_key_or_path(&key_or_path)?,
    };
    let rendered = output::format_success(out_cfg, &status, output::format_license_status);
    Ok(CommandOutcome::ok(rendered))
}

async fn execute_mcp(
    args: McpArgs,
    socket: Option<&Path>,
    out_cfg: OutputConfig,
) -> Result<CommandOutcome, CliError> {
    if let Some(McpSubcommand::PrintConfig(cfg_args)) = args.subcommand {
        let config_json = mcp::build_client_config_json(
            cfg_args.client,
            socket,
            &args.enclave_allow,
            args.read_only,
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
    let client = DaemonClient::new(socket_path);
    let mcp_cfg = McpConfig {
        enclave_allow: args.enclave_allow,
        read_only: args.read_only,
        client_name: args.client_name,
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
        Command::Stop(args) => {
            let resp = client.shutdown(args.force).await?;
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
        Command::Enclave(args) => match args.command {
            EnclaveCommand::List => {
                let enclaves = client.list_enclaves().await?;
                Ok(CommandOutcome::ok(output::format_success(
                    out_cfg,
                    &enclaves,
                    |list| output::format_enclaves(list),
                )))
            }
        },
        Command::Hand(args) => execute_hand_command(args.command, client, out_cfg).await,
        Command::Swarm(args) => execute_swarm(&args, client, out_cfg).await,
        Command::Top(args) => execute_top(&args, client, out_cfg).await,
        Command::Open(_)
        | Command::Snapshot(_)
        | Command::Act(_)
        | Command::Takeover(_)
        | Command::Resume(_) => execute_hand_operation(command, client, out_cfg).await,
        Command::Start(_)
        | Command::License(_)
        | Command::Mcp(_)
        | Command::Orchestrate(_)
        | Command::Exec(_)
        | Command::Env(_)
        | Command::Sync(_) => Err(CliError::Runtime(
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
            let req = SnapshotRequest {
                mode: if args.diff {
                    SnapshotMode::Diff
                } else {
                    SnapshotMode::Full
                },
                since_rev: args.since_rev,
                max_nodes: args.max_nodes,
            };
            let snap = client.snapshot_hand(&args.hand, &req).await?;
            Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &snap,
                output::format_snapshot,
            )))
        }
        Command::Act(args) => {
            let req = ActRequest {
                actions: vec![ActKind::from(args.action)],
            };
            let resp = client.act_hand(&args.hand, &req).await?;
            Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &resp,
                output::format_act_response,
            )))
        }
        Command::Takeover(args) => {
            let hand = client
                .takeover_hand(
                    &args.hand,
                    &TakeoverRequest {
                        reason: args.reason,
                    },
                )
                .await?;
            Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &hand,
                |h| output::format_hand_detail("takeover acquired on", h),
            )))
        }
        Command::Resume(args) => {
            let req = ResumeRequest {
                note: args.note,
                snapshot: !args.no_snapshot,
            };
            let hand = client.resume_hand(&args.hand, &req).await?;
            Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &hand,
                |h| output::format_hand_detail("resumed", h),
            )))
        }
        _ => Err(CliError::Runtime(
            "unexpected command dispatched to hand operation handler".to_owned(),
        )),
    }
}

async fn execute_hand_command(
    cmd: HandCommand,
    client: &DaemonClient,
    out_cfg: OutputConfig,
) -> Result<CommandOutcome, CliError> {
    match cmd {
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
        HandCommand::Hibernate { hand } => {
            let summary = client.hibernate_hand(&hand).await?;
            Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &summary,
                |h| output::format_hand_detail("hibernated", h),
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
    }
}

/// Validates [`HandCreateArgs`] and builds a [`CreateHandRequest`], rejecting `eco` in MVP.
pub fn build_create_hand_request(args: &HandCreateArgs) -> Result<CreateHandRequest, CliError> {
    if args.engine == CliEngineMode::Eco {
        return Err(CliError::eco_engine_not_enabled());
    }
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
    if manifest.swarm.engine_mode == EngineMode::Eco {
        return Err(CliError::eco_engine_not_enabled());
    }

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
    out_cfg: OutputConfig,
) -> Result<CommandOutcome, CliError> {
    let client = DaemonClient::new(socket_path);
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
    cmd.arg("--socket").arg(socket_path);
    if let Some(ram_mb) = args.ram_budget {
        cmd.arg("--ram-budget").arg(ram_mb.to_string());
    }
    if let Some(max_hands) = args.max_hands {
        cmd.arg("--max-hands").arg(max_hands.to_string());
    }
    if let Some(cfg) = &args.config {
        cmd.arg("--config").arg(cfg);
    }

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
