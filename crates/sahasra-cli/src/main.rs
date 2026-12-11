//! Sahasra CLI binary (`sahasra`).

use std::process::ExitCode;

use clap::Parser as _;
use clap::error::ErrorKind;
use sahasra_cli::cli::Cli;
use sahasra_cli::error::EXIT_USAGE_OR_CONFIG;

#[tokio::main]
async fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(parsed) => parsed,
        Err(err) => {
            if matches!(
                err.kind(),
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
            ) {
                err.exit();
            }
            if sahasra_cli::has_json_flag(std::env::args_os()) {
                println!("{}", sahasra_cli::format_clap_json_error(&err));
                let byte = u8::try_from(EXIT_USAGE_OR_CONFIG).unwrap_or(2);
                return ExitCode::from(byte);
            }
            err.exit();
        }
    };
    sahasra_cli::init_tracing(cli.verbose, cli.quiet);
    let code = sahasra_cli::run(cli).await;
    let byte = u8::try_from(code).unwrap_or(1);
    ExitCode::from(byte)
}
