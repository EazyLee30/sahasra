import { execFileSync, spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import {
  accessSync,
  chmodSync,
  constants,
  existsSync,
  lstatSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  renameSync,
  rmSync,
  statSync,
  writeFileSync,
} from 'node:fs';
import { homedir, tmpdir } from 'node:os';
import { delimiter, dirname, join, resolve } from 'node:path';

export const DEFAULT_REPO = 'EazyLee30/sahasra';

/**
 * Maps Node `process.platform` + `process.arch` to the canonical GitHub Release
 * archive and executable names published by Sahasra's Cloud Release workflow.
 */
export function resolvePlatformAsset(
  version,
  platform = process.platform,
  arch = process.arch,
) {
  const cleanVersion = String(version).replace(/^v/, '');
  if (platform === 'darwin' && arch === 'arm64') {
    return {
      target: 'darwin-arm64',
      archiveName: `sahasra-v${cleanVersion}-darwin-arm64.tar.gz`,
      archiveType: 'tar.gz',
      binaryName: 'sahasra',
      daemonName: 'sahasrad',
    };
  }
  if (platform === 'darwin' && arch === 'x64') {
    return {
      target: 'darwin-x86_64',
      archiveName: `sahasra-v${cleanVersion}-darwin-x86_64.tar.gz`,
      archiveType: 'tar.gz',
      binaryName: 'sahasra',
      daemonName: 'sahasrad',
    };
  }
  if (platform === 'linux' && arch === 'x64') {
    return {
      target: 'linux-x86_64',
      archiveName: `sahasra-v${cleanVersion}-linux-x86_64.tar.gz`,
      archiveType: 'tar.gz',
      binaryName: 'sahasra',
      daemonName: 'sahasrad',
    };
  }
  if (platform === 'linux' && arch === 'arm64') {
    return {
      target: 'linux-aarch64',
      archiveName: `sahasra-v${cleanVersion}-linux-aarch64.tar.gz`,
      archiveType: 'tar.gz',
      binaryName: 'sahasra',
      daemonName: 'sahasrad',
    };
  }
  if (platform === 'win32' && arch === 'x64') {
    return {
      target: 'windows-x86_64',
      archiveName: `sahasra-v${cleanVersion}-windows-x86_64.zip`,
      archiveType: 'zip',
      binaryName: 'sahasra.exe',
      daemonName: 'sahasrad.exe',
    };
  }
  throw new Error(
    `Unsupported platform/arch for sahasra-mcp: ${platform}/${arch}. Supported: darwin(arm64,x64), linux(x64,arm64), win32(x64).`,
  );
}

/**
 * Parses `checksums-sha256.txt` (`<64-hex>  <filename>`) into a Map<filename, sha256>.
 */
export function parseChecksumManifest(manifestText) {
  const map = new Map();
  for (const rawLine of String(manifestText).split(/\r?\n/)) {
    const line = rawLine.trim();
    if (!line || line.startsWith('#')) {
      continue;
    }
    const match = /^([a-fA-F0-9]{64})\s+\*?(.+)$/.exec(line);
    if (match) {
      map.set(match[2].trim(), match[1].toLowerCase());
    }
  }
  return map;
}

/**
 * Verifies a Buffer/Uint8Array against an expected 64-char hex SHA-256 digest (fail-closed).
 */
export function verifyBufferSha256(bytes, expectedHex, label = 'archive') {
  const actual = createHash('sha256').update(bytes).digest('hex').toLowerCase();
  const normalizedExpected = String(expectedHex ?? '').trim().toLowerCase();
  if (!/^[a-f0-9]{64}$/.test(normalizedExpected)) {
    throw new Error(`Invalid or missing SHA-256 digest for ${label}`);
  }
  if (actual !== normalizedExpected) {
    throw new Error(
      `SHA-256 verification failed for ${label}: expected ${normalizedExpected}, got ${actual}`,
    );
  }
  return actual;
}

function isRegularFile(filePath) {
  try {
    return existsSync(filePath) && statSync(filePath).isFile();
  } catch {
    return false;
  }
}

function pathExistsIncludingBrokenSymlink(filePath) {
  try {
    lstatSync(filePath);
    return true;
  } catch {
    return false;
  }
}

// Keep flag sets aligned with `Cli`, `McpArgs`, and `McpPrintConfigArgs`
// in `crates/sahasra-cli/src/cli.rs`.
const GLOBAL_VALUE_FLAGS = new Set(['--socket', '--token']);
const GLOBAL_BOOLEAN_FLAGS = new Set([
  '--json',
  '-q',
  '--quiet',
  '-v',
  '--verbose',
  '--no-color',
]);
const MCP_VALUE_FLAGS = new Set([
  '--profile',
  '--enclave-allow',
  '--client-name',
  '--transport',
  '--client',
]);
const PASSTHROUGH_SUBCOMMANDS = new Set(['print-config']);

function isGlobalBooleanFlag(arg) {
  return GLOBAL_BOOLEAN_FLAGS.has(arg) || /^-[qv]{2,}$/.test(arg);
}

/**
 * Detects whether a standalone top-level launcher meta flag (`--help`/`-h` or
 * `--version`/`-V`) was passed to `sahasra-mcp`.
 *
 * Walks `argv` respecting known value-taking flags and stops immediately at
 * `--` or a passthrough subcommand (`print-config`), so option values like
 * `--client-name -V` / `--token -h` and subcommand help like
 * `print-config --help` are forwarded to `sahasra` instead of being hijacked.
 *
 * @returns {'help' | 'version' | null}
 */
export function detectLauncherMetaFlag(argv) {
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];

    if (arg === '--' || PASSTHROUGH_SUBCOMMANDS.has(arg)) {
      return null;
    }

    const eqIdx = arg.indexOf('=');
    const flagName = eqIdx >= 0 ? arg.slice(0, eqIdx) : arg;

    if (GLOBAL_VALUE_FLAGS.has(flagName) || MCP_VALUE_FLAGS.has(flagName)) {
      if (eqIdx < 0 && i + 1 < argv.length) {
        i += 1;
      }
      continue;
    }

    if (arg === '--help' || arg === '-h') {
      return 'help';
    }
    if (arg === '--version' || arg === '-V') {
      return 'version';
    }
  }

  return null;
}

/**
 * Splits caller CLI flags into global `sahasra` flags (before `mcp`) and
 * `sahasra mcp` subcommand flags (after `mcp`) so users can pass flags in any order.
 *
 * Preserves values of value-taking `mcp` flags, stops reordering at `--`, and
 * strips at most one leading explicit `mcp` subcommand token even when preceded
 * by global flags.
 */
export function buildSahasraMcpArgs(argv) {
  const globalArgs = [];
  const mcpArgs = [];
  let strippedExplicitMcp = false;

  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];

    if (arg === '--') {
      mcpArgs.push(...argv.slice(i));
      break;
    }

    if (arg === 'mcp' && !strippedExplicitMcp && mcpArgs.length === 0) {
      strippedExplicitMcp = true;
      continue;
    }

    const eqIdx = arg.indexOf('=');
    const flagName = eqIdx >= 0 ? arg.slice(0, eqIdx) : arg;

    if (GLOBAL_VALUE_FLAGS.has(flagName)) {
      globalArgs.push(arg);
      if (eqIdx < 0 && i + 1 < argv.length) {
        globalArgs.push(argv[i + 1]);
        i += 1;
      }
      continue;
    }

    if (isGlobalBooleanFlag(arg)) {
      globalArgs.push(arg);
      continue;
    }

    if (MCP_VALUE_FLAGS.has(flagName)) {
      mcpArgs.push(arg);
      if (eqIdx < 0 && i + 1 < argv.length) {
        mcpArgs.push(argv[i + 1]);
        i += 1;
      }
      continue;
    }

    mcpArgs.push(arg);
  }

  return [...globalArgs, 'mcp', ...mcpArgs];
}

export function defaultCacheRoot(env = process.env, platform = process.platform) {
  if (env.SAHASRA_MCP_CACHE_DIR && env.SAHASRA_MCP_CACHE_DIR.trim()) {
    return resolve(env.SAHASRA_MCP_CACHE_DIR.trim());
  }
  if (env.XDG_CACHE_HOME && env.XDG_CACHE_HOME.trim()) {
    return join(resolve(env.XDG_CACHE_HOME.trim()), 'sahasra-mcp');
  }
  const home = homedir();
  if (platform === 'darwin') {
    return join(home, 'Library', 'Caches', 'sahasra-mcp');
  }
  if (platform === 'win32' && env.LOCALAPPDATA) {
    return join(env.LOCALAPPDATA, 'sahasra-mcp', 'Cache');
  }
  return join(home, '.cache', 'sahasra-mcp');
}

/**
 * Finds an already-installed `sahasra` binary via `SAHASRA_BIN`, local Cargo build
 * outputs (when invoked inside a Sahasra checkout), or `PATH`.
 */
export function resolveLocalBinary({
  env = process.env,
  cwd = process.cwd(),
  platform = process.platform,
  packageRoot = null,
} = {}) {
  const binaryName = platform === 'win32' ? 'sahasra.exe' : 'sahasra';

  if (env.SAHASRA_BIN && env.SAHASRA_BIN.trim()) {
    const explicit = resolve(env.SAHASRA_BIN.trim());
    if (isRegularFile(explicit)) {
      return explicit;
    }
    throw new Error(`SAHASRA_BIN points to a missing file: ${explicit}`);
  }

  const repoRoots = [cwd];
  if (packageRoot) {
    repoRoots.push(resolve(packageRoot, '..', '..'));
  }
  for (const root of repoRoots) {
    for (const profile of ['release', 'debug']) {
      const candidate = join(root, 'target', profile, binaryName);
      if (isRegularFile(candidate)) {
        return candidate;
      }
    }
  }

  const pathVar = env.PATH || '';
  for (const dir of pathVar.split(delimiter)) {
    if (!dir) {
      continue;
    }
    const candidate = join(dir, binaryName);
    if (isRegularFile(candidate)) {
      return candidate;
    }
  }

  return null;
}

function findExtractedFile(rootDir, targetFileName) {
  const entries = readdirSync(rootDir, { withFileTypes: true });
  for (const entry of entries) {
    const full = join(rootDir, entry.name);
    if (entry.isFile() && entry.name === targetFileName) {
      return full;
    }
    if (entry.isDirectory()) {
      const nested = findExtractedFile(full, targetFileName);
      if (nested) {
        return nested;
      }
    }
  }
  return null;
}

function extractArchive(archivePath, archiveType, destDir) {
  mkdirSync(destDir, { recursive: true });
  if (archiveType === 'tar.gz') {
    execFileSync('tar', ['-xzf', archivePath, '-C', destDir], {
      stdio: ['ignore', 'ignore', 'pipe'],
      timeout: 60_000,
    });
    return;
  }
  if (archiveType === 'zip') {
    execFileSync(
      'powershell',
      [
        '-NoProfile',
        '-NonInteractive',
        '-Command',
        `Expand-Archive -Path '${archivePath.replace(/'/g, "''")}' -DestinationPath '${destDir.replace(/'/g, "''")}' -Force`,
      ],
      {
        stdio: ['ignore', 'ignore', 'pipe'],
        timeout: 60_000,
      },
    );
    return;
  }
  throw new Error(`Unsupported archive type: ${archiveType}`);
}

async function fetchBytes(url, fetchImpl) {
  const res = await fetchImpl(url, {
    redirect: 'follow',
    headers: { 'user-agent': 'sahasra-mcp-launcher' },
  });
  if (!res.ok) {
    throw new Error(`HTTP ${res.status} fetching ${url}`);
  }
  return Buffer.from(await res.arrayBuffer());
}

function readSha256Sidecar(sidecarPath) {
  if (!isRegularFile(sidecarPath)) {
    return null;
  }
  const raw = readFileSync(sidecarPath, 'utf8').trim();
  const match = /^([a-fA-F0-9]{64})(?:\s+.*)?$/.exec(raw);
  return match ? match[1].toLowerCase() : null;
}

function validateCachedFile(filePath, platform) {
  let stat;
  try {
    stat = statSync(filePath);
  } catch (err) {
    return {
      ok: false,
      reason: `unable to stat file (${err instanceof Error ? err.message : String(err)})`,
    };
  }
  if (!stat.isFile()) {
    return { ok: false, reason: 'not a regular file' };
  }
  if (stat.size <= 0) {
    return { ok: false, reason: 'empty (0 bytes)' };
  }
  if (platform !== 'win32' && process.platform !== 'win32') {
    try {
      accessSync(filePath, constants.X_OK);
    } catch {
      return { ok: false, reason: 'missing executable permission (X_OK)' };
    }
  }
  const sidecarPath = `${filePath}.sha256`;
  if (!existsSync(sidecarPath)) {
    return { ok: false, reason: `missing SHA-256 sidecar (${sidecarPath})` };
  }
  let expectedHex;
  try {
    expectedHex = readSha256Sidecar(sidecarPath);
  } catch (err) {
    return {
      ok: false,
      reason: `unable to read SHA-256 sidecar (${err instanceof Error ? err.message : String(err)})`,
    };
  }
  if (!expectedHex) {
    return { ok: false, reason: `corrupt SHA-256 sidecar (${sidecarPath})` };
  }
  let actualHex;
  try {
    const bytes = readFileSync(filePath);
    actualHex = createHash('sha256').update(bytes).digest('hex').toLowerCase();
  } catch (err) {
    return {
      ok: false,
      reason: `unable to read file for SHA-256 verification (${err instanceof Error ? err.message : String(err)})`,
    };
  }
  if (actualHex !== expectedHex) {
    return {
      ok: false,
      reason: `SHA-256 mismatch (expected ${expectedHex}, got ${actualHex})`,
    };
  }
  return { ok: true, sha256: actualHex };
}

function installCachedExecutable(sourcePath, destPath, platform, label) {
  const bytes = readFileSync(sourcePath);
  if (bytes.length === 0) {
    throw new Error(`Extracted ${label} is empty (0 bytes)`);
  }
  const sha256 = createHash('sha256').update(bytes).digest('hex').toLowerCase();
  const tmpBin = `${destPath}.${process.pid}.tmp`;
  const sidecarPath = `${destPath}.sha256`;
  const tmpSidecar = `${sidecarPath}.${process.pid}.tmp`;

  try {
    writeFileSync(tmpBin, bytes);
    if (platform !== 'win32' && process.platform !== 'win32') {
      chmodSync(tmpBin, 0o755);
    }
    writeFileSync(tmpSidecar, `${sha256}\n`, 'utf8');
    renameSync(tmpSidecar, sidecarPath);
    renameSync(tmpBin, destPath);
    return sha256;
  } catch (err) {
    for (const tmpPath of [tmpBin, tmpSidecar]) {
      try {
        rmSync(tmpPath, { force: true });
      } catch {
        // Ignore cleanup errors
      }
    }
    throw err;
  }
}

/**
 * Ensures the `sahasra` executable is available locally: checks local/PATH install,
 * checks versioned cache, or downloads & SHA-256 verifies the official GitHub Release.
 */
export async function ensureSahasraBinary({
  version,
  platform = process.platform,
  arch = process.arch,
  env = process.env,
  cwd = process.cwd(),
  packageRoot = null,
  cacheRoot = defaultCacheRoot(env, platform),
  releaseBaseUrl = null,
  fetchImpl = globalThis.fetch,
  skipLocal = false,
  log = (msg) => process.stderr.write(`[sahasra-mcp] ${msg}\n`),
}) {
  if (!skipLocal) {
    const local = resolveLocalBinary({ env, cwd, platform, packageRoot });
    if (local) {
      return local;
    }
  }

  const asset = resolvePlatformAsset(version, platform, arch);
  const cleanVersion = String(version).replace(/^v/, '');
  const targetDir = join(cacheRoot, `v${cleanVersion}`, asset.target);
  const cachedBinary = join(targetDir, asset.binaryName);
  const cachedDaemon = join(targetDir, asset.daemonName);

  if (pathExistsIncludingBrokenSymlink(cachedBinary)) {
    const binCheck = validateCachedFile(cachedBinary, platform);
    let invalidReason = binCheck.ok ? null : `${asset.binaryName}: ${binCheck.reason}`;

    if (
      !invalidReason &&
      (pathExistsIncludingBrokenSymlink(cachedDaemon) ||
        pathExistsIncludingBrokenSymlink(`${cachedDaemon}.sha256`))
    ) {
      const daemonCheck = validateCachedFile(cachedDaemon, platform);
      if (!daemonCheck.ok) {
        invalidReason = `${asset.daemonName}: ${daemonCheck.reason}`;
      }
    }

    if (!invalidReason) {
      return cachedBinary;
    }

    log(
      `Cached binary validation failed at ${cachedBinary} (${invalidReason}); purging ${targetDir} and re-downloading...`,
    );
    rmSync(targetDir, { recursive: true, force: true });
  }

  const repo = (env.SAHASRA_GITHUB_REPO || DEFAULT_REPO).trim();
  const baseUrl =
    releaseBaseUrl ||
    env.SAHASRA_RELEASE_BASE_URL ||
    `https://github.com/${repo}/releases/download/v${cleanVersion}`;

  log(`Downloading ${asset.archiveName} + SHA-256 manifest from ${baseUrl}...`);
  const checksumBytes = await fetchBytes(`${baseUrl}/checksums-sha256.txt`, fetchImpl);
  const manifest = parseChecksumManifest(checksumBytes.toString('utf8'));
  const expectedHash = manifest.get(asset.archiveName);
  if (!expectedHash) {
    throw new Error(
      `Release checksums-sha256.txt does not list ${asset.archiveName}; aborting fail-closed.`,
    );
  }

  const archiveBytes = await fetchBytes(`${baseUrl}/${asset.archiveName}`, fetchImpl);
  verifyBufferSha256(archiveBytes, expectedHash, asset.archiveName);

  const stageDir = mkdtempSync(join(tmpdir(), 'sahasra-mcp-stage-'));
  try {
    const archivePath = join(stageDir, asset.archiveName);
    const extractDir = join(stageDir, 'extracted');
    writeFileSync(archivePath, archiveBytes);
    extractArchive(archivePath, asset.archiveType, extractDir);

    const extractedBin = findExtractedFile(extractDir, asset.binaryName);
    if (!extractedBin) {
      throw new Error(`Archive ${asset.archiveName} did not contain ${asset.binaryName}`);
    }
    const extractedDaemon = findExtractedFile(extractDir, asset.daemonName);

    mkdirSync(targetDir, { recursive: true });
    installCachedExecutable(extractedBin, cachedBinary, platform, asset.binaryName);

    if (extractedDaemon) {
      installCachedExecutable(extractedDaemon, cachedDaemon, platform, asset.daemonName);
    }

    log(`Verified SHA-256 and cached ${asset.binaryName} at ${cachedBinary}`);
    return cachedBinary;
  } finally {
    try {
      rmSync(stageDir, { recursive: true, force: true });
    } catch {
      // Ignore cleanup errors
    }
  }
}

/**
 * Spawns `sahasra` with stdio inherited for pure JSON-RPC MCP traffic.
 * Handles both synchronous `spawn()` throws (e.g. macOS `ENOEXEC`) and
 * asynchronous child `error` events (e.g. `EACCES`, `ENOENT`), always
 * including `binaryPath` on `stderr` and keeping `stdout` untouched.
 */
export function spawnSahasra(
  binaryPath,
  args,
  {
    spawnImpl = spawn,
    env = process.env,
    stderr = process.stderr,
    onSignalRegister = (signal, handler) => process.on(signal, handler),
    onExit = (code, signal) => {
      if (signal) {
        process.kill(process.pid, signal);
        return;
      }
      process.exit(code ?? 0);
    },
    onSpawnError = () => process.exit(1),
  } = {},
) {
  let child;
  try {
    child = spawnImpl(binaryPath, args, {
      stdio: 'inherit',
      env,
    });
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err);
    stderr.write(`[sahasra-mcp] Failed to spawn ${binaryPath}: ${message}\n`);
    onSpawnError(err);
    return null;
  }

  const forwardSignal = (signal) => {
    try {
      child.kill(signal);
    } catch {
      // Child already exited
    }
  };
  onSignalRegister('SIGINT', () => forwardSignal('SIGINT'));
  onSignalRegister('SIGTERM', () => forwardSignal('SIGTERM'));

  child.on('error', (err) => {
    const message = err instanceof Error ? err.message : String(err);
    stderr.write(`[sahasra-mcp] Failed to spawn ${binaryPath}: ${message}\n`);
    onSpawnError(err);
  });
  child.on('exit', (code, signal) => {
    onExit(code, signal);
  });

  return child;
}

export function packageDirFromMetaUrl(metaUrl) {
  return dirname(resolve(new URL(metaUrl).pathname, '..'));
}
