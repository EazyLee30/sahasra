//! Sahasra Runtime Supervisor / Control Plane daemon binary.

use std::process::ExitCode;

use clap::Parser as _;
use sahasrad::{CliArgs, LogFormat};
use tokio_util::sync::CancellationToken;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> ExitCode {
    let args = CliArgs::parse();
    init_tracing(args.log_format);

    let shutdown = CancellationToken::new();
    let signal_task = tokio::spawn(wait_for_shutdown_signal(shutdown.clone()));

    let outcome = sahasrad::run_daemon(args, shutdown.clone()).await;

    shutdown.cancel();
    let _ = signal_task.await;

    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            tracing::error!(
                code = %err.code(),
                error = %err,
                "sahasrad exited with error"
            );
            ExitCode::from(u8::try_from(err.code().exit_code()).unwrap_or(1))
        }
    }
}

fn init_tracing(format: LogFormat) {
    let env_filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("sahasrad=info"));

    match format {
        LogFormat::Pretty => {
            let _ = tracing_subscriber::fmt()
                .with_env_filter(env_filter)
                .pretty()
                .try_init();
        }
        LogFormat::Json => {
            let _ = tracing_subscriber::fmt()
                .with_env_filter(env_filter)
                .json()
                .try_init();
        }
    }
}

async fn wait_for_shutdown_signal(shutdown: CancellationToken) {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};

        match signal(SignalKind::terminate()) {
            Ok(mut sigterm) => {
                tokio::select! {
                    res = tokio::signal::ctrl_c() => {
                        if let Err(err) = res {
                            tracing::warn!(error = %err, "failed to listen for Ctrl-C signal");
                            return;
                        }
                        tracing::info!("received SIGINT; initiating graceful shutdown");
                    }
                    _ = sigterm.recv() => {
                        tracing::info!("received SIGTERM; initiating graceful shutdown");
                    }
                    () = shutdown.cancelled() => {
                        return;
                    }
                }
                shutdown.cancel();
            }
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    "failed to register SIGTERM handler; falling back to Ctrl-C"
                );
                wait_for_ctrl_c_only(&shutdown).await;
            }
        }
    }

    #[cfg(not(unix))]
    {
        wait_for_ctrl_c_only(&shutdown).await;
    }
}

async fn wait_for_ctrl_c_only(shutdown: &CancellationToken) {
    tokio::select! {
        res = tokio::signal::ctrl_c() => {
            if let Err(err) = res {
                tracing::warn!(error = %err, "failed to listen for Ctrl-C signal");
                return;
            }
            tracing::info!("received Ctrl-C; initiating graceful shutdown");
        }
        () = shutdown.cancelled() => {
            return;
        }
    }
    shutdown.cancel();
}
