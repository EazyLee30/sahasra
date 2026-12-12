# `sahasra-mcp`

Zero-dependency `stdio` MCP launcher for **Sahasra (千手)** — Local-first Agent Browser Runtime & Control Plane.

## Usage

Run Sahasra as an MCP server from Claude Code, Codex, Cursor, or any MCP host:

```json
{
  "mcpServers": {
    "sahasra": {
      "command": "npx",
      "args": ["-y", "sahasra-mcp", "--profile", "core"]
    }
  }
}
```

Or omit `--profile core` to expose all 25 Sahasra MCP tools (`--profile full`, default).

## How Binary Resolution Works

1. Uses the executable specified by `SAHASRA_BIN`. Relative paths resolve from the working directory. A missing or non-executable override stops the launcher with an error.
2. Uses the first executable `sahasra` (`sahasra.exe` on Windows) found in an absolute directory on `PATH`.
3. Uses a SHA-256-verified cached binary for the package's Sahasra version and platform. Set `SAHASRA_MCP_CACHE_DIR` to override the cache location.
4. Downloads the platform archive and `checksums-sha256.txt` from the official GitHub release (`EazyLee30/sahasra`), verifies the archive's SHA-256 digest before extraction, and caches `sahasra` and `sahasrad`.

The launcher runs `sahasra mcp` over `stdio` with JSON-RPC 2.0 framing. To use a Cargo build deliberately, set `SAHASRA_BIN` from your Sahasra checkout, for example:

```bash
SAHASRA_BIN=./target/debug/sahasra node packages/sahasra-mcp/bin/sahasra-mcp.mjs
```

## Publishing

```bash
cd packages/sahasra-mcp
npm test
npm publish
```
