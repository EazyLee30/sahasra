use sahasra_core::tabs::TabRequest;
use serde_json::Value;

use super::{
    DaemonClient, McpConfig, McpToolErrorPayload, McpToolOutput, cli_error_to_mcp,
    ensure_hand_enclave_allowed, internal_mcp_error, invalid_arg_error, parse_optional_trimmed_str,
    required_str,
};

pub(super) async fn list(
    hand: &str,
    config: &McpConfig,
    client: &DaemonClient,
) -> Result<McpToolOutput, McpToolErrorPayload> {
    ensure_hand_enclave_allowed(hand, config, client).await?;
    let response = client
        .list_tabs(hand)
        .await
        .map_err(|err| cli_error_to_mcp(&err, Some(hand)))?;
    serde_json::to_value(response)
        .map(McpToolOutput::Json)
        .map_err(|err| internal_mcp_error(&err.to_string(), Some(hand)))
}

pub(super) async fn change(
    hand: &str,
    args: &Value,
    config: &McpConfig,
    client: &DaemonClient,
) -> Result<Value, McpToolErrorPayload> {
    let request = match required_str(args, "value", Some(hand))?.trim() {
        "select" => TabRequest::Select {
            tab_id: required_str(args, "ref", Some(hand))?.trim().to_owned(),
        },
        "close" => TabRequest::Close {
            tab_id: required_str(args, "ref", Some(hand))?.trim().to_owned(),
        },
        "open" => TabRequest::Open {
            url: parse_optional_trimmed_str(args, "url", Some(hand))?,
        },
        _ => {
            return Err(invalid_arg_error(
                "tab `value` must be `select`, `open`, or `close`",
                Some(hand),
            ));
        }
    };
    ensure_hand_enclave_allowed(hand, config, client).await?;
    let response = client
        .change_tab(hand, &request)
        .await
        .map_err(|err| cli_error_to_mcp(&err, Some(hand)))?;
    serde_json::to_value(response).map_err(|err| internal_mcp_error(&err.to_string(), Some(hand)))
}
