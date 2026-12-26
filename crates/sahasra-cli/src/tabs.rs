use std::fmt::Write as _;

use clap::Subcommand;
use sahasra_core::tabs::{HandTabs, TabRequest};

use crate::CommandOutcome;
use crate::client::DaemonClient;
use crate::error::CliError;
use crate::output::{OutputConfig, format_success};

/// Commands under `sahasra hand tabs`.
#[derive(Subcommand, Debug, Clone)]
pub enum HandTabsCommand {
    /// List page tabs and popups owned by the Hand.
    List { hand: String },
    /// Make a page tab the target for subsequent Hand operations.
    Select { hand: String, tab_id: String },
    /// Open and select a new page tab, optionally navigating to a URL.
    Open { hand: String, url: Option<String> },
    /// Close a page tab. A Hand must retain at least one page tab.
    Close { hand: String, tab_id: String },
}

pub(crate) async fn execute(
    command: HandTabsCommand,
    client: &DaemonClient,
    output: OutputConfig,
) -> Result<CommandOutcome, CliError> {
    let response = match command {
        HandTabsCommand::List { hand } => client.list_tabs(&hand).await?,
        HandTabsCommand::Select { hand, tab_id } => {
            client
                .change_tab(&hand, &TabRequest::Select { tab_id })
                .await?
        }
        HandTabsCommand::Open { hand, url } => {
            client.change_tab(&hand, &TabRequest::Open { url }).await?
        }
        HandTabsCommand::Close { hand, tab_id } => {
            client
                .change_tab(&hand, &TabRequest::Close { tab_id })
                .await?
        }
    };
    Ok(CommandOutcome::ok(format_success(
        output, &response, render,
    )))
}

fn render(inventory: &HandTabs) -> String {
    if inventory.tabs.is_empty() {
        return format!("{} has no available page tabs", inventory.hand_id);
    }
    let mut text = String::new();
    for tab in &inventory.tabs {
        let mark = if inventory.active_tab_id.as_deref() == Some(&tab.tab_id) {
            '*'
        } else {
            ' '
        };
        let _ = writeln!(
            text,
            "{mark} {}  {}  {}",
            tab.tab_id,
            tab.title.escape_debug(),
            tab.url
        );
    }
    text
}
