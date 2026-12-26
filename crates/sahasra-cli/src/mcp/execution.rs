//! Strict MCP shorthands. Validate the whole request before sending a write.
//! In particular never silently turn a malformed pointer action into a click.

use sahasra_core::{ActKind, ClickButton, ExecuteRequest, ExecutionOutcome, ExecutionProgress};
use serde_json::{Value, json};

use super::{
    DaemonClient, McpToolErrorPayload, cli_error_to_mcp, internal_mcp_error, invalid_arg_error,
    parse_optional_bool_for, parse_optional_raw_str, parse_optional_u64, required_action_handle,
};
use crate::error::CliError;

type Result<T> = std::result::Result<T, McpToolErrorPayload>;

const GUARDS: &[&str] = &[
    "operation_id",
    "if_rev",
    "if_tab_id",
    "if_url",
    "expect_text",
    "expect_timeout_ms",
];
const DIFF_OPTIONS: &[&str] = &[
    "return_diff",
    "expected_rev",
    "include_text",
    "include_iframes",
];

pub(super) fn is_call_option(key: &str) -> bool {
    GUARDS.contains(&key) || DIFF_OPTIONS.contains(&key)
}

fn check_fields(val: &Value, allowed: impl Fn(&str) -> bool, hand: Option<&str>) -> Result<()> {
    if let Some(obj) = val.as_object()
        && let Some(field) = obj.keys().find(|key| !allowed(key))
    {
        return Err(invalid_arg_error(
            &format!("unsupported action field `{field}`"),
            hand,
        ));
    }
    Ok(())
}

fn check_aliases(val: &Value, keys: &[&str], hand: Option<&str>) -> Result<()> {
    if keys
        .iter()
        .filter(|key| val.get(**key).is_some_and(|v| !v.is_null()))
        .count()
        > 1
    {
        return Err(invalid_arg_error(
            "use only one spelling for each action argument",
            hand,
        ));
    }
    Ok(())
}

/// A step cannot carry its own guards, Hand ID or diff options.
pub(super) fn validate_step(val: &Value, action: &str, hand: Option<&str>) -> Result<()> {
    let fields: &[&str] = match action {
        "click" => &["ref", "handle", "button", "modifiers"],
        "clear" | "check" | "uncheck" | "focus" | "double_click" | "hover" => &["ref", "handle"],
        "drag" => &["ref", "handle", "value", "target_ref"],
        "type" => &["ref", "handle", "text", "value", "submit"],
        "fill" => &["ref", "handle", "text", "value", "submit", "normalization"],
        "select" => &["ref", "handle", "value", "text"],
        "scroll" => &["ref", "handle", "dx", "dy", "delta_x", "delta_y"],
        "upload" => &["ref", "handle", "file", "files", "path"],
        "key" | "press" => &["key"],
        "wait" | "wait_ms" => &["ms", "timeout_ms"],
        "wait_for_text" | "wait_text" => &["text", "absent", "ms", "timeout_ms"],
        "wait_for_url" | "wait_url" => &["url", "pattern", "ms", "timeout_ms"],
        "wait_for_selector" | "wait_selector" => &["selector", "state", "ms", "timeout_ms"],
        "wait_for_value" => &[
            "ref",
            "handle",
            "text",
            "value",
            "ms",
            "timeout_ms",
            "stable_ms",
        ],
        "eval" => &["expression"],
        "navigate" | "goto" => &["url"],
        _ => return Err(invalid_arg_error("unsupported action", hand)),
    };
    check_fields(val, |key| key == "action" || fields.contains(&key), hand)?;
    for keys in [
        &["handle", "ref"][..],
        &["text", "value", "target_ref"],
        &["file", "files", "path"],
        &["delta_x", "dx"],
        &["delta_y", "dy"],
        &["timeout_ms", "ms"],
        &["url", "pattern"],
    ] {
        check_aliases(val, keys, hand)?;
    }
    Ok(())
}

pub(super) fn validate_navigate(args: &Value, hand: &str) -> Result<()> {
    check_fields(
        args,
        |key| {
            matches!(
                key,
                "hand_id"
                    | "action"
                    | "url"
                    | "return_snapshot"
                    | "include_text"
                    | "include_iframes"
            )
        },
        Some(hand),
    )
}

/// These commands use their own endpoints. Silently ignoring a deadline
/// while waiting for a second MCP stream's Hand lock could cause a late write.
pub(super) fn require_no_dispatch_deadline(hand: &str) -> Result<()> {
    if super::scheduler::dispatch_before_unix_ms().is_some() {
        return Err(invalid_arg_error(
            "this browser action does not support sahasra/queue_timeout_ms",
            Some(hand),
        ));
    }
    Ok(())
}

pub(super) fn validate_special(args: &Value, hand: &str) -> Result<()> {
    let fields: &[&str] = match args["action"]
        .as_str()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "tab" => &["ref", "value", "url"],
        "dialog" => &["ref", "text", "value"],
        "download_enable" => &["url"],
        "download_cancel" => &["ref"],
        _ => return Ok(()),
    };
    require_no_dispatch_deadline(hand)?;
    check_fields(
        args,
        |key| matches!(key, "hand_id" | "action") || fields.contains(&key),
        Some(hand),
    )
}

pub(super) fn validate_batch(args: &Value, hand: &str) -> Result<()> {
    check_aliases(args, &["steps", "actions"], Some(hand))?;
    check_fields(
        args,
        |key| matches!(key, "hand_id" | "steps" | "actions") || is_call_option(key),
        Some(hand),
    )
}

pub(super) fn single_step(args: &Value) -> Value {
    let mut step = args.clone();
    if let Some(obj) = step.as_object_mut() {
        obj.retain(|key, _| key != "hand_id" && !is_call_option(key));
    }
    step
}

pub(super) fn click(val: &Value, hand: Option<&str>) -> Result<ActKind> {
    let handle = required_action_handle(val, "`click`", hand)?;
    if val.get("button").is_none() && val.get("modifiers").is_none() {
        return Ok(ActKind::Click { handle });
    }
    let button = match val.get("button") {
        None => ClickButton::Left,
        Some(raw) => serde_json::from_value(raw.clone())
            .map_err(|_| invalid_arg_error("button must be left, middle or right", hand))?,
    };
    let modifiers = match val.get("modifiers") {
        None => vec![],
        Some(raw) => serde_json::from_value(raw.clone()).map_err(|_| {
            invalid_arg_error(
                "modifiers must be an array of Shift, Ctrl, Alt or Meta",
                hand,
            )
        })?,
    };
    checked(
        ActKind::PointerClick {
            handle,
            button,
            modifiers,
        },
        hand,
    )
}

pub(super) fn checked(action: ActKind, hand: Option<&str>) -> Result<ActKind> {
    action
        .validate_options()
        .map_err(|msg| invalid_arg_error(msg, hand))?;
    Ok(action)
}

pub(super) fn options(args: &Value, hand_id: &str) -> Result<ExecuteRequest> {
    let hand = Some(hand_id);
    if GUARDS
        .iter()
        .any(|key| args.get(*key).is_some_and(Value::is_null))
    {
        return Err(invalid_arg_error("execution guards cannot be null", hand));
    }
    Ok(ExecuteRequest {
        actions: Vec::new(),
        dispatch_before_unix_ms: None,
        operation_id: parse_optional_raw_str(args, "operation_id", hand)?,
        if_rev: parse_optional_u64(args, "if_rev", hand)?,
        if_tab_id: parse_optional_raw_str(args, "if_tab_id", hand)?,
        if_url: parse_optional_raw_str(args, "if_url", hand)?,
        expected_rev: parse_optional_u64(args, "expected_rev", hand)?,
        include_text: parse_optional_bool_for(args, "include_text", hand)?.unwrap_or(false),
        include_iframes: parse_optional_bool_for(args, "include_iframes", hand)?.unwrap_or(false),
        return_diff: parse_optional_bool_for(args, "return_diff", hand)?.unwrap_or(false),
        return_snapshot: false,
        expect_text: parse_optional_raw_str(args, "expect_text", hand)?,
        expect_timeout_ms: parse_optional_u64(args, "expect_timeout_ms", hand)?,
    })
}

pub(super) fn write_error(err: &CliError, hand: &str, id: Option<&String>) -> McpToolErrorPayload {
    let mut payload = cli_error_to_mcp(err, Some(hand));
    if !matches!(
        err,
        CliError::Server(_) | CliError::UsageOrConfig { .. } | CliError::Core(_)
    ) {
        payload.execution = Some(Box::new(ExecutionProgress {
            outcome: ExecutionOutcome::Unknown,
            operation_id: id.cloned(),
            ..ExecutionProgress::default()
        }));
        payload.suggested_action =
            "Do not replay. Check the operation ID or read back the current page.".into();
    }
    payload
}

pub(super) async fn execute(
    client: &DaemonClient,
    hand: &str,
    req: ExecuteRequest,
    batch: bool,
) -> Result<Value> {
    req.validate()
        .map_err(|err| invalid_arg_error(&err.to_string(), Some(hand)))?;
    let response = client
        .execute_hand(hand, &req)
        .await
        .map_err(|err| write_error(&err, hand, req.operation_id.as_ref()))?;
    let applied = response.act.applied;
    let mut value = serde_json::to_value(response)
        .map_err(|err| internal_mcp_error(&err.to_string(), Some(hand)))?;
    if batch {
        value["completed_steps"] = json!(applied);
    }
    Ok(value)
}
