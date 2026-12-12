# Controlled browser downloads

A live Full Chromium Hand can retain one explicitly authorized attachment at a time. Open the local page in the Hand, enable the exact attachment URL, and then click the link or otherwise trigger that top-level navigation.

```sh
sahasra hand downloads h1 enable http://127.0.0.1:8080/export
sahasra snapshot h1
sahasra act h1 click @h1:e4
sahasra hand downloads h1 list
sahasra hand downloads h1 status DOWNLOAD_ID
sahasra hand downloads h1 save DOWNLOAD_ID --out ./export.bin
```

Use the element handle from your snapshot and the download ID returned by `enable`. You can stop an armed or in-progress download with `sahasra hand downloads h1 cancel DOWNLOAD_ID`. The save command requires a new file in an existing local directory. It publishes the completed file atomically, refuses existing files and symlinks, and writes the bytes without opening or executing the attachment.

## Access and limits

- The URL must be same-origin with the current page and use HTTP on a literal loopback address, such as `127.0.0.1` or `[::1]`. Only a top-level `GET` to the authorized URL can be captured. The response must be an HTTP 200 attachment and provide a single `Content-Length` with identity encoding. Redirects, blobs, cross-origin and external downloads, partial responses, and chunked or compressed responses are outside this flow.
- Each transfer has an 8 MiB maximum and a 60-second window from enable to completion. Each Hand retains up to four entries, with at most 32 MiB of completed content. Terminal entries expire after five minutes. Enabling a fifth entry evicts the oldest. Close, hibernation, or runtime replacement discards the Hand's files. Takeover and primary-page navigation cancel any open download authorization.
- Chrome writes approved transfers to a private, disposable staging directory identified by a browser-generated GUID. Completion is checked against the approved byte count before retention. The site-provided name is a display label. The download API accepts only the URL or opaque ID, and the CLI alone receives the operator's output path.
- The normal enclave, network, RBAC, and takeover checks apply. The bytes remain scoped to the Hand that captured them, including when Hands share a Chromium process.

## API and MCP

| Operation | Route |
| --- | --- |
| List metadata | `GET /v1/hands/{id}/downloads` |
| Read status | `GET /v1/hands/{id}/downloads/{download_id}` |
| Enable | `POST /v1/hands/{id}/downloads` with `{"action":"enable","url":"http://127.0.0.1:8080/export"}` |
| Cancel | `POST /v1/hands/{id}/downloads` with `{"action":"cancel","download_id":"…"}` |
| Read completed bytes | `GET /v1/hands/{id}/downloads/{download_id}/content` returns `byte_len` and `data_b64` in the JSON envelope |

`/v1/events` emits `hand_download_changed` with the Hand ID and metadata when a transfer is armed, begins, completes, or is canceled. Send `{"type":"subscribe","topics":["download"]}` to filter the stream and use status or list to recover after a missed event.

MCP `hand_inspect` supports `kind: "downloads"` with an optional `download_id` for read-only metadata. Writable MCP sessions can use `hand_act` with `action: "download_enable"` and `url`, or `action: "download_cancel"` and `download_id`. Explicit byte retrieval is available through the CLI and REST.
