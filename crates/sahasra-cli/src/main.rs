//! Sahasra CLI binary (`sahasra`).

use std::process::ExitCode;

use clap::Parser as _;
use sahasra_cli::cli::Cli;

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    sahasra_cli::init_tracing(cli.verbose, cli.quiet);
    let code = sahasra_cli::run(cli).await;
    let byte = u8::try_from(code).unwrap_or(1);
    ExitCode::from(byte)
}
