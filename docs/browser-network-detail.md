# Browser network request detail

Open a page in a live Chrome or Chromium Hand. List captured requests and use a
`request_id` from that Hand's current browser target.

```sh
sahasra --json hand network h1
sahasra --json hand network h1 --request-id 1234.5
sahasra --json hand network h1 --request-id 1234.5 --include-body
```

The REST endpoint is
`GET /v1/hands/{id}/network/detail?request_id=1234.5&include_body=true`.
`include_body` defaults to `false`. Detail accepts a single request ID of 1–128
ASCII letters, digits, or `.`, `-`, `_`, `:`. Use
`GET /v1/hands/{id}/network` for list filters and clearing.

Use the existing read-only MCP `hand_inspect` tool.

```json
{"hand_id":"h1","kind":"network","request_id":"1234.5","include_body":true}
```

The TypeScript SDK exposes `client.networkDetail("h1", "1234.5", true)`.
Both Python clients expose
`client.network_detail("h1", "1234.5", include_body=True)`.

## Response and access

Detail returns the Hand ID, the sanitized entry, and lowercase request and
response header maps. The entry URL omits URL userinfo, query, and fragment.
Request headers are limited to `accept`, `content-type`, and
`content-length`. Response headers are limited to `cache-control`,
`content-encoding`, `content-language`, `content-length`, and
`content-type`. Header values are limited to 256 UTF-8 bytes. The detail
endpoint omits authorization and cookie headers, request bodies, and other
headers outside the allowlists.

`body.status` has three values:

| Status | Meaning |
| --- | --- |
| `not_requested` | Metadata only. |
| `text` | Up to 8 KiB of UTF-8 response text. `truncated` indicates that only a prefix is available in this result. |
| `unavailable` | The reason is `capture_incomplete`, `request_failed`, `unsupported_response`, `too_large`, or `not_retained`. |

Body reads require ManageHands permission, enclave visibility and scope, and the
current enclave policy for both recorded HTTP(S) URLs. In supervised enclaves the
action name is `network_response_body`. Body text comes from the browser's
retained response within the 256 KiB capture limit and may contain the
application's own data. Binary or base64 responses, `HEAD`, and bodyless statuses
such as 204 are unavailable. Browser eviction can leave the metadata available
while the body is `not_retained`.

Detail keeps up to 256 request IDs for the primary DevTools target of the live
Hand. For redirects that share an ID, the latest observed hop is returned.
Unknown IDs, IDs captured on another Hand or child target, and IDs removed by
eviction, target replacement, or a list clear return 404
`NETWORK_REQUEST_NOT_FOUND`. CDP-compatible Eco engines provide detail where they
emit the necessary events and support response-body retrieval. Native HTTP Eco
and simulated Hands lack DevTools request detail.

## Localhost fixture

The Linux CI suite runs the live fixture with a temporary profile and an
ephemeral loopback HTTP listener. To run the same test on a machine with
Chrome or Chromium:

```sh
SAHASRA_E2E_CHROME_REQUIRED=1 cargo test -p sahasrad --test browser_network_detail -- --nocapture
```

The fixture checks allowlisted headers, credential omission, opt-in JSON text,
UTF-8 truncation, a bodyless response, denial across Hands, current network
policy enforcement, and invalidation after clearing the list.
