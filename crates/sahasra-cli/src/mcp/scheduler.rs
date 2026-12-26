//! One owner for the request queue, client attribution and stdout. Only dispatched
//! tool calls become tasks. A full queue still admits cancellation notifications.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::sync::{Notify, watch};
use tokio::task::{Id, JoinError, JoinSet};
use tokio::time::{Instant, sleep_until, timeout};

use super::{
    CliError, DaemonClient, McpConfig, handle_initialize, handle_tools_call, jsonrpc_error,
    jsonrpc_ok, parse_raw_frame, tool_definitions_for_config, validate_hand_path_segment,
};

#[cfg(test)]
mod tests;

// Match the daemon's maximum inspected request body. Never grow indefinitely on missing newlines.
const MAX_FRAME: usize = 4 * 1024 * 1024;
const MAX_QUEUED_BYTES: usize = 4 * MAX_FRAME;
const MAX_QUEUED: usize = 64;
const MAX_PER_HAND: usize = 16;
const QUEUE_TIMEOUT: &str = "sahasra/queue_timeout_ms";

tokio::task_local! {
    static WRITE_DEADLINE: Instant;
}

/// Carry an explicitly requested budget across the local daemon boundary.
/// The transport may be immediate and the Hand still held by another client.
pub(super) fn dispatch_before_unix_ms() -> Option<u64> {
    WRITE_DEADLINE
        .try_with(|deadline| {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default();
            let left = deadline.saturating_duration_since(Instant::now());
            u64::try_from((now + left).as_millis()).unwrap_or(0)
        })
        .ok()
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Scope {
    Hand(String),
    Create,
    List,
    Initialize,
    Barrier,
}

impl Scope {
    fn classify(params: &Value, config: &McpConfig) -> Self {
        let name = params["name"].as_str().unwrap_or_default();
        if !config.is_tool_enabled(name)
            || (config.read_only && !McpConfig::is_read_only_tool(name))
        {
            return Self::Barrier;
        }
        match name {
            "hand_create" => Self::Create,
            "hand_list" => Self::List,
            "hand_act"
            | "hand_batch"
            | "hand_navigate"
            | "hand_snapshot"
            | "hand_inspect"
            | "hand_request_takeover" => params["arguments"]["hand_id"]
                .as_str()
                .and_then(|id| validate_hand_path_segment(id).ok())
                .map_or(Self::Barrier, |id| Self::Hand(id.to_owned())),
            // Lifecycle, global tools and future additions must drain earlier work.
            _ => Self::Barrier,
        }
    }
}

#[derive(Clone)]
struct Ticket {
    id: Value,
    scope: Scope,
    takeover: bool,
}

struct Job {
    ticket: Ticket,
    params: Value,
    bytes: usize,
    received: Instant,
    deadline: Option<Instant>,
}

impl Job {
    fn expired(&self) -> bool {
        self.deadline
            .is_some_and(|deadline| deadline <= Instant::now())
    }

    fn log_wait(&self, outcome: &'static str) {
        tracing::debug!(
            target: "sahasra_mcp::scheduler",
            wait_us = self.received.elapsed().as_micros(),
            outcome,
            "MCP queue wait"
        );
    }

    fn not_dispatched(&self, code: i32, reason: &'static str) -> Value {
        self.log_wait(reason);
        let mut frame = jsonrpc_error(&self.ticket.id, code, reason);
        frame["error"]["data"] = json!({"execution": "not_dispatched"});
        frame
    }

    fn timed_out(&self) -> Value {
        self.not_dispatched(-32_002, "MCP queue timeout before dispatch")
    }
}

struct Scheduler {
    config: McpConfig,
    base: DaemonClient,
    client: DaemonClient,
    limit: usize,
    configured_limit: usize,
    healthy_completions: usize,
    pending: VecDeque<Job>,
    running: HashMap<Id, Ticket>,
    workers: JoinSet<Value>,
    // Names can even look like IDs ("h2"). Never cache a name -> ID mapping.
    // Only daemon-confirmed exact IDs may overlap, and only within this session.
    exact: HashSet<String>,
    lookup: JoinSet<HashSet<String>>,
    attempted_lookup: bool,
}

enum Next {
    Run(usize),
    Resolve,
    Wait,
}

fn looks_like_id(hand: &str) -> bool {
    hand.strip_prefix('h')
        .is_some_and(|seq| !seq.is_empty() && seq.bytes().all(|b| b.is_ascii_digit()))
}

async fn roster(client: DaemonClient, config: McpConfig) -> HashSet<String> {
    let Ok(Ok(hands)) = timeout(Duration::from_secs(1), client.scheduling_roster()).await else {
        // No identity proof: retain serial scheduling, never guess by syntax.
        return HashSet::new();
    };
    hands
        .into_iter()
        .filter(|hand| config.is_enclave_allowed(&hand.enclave))
        .map(|hand| hand.hand_id.to_string())
        .collect()
}

impl Scheduler {
    fn new(config: McpConfig, base: &DaemonClient, limit: usize) -> Self {
        let mut base = base.clone().with_caller_source("mcp_agent");
        if let Some(name) = &config.client_name {
            base = base.with_client_name(name);
        }
        Self {
            config,
            client: base.clone(),
            base,
            limit,
            configured_limit: limit,
            healthy_completions: 0,
            pending: VecDeque::new(),
            running: HashMap::new(),
            workers: JoinSet::new(),
            exact: HashSet::new(),
            lookup: JoinSet::new(),
            attempted_lookup: false,
        }
    }

    fn receive(&mut self, raw: &[u8]) -> Option<Value> {
        if raw.len() > MAX_FRAME {
            return Some(jsonrpc_error(
                &Value::Null,
                -32_600,
                "MCP frame exceeds 4 MiB",
            ));
        }
        if raw.iter().all(u8::is_ascii_whitespace) {
            return None;
        }
        let received = Instant::now();
        let mut frame = match parse_raw_frame(raw) {
            Ok(frame) => frame,
            Err(error) => return Some(error),
        };
        // Missing ID is a notification. Explicit null is a request.
        if frame.get("id").is_none() {
            if frame["method"] == "notifications/cancelled" {
                self.cancel(&frame["params"]["requestId"]);
            }
            return None;
        }
        let id = frame["id"].take();
        let params = frame.get_mut("params").map(Value::take).unwrap_or_default();
        let (scope, deadline) = match frame["method"].as_str().unwrap_or_default() {
            "initialize" => (Scope::Initialize, None),
            "tools/call" => {
                let ms = match params["_meta"].get(QUEUE_TIMEOUT) {
                    None => 5_000,
                    Some(raw_ms) => match raw_ms.as_u64() {
                        Some(ms @ 0..=60_000) => ms,
                        _ => {
                            return Some(jsonrpc_error(
                                &id,
                                -32_602,
                                "sahasra/queue_timeout_ms must be an integer in 0..=60000",
                            ));
                        }
                    },
                };
                (
                    Scope::classify(&params, &self.config),
                    Some(received + Duration::from_millis(ms)),
                )
            }
            "ping" => return Some(jsonrpc_ok(&id, &json!({}))),
            "tools/list" => {
                return Some(jsonrpc_ok(
                    &id,
                    &json!({
                        "tools": tool_definitions_for_config(&self.config),
                    }),
                ));
            }
            other => {
                return Some(jsonrpc_error(
                    &id,
                    -32_601,
                    &format!("Method not found: `{other}`"),
                ));
            }
        };
        let takeover = matches!(scope, Scope::Hand(_)) && params["name"] == "hand_request_takeover";
        let job = Job {
            ticket: Ticket {
                id,
                scope,
                takeover,
            },
            params,
            bytes: raw.len(),
            received,
            deadline,
        };
        if job.expired() {
            return Some(job.timed_out());
        }
        // Reserve room for one takeover even under sustained ordinary load.
        let reserve = usize::from(!takeover);
        if self.pending.len() >= MAX_QUEUED - reserve
            || self.pending.iter().map(|p| p.bytes).sum::<usize>() + job.bytes
                > MAX_QUEUED_BYTES - reserve * MAX_FRAME
            || (matches!(job.ticket.scope, Scope::Hand(_))
                && self
                    .pending
                    .iter()
                    .filter(|p| p.ticket.scope == job.ticket.scope)
                    .count()
                    >= MAX_PER_HAND - reserve)
        {
            return Some(job.not_dispatched(-32_001, "MCP queue full before dispatch"));
        }
        self.pending.push_back(job);
        None
    }

    fn cancel(&mut self, id: &Value) {
        // MCP forbids cancelling initialize. Never abort a dispatched write or
        // report a cancellation if completion is unknown.
        if !(id.is_string() || id.is_number())
            || self.running.values().any(|ticket| ticket.id == *id)
        {
            return;
        }
        if let Some(index) = self
            .pending
            .iter()
            .position(|job| job.ticket.id == *id && job.ticket.scope != Scope::Initialize)
            && let Some(cancelled) = self.pending.remove(index)
        {
            cancelled.log_wait("cancelled");
        }
    }

    fn next(&self) -> Next {
        if self.running.len() >= self.limit || self.pending.is_empty() {
            return Next::Wait;
        }
        let mut busy = HashSet::new();
        let mut ids = HashSet::new();
        for ticket in self.running.values() {
            let Scope::Hand(hand) = &ticket.scope else {
                return Next::Wait;
            };
            busy.insert(hand);
            ids.insert(&ticket.id);
        }
        // A call dispatched as a name remains a barrier for its entire life.
        // A later roster could contain a newly allocated ID with that spelling.
        if busy.iter().any(|hand| !self.exact.contains(*hand)) {
            return Next::Wait;
        }
        // With tiny limits, retain FIFO admission so a stream of takeovers
        // cannot starve normal calls. Otherwise dedicate one lane to takeover.
        let priority = self.limit >= 3 && !self.running.values().any(|ticket| ticket.takeover);
        let reserved = usize::from(priority);
        let mut ready = None;
        for (index, job) in self.pending.iter().enumerate() {
            // A client that reuses an outstanding ID must not receive two
            // indistinguishable tool replies in reverse order.
            if !ids.insert(&job.ticket.id) {
                break;
            }
            let Scope::Hand(hand) = &job.ticket.scope else {
                // Nothing may pass a lifecycle/global request, including takeovers.
                if index == 0 && self.running.is_empty() {
                    return Next::Run(index);
                }
                break;
            };
            if !busy.insert(hand) {
                continue;
            }
            if !self.exact.contains(hand) {
                // Resolve a cold hN *before* its first dispatch. A name is not
                // allowed to become an exact ID retroactively while in flight.
                if !self.lookup.is_empty() {
                    break;
                }
                if index == 0 && self.running.is_empty() {
                    return Next::Run(index);
                }
                if looks_like_id(hand) && ready.is_none() && !self.attempted_lookup {
                    return Next::Resolve;
                }
                break;
            }
            if priority && job.ticket.takeover {
                return Next::Run(index);
            }
            if self.running.len() < self.limit - reserved {
                ready.get_or_insert(index);
            }
        }
        ready.map_or(Next::Wait, Next::Run)
    }

    fn start_lookup(&mut self) {
        self.attempted_lookup = true;
        self.lookup
            .spawn(roster(self.client.clone(), self.config.clone()));
    }

    fn client_for(&mut self, scope: &Scope) -> DaemonClient {
        let Scope::Hand(hand) = scope else {
            return self.client.clone();
        };
        if self.exact.contains(hand) {
            return self.client.clone().with_exact_hand();
        }
        if self.attempted_lookup || !looks_like_id(hand) {
            return self.client.clone();
        }
        // The first cold call runs exclusively until it reaches its transport
        // boundary. Invalid arguments drop the receiver without a daemon call.
        self.attempted_lookup = true;
        let ready = Arc::new(Notify::new());
        let (send, recv) = watch::channel(None);
        let pending = self
            .client
            .clone()
            .with_pending_hand(Arc::clone(&ready), recv);
        let hand = hand.clone();
        let client = self.client.clone();
        let config = self.config.clone();
        self.lookup.spawn(async move {
            tokio::select! {
                () = ready.notified() => {},
                () = send.closed() => return HashSet::new(),
            }
            let hands = roster(client, config).await;
            let _ = send.send(Some(hands.contains(&hand)));
            hands
        });
        pending
    }

    fn dispatch(&mut self, index: usize) -> Option<Value> {
        let job = self.pending.remove(index)?;
        if job.expired() {
            return Some(job.timed_out());
        }
        if !matches!(job.ticket.scope, Scope::Hand(_)) {
            // A lookup started before a lifecycle change cannot update the new roster.
            self.lookup = JoinSet::new();
            self.attempted_lookup = false;
            if job.ticket.scope != Scope::Create {
                self.exact.clear();
            }
        }
        if job.ticket.scope == Scope::Initialize {
            let mut client = self.base.clone();
            let response =
                handle_initialize(&job.ticket.id, &job.params, &self.config, &mut client);
            if response.get("error").is_none() {
                self.client = client;
            }
            return Some(response);
        }
        let ticket = job.ticket.clone();
        let client = self.client_for(&ticket.scope);
        let config = self.config.clone();
        let task = self.workers.spawn(async move {
            // Recheck after scheduling. Do not apply a request timeout to a
            // dispatched tool: its write may already have reached the browser.
            if job.expired() {
                return job.timed_out();
            }
            job.log_wait("dispatched");
            let call = handle_tools_call(&job.ticket.id, &job.params, &config, &client);
            if let Some(deadline) = job.deadline
                && job.params["_meta"].get(QUEUE_TIMEOUT).is_some()
            {
                WRITE_DEADLINE.scope(deadline, call).await
            } else {
                call.await
            }
        });
        self.running.insert(task.id(), ticket);
        None
    }

    // Only react to typed budget signals from the daemon, never to page text.
    // Slow down admission while already dispatched calls drain. A successful
    // streak opens one more slot at a time, without replaying the failed call.
    fn observe_budget(&mut self, scope: &Scope, result: &Value) {
        let mut ceiling = self.limit;
        let failed = result["isError"] == true;
        if failed || matches!(scope, Scope::List) {
            let body = result["content"][0]["text"]
                .as_str()
                .and_then(|text| serde_json::from_str::<Value>(text).ok());
            if let Some(reply) = body {
                if failed && reply["code"] == "BUDGET_EXCEEDED" {
                    ceiling = self.limit.div_ceil(2);
                } else if !failed && matches!(scope, Scope::List) {
                    match reply["budget"]["watermark"].as_str() {
                        Some("hard") => {
                            self.healthy_completions = 0;
                            ceiling = 1;
                        }
                        Some("soft") => {
                            self.healthy_completions = 0;
                            ceiling = self.limit.min(self.configured_limit.div_ceil(2));
                        }
                        _ => {}
                    }
                }
            }
        }
        if failed || ceiling < self.limit {
            self.healthy_completions = 0;
        } else if matches!(scope, Scope::Hand(_))
            && self.limit < self.configured_limit
            && result["isError"] == false
        {
            self.healthy_completions += 1;
            if self.healthy_completions >= 8 {
                ceiling += 1;
                self.healthy_completions = 0;
            }
        }
        if ceiling != self.limit {
            tracing::debug!(target:"sahasra_mcp::scheduler", previous = self.limit, current = ceiling, "MCP admission limit changed");
            self.limit = ceiling;
        }
    }

    fn complete(&mut self, result: Result<(Id, Value), JoinError>) -> Option<Value> {
        let (ticket, response) = match result {
            Ok((id, response)) => (self.running.remove(&id)?, response),
            Err(err) => {
                let ticket = self.running.remove(&err.id())?;
                self.attempted_lookup = false;
                self.lookup = JoinSet::new();
                return Some(jsonrpc_error(
                    &ticket.id,
                    -32_603,
                    "MCP worker failed; outcome unknown",
                ));
            }
        };
        self.observe_budget(&ticket.scope, &response["result"]);
        if let Scope::Hand(hand) = &ticket.scope
            && (!self.exact.contains(hand) || response["result"]["isError"] != false)
            && self.lookup.is_empty()
        {
            // Failed page operations do not invalidate unrelated IDs. Preserve
            // the binding of a stale ID until an explicit lifecycle refresh.
            self.attempted_lookup = false;
        }
        if matches!(ticket.scope, Scope::Create | Scope::List) {
            // Reuse the already filtered hand_create/hand_list response. Do not
            // issue an extra daemon request for the common create -> act path.
            let result = &response["result"];
            let body = result["content"][0]["text"]
                .as_str()
                .filter(|_| result["isError"] == false)
                .and_then(|text| serde_json::from_str::<Value>(text).ok());
            if let Some(data) = body {
                if ticket.scope == Scope::Create
                    && let Some(name) = data["name"].as_str()
                {
                    // This client intentionally created a name. Its spelling may
                    // match an ID another client just closed. Resolve it anew.
                    self.exact.remove(name);
                }
                let hands = data["hands"]
                    .as_array()
                    .map_or(std::slice::from_ref(&data), Vec::as_slice);
                self.exact.extend(
                    hands
                        .iter()
                        .filter_map(|hand| hand["hand_id"].as_str().map(String::from)),
                );
            }
        }
        Some(response)
    }
}

pub(super) async fn serve<R: AsyncBufRead + Unpin, W: AsyncWrite + Unpin>(
    input: R,
    output: W,
    config: McpConfig,
    base: &DaemonClient,
) -> Result<(), CliError> {
    let limit = std::env::var("SAHASRA_MCP_MAX_IN_FLIGHT")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|n| (1..=32).contains(n))
        .unwrap_or(8);
    run(input, output, Scheduler::new(config, base, limit)).await
}

async fn run<R: AsyncBufRead + Unpin, W: AsyncWrite + Unpin>(
    mut input: R,
    mut output: W,
    mut scheduler: Scheduler,
) -> Result<(), CliError> {
    let mut line = Vec::new();
    let mut eof = false;
    loop {
        if let Some(index) = scheduler.pending.iter().position(Job::expired)
            && let Some(job) = scheduler.pending.remove(index)
        {
            write_frame(&mut output, job.timed_out()).await?;
            continue;
        }
        match scheduler.next() {
            Next::Run(index) => {
                if let Some(response) = scheduler.dispatch(index) {
                    write_frame(&mut output, response).await?;
                }
                continue;
            }
            Next::Resolve => scheduler.start_lookup(),
            Next::Wait => {}
        }
        if scheduler.running.is_empty() && scheduler.pending.is_empty() {
            if eof {
                return Ok(());
            }
            scheduler.attempted_lookup = false;
            if !scheduler.lookup.is_empty() {
                scheduler.lookup = JoinSet::new();
            }
        }
        let deadline = scheduler
            .pending
            .iter()
            .filter_map(|job| job.deadline)
            .min();
        let response = tokio::select! {
            result = read_frame(&mut input, &mut line), if !eof => {
                eof = !result.map_err(|err| CliError::Runtime(format!("failed reading MCP stdin: {err}")))?;
                let response = (!eof).then(|| scheduler.receive(&line)).flatten();
                line.clear();
                response
            },
            Some(result) = scheduler.workers.join_next_with_id(), if !scheduler.workers.is_empty() => {
                scheduler.complete(result)
            },
            Some(result) = scheduler.lookup.join_next(), if !scheduler.lookup.is_empty() => {
                scheduler.exact.extend(result.unwrap_or_default());
                None
            },
            () = sleep_until(deadline.unwrap_or_else(Instant::now)), if deadline.is_some() => None,
        };
        if let Some(response) = response {
            write_frame(&mut output, response).await?;
        }
    }
}

// Unlike read_line, this can lose a select race halfway through a UTF-8 code
// point without losing any input. Discard oversized frames through their newline.
async fn read_frame<R: AsyncBufRead + Unpin>(
    input: &mut R,
    line: &mut Vec<u8>,
) -> std::io::Result<bool> {
    loop {
        let buf = input.fill_buf().await?;
        if buf.is_empty() {
            return Ok(!line.is_empty());
        }
        let end = buf.iter().position(|byte| *byte == b'\n');
        let len = end.unwrap_or(buf.len());
        line.extend_from_slice(&buf[..len.min(MAX_FRAME + 1 - line.len())]);
        input.consume(len + usize::from(end.is_some()));
        if end.is_some() {
            return Ok(true);
        }
    }
}

async fn write_frame<W: AsyncWrite + Unpin>(
    output: &mut W,
    response: Value,
) -> Result<(), CliError> {
    let mut encoded = serde_json::to_vec(&response).map_err(|err| {
        CliError::Runtime(format!("failed serializing MCP JSON-RPC response: {err}"))
    })?;
    encoded.push(b'\n');
    output
        .write_all(&encoded)
        .await
        .map_err(|err| CliError::Runtime(format!("failed writing MCP stdout: {err}")))?;
    output
        .flush()
        .await
        .map_err(|err| CliError::Runtime(format!("failed flushing MCP stdout: {err}")))
}
