use clap::Parser as _;
use sahasra_cli::cli::Cli;
use sahasra_cli::error::EXIT_OK;
use sahasra_cli::mcp::{McpConfig, McpProfile};
use sahasra_cli::output::OutputConfig;
use sahasra_core::{HandId, SahasraError};
use serde_json::{Value, json};

use super::{MockUdsServer, err_json, mcp_call, ok_json, run_cli_with_sock, run_mcp_session};

pub(super) fn mock_response(hand_id: &HandId, query: &str) -> (u16, String) {
    if !query.split('&').any(|pair| pair == "request_id=42%3A1") {
        return err_json(&SahasraError::NetworkRequestNotFound);
    }
    let body = if query.split('&').any(|pair| pair == "include_body=true") {
        json!({"status": "text", "text": "{\"fixture\":true}", "truncated": false})
    } else {
        json!({"status": "not_requested"})
    };
    ok_json(
        200,
        &json!({
            "hand_id": hand_id,
            "entry": {
                "request_id": "42:1",
                "method": "GET",
                "url": "http://127.0.0.1/payload",
                "status": 200,
                "timestamp_ms": 0,
                "failed": false
            },
            "request_headers": {},
            "response_headers": {"content-type": "application/json"},
            "body": body
        }),
    )
}

#[tokio::test]
async fn cli_and_mcp_request_the_same_scoped_detail() {
    let server = MockUdsServer::start("netdetail");
    server
        .state
        .lock()
        .await
        .insert_seed_hand("h1", "local", "default");
    let sock = server.socket_path().display().to_string();
    let cli = run_cli_with_sock(
        &sock,
        &["hand", "network", "h1", "--request-id", "42:1"],
        OutputConfig::new(true, false, true),
    )
    .await;
    assert_eq!(cli.exit_code, EXIT_OK);
    let envelope: Value = serde_json::from_str(&cli.stdout).unwrap();
    assert_eq!(envelope["data"]["body"]["status"], "not_requested");
    assert!(Cli::try_parse_from(["sahasra", "hand", "network", "h1", "--include-body"]).is_err());

    let responses = run_mcp_session(
        &[
            mcp_call(
                1,
                "hand_inspect",
                &json!({"hand_id": "h1", "kind": "network", "request_id": "42:1", "include_body": true}),
            ),
            mcp_call(
                2,
                "hand_inspect",
                &json!({"hand_id": "h1", "kind": "network", "request_id": "42:1", "limit": 1}),
            ),
        ],
        McpConfig {
            enclave_allow: vec!["default".to_owned()],
            read_only: true,
            client_name: None,
            profile: McpProfile::Core,
        },
        &server.client(),
    )
    .await;
    assert_eq!(responses[0]["result"]["isError"], false);
    assert_eq!(responses[1]["result"]["isError"], true);
    let detail: Value = serde_json::from_str(
        responses[0]["result"]["content"][0]["text"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(detail["body"]["text"], "{\"fixture\":true}");
    assert_eq!(detail["body"]["truncated"], false);
}
