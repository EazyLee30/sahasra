#![allow(clippy::unwrap_used, clippy::expect_used)]

use tokio::io::{AsyncReadExt as _, BufReader, DuplexStream, Lines, duplex};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

use super::*;

fn action(id: usize, hand: &str) -> Value {
    json!({"id": id, "jsonrpc": "2.0", "method": "tools/call",
    "params": {"name": "hand_act", "arguments": {
        "hand_id": hand, "action":"click", "ref":format!("@{}:e1",hand.trim())
    }}})
}

fn cancel(id: usize) -> Value {
    json!({"method": "notifications/cancelled", "params": {"requestId": id}})
}

fn takeover(id: usize, hand: &str) -> Value {
    json!({"id": id, "method": "tools/call", "params": {
        "name":"hand_request_takeover", "arguments":{"hand_id":hand}
    }})
}

fn summary(id: &str, name: &str) -> Value {
    json!({"hand_id":id, "name":name, "enclave":"default", "state":"running",
        "kind":"browser", "engine_mode":"full", "engine":"chromium", "interaction_mode":"headless",
        "url":null, "title":null, "rss_mb":0, "pid":null, "snapshot_rev":0,
        "created_at":"2026-01-01T00:00:00Z", "updated_at":"2026-01-01T00:00:00Z"})
}

// The test controls when each daemon response is sent. Holding a socket open
// proves real overlap without relying on relative sleep times or network speed.
struct Bridge {
    input: DuplexStream,
    output: Lines<BufReader<DuplexStream>>,
    worker: JoinHandle<Result<(), CliError>>,
    daemon: TcpListener,
}

impl Bridge {
    async fn new() -> Self {
        Self::with_config(McpConfig::default()).await
    }

    async fn with_config(config: McpConfig) -> Self {
        let daemon = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = DaemonClient::new(format!("http://{}", daemon.local_addr().unwrap()));
        let scheduler = Scheduler::new(config, &client, 4);
        let (input, reader) = duplex(4096);
        // Short writes force the single stdout owner to serialize whole frames.
        let (writer, output) = duplex(31);
        let worker = tokio::spawn(run(BufReader::new(reader), writer, scheduler));
        Self {
            input,
            output: BufReader::new(output).lines(),
            worker,
            daemon,
        }
    }

    async fn send(&mut self, frame: &Value) {
        self.input
            .write_all(format!("{frame}\n").as_bytes())
            .await
            .unwrap();
    }

    async fn response(&mut self, id: usize) -> Value {
        let line = self.output.next_line().await.unwrap().unwrap();
        let frame: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(frame["jsonrpc"], "2.0");
        assert_eq!(frame["id"], id, "{frame}");
        frame
    }

    async fn request(&self, expected: &str, label: Option<&str>) -> TcpStream {
        self.request_and_pin(expected, label).await.0
    }

    async fn roster(&self, hands: Value, label: Option<&str>) {
        let socket = self
            .request("GET /v1/hands?refresh_usage=false", label)
            .await;
        reply(socket, hands).await;
    }

    async fn request_and_pin(&self, expected: &str, label: Option<&str>) -> (TcpStream, bool) {
        let (socket, _) = self.daemon.accept().await.unwrap();
        let mut reader = BufReader::new(socket);
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        assert_eq!(line.trim_end(), format!("{expected} HTTP/1.1"));
        let mut length = 0;
        let mut client = None;
        let mut pinned = false;
        loop {
            line.clear();
            reader.read_line(&mut line).await.unwrap();
            if line.trim().is_empty() {
                break;
            }
            let (key, value) = line.split_once(':').unwrap();
            if key.eq_ignore_ascii_case("Content-Length") {
                length = value.trim().parse().unwrap();
            } else if key.eq_ignore_ascii_case("X-Sahasra-Client") {
                client = Some(value.trim().to_owned());
            } else if key.eq_ignore_ascii_case("X-Sahasra-Exact-Hand") {
                pinned = value.trim() == "1";
            }
        }
        assert_eq!(client.as_deref(), label);
        reader.read_exact(&mut vec![0; length]).await.unwrap();
        (reader.into_inner(), pinned)
    }

    async fn finish(mut self) {
        self.input.shutdown().await.unwrap();
        assert_eq!(self.output.next_line().await.unwrap(), None);
        self.worker.await.unwrap().unwrap();
    }
}

async fn reply(mut socket: TcpStream, data: Value) {
    let body = json!({"ok":true,"data":data}).to_string();
    let raw = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    socket.write_all(raw.as_bytes()).await.unwrap();
    socket.shutdown().await.unwrap();
}

async fn applied(socket: TcpStream, hand: &str) {
    reply(
        socket,
        json!({"hand_id":hand, "applied":1, "url":"about:blank", "snapshot_rev":1}),
    )
    .await;
}

#[tokio::test]
async fn operation_lookup_checks_original_scope_even_after_close() {
    timeout(Duration::from_secs(5), async {
        let mut bridge = Bridge::with_config(McpConfig {
            enclave_allow: vec!["work".into()],
            read_only: true,
            ..Default::default()
        }).await;
        for (id, scope, denied) in [(1, Some("work"), false), (2, Some("other"), true), (3, None, true)] {
            bridge.send(&json!({"id": id, "method":"tools/call","params":{
                "name":"hand_inspect","arguments":{"hand_id":"reused","kind":"operation","operation_id":"save-1"}
            }})).await;
            let request = bridge.request("GET /v1/hands/reused/operations/save-1", None).await;
            reply(request, json!({"operation_id":"save-1","outcome":"partial","completed_steps":2,"enclave":scope})).await;
            let frame = bridge.response(id).await;
            assert_eq!(frame["result"]["isError"], denied);
            let text = frame["result"]["content"][0]["text"].as_str().unwrap();
            assert_eq!(text.contains("completed_steps"), !denied);
        }
        bridge.finish().await;
    }).await.unwrap();
}

#[tokio::test]
async fn cold_ids_overlap_same_hand_is_fifo_and_eof_drains() {
    timeout(Duration::from_secs(5), async {
        let mut bridge = Bridge::new().await;
        bridge.send(&action(1, "h1")).await;
        bridge
            .roster(json!([summary("h1", "one"), summary("h2", "two")]), None)
            .await;
        let (first, pinned) = bridge.request_and_pin("POST /v1/hands/h1/act", None).await;
        assert!(pinned);
        bridge.send(&action(2, " h1 ")).await;
        bridge.send(&action(3, "h2")).await;
        bridge.input.shutdown().await.unwrap();
        let (second, pinned) = bridge.request_and_pin("POST /v1/hands/h2/act", None).await;
        assert!(pinned);
        applied(second, "h2").await;
        assert_eq!(bridge.response(3).await["result"]["isError"], false);
        applied(first, "h1").await;
        assert_eq!(bridge.response(1).await["result"]["isError"], false);
        let last = bridge.request("POST /v1/hands/h1/act", None).await;
        applied(last, "h1").await;
        assert_eq!(bridge.response(2).await["result"]["isError"], false);
        bridge.finish().await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_rejected_peer_does_not_serialize_an_unrelated_hand() {
    timeout(Duration::from_secs(5), async {
        let mut bridge = Bridge::new().await;
        bridge.send(&action(1, "h1")).await;
        bridge
            .roster(
                json!([
                    summary("h1", "one"),
                    summary("h2", "two"),
                    summary("h3", "three")
                ]),
                None,
            )
            .await;
        let held = bridge.request("POST /v1/hands/h1/act", None).await;
        let mut invalid = action(2, "h2");
        invalid["params"]["arguments"]["button"] = json!("invalid");
        bridge.send(&invalid).await;
        assert_eq!(bridge.response(2).await["result"]["isError"], true);
        bridge.send(&action(3, "h3")).await;
        let (other, pinned) = bridge.request_and_pin("POST /v1/hands/h3/act", None).await;
        assert!(pinned);
        applied(other, "h3").await;
        assert_eq!(bridge.response(3).await["result"]["isError"], false);
        applied(held, "h1").await;
        bridge.response(1).await;
        bridge.finish().await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn cancelled_and_expired_writes_never_dispatch_in_flight_writes_finish() {
    timeout(Duration::from_secs(5), async {
        let mut bridge = Bridge::new().await;
        bridge.send(&action(1, "h1")).await;
        bridge.roster(json!([summary("h1", "one")]), None).await;
        let first = bridge.request("POST /v1/hands/h1/act", None).await;
        bridge.send(&cancel(1)).await;
        bridge.send(&action(2, "h1")).await;
        bridge.send(&cancel(2)).await;
        let mut expires = action(3, "h1");
        expires["params"]["_meta"][QUEUE_TIMEOUT] = json!(15);
        bridge.send(&expires).await;
        let error = bridge.response(3).await;
        assert_eq!(error["error"]["code"], -32_002);
        assert_eq!(error["error"]["data"]["execution"], "not_dispatched");
        bridge.send(&json!({"id":4,"method":"ping"})).await;
        assert_eq!(bridge.response(4).await["result"], json!({}));
        applied(first, "h1").await;
        assert_eq!(bridge.response(1).await["result"]["isError"], false);
        bridge.finish().await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn id_shaped_alias_serializes_and_initialize_resets_client_identity() {
    timeout(Duration::from_secs(5), async {
        let mut bridge = Bridge::new().await;
        bridge.send(&json!({"id":0,"method":"initialize","params":{"clientInfo":{"name":"old-client"}}})).await;
        bridge.response(0).await;
        bridge.send(&action(1,"h1")).await;
        bridge.roster(json!([summary("h1","h2")]),Some("old-client")).await;
        let first = bridge.request("POST /v1/hands/h1/act",Some("old-client")).await;
        bridge.send(&action(2,"h2")).await;
        bridge.send(&json!({"id":3,"method":"initialize"})).await;
        bridge.send(&cancel(3)).await;
        bridge.send(&action(4,"h1")).await;
        bridge.send(&json!({"id":5,"method":"ping"})).await;
        bridge.response(5).await;
        applied(first,"h1").await;
        bridge.response(1).await;
        let (alias,pinned) = bridge.request_and_pin("POST /v1/hands/h2/act",Some("old-client")).await;
        assert!(!pinned);
        applied(alias,"h1").await;
        bridge.response(2).await;
        bridge.response(3).await;
        bridge.roster(json!([summary("h1","h2")]),None).await;
        let reset = bridge.request("POST /v1/hands/h1/act",None).await;
        applied(reset,"h1").await;
        bridge.response(4).await;
        bridge.finish().await;
    }).await.unwrap();
}

fn scheduler() -> Scheduler {
    let mut scheduler = Scheduler::new(McpConfig::default(), &DaemonClient::new("unused"), 3);
    scheduler
        .exact
        .extend(["h1", "h2", "h3", "h4"].map(String::from));
    scheduler
}

fn enqueue(s: &mut Scheduler, frame: &Value) {
    assert_eq!(s.receive(frame.to_string().as_bytes()), None);
}

// Simulate an already-started task without invoking the daemon in queue policy tests.
fn start(s: &mut Scheduler, index: usize) {
    assert!(matches!(s.next(),Next::Run(i) if i == index));
    let task = s.workers.spawn(std::future::pending());
    let job = s.pending.remove(index).unwrap();
    s.running.insert(task.id(), job.ticket);
}

#[tokio::test]
async fn takeover_has_reserved_capacity_but_cannot_pass_a_predecessor() {
    let mut s = scheduler();
    enqueue(&mut s, &action(1, "h1"));
    start(&mut s, 0);
    enqueue(&mut s, &action(2, "h2"));
    start(&mut s, 0);
    enqueue(&mut s, &action(3, "h3"));
    enqueue(&mut s, &takeover(4, "h3"));
    assert!(matches!(s.next(), Next::Wait));
    enqueue(&mut s, &takeover(5, "h4"));
    start(&mut s, 2);
    assert!(matches!(s.next(), Next::Wait));
    assert_eq!(s.running.len(), s.limit);
    s.running.retain(|_, t| t.id != 1);
    start(&mut s, 0);
    assert!(matches!(s.next(), Next::Wait));
}

#[tokio::test]
async fn lifecycle_fences_and_unknown_aliases_block_later_requests() {
    let mut s = scheduler();
    enqueue(&mut s, &action(1, "h1"));
    start(&mut s, 0);
    enqueue(&mut s, &action(2, "h9"));
    enqueue(&mut s, &takeover(3, "h2"));
    assert!(matches!(s.next(), Next::Resolve));
    s.attempted_lookup = true;
    assert!(matches!(s.next(), Next::Wait));
    s.pending.clear();
    for name in [
        "hand_close",
        "hand_migrate",
        "hand_hibernate",
        "sahasra_system_reload",
        "hand_create",
    ] {
        enqueue(
            &mut s,
            &json!({"id": 2, "method":"tools/call", "params":{"name":name,"arguments":{"hand_id":"h2"}}}),
        );
        enqueue(&mut s, &takeover(3, "h3"));
        assert!(matches!(s.next(), Next::Wait), "{name}");
        s.pending.clear();
    }
    enqueue(&mut s, &action(1, "h2"));
    assert!(matches!(s.next(), Next::Wait));
}

#[test]
fn pressure_reduces_admission_and_recovers_gradually_without_replay() {
    let mut s = Scheduler::new(McpConfig::default(), &DaemonClient::new("unused"), 8);
    let hand = Scope::Hand("h1".into());
    let result = |failed, body: Value| {
        json!({
            "isError": failed, "content": [{"type": "text", "text": body.to_string()}]
        })
    };
    s.observe_budget(
        &hand,
        &result(false, json!({"budget":{"watermark":"hard"}})),
    );
    assert_eq!(
        s.limit, 8,
        "arbitrary browser content must not control admission"
    );
    s.observe_budget(
        &Scope::List,
        &result(false, json!({"budget":{"watermark":"soft"}})),
    );
    assert_eq!(s.limit, 4);
    s.observe_budget(&hand, &result(true, json!({"code":"BUDGET_EXCEEDED"})));
    assert_eq!(s.limit, 2);
    s.observe_budget(
        &Scope::List,
        &result(false, json!({"budget":{"watermark":"hard"}})),
    );
    assert_eq!(s.limit, 1);
    for _ in 0..7 {
        s.observe_budget(&hand, &result(false, json!({})));
    }
    assert_eq!(s.limit, 1);
    s.observe_budget(
        &Scope::List,
        &result(false, json!({"budget":{"watermark":"hard"}})),
    );
    for _ in 0..7 {
        s.observe_budget(&hand, &result(false, json!({})));
    }
    assert_eq!(s.limit, 1, "pressure restarts the recovery streak");
    s.observe_budget(&hand, &result(false, json!({})));
    assert_eq!(s.limit, 2);
    for _ in 0..80 {
        s.observe_budget(&hand, &result(false, json!({})));
    }
    assert_eq!(s.limit, 8);
    assert!(s.pending.is_empty());
}

#[test]
fn pending_limits_reserve_control_and_each_hand_gets_a_turn() {
    let mut s = scheduler();
    for id in 1..MAX_PER_HAND {
        enqueue(&mut s, &action(id, "h1"));
    }
    let rejected = s.receive(action(100, "h1").to_string().as_bytes()).unwrap();
    assert_eq!(rejected["error"]["code"], -32_001);
    assert_eq!(rejected["error"]["data"]["execution"], "not_dispatched");
    enqueue(&mut s, &takeover(101, "h1"));
    enqueue(&mut s, &action(102, "h2"));
    enqueue(&mut s, &cancel(1));
    enqueue(&mut s, &cancel(101));
    enqueue(&mut s, &action(103, "h1"));
    for id in 0..(MAX_QUEUED - MAX_PER_HAND - 1) {
        enqueue(&mut s, &action(200 + id, &format!("other-{id}")));
    }
    assert_eq!(s.pending.len(), MAX_QUEUED - 1);
    let rejected = s.receive(action(300, "h3").to_string().as_bytes()).unwrap();
    assert_eq!(rejected["error"]["code"], -32_001);
    enqueue(&mut s, &takeover(301, "h3"));
    assert_eq!(s.pending.len(), MAX_QUEUED);
    enqueue(&mut s, &cancel(301));
    assert_eq!(s.pending.len(), MAX_QUEUED - 1);
}

#[test]
fn invalid_or_zero_queue_budget_never_dispatches() {
    let mut s = scheduler();
    let mut call = action(1, "h1");
    for budget in [
        json!(-1),
        json!(0.5),
        json!(60001),
        json!(null),
        json!("1"),
        json!(0),
    ] {
        call["params"]["_meta"][QUEUE_TIMEOUT] = budget.clone();
        let error = s.receive(call.to_string().as_bytes()).unwrap();
        assert_eq!(
            error["error"]["code"],
            if budget == 0 { -32_002 } else { -32_602 }
        );
    }
    assert!(s.pending.is_empty());
}

#[tokio::test]
async fn oversized_and_invalid_utf8_frames_recover_and_last_unterminated_frame_runs() {
    let mut raw = vec![b'x'; MAX_FRAME + 100];
    raw.extend_from_slice(b"\n\xff\n");
    raw.extend_from_slice(
        br#"{"method":"tools/call","params":{"name":"hand_create"}}
{"method":"ping","id":"last"}"#,
    );
    let mut output = Vec::new();
    run(BufReader::new(&raw[..]), &mut output, scheduler())
        .await
        .unwrap();
    let frames: Vec<Value> = String::from_utf8(output)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(frames.len(), 3);
    assert_eq!(frames[0]["error"]["code"], -32_600);
    assert_eq!(frames[1]["error"]["code"], -32_700);
    assert_eq!(frames[2]["id"], "last");
}

#[tokio::test]
async fn created_ids_skip_lookup_but_closed_ids_can_become_aliases() {
    timeout(Duration::from_secs(5), async {
        let mut bridge = Bridge::new().await;
        for (id, hand, name) in [(1, "h1", "one"), (2, "h2", "two")] {
            bridge
                .send(&json!({"id": id, "method":"tools/call",
                "params":{"name":"hand_create","arguments":{"name":name}}}))
                .await;
            let create = bridge.request("POST /v1/hands", None).await;
            reply(create, summary(hand, name)).await;
            assert_eq!(bridge.response(id).await["result"]["isError"], false);
        }
        bridge.send(&action(3, "h1")).await;
        let first = bridge.request("POST /v1/hands/h1/act", None).await;
        bridge.send(&action(4, "h2")).await;
        let second = bridge.request("POST /v1/hands/h2/act", None).await;
        bridge
            .send(&json!({"id":5,"method":"tools/call",
            "params":{"name":"hand_close","arguments":{"hand_id":"h2"}}}))
            .await;
        applied(second, "h2").await;
        bridge.response(4).await;
        applied(first, "h1").await;
        bridge.response(3).await;
        let close = bridge.request("DELETE /v1/hands/h2", None).await;
        reply(close, summary("h2", "two")).await;
        bridge.response(5).await;
        bridge
            .send(&json!({"id":6,"method":"tools/call",
            "params":{"name":"hand_create","arguments":{"name":"h2"}}}))
            .await;
        let create = bridge.request("POST /v1/hands", None).await;
        reply(create, summary("h3", "h2")).await;
        bridge.response(6).await;
        bridge.send(&action(7, "h3")).await;
        let current = bridge.request("POST /v1/hands/h3/act", None).await;
        bridge.send(&action(8, "h2")).await;
        let lookup = bridge
            .request("GET /v1/hands?refresh_usage=false", None)
            .await;
        reply(lookup, json!([summary("h1", "one"), summary("h3", "h2")])).await;
        applied(current, "h3").await;
        bridge.response(7).await;
        let alias = bridge.request("POST /v1/hands/h2/act", None).await;
        applied(alias, "h3").await;
        bridge.response(8).await;
        bridge.finish().await;
    })
    .await
    .unwrap();
}
