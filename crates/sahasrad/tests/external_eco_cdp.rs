//! End-to-end integration tests for external Eco CDP engines (`Obscura`, `Moli`, `Lightpanda`)
//! wired into [`LiveChromiumBackend`].

#[cfg(unix)]
mod unix_external_eco_tests {
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use sahasra_core::{
        ActKind, ActRequest, BrowserEngine, CreateHandRequest, EnclaveConfig, EngineMode,
        ErrorCode, GlobalConfig, HandId, HandState, InteractionMode, SnapshotRequest,
    };
    use sahasra_proto::CookieRecord;
    use sahasrad::{
        ControlPlaneBackend, HibernateRequest, LiveChromiumBackend, MigrateRequest, NavigateAction,
        NavigateRequest, ResumeRequest, ShutdownRequest,
    };

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

    const PROCESS_EXIT_TIMEOUT: Duration = Duration::from_secs(2);

    const MOCK_ECO_CDP_SCRIPT_TEMPLATE: &str = r#"#!/usr/bin/env python3
import base64
import hashlib
import json
import os
import re
import signal
import socket
import struct
import sys
import threading
import urllib.parse

DOM_FALLBACK = __DOM_FALLBACK__
FORBID_CHROMIUM_FLAGS = __FORBID_CHROMIUM_FLAGS__

signal.signal(signal.SIGTERM, lambda *_: os._exit(0))
signal.signal(signal.SIGINT, lambda *_: os._exit(0))

args = sys.argv[1:]
if FORBID_CHROMIUM_FLAGS:
    forbidden = (
        "--user-data-dir",
        "--headless",
        "--remote-debugging-port",
        "--no-first-run",
        "--no-default-browser-check",
        "--disable-background-networking",
        "--disable-gpu",
        "--disable-extensions",
        "--mute-audio",
        "--blink-settings",
    )
    for a in args:
        if any(a.startswith(prefix) for prefix in forbidden):
            sys.exit(77)

port = 0
i = 0
while i < len(args):
    arg = args[i]
    if arg.startswith("--remote-debugging-port="):
        port = int(arg.split("=", 1)[1])
    elif arg.startswith("--port="):
        port = int(arg.split("=", 1)[1])
    elif arg == "--port" and i + 1 < len(args):
        port = int(args[i + 1])
        i += 1
    i += 1

if port <= 0:
    sys.exit(64)

state = {
    "history": [{"id": 1, "url": "about:blank", "title": "Blank"}],
    "current_index": 0,
    "next_entry_id": 2,
    "input_value": "",
    "click_count": 0,
    "last_key": "",
    "cookies": [],
    "local_storage": {},
}
lock = threading.Lock()


def current_page():
    idx = state["current_index"]
    entry = state["history"][idx]
    return entry["url"], entry["title"]


def upsert_cookie(cookie):
    name = cookie.get("name", "")
    domain = cookie.get("domain", "")
    path = cookie.get("path", "/")
    for idx, existing in enumerate(state["cookies"]):
        if (
            existing.get("name") == name
            and existing.get("domain") == domain
            and existing.get("path", "/") == path
        ):
            state["cookies"][idx] = cookie
            return
    state["cookies"].append(cookie)


def recv_exact(conn, n):
    buf = bytearray()
    while len(buf) < n:
        chunk = conn.recv(n - len(buf))
        if not chunk:
            raise EOFError()
        buf.extend(chunk)
    return bytes(buf)


def send_ws_text(conn, write_lock, text):
    data = text.encode("utf-8")
    n = len(data)
    if n < 126:
        hdr = bytes([0x81, n])
    elif n < 65536:
        hdr = struct.pack("!BBH", 0x81, 126, n)
    else:
        hdr = struct.pack("!BBQ", 0x81, 127, n)
    with write_lock:
        conn.sendall(hdr + data)


def build_dom_fallback_nodes():
    return [
        {
            "role": "textbox",
            "name": "Search",
            "value": state["input_value"],
            "focusable": True,
            "hidden": False,
            "ignored": False,
            "backend_dom_node_id": 101,
            "bounds": {"x": 10.0, "y": 10.0, "width": 160.0, "height": 32.0},
        },
        {
            "role": "button",
            "name": f"Submit ({state['click_count']})",
            "value": None,
            "focusable": True,
            "hidden": False,
            "ignored": False,
            "backend_dom_node_id": 102,
            "bounds": {"x": 10.0, "y": 54.0, "width": 120.0, "height": 32.0},
        },
    ]


def build_ax_tree_nodes(title):
    return {
        "nodes": [
            {
                "nodeId": "1",
                "ignored": False,
                "role": {"type": "role", "value": "RootWebArea"},
                "name": {"type": "computedString", "value": title},
            },
            {
                "nodeId": "2",
                "ignored": False,
                "role": {"type": "role", "value": "textbox"},
                "name": {"type": "computedString", "value": "Search"},
                "value": {"type": "string", "value": state["input_value"]},
                "backendDOMNodeId": 101,
                "properties": [
                    {"name": "focusable", "value": {"type": "boolean", "value": True}}
                ],
            },
            {
                "nodeId": "3",
                "ignored": False,
                "role": {"type": "role", "value": "button"},
                "name": {
                    "type": "computedString",
                    "value": f"Submit ({state['click_count']})",
                },
                "backendDOMNodeId": 102,
                "properties": [
                    {"name": "focusable", "value": {"type": "boolean", "value": True}}
                ],
            },
        ]
    }


def handle_eval(expr):
    cur_url, cur_title = current_page()
    if expr == "1 + 1":
        return {"result": {"value": 2}}
    if expr == "typeof document !== 'undefined'":
        return {"result": {"value": True}}
    if expr == "window.location.href":
        return {"result": {"value": cur_url}}
    if expr == "document.title":
        return {"result": {"value": cur_title}}
    if "__sahasraEcoNextId" in expr:
        return {"result": {"value": build_dom_fallback_nodes()}}
    if "const text = " in expr and "findTarget" in expr:
        m = re.search(r'const text = ("(?:\\.|[^"])*");', expr)
        if m:
            state["input_value"] = json.loads(m.group(1))
        return {"result": {"value": {"ok": True}}}
    if "findTarget" in expr and "el.click" in expr:
        state["click_count"] += 1
        return {"result": {"value": {"ok": True}}}
    if "KeyboardEvent" in expr and "const key = " in expr:
        m = re.search(r'const key = ("(?:\\.|[^"])*");', expr)
        if m:
            state["last_key"] = json.loads(m.group(1))
        return {"result": {"value": {"ok": True}}}
    if "Object.entries(window.localStorage)" in expr:
        return {"result": {"value": json.dumps(state["local_storage"])}}
    m_ls_import = re.match(r"^\(\(\) => \{ const entries = (.+); for \(", expr)
    if m_ls_import:
        state["local_storage"].update(json.loads(m_ls_import.group(1)))
        return {"result": {"value": True}}

    m_cookie = re.search(r"""document\.cookie\s*=\s*['"]([^'"]+)['"]""", expr)
    if m_cookie:
        kv = m_cookie.group(1).split(";", 1)[0].strip()
        if "=" in kv:
            c_name, c_val = kv.split("=", 1)
            host = urllib.parse.urlparse(cur_url).hostname or "127.0.0.1"
            upsert_cookie(
                {
                    "name": c_name.strip(),
                    "value": c_val.strip(),
                    "domain": host,
                    "path": "/",
                    "secure": False,
                    "httpOnly": False,
                }
            )
    m_ls_set = re.search(
        r"""localStorage\.setItem\(\s*['"]([^'"]+)['"]\s*,\s*['"]([^'"]*)['"]\s*\)""",
        expr,
    )
    if m_ls_set:
        state["local_storage"][m_ls_set.group(1)] = m_ls_set.group(2)
    return {"result": {"value": "ok"}}


def handle_rpc(method, params):
    with lock:
        if method in (
            "Page.enable",
            "DOM.enable",
            "Accessibility.enable",
            "Runtime.enable",
            "Network.enable",
            "DOM.focus",
            "Input.dispatchKeyEvent",
            "Input.dispatchMouseEvent",
            "Browser.close",
            "Page.reload",
        ):
            return True, {}
        if method == "Page.navigate":
            url = params.get("url", "about:blank")
            title = f"MockTitle {url}"
            state["history"] = state["history"][: state["current_index"] + 1]
            entry_id = state["next_entry_id"]
            state["next_entry_id"] += 1
            state["history"].append({"id": entry_id, "url": url, "title": title})
            state["current_index"] = len(state["history"]) - 1
            return True, {"frameId": "F1", "loaderId": "L1"}
        if method == "Page.getNavigationHistory":
            return True, {
                "currentIndex": state["current_index"],
                "entries": state["history"],
            }
        if method == "Page.navigateToHistoryEntry":
            target_id = params.get("entryId")
            for idx, entry in enumerate(state["history"]):
                if entry["id"] == target_id:
                    state["current_index"] = idx
                    break
            return True, {}
        if method == "Accessibility.getFullAXTree":
            if DOM_FALLBACK:
                return False, {
                    "code": -32601,
                    "message": "Accessibility.getFullAXTree not implemented",
                }
            _, cur_title = current_page()
            return True, build_ax_tree_nodes(cur_title)
        if method == "Network.getCookies":
            return True, {"cookies": state["cookies"]}
        if method == "Network.setCookies":
            for c in params.get("cookies", []):
                upsert_cookie(c)
            return True, {}
        if method == "Runtime.evaluate":
            return True, handle_eval(params.get("expression", ""))
        return False, {"code": -32601, "message": f"method not found: {method}"}


def serve_conn(conn):
    try:
        raw = b""
        while b"\r\n\r\n" not in raw:
            chunk = conn.recv(4096)
            if not chunk:
                return
            raw += chunk
        head = raw.split(b"\r\n\r\n", 1)[0].decode("utf-8", "replace")
        lines = head.split("\r\n")
        path = lines[0].split(" ")[1] if len(lines[0].split(" ")) >= 2 else "/"
        headers = {}
        for line in lines[1:]:
            if ":" in line:
                k, v = line.split(":", 1)
                headers[k.strip().lower()] = v.strip()

        if headers.get("upgrade", "").lower() == "websocket":
            key = headers.get("sec-websocket-key", "")
            acc = base64.b64encode(
                hashlib.sha1(
                    (key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").encode()
                ).digest()
            ).decode()
            conn.sendall(
                (
                    "HTTP/1.1 101 Switching Protocols\r\n"
                    "Upgrade: websocket\r\n"
                    "Connection: Upgrade\r\n"
                    f"Sec-WebSocket-Accept: {acc}\r\n\r\n"
                ).encode()
            )
            wlock = threading.Lock()
            frag_buf = bytearray()
            frag_opcode = None
            while True:
                b1, b2 = recv_exact(conn, 2)
                fin = (b1 & 0x80) != 0
                opcode = b1 & 0x0F
                masked = (b2 & 0x80) != 0
                length = b2 & 0x7F
                if length == 126:
                    length = struct.unpack("!H", recv_exact(conn, 2))[0]
                elif length == 127:
                    length = struct.unpack("!Q", recv_exact(conn, 8))[0]
                mask = recv_exact(conn, 4) if masked else b""
                payload = bytearray(recv_exact(conn, length))
                if masked:
                    for idx in range(length):
                        payload[idx] ^= mask[idx % 4]

                if opcode == 0x8:
                    break
                if opcode == 0x9:
                    with wlock:
                        conn.sendall(bytes([0x8A, 0]))
                    continue
                if opcode == 0xA:
                    continue

                if opcode != 0x0:
                    frag_opcode = opcode
                    frag_buf = payload
                else:
                    frag_buf.extend(payload)

                if not fin:
                    continue

                if frag_opcode == 0x1:
                    req = json.loads(frag_buf.decode("utf-8"))
                    if "id" in req:
                        ok, out = handle_rpc(
                            req.get("method", ""), req.get("params", {})
                        )
                        msg = (
                            {"id": req["id"], "result": out}
                            if ok
                            else {"id": req["id"], "error": out}
                        )
                        send_ws_text(conn, wlock, json.dumps(msg))
        else:
            ws_url = f"ws://127.0.0.1:{port}/devtools/page/1"
            cur_url, cur_title = current_page()
            if path.startswith("/json/version"):
                body = json.dumps(
                    {"Browser": "MockEco/1.0", "webSocketDebuggerUrl": ws_url}
                ).encode()
            else:
                body = json.dumps(
                    [
                        {
                            "id": "1",
                            "type": "page",
                            "url": cur_url,
                            "title": cur_title,
                            "webSocketDebuggerUrl": ws_url,
                        }
                    ]
                ).encode()
            conn.sendall(
                (
                    "HTTP/1.1 200 OK\r\n"
                    "Content-Type: application/json\r\n"
                    f"Content-Length: {len(body)}\r\n"
                    "Connection: close\r\n\r\n"
                ).encode()
                + body
            )
    except Exception:
        pass
    finally:
        conn.close()


srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
srv.bind(("127.0.0.1", port))
srv.listen(16)
while True:
    c, _ = srv.accept()
    threading.Thread(target=serve_conn, args=(c,), daemon=True).start()
"#;

    fn fail(message: impl Into<String>) -> Box<dyn std::error::Error> {
        std::io::Error::other(message.into()).into()
    }

    fn python3_available() -> bool {
        Command::new("python3")
            .arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }

    fn process_is_alive(pid: u32) -> bool {
        Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }

    async fn wait_for_pid_exit(pid: u32, max_wait: Duration) -> bool {
        let deadline = Instant::now() + max_wait;
        loop {
            if !process_is_alive(pid) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    fn write_mock_eco_cdp_script(
        dir: &Path,
        filename: &str,
        dom_fallback: bool,
        forbid_chromium_flags: bool,
    ) -> TestResult<PathBuf> {
        let script_path = dir.join(filename);
        let dom_fallback_py = if dom_fallback { "True" } else { "False" };
        let forbid_flags_py = if forbid_chromium_flags {
            "True"
        } else {
            "False"
        };
        let rendered = MOCK_ECO_CDP_SCRIPT_TEMPLATE
            .replace("__DOM_FALLBACK__", dom_fallback_py)
            .replace("__FORBID_CHROMIUM_FLAGS__", forbid_flags_py);
        std::fs::write(&script_path, rendered)?;
        std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755))?;
        Ok(script_path)
    }

    fn write_crashing_binary(dir: &Path, filename: &str) -> TestResult<PathBuf> {
        let path = dir.join(filename);
        std::fs::write(&path, "#!/bin/sh\nexit 42\n")?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
        Ok(path)
    }

    fn eco_enclave(name: &str, driver: BrowserEngine) -> EnclaveConfig {
        let mut cfg = EnclaveConfig::default_for(name);
        cfg.engine.engine_mode = EngineMode::Eco;
        cfg.engine.driver = driver;
        cfg
    }

    async fn snapshot_textbox_and_button(
        backend: &LiveChromiumBackend,
        hand_id: &HandId,
    ) -> TestResult<(String, Option<String>, String, String)> {
        let snap = backend
            .snapshot(hand_id, SnapshotRequest::default())
            .await?;
        let textbox = snap
            .nodes
            .iter()
            .find(|n| n.role == "textbox")
            .ok_or_else(|| fail("expected textbox node in snapshot"))?;
        let button = snap
            .nodes
            .iter()
            .find(|n| n.role == "button")
            .ok_or_else(|| fail("expected button node in snapshot"))?;
        Ok((
            textbox.handle.clone(),
            textbox.value.clone(),
            button.handle.clone(),
            button.name.clone(),
        ))
    }

    async fn exercise_moli_navigation_and_actions(
        backend: &LiveChromiumBackend,
        hand_id: &HandId,
    ) -> TestResult {
        let nav1 = backend
            .navigate(
                hand_id,
                NavigateRequest {
                    action: NavigateAction::Goto,
                    url: Some("https://moli.example.test/page1".to_owned()),
                },
            )
            .await?;
        assert_eq!(nav1.url, "https://moli.example.test/page1");
        assert_eq!(nav1.title, "MockTitle https://moli.example.test/page1");

        let nav2 = backend
            .navigate(
                hand_id,
                NavigateRequest {
                    action: NavigateAction::Goto,
                    url: Some("https://moli.example.test/page2".to_owned()),
                },
            )
            .await?;
        assert_eq!(nav2.url, "https://moli.example.test/page2");

        let back = backend
            .navigate(
                hand_id,
                NavigateRequest {
                    action: NavigateAction::Back,
                    url: None,
                },
            )
            .await?;
        assert_eq!(back.url, "https://moli.example.test/page1");

        let fwd = backend
            .navigate(
                hand_id,
                NavigateRequest {
                    action: NavigateAction::Forward,
                    url: None,
                },
            )
            .await?;
        assert_eq!(fwd.url, "https://moli.example.test/page2");

        let (textbox_handle, _, button_handle, button_name) =
            snapshot_textbox_and_button(backend, hand_id).await?;
        assert_eq!(button_name, "Submit (0)");

        let act = backend
            .act(
                hand_id,
                ActRequest {
                    actions: vec![
                        ActKind::Type {
                            handle: textbox_handle,
                            text: "hello-moli".to_owned(),
                            submit: false,
                        },
                        ActKind::Click {
                            handle: button_handle,
                        },
                        ActKind::Key {
                            key: "Enter".to_owned(),
                        },
                        ActKind::Eval {
                            expression: "document.cookie = 'moli_tok=secret_1; path=/'; window.localStorage.setItem('ls_moli', 'ok'); 'done'".to_owned(),
                        },
                    ],
                },
            )
            .await?;
        assert_eq!(act.applied, 4);

        let (_, textbox_val, _, button_name_after) =
            snapshot_textbox_and_button(backend, hand_id).await?;
        assert_eq!(textbox_val.as_deref(), Some("hello-moli"));
        assert_eq!(button_name_after, "Submit (1)");
        Ok(())
    }

    #[tokio::test]
    async fn external_eco_moli_e2e_navigate_snapshot_act_cookies_and_delete() -> TestResult {
        if !python3_available() {
            eprintln!("SKIP external_eco_moli_e2e: python3 unavailable");
            return Ok(());
        }

        let tmp = tempfile::tempdir()?;
        let moli_bin = write_mock_eco_cdp_script(tmp.path(), "mock-moli", false, false)?;
        let backend = LiveChromiumBackend::in_memory_with_vault(
            GlobalConfig::default(),
            tmp.path().join("moli.sock").display().to_string(),
        )
        .await?
        .with_enclaves_dir(tmp.path().join("enclaves"))
        .with_disable_external_eco(false)
        .with_eco_binary_override(BrowserEngine::Moli, moli_bin);

        backend
            .register_enclave(eco_enclave("eco-moli", BrowserEngine::Moli))
            .await?;

        let created = backend
            .create_hand(CreateHandRequest {
                name: "moli-worker".to_owned(),
                enclave: "eco-moli".to_owned(),
                url: None,
                engine_mode: EngineMode::Eco,
                engine: None,
                interaction_mode: InteractionMode::Headless,
            })
            .await?;
        let hand_id = created.hand_id.clone();
        assert_eq!(created.engine_mode, EngineMode::Eco);
        assert_eq!(created.engine, BrowserEngine::Moli);
        let pid = created
            .pid
            .ok_or_else(|| fail("expected live PID for external Moli hand"))?;
        assert!(process_is_alive(pid));

        exercise_moli_navigation_and_actions(&backend, &hand_id).await?;

        let injected = backend
            .inject_hand_cookies(
                &hand_id,
                vec![CookieRecord {
                    name: "extra_moli".to_owned(),
                    value: "v2".to_owned(),
                    domain: "moli.example.test".to_owned(),
                    path: "/".to_owned(),
                    secure: false,
                    http_only: false,
                    same_site: Some("Lax".to_owned()),
                    expires: None,
                }],
            )
            .await?;
        assert_eq!(injected, 1);

        let cookies = backend.export_hand_cookies(&hand_id).await?;
        assert!(
            cookies
                .iter()
                .any(|c| c.name == "moli_tok" && c.value == "secret_1")
        );
        assert!(
            cookies
                .iter()
                .any(|c| c.name == "extra_moli" && c.value == "v2")
        );

        let deleted = backend.delete_hand(&hand_id).await?;
        assert_eq!(deleted.state, HandState::Closed);
        assert_eq!(deleted.pid, None);
        assert!(
            wait_for_pid_exit(pid, PROCESS_EXIT_TIMEOUT).await,
            "expected external Moli child pid={pid} to exit after delete_hand"
        );

        backend.shutdown().await;
        Ok(())
    }

    async fn exercise_lightpanda_dom_actions(
        backend: &LiveChromiumBackend,
        hand_id: &HandId,
    ) -> TestResult {
        let (textbox_handle, _, button_handle, _) =
            snapshot_textbox_and_button(backend, hand_id).await?;

        let act = backend
            .act(
                hand_id,
                ActRequest {
                    actions: vec![
                        ActKind::Type {
                            handle: textbox_handle,
                            text: "lp-search".to_owned(),
                            submit: false,
                        },
                        ActKind::Click {
                            handle: button_handle,
                        },
                        ActKind::Eval {
                            expression: "document.cookie = 'lp_sess=abc999; path=/'; window.localStorage.setItem('lp_k', 'lp_v'); 'ok'".to_owned(),
                        },
                    ],
                },
            )
            .await?;
        assert_eq!(act.applied, 3);

        let (_, textbox_val, _, button_name_after) =
            snapshot_textbox_and_button(backend, hand_id).await?;
        assert_eq!(textbox_val.as_deref(), Some("lp-search"));
        assert_eq!(button_name_after, "Submit (1)");
        Ok(())
    }

    #[tokio::test]
    async fn external_eco_lightpanda_dom_fallback_hibernate_resume_and_migrate() -> TestResult {
        if !python3_available() {
            eprintln!("SKIP external_eco_lightpanda_e2e: python3 unavailable");
            return Ok(());
        }

        let tmp = tempfile::tempdir()?;
        let lp_bin = write_mock_eco_cdp_script(tmp.path(), "mock-lightpanda", true, true)?;
        let moli_bin = write_mock_eco_cdp_script(tmp.path(), "mock-moli", false, false)?;

        let backend = LiveChromiumBackend::in_memory_with_vault(
            GlobalConfig::default(),
            tmp.path().join("lp.sock").display().to_string(),
        )
        .await?
        .with_enclaves_dir(tmp.path().join("enclaves"))
        .with_disable_external_eco(false)
        .with_eco_binary_override(BrowserEngine::Lightpanda, lp_bin)
        .with_eco_binary_override(BrowserEngine::Moli, moli_bin);

        backend
            .register_enclave(eco_enclave("eco-lp", BrowserEngine::Lightpanda))
            .await?;

        let created = backend
            .create_hand(CreateHandRequest {
                name: "lp-worker".to_owned(),
                enclave: "eco-lp".to_owned(),
                url: Some("https://lp.example.test/form".to_owned()),
                engine_mode: EngineMode::Eco,
                engine: None,
                interaction_mode: InteractionMode::Headless,
            })
            .await?;
        let hand_id = created.hand_id.clone();
        assert_eq!(created.engine_mode, EngineMode::Eco);
        assert_eq!(created.engine, BrowserEngine::Lightpanda);
        assert_eq!(created.url.as_deref(), Some("https://lp.example.test/form"));
        let lp_pid = created
            .pid
            .ok_or_else(|| fail("expected live PID for external Lightpanda hand"))?;
        assert!(process_is_alive(lp_pid));

        // Verify Accessibility.getFullAXTree (-32601) transparently falls back to DOM extraction.
        exercise_lightpanda_dom_actions(&backend, &hand_id).await?;
        let moli_pid =
            verify_hibernate_resume_and_migrate_to_moli(&backend, &hand_id, lp_pid).await?;

        let shutdown = backend
            .request_shutdown(ShutdownRequest {
                reason: Some("cleanup test".to_owned()),
                force: false,
            })
            .await?;
        assert!(shutdown.shutting_down);
        assert_eq!(shutdown.closed_hands, 1);
        assert!(
            wait_for_pid_exit(moli_pid, PROCESS_EXIT_TIMEOUT).await,
            "expected final Moli child pid={moli_pid} to exit on shutdown"
        );

        Ok(())
    }

    async fn verify_hibernate_resume_and_migrate_to_moli(
        backend: &LiveChromiumBackend,
        hand_id: &HandId,
        lp_pid: u32,
    ) -> TestResult<u32> {
        let hib = backend
            .hibernate_hand(
                hand_id,
                HibernateRequest {
                    reason: Some("sleep lightpanda".to_owned()),
                },
            )
            .await?;
        assert_eq!(hib.state, HandState::Hibernated);
        assert_eq!(hib.cookies_saved, 1);
        assert_eq!(hib.local_storage_keys, 1);
        assert!(
            wait_for_pid_exit(lp_pid, PROCESS_EXIT_TIMEOUT).await,
            "expected Lightpanda child pid={lp_pid} to exit on hibernate"
        );

        let woken = backend.resume(hand_id, ResumeRequest::default()).await?;
        assert_eq!(woken.previous_state, HandState::Hibernated);
        assert_eq!(woken.state, HandState::Running);
        assert!(woken.restored_from_checkpoint);
        assert_eq!(woken.cookies_restored, 1);
        assert_eq!(woken.local_storage_restored, 1);

        let woken_hand = backend.get_hand(hand_id).await?;
        assert_eq!(woken_hand.engine, BrowserEngine::Lightpanda);
        let woken_pid = woken_hand
            .pid
            .ok_or_else(|| fail("expected woken Lightpanda PID"))?;
        assert_ne!(woken_pid, lp_pid);
        assert!(process_is_alive(woken_pid));

        let mig = backend
            .migrate_hand(
                hand_id,
                MigrateRequest {
                    target_mode: EngineMode::Eco,
                    target_engine: Some(BrowserEngine::Moli),
                    reason: Some("switch eco engine".to_owned()),
                },
            )
            .await?;
        assert_eq!(mig.from_mode, EngineMode::Eco);
        assert_eq!(mig.to_mode, EngineMode::Eco);
        assert_eq!(mig.from_engine, BrowserEngine::Lightpanda);
        assert_eq!(mig.to_engine, BrowserEngine::Moli);
        assert!(mig.url_preserved);
        assert_eq!(mig.cookies_migrated, 1);
        assert_eq!(mig.local_storage_migrated, 1);
        assert!(
            wait_for_pid_exit(woken_pid, PROCESS_EXIT_TIMEOUT).await,
            "expected old Lightpanda pid={woken_pid} to exit after migrate"
        );

        let migrated_hand = backend.get_hand(hand_id).await?;
        assert_eq!(migrated_hand.engine, BrowserEngine::Moli);
        let moli_pid = migrated_hand
            .pid
            .ok_or_else(|| fail("expected migrated Moli PID"))?;
        assert_ne!(moli_pid, woken_pid);
        assert!(process_is_alive(moli_pid));

        let migrated_cookies = backend.export_hand_cookies(hand_id).await?;
        assert!(
            migrated_cookies
                .iter()
                .any(|c| c.name == "lp_sess" && c.value == "abc999")
        );

        Ok(moli_pid)
    }

    #[tokio::test]
    async fn external_eco_obscura_selection_and_opt_out() -> TestResult {
        if !python3_available() {
            eprintln!("SKIP external_eco_obscura_selection_and_opt_out: python3 unavailable");
            return Ok(());
        }

        let tmp = tempfile::tempdir()?;
        let obscura_bin = write_mock_eco_cdp_script(tmp.path(), "mock-obscura", false, false)?;

        // 1. Obscura override spawns external CDP server cleanly.
        let obscura_backend = LiveChromiumBackend::in_memory_with_vault(
            GlobalConfig::default(),
            tmp.path().join("obscura.sock").display().to_string(),
        )
        .await?
        .with_enclaves_dir(tmp.path().join("enclaves-obscura"))
        .with_disable_external_eco(false)
        .with_eco_binary_override(BrowserEngine::Obscura, obscura_bin.clone());

        let matrix = obscura_backend.engine_matrix().await?;
        assert_eq!(matrix.default_eco_engine, "obscura");
        assert!(matrix.entry("obscura").is_some_and(|entry| entry.available));

        let explicit_native = obscura_backend
            .create_hand(CreateHandRequest {
                name: "native-with-obscura-installed".to_owned(),
                enclave: "default".to_owned(),
                url: None,
                engine_mode: EngineMode::Eco,
                engine: Some(BrowserEngine::NativeHttpEco),
                interaction_mode: InteractionMode::Headless,
            })
            .await?;
        assert_eq!(explicit_native.engine, BrowserEngine::NativeHttpEco);
        assert_eq!(explicit_native.pid, None);

        let hand = obscura_backend
            .create_hand(CreateHandRequest {
                name: "obscura-live".to_owned(),
                enclave: "default".to_owned(),
                url: None,
                engine_mode: EngineMode::Eco,
                engine: None,
                interaction_mode: InteractionMode::Headless,
            })
            .await?;
        assert_eq!(hand.engine, BrowserEngine::Obscura);
        let obs_pid = hand
            .pid
            .ok_or_else(|| fail("expected live PID for external Obscura hand"))?;
        assert!(process_is_alive(obs_pid));
        obscura_backend.shutdown().await;
        assert!(wait_for_pid_exit(obs_pid, PROCESS_EXIT_TIMEOUT).await);

        // 2. Explicit opt-out falls back to built-in NativeHttpEcoDriver with pid: None.
        let opt_out_backend = LiveChromiumBackend::in_memory_with_vault(
            GlobalConfig::default(),
            tmp.path().join("optout.sock").display().to_string(),
        )
        .await?
        .with_enclaves_dir(tmp.path().join("enclaves-optout"))
        .with_eco_binary_override(BrowserEngine::Obscura, obscura_bin)
        .with_disable_external_eco(true);

        let fallback = opt_out_backend
            .create_hand(CreateHandRequest {
                name: "native-fallback".to_owned(),
                enclave: "default".to_owned(),
                url: None,
                engine_mode: EngineMode::Eco,
                engine: None,
                interaction_mode: InteractionMode::Headless,
            })
            .await?;
        assert_eq!(fallback.engine_mode, EngineMode::Eco);
        assert_eq!(fallback.engine, BrowserEngine::NativeHttpEco);
        assert_eq!(fallback.pid, None);
        let matrix = opt_out_backend.engine_matrix().await?;
        assert_eq!(matrix.default_eco_engine, "native_http_eco");
        assert!(
            matrix
                .entry("obscura")
                .is_some_and(|entry| !entry.available)
        );

        let Err(unavailable) = opt_out_backend
            .migrate_hand(
                &fallback.hand_id,
                MigrateRequest {
                    target_mode: EngineMode::Eco,
                    target_engine: Some(BrowserEngine::Obscura),
                    reason: None,
                },
            )
            .await
        else {
            return Err(fail(
                "an explicit external driver must fail when unavailable",
            ));
        };
        assert_eq!(unavailable.code(), ErrorCode::BrowserNotFound);
        assert_eq!(
            opt_out_backend.get_hand(&fallback.hand_id).await?.engine,
            BrowserEngine::NativeHttpEco
        );
        opt_out_backend.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn external_eco_early_crash_cleanup() -> TestResult {
        let tmp = tempfile::tempdir()?;
        let crash_bin = write_crashing_binary(tmp.path(), "crash-obscura")?;
        let crash_backend = LiveChromiumBackend::in_memory_with_vault(
            GlobalConfig::default(),
            tmp.path().join("crash.sock").display().to_string(),
        )
        .await?
        .with_enclaves_dir(tmp.path().join("enclaves-crash"))
        .with_disable_external_eco(false)
        .with_eco_binary_override(BrowserEngine::Obscura, crash_bin);

        crash_backend
            .register_enclave(eco_enclave("eco-crash", BrowserEngine::Obscura))
            .await?;

        let started = Instant::now();
        let Err(err) = crash_backend
            .create_hand(CreateHandRequest {
                name: "crash-test".to_owned(),
                enclave: "eco-crash".to_owned(),
                url: None,
                engine_mode: EngineMode::Eco,
                engine: None,
                interaction_mode: InteractionMode::Headless,
            })
            .await
        else {
            return Err(fail("expected crashing external Eco binary to fail"));
        };
        assert_eq!(err.code(), ErrorCode::ProtocolError);
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "early child exit should abort promptly, took {:?}",
            started.elapsed()
        );
        assert_eq!(crash_backend.health().await?.active_hands, 0);
        crash_backend.shutdown().await;

        Ok(())
    }
}
