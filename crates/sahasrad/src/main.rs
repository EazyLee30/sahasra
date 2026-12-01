//! Thin CLI binary entrypoint for `sahasrad` (Sahasra Runtime Supervisor / Control Plane daemon).

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use clap::Parser;
use sahasra_core::{SahasraError, SahasraPaths, SahasraResult};
use sahasra_runtime::ChromiumDriverFactory;
use sahasrad::{
    DaemonConfig, DaemonServer, SAHASRA_DEBUG_HTTP_ENV, SAHASRA_DEBUG_TOKEN_ENV,
    load_global_config, parse_debug_http_addr, parse_ram_budget_mb,
};
use tracing::{error, info, warn};

/// Sahasra local Runtime Supervisor / Control Plane daemon (`sahasrad`).
#[derive(Parser, Debug, Clone)]
#[command(
    name = "sahasrad",
    version,
    about = "Sahasra local Runtime Supervisor / Control Plane daemon (UDS + Axum HTTP/WS)"
)]
struct CliArgs {
    /// Override the Unix Domain Socket path (defaults to `~/.sahasra/sahasrad.sock`).
    #[arg(long, env = "SAHASRA_SOCKET", value_name = "PATH")]
    socket: Option<PathBuf>,

    /// Path to `config.toml` (defaults to `~/.sahasra/config.toml`).
    #[arg(long, env = "SAHASRA_CONFIG", value_name = "PATH")]
    config: Option<PathBuf>,

    /// Override global browser RSS RAM budget in MiB (accepts `2048`, `2048MiB`, `4GiB`).
    #[arg(long, value_name = "SIZE", value_parser = parse_ram_budget_mb)]
    ram_budget: Option<u64>,

    /// Override maximum concurrently active (non-hibernated) Hands.
    #[arg(long, value_name = "N")]
    max_hands: Option<usize>,

    /// Run in foreground mode with diagnostic logs directed to stderr.
    #[arg(long)]
    foreground: bool,

    /// Emit structured JSON logs on stderr instead of human-readable text.
    #[arg(long)]
    json_logs: bool,

    /// Optional loopback-only debug HTTP listener (`127.0.0.1:<port>`), protected by Bearer auth.
    #[arg(long, env = SAHASRA_DEBUG_HTTP_ENV, value_name = "ADDR")]
    debug_http: Option<String>,
}

#[tokio::main]
async fn main() -> ExitCode {
    let args = CliArgs::parse();
    init_tracing(args.json_logs);

    match run(args).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            error!(code = %err.code(), error = %err, "sahasrad exited with error");
            eprintln!("error[{}]: {err}", err.code());
            if let Some(hint) = err.hint() {
                eprintln!("  hint: {hint}");
            }
            let code = u8::try_from(err.code().exit_code()).unwrap_or(1);
            ExitCode::from(code)
        }
    }
}

async fn run(args: CliArgs) -> SahasraResult<()> {
    let mut paths = SahasraPaths::resolve_default()?;
    if let Some(socket_override) = args.socket {
        paths.socket_path = socket_override;
    }
    if let Some(config_override) = args.config {
        paths.config_path = config_override;
    }

    let mut global = load_global_config(&paths.config_path)?;
    if let Some(ram_mb) = args.ram_budget {
        global.max_ram_mb = ram_mb;
    }
    if let Some(max_hands) = args.max_hands {
        if max_hands == 0 {
            return Err(SahasraError::InvalidConfig(
                "`--max-hands` must be at least 1".to_owned(),
            ));
        }
        global.max_concurrent_hands = max_hands;
    }
    global.validate()?;

    let mut daemon_cfg = DaemonConfig::new(paths, global.clone());
    if let Some(raw_debug_addr) = args
        .debug_http
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let addr = parse_debug_http_addr(raw_debug_addr)?;
        daemon_cfg = daemon_cfg.with_debug_http(addr);
        if let Ok(token) = std::env::var(SAHASRA_DEBUG_TOKEN_ENV)
            && !token.trim().is_empty()
        {
            daemon_cfg = daemon_cfg.with_debug_bearer_token(token);
        }
    }

    let driver_factory = Arc::new(ChromiumDriverFactory::new(global.chromium_bin.clone()));
    let server = DaemonServer::bind(daemon_cfg, driver_factory).await?;

    info!(
        foreground = args.foreground,
        pid = std::process::id(),
        socket = %server.socket_path().display(),
        ram_budget_mb = global.max_ram_mb,
        max_hands = global.max_concurrent_hands,
        edition = %server.state().edition(),
        "sahasrad listening"
    );

    if let (Some(addr), Some(token)) = (server.debug_http_addr(), server.debug_bearer_token()) {
        warn!(
            debug_http = %addr,
            "loopback debug HTTP listener enabled (Authorization: Bearer required)"
        );
        eprintln!("sahasrad debug HTTP listening on http://{addr} (Bearer token: {token})");
    }

    server.serve_with_signals().await
}

fn init_tracing(json_logs: bool) {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));

    if json_logs {
        let _ = tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_writer(std::io::stderr)
            .json()
            .try_init();
    } else {
        let _ = tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_writer(std::io::stderr)
            .with_target(false)
            .try_init();
    }
}
