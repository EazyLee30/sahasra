# `@sahasra/mcp`

Zero-dependency `stdio` MCP launcher for **Sahasra (千手)** — Local-first Agent Browser Runtime & Control Plane.

## Usage

Run Sahasra as an MCP server from Claude Code, Codex, Cursor, or any MCP host:

```json
{
  "mcpServers": {
    "sahasra": {
      "command": "npx",
      "args": ["-y", "@sahasra/mcp", "--profile", "core"]
    }
  }
}
```

Or omit `--profile core` to expose all 25 Sahasra MCP tools (`--profile full`, default).

## How Binary Resolution Works

1. Uses `SAHASRA_BIN` if set.
2. Uses an existing `sahasra` on `PATH` (or local `target/release/sahasra` inside a repo checkout).
3. Uses a previously verified cached binary in `~/.cache/sahasra-mcp/v<version>/`.
4. Otherwise downloads the platform archive **and** `checksums-sha256.txt` from the official GitHub Release (`EazyLee30/sahasra`), verifies the SHA-256 digest **fail-closed**, extracts `sahasra` + `sahasrad`, and executes `sahasra mcp` with pure `stdio` JSON-RPC 2.0 framing.

## Publishing

```bash
cd packages/sahasra-mcp
npm test
npm publish --access public
```
