use std::io::Write as _;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use clap::{Args, Subcommand};
use sahasra_core::downloads::{
    BrowserDownload, BrowserDownloadCommand, MAX_BROWSER_DOWNLOAD_BYTES,
};
use serde_json::json;

use crate::{CliError, CommandOutcome, DaemonClient, OutputConfig, output};

#[derive(Args, Debug, Clone)]
pub struct HandDownloadsArgs {
    /// Hand ID or unique Hand name.
    pub hand: String,
    #[command(subcommand)]
    pub command: HandDownloadsCommand,
}

#[derive(Subcommand, Debug, Clone)]
pub enum HandDownloadsCommand {
    /// Inspect retained download metadata.
    List,
    /// Inspect a single download.
    Status { download_id: String },
    /// Allow one same-origin HTTPS or literal-loopback HTTP attachment before clicking its link.
    Enable { url: String },
    /// Cancel an armed or in-progress download.
    Cancel { download_id: String },
    /// Write the exact completed bytes to a new local file.
    Save {
        download_id: String,
        #[arg(long, value_name = "NEW_FILE")]
        out: PathBuf,
    },
}

pub(crate) async fn execute(
    args: HandDownloadsArgs,
    client: &DaemonClient,
    config: OutputConfig,
) -> Result<CommandOutcome, CliError> {
    let hand = &args.hand;
    let info = match args.command {
        HandDownloadsCommand::List => {
            let list = client.browser_downloads(hand).await?;
            return Ok(CommandOutcome::ok(output::format_success(
                config,
                &list,
                |list| {
                    if list.entries.is_empty() {
                        return "No retained downloads".to_owned();
                    }
                    list.entries
                        .iter()
                        .map(format_info)
                        .collect::<Vec<_>>()
                        .join("\n")
                },
            )));
        }
        HandDownloadsCommand::Status { download_id } => {
            client.browser_download_status(hand, &download_id).await?
        }
        HandDownloadsCommand::Enable { url } => {
            client
                .control_browser_download(hand, &BrowserDownloadCommand::Enable { url })
                .await?
        }
        HandDownloadsCommand::Cancel { download_id } => {
            client
                .control_browser_download(hand, &BrowserDownloadCommand::Cancel { download_id })
                .await?
        }
        HandDownloadsCommand::Save { download_id, out } => {
            if out.file_name().is_none() {
                return Err(CliError::usage(
                    "INVALID_CONFIG",
                    "`--out` must name a new file",
                    None,
                ));
            }
            let content = client.browser_download_content(hand, &download_id).await?;
            if content.byte_len > MAX_BROWSER_DOWNLOAD_BYTES
                || content.data_b64.len() as u64 > MAX_BROWSER_DOWNLOAD_BYTES.div_ceil(3) * 4
            {
                return Err(CliError::Runtime(
                    "download exceeds the maximum size".to_owned(),
                ));
            }
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(content.data_b64)
                .map_err(|_| {
                    CliError::Runtime("daemon sent an invalid download payload".to_owned())
                })?;
            if bytes.len() as u64 != content.byte_len {
                return Err(CliError::Runtime(
                    "daemon sent an incorrect download byte count".to_owned(),
                ));
            }
            save_new_file(&out, &bytes)?;
            let saved =
                json!({ "download_id": download_id, "byte_len": content.byte_len, "out": out });
            return Ok(CommandOutcome::ok(output::format_success(
                config,
                &saved,
                |_| format!("Saved {} bytes to {}", content.byte_len, out.display()),
            )));
        }
    };
    Ok(CommandOutcome::ok(output::format_success(
        config,
        &info,
        format_info,
    )))
}

fn format_info(info: &BrowserDownload) -> String {
    format!(
        "{} {:?} {} bytes{}{}",
        info.download_id,
        info.state,
        info.received_bytes,
        info.suggested_name
            .as_ref()
            .map_or_else(String::new, |name| format!(" {name}")),
        info.reason
            .as_ref()
            .map_or_else(String::new, |reason| format!(" ({reason})")),
    )
}

fn save_new_file(path: &Path, bytes: &[u8]) -> Result<(), CliError> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let failed = |err| {
        CliError::Runtime(format!(
            "could not save new file `{}` ({err})",
            path.display()
        ))
    };
    let mut file = tempfile::NamedTempFile::new_in(parent).map_err(failed)?;
    file.write_all(bytes).map_err(failed)?;
    file.persist_noclobber(path)
        .map_err(|err| failed(err.error))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downloads_save_exact_bytes_without_replacing_an_existing_file()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("new.bin");
        save_new_file(&path, b"\0\xff\r\n")?;
        assert!(save_new_file(&path, b"something else").is_err());
        assert_eq!(std::fs::read(&path)?, b"\0\xff\r\n");
        assert!(save_new_file(&dir.path().join("missing/file.bin"), b"data").is_err());
        assert_eq!(std::fs::read_dir(dir.path())?.count(), 1);
        #[cfg(unix)]
        {
            let link = dir.path().join("link.bin");
            std::os::unix::fs::symlink(&path, &link)?;
            assert!(save_new_file(&link, b"replacement").is_err());
            assert!(std::fs::symlink_metadata(&link)?.is_symlink());
        }
        Ok(())
    }
}
