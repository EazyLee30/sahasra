import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import {
  chmodSync,
  existsSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

import {
  buildSahasraMcpArgs,
  ensureSahasraBinary,
  parseChecksumManifest,
  resolveLocalBinary,
  resolvePlatformAsset,
  verifyBufferSha256,
} from '../lib/launcher.mjs';

const __filename = fileURLToPath(import.meta.url);
const __dirname = dirname(__filename);
const pkgRoot = dirname(__dirname);
const repoRoot = resolve(pkgRoot, '..', '..');
const binEntrypoint = join(pkgRoot, 'bin', 'sahasra-mcp.mjs');

test('resolvePlatformAsset maps all 5 official release targets and rejects unsupported arch', () => {
  assert.equal(
    resolvePlatformAsset('1.3.3', 'darwin', 'arm64').archiveName,
    'sahasra-v1.3.3-darwin-arm64.tar.gz',
  );
  assert.equal(
    resolvePlatformAsset('v1.3.3', 'darwin', 'x64').archiveName,
    'sahasra-v1.3.3-darwin-x86_64.tar.gz',
  );
  assert.equal(
    resolvePlatformAsset('1.3.3', 'linux', 'x64').archiveName,
    'sahasra-v1.3.3-linux-x86_64.tar.gz',
  );
  assert.equal(
    resolvePlatformAsset('1.3.3', 'linux', 'arm64').archiveName,
    'sahasra-v1.3.3-linux-aarch64.tar.gz',
  );
  const win = resolvePlatformAsset('1.3.3', 'win32', 'x64');
  assert.equal(win.archiveName, 'sahasra-v1.3.3-windows-x86_64.zip');
  assert.equal(win.binaryName, 'sahasra.exe');

  assert.throws(() => resolvePlatformAsset('1.3.3', 'freebsd', 'x64'), /Unsupported platform/);
});

test('parseChecksumManifest & verifyBufferSha256 enforce fail-closed integrity', () => {
  const payload = Buffer.from('sahasra-test-archive-bytes');
  const digest = createHash('sha256').update(payload).digest('hex');
  const manifest = parseChecksumManifest(
    `# comment\n${digest}  sahasra-v1.3.3-linux-x86_64.tar.gz\n${'a'.repeat(64)} *other.zip\n`,
  );

  assert.equal(manifest.get('sahasra-v1.3.3-linux-x86_64.tar.gz'), digest);
  assert.equal(manifest.get('other.zip'), 'a'.repeat(64));
  assert.equal(verifyBufferSha256(payload, digest, 'test'), digest);
  assert.throws(
    () => verifyBufferSha256(Buffer.from('tampered'), digest, 'test'),
    /SHA-256 verification failed/,
  );
  assert.throws(() => verifyBufferSha256(payload, 'not-a-hash', 'test'), /Invalid or missing/);
});

test('buildSahasraMcpArgs splits global flags before mcp and subcommand flags after mcp', () => {
  assert.deepEqual(buildSahasraMcpArgs([]), ['mcp']);
  assert.deepEqual(
    buildSahasraMcpArgs([
      '--profile',
      'core',
      '--socket',
      '/tmp/s.sock',
      '--token=secret',
      '--read-only',
      '--enclave-allow',
      'default,work',
    ]),
    [
      '--socket',
      '/tmp/s.sock',
      '--token=secret',
      'mcp',
      '--profile',
      'core',
      '--read-only',
      '--enclave-allow',
      'default,work',
    ],
  );
  assert.deepEqual(buildSahasraMcpArgs(['mcp', '--profile', 'core']), [
    'mcp',
    '--profile',
    'core',
  ]);
});

test('ensureSahasraBinary downloads, verifies SHA-256, extracts tar.gz, and fails closed on tamper', async () => {
  if (process.platform === 'win32') {
    return;
  }
  const tmp = mkdtempSync(join(tmpdir(), 'sahasra-mcp-test-'));
  try {
    const srcDir = join(tmp, 'src');
    const cacheDir = join(tmp, 'cache');
    const archivePath = join(tmp, 'sahasra-v1.3.3-linux-x86_64.tar.gz');
    execFileSync('mkdir', ['-p', srcDir]);
    writeFileSync(join(srcDir, 'sahasra'), '#!/bin/sh\necho ok\n');
    writeFileSync(join(srcDir, 'sahasrad'), '#!/bin/sh\necho daemon\n');
    chmodSync(join(srcDir, 'sahasra'), 0o755);
    chmodSync(join(srcDir, 'sahasrad'), 0o755);
    execFileSync('tar', ['-czf', archivePath, '-C', srcDir, 'sahasra', 'sahasrad']);

    const archiveBytes = readFileSync(archivePath);
    const validSha = createHash('sha256').update(archiveBytes).digest('hex');
    const manifestText = `${validSha}  sahasra-v1.3.3-linux-x86_64.tar.gz\n`;

    const mockFetch = async (url) => {
      if (url.endsWith('/checksums-sha256.txt')) {
        return new Response(manifestText, { status: 200 });
      }
      if (url.endsWith('/sahasra-v1.3.3-linux-x86_64.tar.gz')) {
        return new Response(archiveBytes, { status: 200 });
      }
      return new Response('not found', { status: 404 });
    };

    const binPath = await ensureSahasraBinary({
      version: '1.3.3',
      platform: 'linux',
      arch: 'x64',
      cacheRoot: cacheDir,
      releaseBaseUrl: 'https://releases.test/v1.3.3',
      fetchImpl: mockFetch,
      skipLocal: true,
      log: () => {},
    });
    assert.equal(existsSync(binPath), true);
    assert.equal(existsSync(join(dirname(binPath), 'sahasrad')), true);

    // Tampered archive MUST fail closed before extraction.
    const badFetch = async (url) => {
      if (url.endsWith('/checksums-sha256.txt')) {
        return new Response(`${'0'.repeat(64)}  sahasra-v1.3.3-linux-x86_64.tar.gz\n`, {
          status: 200,
        });
      }
      return new Response(archiveBytes, { status: 200 });
    };
    await assert.rejects(
      ensureSahasraBinary({
        version: '1.3.3',
        platform: 'linux',
        arch: 'x64',
        cacheRoot: join(tmp, 'cache-bad'),
        releaseBaseUrl: 'https://releases.test/v1.3.3',
        fetchImpl: badFetch,
        skipLocal: true,
        log: () => {},
      }),
      /SHA-256 verification failed/,
    );
  } finally {
    rmSync(tmp, { recursive: true, force: true });
  }
});

test('server.json and package.json versions & mcpName stay strictly aligned', () => {
  const pkg = JSON.parse(readFileSync(join(pkgRoot, 'package.json'), 'utf8'));
  const serverJson = JSON.parse(readFileSync(join(repoRoot, 'server.json'), 'utf8'));
  assert.equal(serverJson.name, pkg.mcpName);
  assert.equal(serverJson.name, 'io.github.EazyLee30/sahasra');
  assert.equal(serverJson.version, pkg.sahasraVersion || pkg.version);
  const npmPkg = serverJson.packages.find((p) => p.registryType === 'npm');
  assert.ok(npmPkg, 'server.json must declare npm package');
  assert.equal(npmPkg.identifier, pkg.name);
  assert.equal(npmPkg.version, pkg.version);
  assert.equal(npmPkg.transport.type, 'stdio');
});

async function runStdioRpc(extraArgs) {
  return new Promise((resolvePromise, rejectPromise) => {
    const child = spawn(process.execPath, [binEntrypoint, ...extraArgs], {
      cwd: repoRoot,
      stdio: ['pipe', 'pipe', 'pipe'],
      env: { ...process.env },
    });
    let stdout = '';
    let stderr = '';
    const responses = [];
    const timer = setTimeout(() => {
      child.kill('SIGKILL');
      rejectPromise(new Error(`Timed out waiting for MCP stdio response. stderr=${stderr}`));
    }, 10_000);

    child.stderr.on('data', (chunk) => {
      stderr += chunk.toString('utf8');
    });
    child.stdout.on('data', (chunk) => {
      stdout += chunk.toString('utf8');
      let nl = stdout.indexOf('\n');
      while (nl >= 0) {
        const line = stdout.slice(0, nl).trim();
        stdout = stdout.slice(nl + 1);
        nl = stdout.indexOf('\n');
        if (line) {
          responses.push(JSON.parse(line));
        }
      }
      if (responses.length >= 2) {
        clearTimeout(timer);
        child.stdin.end();
        child.kill('SIGTERM');
        resolvePromise(responses);
      }
    });
    child.on('error', (err) => {
      clearTimeout(timer);
      rejectPromise(err);
    });

    child.stdin.write(
      `${JSON.stringify({
        jsonrpc: '2.0',
        id: 1,
        method: 'initialize',
        params: {
          protocolVersion: '2025-03-26',
          capabilities: {},
          clientInfo: { name: 'launcher-test', version: '1.0.0' },
        },
      })}\n`,
    );
    child.stdin.write(
      `${JSON.stringify({
        jsonrpc: '2.0',
        method: 'notifications/initialized',
        params: {},
      })}\n`,
    );
    child.stdin.write(
      `${JSON.stringify({
        jsonrpc: '2.0',
        id: 2,
        method: 'tools/list',
        params: {},
      })}\n`,
    );
  });
}

test('bin/sahasra-mcp.mjs executes live JSON-RPC initialize + tools/list (full=25 and core=11)', async (t) => {
  const local = resolveLocalBinary({ cwd: repoRoot, packageRoot: pkgRoot });
  if (!local) {
    t.skip('No local sahasra binary compiled in this environment');
    return;
  }

  const fullResponses = await runStdioRpc(['--socket', '/tmp/sahasra-mcp-test-none.sock']);
  assert.equal(fullResponses[0].result.protocolVersion, '2025-03-26');
  assert.equal(fullResponses[1].result.tools.length, 25);

  const coreResponses = await runStdioRpc([
    '--socket',
    '/tmp/sahasra-mcp-test-none.sock',
    '--profile',
    'core',
  ]);
  assert.equal(coreResponses[1].result.tools.length, 11);
  assert.ok(
    coreResponses[1].result.tools.every(
      (tool) =>
        typeof tool.annotations?.readOnlyHint === 'boolean' &&
        typeof tool.annotations?.destructiveHint === 'boolean' &&
        typeof tool.annotations?.idempotentHint === 'boolean' &&
        typeof tool.annotations?.openWorldHint === 'boolean',
    ),
    'Every MCP tool must expose all four boolean ToolAnnotations hints',
  );
});
