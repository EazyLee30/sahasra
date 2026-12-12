use super::*;
use crate::cdp::DevToolsLogStore;

#[test]
fn detail_uses_only_primary_target_events_and_removes_credentials() {
    let mut store = DevToolsLogStore::default();
    let request = json!({
        "requestId": "42.1",
        "request": {
            "method": "GET",
            "url": "http://username:password@127.0.0.1:54321/payload?token=private#secret",
            "headers": {
                "AcCePt": "application/json",
                "Authorization": "Bearer secret",
                "Cookie": "secret=yes",
                "Proxy-Authorization": "private"
            }
        }
    });
    store.record_event("Network.requestWillBeSent", &request, true);
    store.record_event(
        "Network.responseReceived",
        &json!({
            "requestId": "42.1",
            "response": {"url": "http://127.0.0.1:54321/child", "status": 500}
        }),
        false,
    );
    store.record_event(
        "Network.responseReceived",
        &json!({
            "requestId": "42.1",
            "response": {
                "url": "http://127.0.0.1:54321/payload?token=private",
                "status": 200,
                "mimeType": "application/json",
                "headers": {"Content-Type":"application/json","Set-Cookie":"private"}
            }
        }),
        true,
    );
    store.record_event(
        "Network.loadingFinished",
        &json!({"requestId": "42.1"}),
        false,
    );
    let capture = store
        .network_detail
        .get("42.1")
        .unwrap_or_else(|| panic!("missing capture"));
    assert_eq!(capture.entry.url, "http://127.0.0.1:54321/payload");
    assert_eq!(capture.entry.status, Some(200));
    assert_eq!(
        capture.request_headers,
        BTreeMap::from([("accept".into(), "application/json".into())])
    );
    assert_eq!(
        capture.response_headers,
        BTreeMap::from([("content-type".into(), "application/json".into())])
    );
    assert_eq!(
        capture.body_urls(),
        Err(NetworkBodyUnavailable::CaptureIncomplete)
    );

    let mut request = request;
    request["requestId"] = json!("child-only");
    store.record_event("Network.requestWillBeSent", &request, false);
    assert!(store.network_detail.get("child-only").is_none());
}

#[test]
fn missing_and_binary_body_states_are_explicit() {
    assert_eq!(
        text_body(&json!({"base64Encoded": false})),
        unavailable(NetworkBodyUnavailable::NotRetained)
    );
    assert_eq!(
        text_body(&json!({"base64Encoded": true, "body": "AA=="})),
        unavailable(NetworkBodyUnavailable::UnsupportedResponse)
    );
    assert_eq!(
        text_body(
            &json!({"base64Encoded": false, "body": "a".repeat(MAX_CAPTURED_BODY_BYTES + 1)})
        ),
        unavailable(NetworkBodyUnavailable::TooLarge)
    );
}

#[test]
fn debug_output_omits_response_text() {
    let body = text_body(&json!({"base64Encoded": false, "body": "fixture text"}));
    let debug = format!("{body:?}");
    assert!(debug.contains("byte_len"));
    assert!(!debug.contains("fixture text"));
}
