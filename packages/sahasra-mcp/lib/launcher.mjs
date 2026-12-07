import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import {
  chmodSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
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
    `Unsupported platform/arch for @sahasra/mcp: ${platform}/${arch}. Supported: darwin(arm64,x64), linux(x64,arm64), win32(x64).`,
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

/**
 * Splits caller CLI flags into global `sahasra` flags (before `mcp`) and
 * `sahasra mcp` subcommand flags (after `mcp`) so users can pass flags in any order.
 */
export function buildSahasraMcpArgs(argv) {
  const globalWithValue = new Set(['--socket', '--base-url', '--token', '--timeout-ms']);
  const globalFlagsOnly = new Set(['--json', '--quiet']);
  const globalArgs = [];
  const mcpArgs = [];

  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === 'mcp' && i === 0) {
      continue;
    }
    const eqIdx = arg.indexOf('=');
    const flagName = eqIdx >= 0 ? arg.slice(0, eqIdx) : arg;

    if (globalWithValue.has(flagName)) {
      globalArgs.push(arg);
      if (eqIdx < 0 && i + 1 < argv.length) {
        globalArgs.push(argv[i + 1]);
        i += 1;
      }
      continue;
    }
    if (globalFlagsOnly.has(flagName)) {
      globalArgs.push(arg);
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
  if (isRegularFile(cachedBinary)) {
    return cachedBinary;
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
    const tmpBin = `${cachedBinary}.${process.pid}.tmp`;
    renameSync(extractedBin, tmpBin);
    if (platform !== 'win32') {
      chmodSync(tmpBin, 0o755);
    }
    renameSync(tmpBin, cachedBinary);

    if (extractedDaemon) {
      const cachedDaemon = join(targetDir, asset.daemonName);
      const tmpDaemon = `${cachedDaemon}.${process.pid}.tmp`;
      renameSync(extractedDaemon, tmpDaemon);
      if (platform !== 'win32') {
        chmodSync(tmpDaemon, 0o755);
      }
      renameSync(tmpDaemon, cachedDaemon);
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

export function packageDirFromMetaUrl(metaUrl) {
  return dirname(resolve(new URL(metaUrl).pathname, '..'));
}
