# Sahasra Desk

## Connect to a daemon

For native Desk, start the daemon with `sahasra start` and launch Desk. The native bridge uses the local daemon socket. For a custom socket or an RBAC-protected daemon, pass `SAHASRA_SOCKET` and `SAHASRA_TOKEN` to the Desk process. Select **Refresh Connection** after starting the daemon.

For Desk in a browser, use the Vite server's same-origin HTTP and WebSocket proxy. In separate local terminals, run:

```sh
sahasrad --listen-tcp 127.0.0.1:47821
```

```sh
cd apps/sahasra-desk
bun install --frozen-lockfile
bun run dev
```

Open `http://127.0.0.1:1420` and select **Live**. Keep the displayed HTTP base URL set to Desk's own origin. To use another local daemon port, set `VITE_SAHASRA_DAEMON_URL=http://127.0.0.1:<port>` when running Vite. If the daemon requires a Bearer token, enter it in Desk and apply the connection. `bun run preview` also supports the proxy. A separately hosted build needs a same-origin gateway forwarding `/v1/` and WebSocket upgrades to the daemon. Sahasrad v1.3.4 does not serve CORS headers.

## Browser Hands

Choose **New Hand** to start a Full browser Hand. The daemon needs a local Chromium-compatible browser. Leave the start URL blank for `about:blank`.

Use **Inspect** to navigate, go back or forward, reload, capture page and accessibility snapshots, and open console, network, or export controls. **Close Hand** ends the browser session after confirmation. **Refresh Hands** reads the list from the daemon, including Hands created externally.

Use **Hibernate** and **Wake** to checkpoint and restore a Hand. **Takeover** opens the browser viewport with human input forwarding. Native Desk displays periodically refreshed screenshots through the socket. HTTP Desk uses the daemon's screencast with screenshot capture as a fallback. **Keep Frozen** dismisses the viewport, and **Focus** reopens it. **Resume Agent** or Escape submits the handoff note and returns control to the agent.

In **Takeover**, click the page image to focus it. The blank space around a fitted image ignores pointer and wheel input. Desk forwards a held left, right or middle button during a drag that starts inside the image. Releasing outside the image, losing window focus or cancelling a pointer releases the button outside the remote page. The input API carries one button per movement.

**Live previews** is off by default. Enable it to see up to six running Full Chromium Hands on the current grid page. Each card identifies its source. **Live** uses a web screencast. **Screenshot** uses the native bridge or periodic HTTP captures, including when a token is set or the stream is unavailable. A stalled preview clears after eight seconds. Select **Retry** to reconnect. Changing pages releases the previous subscriptions. Hiding Desk or opening the takeover viewport pauses previews. Switching to Demo or another daemon resets the toggle.

**Demo** loads interactive fixtures. Live connection, permission, and Hand-operation errors appear in Desk.

## Checks

```sh
bun test
bun run typecheck
bun run build
CARGO_BUILD_JOBS=2 cargo test --locked --manifest-path src-tauri/Cargo.toml --lib
```

To exercise a production build locally, make Playwright 1.48 or later resolvable by Node 22+ (for example, with `NODE_PATH`), then run the following from this directory after `bun run build`. The test starts a disposable daemon, seven loopback pages and a Vite preview server. It checks page colors, frame updates, pagination and subscription cleanup. The takeover checks cover the blank bars, a trusted click, off-stage release, held-button movement and interrupted drags. Set `GRID_SCREENSHOT` to a new PNG path for a screenshot of the test pages.

```sh
SAHASRAD_BIN=/path/to/sahasrad SAHASRA_CHROMIUM_BIN=/path/to/chrome \
  node ../../scripts/tests/test_desk_grid.cjs
```
