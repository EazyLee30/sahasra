//! Library-testable core of the `sahasra` CLI, UDS HTTP client, Enclave CLI executor,
//! MCP stdio bridge, offline license verifier, and Ratatui terminal dashboard (`sahasra top`).

pub mod cli;
pub mod client;
pub mod enclave_exec;
pub mod error;
pub mod license;
pub mod mcp;
pub mod output;
pub mod top;

use std::ffi::OsStr;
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
    Cli, CliEngineMode, CliShellKind, Command, DagCommand, DagRunArgs, EnclaveCommand, EnvArgs,
    ExecArgs, HandCommand, HandCreateArgs, LicenseCommand, McpArgs, McpSubcommand, StartArgs,
    SwarmArgs, SyncCommand,
};
use crate::client::{
    CreateSyncGroupRequest, DaemonClient, DagApproveRequest, DagRunRequest, MigrateHandRequest,
    ResumeRequest, SyncBroadcastRequest,
};
use crate::enclave_exec::ShellKind;
use crate::error::{CliError, EXIT_ENGINE_TIMEOUT, EXIT_OK, EXIT_RUNTIME_ERR};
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
        Command::Exec(exec_args) => execute_exec(&exec_args, cli.socket.as_deref(), out_cfg).await,
        Command::Env(env_args) => execute_env(&env_args, cli.socket.as_deref(), out_cfg).await,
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
    let client = DaemonClient::new(socket_path);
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

    let proxy_addr = resolve_enclave_proxy_addr(&args.enclave, args.proxy.as_deref(), socket).await;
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
    out_cfg: OutputConfig,
) -> Result<CommandOutcome, CliError> {
    let proxy_addr = resolve_enclave_proxy_addr(&args.enclave, args.proxy.as_deref(), socket).await;
    let export = enclave_exec::build_env_export(
        &args.enclave,
        to_exec_shell(args.shell),
        proxy_addr.as_deref(),
    )?;
    let rendered = output::format_success(out_cfg, &export, output::format_env_export);
    Ok(CommandOutcome::ok(rendered))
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
        Command::Dag(args) => execute_dag_command(args.command, client, out_cfg).await,
        Command::Sync(args) => execute_sync_command(args.command, client, out_cfg).await,
        Command::Top(args) => execute_top(&args, client, out_cfg).await,
        Command::Open(_)
        | Command::Snapshot(_)
        | Command::Act(_)
        | Command::Takeover(_)
        | Command::Resume(_) => execute_hand_operation(command, client, out_cfg).await,
        Command::Start(_)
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
        HandCommand::Hibernate { hand, reason } => {
            let summary = client
                .hibernate_hand_with_reason(&hand, reason.as_deref())
                .await?;
            Ok(CommandOutcome::ok(output::format_success(
                out_cfg,
                &summary,
                |h| output::format_hand_detail("hibernated", h),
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
    }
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
