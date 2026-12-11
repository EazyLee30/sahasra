#!/usr/bin/env node
/**
 * Zero-dependency stdio MCP launcher for Sahasra (`sahasra-mcp`).
 *
 * Strictly reserves `stdout` for newline-delimited JSON-RPC 2.0 MCP traffic;
 * all launcher diagnostics are written to `stderr`.
 */

import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

import {
  buildSahasraMcpArgs,
  detectLauncherMetaFlag,
  ensureSahasraBinary,
  spawnSahasra,
} from '../lib/launcher.mjs';

const __filename = fileURLToPath(import.meta.url);
const __dirname = dirname(__filename);
const packageRoot = dirname(__dirname);
const pkg = JSON.parse(readFileSync(join(packageRoot, 'package.json'), 'utf8'));

const userArgs = process.argv.slice(2);

const binaryVersion = pkg.sahasraVersion || pkg.version;
const metaFlag = detectLauncherMetaFlag(userArgs);

if (metaFlag === 'help') {
  process.stderr.write(
    [
      `sahasra-mcp v${pkg.version} (Sahasra binary v${binaryVersion}) — stdio MCP launcher for Sahasra`,
      '',
      'Usage:',
      '  npx -y sahasra-mcp [options]',
      '',
      'Options:',
      '  --profile <full|core>      MCP toolset profile (full=25 tools, core=11 tools)',
      '  --read-only                Restrict session to strictly read-only MCP tools',
      '  --enclave-allow <list>     Comma-separated Enclave allowlist',
      '  --socket <path>            Explicit sahasrad Unix Domain Socket path',
      '  --token <token>            Bearer token when sahasrad requires RBAC',
      '  --version, -V              Print launcher version and exit',
      '  --help, -h                 Show this help text',
      '',
      'Environment:',
      '  SAHASRA_BIN                Use an explicit local sahasra executable',
      '  SAHASRA_MCP_CACHE_DIR      Override release binary cache directory',
    ].join('\n') + '\n',
  );
  process.exit(0);
}

if (metaFlag === 'version') {
  process.stdout.write(`sahasra-mcp ${pkg.version} (sahasra ${binaryVersion})\n`);
  process.exit(0);
}

let binaryPath = null;
try {
  binaryPath = await ensureSahasraBinary({
    version: binaryVersion,
    packageRoot,
  });
  const args = buildSahasraMcpArgs(userArgs);
  spawnSahasra(binaryPath, args);
} catch (err) {
  const message = err instanceof Error ? err.message : String(err);
  const context = binaryPath ? ` (${binaryPath})` : '';
  process.stderr.write(`[sahasra-mcp] Fatal${context}: ${message}\n`);
  process.exit(1);
}
