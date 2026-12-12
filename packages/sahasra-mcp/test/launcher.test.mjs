import assert from 'node:assert/strict';
import { execFileSync, spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { EventEmitter } from 'node:events';
import {
  accessSync,
  chmodSync,
  constants,
  cpSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { delimiter, dirname, join, resolve } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

import {
  buildSahasraMcpArgs,
  detectLauncherMetaFlag,
  ensureSahasraBinary,
  parseChecksumManifest,
  resolveLocalBinary,
  resolvePlatformAsset,
  spawnSahasra,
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

test('buildSahasraMcpArgs handles global-flag + mcp, value-taking mcp flags, -- separator, and real global flags', () => {
  // Explicit `mcp` preceded by global flags must be stripped once (no duplicate `mcp`).
  assert.deepEqual(
    buildSahasraMcpArgs(['--socket', '/tmp/s.sock', 'mcp', '--profile', 'core']),
    ['--socket', '/tmp/s.sock', 'mcp', '--profile', 'core'],
  );
  assert.deepEqual(
    buildSahasraMcpArgs([
      '--socket',
      '/tmp/s.sock',
      '-q',
      '-v',
      '-vv',
      '-qv',
      '--verbose',
      '--no-color',
      '--json',
      'mcp',
      '--profile',
      'core',
    ]),
    [
      '--socket',
      '/tmp/s.sock',
      '-q',
      '-v',
      '-vv',
      '-qv',
      '--verbose',
      '--no-color',
      '--json',
      'mcp',
      '--profile',
      'core',
    ],
  );

  // Strip at most ONE explicit `mcp` token.
  assert.deepEqual(
    buildSahasraMcpArgs(['--socket', '/tmp/s.sock', 'mcp', 'mcp', '--profile', 'core']),
    ['--socket', '/tmp/s.sock', 'mcp', 'mcp', '--profile', 'core'],
  );

  // Value-taking mcp flags must keep their values intact even when values look like global flags or `mcp`.
  assert.deepEqual(
    buildSahasraMcpArgs(['--client-name', '--json', '--socket', '/tmp/s.sock']),
    ['--socket', '/tmp/s.sock', 'mcp', '--client-name', '--json'],
  );
  assert.deepEqual(buildSahasraMcpArgs(['--client-name', '--socket']), [
    'mcp',
    '--client-name',
    '--socket',
  ]);
  assert.deepEqual(
    buildSahasraMcpArgs([
      '--profile',
      '--quiet',
      '--enclave-allow',
      '-v',
      '--transport',
      '--no-color',
    ]),
    ['mcp', '--profile', '--quiet', '--enclave-allow', '-v', '--transport', '--no-color'],
  );
  assert.deepEqual(buildSahasraMcpArgs(['--client-name', 'mcp', '--profile', 'core']), [
    'mcp',
    '--client-name',
    'mcp',
    '--profile',
    'core',
  ]);
  assert.deepEqual(buildSahasraMcpArgs(['--socket', 'mcp', '--profile', 'core']), [
    '--socket',
    'mcp',
    'mcp',
    '--profile',
    'core',
  ]);
  assert.deepEqual(buildSahasraMcpArgs(['--client-name=--socket', '--token=secret']), [
    '--token=secret',
    'mcp',
    '--client-name=--socket',
  ]);
  assert.deepEqual(buildSahasraMcpArgs(['print-config', '--client', '--json']), [
    'mcp',
    'print-config',
    '--client',
    '--json',
  ]);

  // `--` immediately stops reordering and forwards everything after it verbatim to `mcp`.
  assert.deepEqual(
    buildSahasraMcpArgs(['--profile', 'core', '--', '--socket', '/tmp/x']),
    ['mcp', '--profile', 'core', '--', '--socket', '/tmp/x'],
  );
  assert.deepEqual(
    buildSahasraMcpArgs(['--socket', '/tmp/s.sock', '--', '--json', 'mcp']),
    ['--socket', '/tmp/s.sock', 'mcp', '--', '--json', 'mcp'],
  );
  assert.deepEqual(buildSahasraMcpArgs(['--', 'mcp', '--socket', '/tmp/x']), [
    'mcp',
    '--',
    'mcp',
    '--socket',
    '/tmp/x',
  ]);

  // Phantom global flags (--base-url, --timeout-ms) must NOT be hoisted before `mcp`.
  assert.deepEqual(
    buildSahasraMcpArgs(['--base-url', 'http://127.0.0.1:8080', '--timeout-ms', '5000']),
    ['mcp', '--base-url', 'http://127.0.0.1:8080', '--timeout-ms', '5000'],
  );
});

test('detectLauncherMetaFlag detects only standalone top-level help/version flags', () => {
  assert.equal(detectLauncherMetaFlag([]), null);
  assert.equal(detectLauncherMetaFlag(['--help']), 'help');
  assert.equal(detectLauncherMetaFlag(['-h']), 'help');
  assert.equal(detectLauncherMetaFlag(['--version']), 'version');
  assert.equal(detectLauncherMetaFlag(['-V']), 'version');
  assert.equal(detectLauncherMetaFlag(['--socket', '/tmp/s.sock', '--help']), 'help');
  assert.equal(detectLauncherMetaFlag(['--profile', 'core', '-V']), 'version');

  // Never hijack option values for value-taking flags.
  assert.equal(
    detectLauncherMetaFlag(['--client-name', '-V', '--socket', '/tmp/s.sock']),
    null,
  );
  assert.equal(detectLauncherMetaFlag(['--client-name', '-h']), null);
  assert.equal(detectLauncherMetaFlag(['--token', '-h']), null);
  assert.equal(detectLauncherMetaFlag(['--token', '--version']), null);
  assert.equal(detectLauncherMetaFlag(['--socket', '--help']), null);
  assert.equal(detectLauncherMetaFlag(['--profile', '-V']), null);
  assert.equal(detectLauncherMetaFlag(['--enclave-allow', '-h']), null);
  assert.equal(detectLauncherMetaFlag(['--transport', '--help']), null);
  assert.equal(detectLauncherMetaFlag(['--client-name=-V']), null);
  assert.equal(detectLauncherMetaFlag(['--token=-h']), null);

  // Stop at passthrough subcommand (`print-config`).
  assert.equal(detectLauncherMetaFlag(['print-config', '--help']), null);
  assert.equal(detectLauncherMetaFlag(['print-config', '-h']), null);
  assert.equal(detectLauncherMetaFlag(['print-config', '-V']), null);
  assert.equal(
    detectLauncherMetaFlag(['--socket', '/tmp/s.sock', 'print-config', '--help']),
    null,
  );
  assert.equal(detectLauncherMetaFlag(['mcp', 'print-config', '--help']), null);

  // Stop at `--`.
  assert.equal(detectLauncherMetaFlag(['--', '--help']), null);
  assert.equal(detectLauncherMetaFlag(['--', '-h']), null);
  assert.equal(detectLauncherMetaFlag(['--', '--version']), null);
  assert.equal(detectLauncherMetaFlag(['--', '-V']), null);
  assert.equal(detectLauncherMetaFlag(['--profile', 'core', '--', '--help']), null);

  // Values equal to `print-config` or `--` are consumed by their option and do not prematurely stop scanning.
  assert.equal(detectLauncherMetaFlag(['--client-name', 'print-config', '--help']), 'help');
  assert.equal(detectLauncherMetaFlag(['--client-name', '--', '-V']), 'version');
});

test('resolveLocalBinary honors an explicit build and skips non-executable PATH files', {
  skip: process.platform === 'win32',
}, (t) => {
  const tmp = mkdtempSync(join(tmpdir(), 'sahasra-mcp-path-'));
  t.after(() => rmSync(tmp, { recursive: true, force: true }));
  const nonExec = join(tmp, 'blocked', 'sahasra');
  const installed = join(tmp, 'bin', 'sahasra');
  const explicit = join(tmp, 'target', 'debug', 'sahasra');
  for (const file of [nonExec, installed, explicit]) {
    mkdirSync(dirname(file), { recursive: true });
    writeFileSync(file, '#!/bin/sh\nexit 0\n');
    chmodSync(file, file === nonExec ? 0o644 : 0o755);
  }

  const env = { PATH: [dirname(nonExec), dirname(installed)].join(delimiter) };
  const opts = { cwd: tmp, env };
  assert.equal(resolveLocalBinary(opts), installed);
  assert.equal(
    resolveLocalBinary({ ...opts, env: { ...env, SAHASRA_BIN: join('target', 'debug', 'sahasra') } }),
    explicit,
  );
  assert.equal(
    resolveLocalBinary({ cwd: tmp, env: { PATH: ['./target/debug', '.', ''].join(delimiter) } }),
    null,
  );
  assert.throws(
    () => resolveLocalBinary({ ...opts, env: { ...env, SAHASRA_BIN: nonExec } }),
    /SAHASRA_BIN is not executable/,
  );
});

function buildTarGzFixture(tmpDir, archiveName, binaryContent, daemonContent = '#!/bin/sh\necho daemon\n') {
  const srcDir = join(tmpDir, 'src');
  const archivePath = join(tmpDir, archiveName);
  mkdirSync(srcDir, { recursive: true });
  writeFileSync(join(srcDir, 'sahasra'), binaryContent);
  writeFileSync(join(srcDir, 'sahasrad'), daemonContent);
  chmodSync(join(srcDir, 'sahasra'), 0o755);
  chmodSync(join(srcDir, 'sahasrad'), 0o755);
  execFileSync('tar', ['-czf', archivePath, '-C', srcDir, 'sahasra', 'sahasrad']);
  const archiveBytes = readFileSync(archivePath);
  const archiveSha = createHash('sha256').update(archiveBytes).digest('hex');
  return {
    archiveBytes,
    manifestText: `${archiveSha}  ${archiveName}\n`,
    binarySha: createHash('sha256').update(Buffer.from(binaryContent)).digest('hex'),
    daemonSha: createHash('sha256').update(Buffer.from(daemonContent)).digest('hex'),
  };
}

test('ensureSahasraBinary persists sha256 sidecars, reuses valid cache, and self-heals corrupt/non-executable cache', async () => {
  if (process.platform === 'win32') {
    return;
  }
  const tmp = mkdtempSync(join(tmpdir(), 'sahasra-mcp-test-'));
  try {
    const cacheDir = join(tmp, 'cache');
    const binaryContent = '#!/bin/sh\necho ok\n';
    const daemonContent = '#!/bin/sh\necho daemon\n';
    const fixture = buildTarGzFixture(
      tmp,
      'sahasra-v1.3.3-linux-x86_64.tar.gz',
      binaryContent,
      daemonContent,
    );

    let archiveFetchCount = 0;
    const mockFetch = async (url) => {
      if (url.endsWith('/checksums-sha256.txt')) {
        return new Response(fixture.manifestText, { status: 200 });
      }
      if (url.endsWith('/sahasra-v1.3.3-linux-x86_64.tar.gz')) {
        archiveFetchCount += 1;
        return new Response(fixture.archiveBytes, { status: 200 });
      }
      return new Response('not found', { status: 404 });
    };

    const logs = [];
    const runEnsure = () =>
      ensureSahasraBinary({
        version: '1.3.3',
        platform: 'linux',
        arch: 'x64',
        env: { SAHASRA_BIN: join(tmp, 'unused-local-override') },
        cacheRoot: cacheDir,
        releaseBaseUrl: 'https://releases.test/v1.3.3',
        fetchImpl: mockFetch,
        skipLocal: true,
        log: (msg) => logs.push(msg),
      });

    // 1. Cold cache downloads, verifies archive, extracts binaries, and persists .sha256 sidecars.
    const binPath = await runEnsure();
    const daemonPath = join(dirname(binPath), 'sahasrad');
    assert.equal(archiveFetchCount, 1);
    assert.equal(existsSync(binPath), true);
    assert.equal(existsSync(daemonPath), true);
    assert.equal(readFileSync(`${binPath}.sha256`, 'utf8').trim(), fixture.binarySha);
    assert.equal(readFileSync(`${daemonPath}.sha256`, 'utf8').trim(), fixture.daemonSha);

    // 2. Warm valid cache returns immediately with zero network fetches.
    const cachedHitPath = await runEnsure();
    assert.equal(cachedHitPath, binPath);
    assert.equal(archiveFetchCount, 1);

    // 3. Truncating cached binary to 0 bytes triggers self-healing re-download.
    logs.length = 0;
    writeFileSync(binPath, '');
    await runEnsure();
    assert.equal(archiveFetchCount, 2);
    assert.equal(readFileSync(binPath, 'utf8'), binaryContent);
    assert.equal(readFileSync(`${binPath}.sha256`, 'utf8').trim(), fixture.binarySha);
    assert.ok(logs.some((line) => line.includes('empty (0 bytes)')));

    // 4. Overwriting cached binary with garbage bytes triggers SHA-256 mismatch self-healing.
    logs.length = 0;
    writeFileSync(binPath, 'corrupt-garbage-bytes\n');
    chmodSync(binPath, 0o755);
    await runEnsure();
    assert.equal(archiveFetchCount, 3);
    assert.equal(readFileSync(binPath, 'utf8'), binaryContent);
    assert.ok(logs.some((line) => line.includes('SHA-256 mismatch')));

    // 5. Removing executable permission (chmod 644) triggers X_OK self-healing.
    logs.length = 0;
    chmodSync(binPath, 0o644);
    await runEnsure();
    assert.equal(archiveFetchCount, 4);
    assert.doesNotThrow(() => accessSync(binPath, constants.X_OK));
    assert.ok(logs.some((line) => line.includes('X_OK')));

    // 6. Missing or corrupt .sha256 sidecar triggers fail-closed self-healing.
    logs.length = 0;
    rmSync(`${binPath}.sha256`);
    await runEnsure();
    assert.equal(archiveFetchCount, 5);
    assert.equal(readFileSync(`${binPath}.sha256`, 'utf8').trim(), fixture.binarySha);
    assert.ok(logs.some((line) => line.includes('missing SHA-256 sidecar')));

    logs.length = 0;
    writeFileSync(`${binPath}.sha256`, 'not-a-valid-sha256\n');
    await runEnsure();
    assert.equal(archiveFetchCount, 6);
    assert.equal(readFileSync(`${binPath}.sha256`, 'utf8').trim(), fixture.binarySha);
    assert.ok(logs.some((line) => line.includes('corrupt SHA-256 sidecar')));

    // 7. Corrupt cached daemon (`sahasrad`) also triggers full targetDir self-healing.
    logs.length = 0;
    writeFileSync(daemonPath, 'corrupt-daemon');
    chmodSync(daemonPath, 0o755);
    await runEnsure();
    assert.equal(archiveFetchCount, 7);
    assert.equal(readFileSync(daemonPath, 'utf8'), daemonContent);
    assert.ok(logs.some((line) => line.includes('sahasrad: SHA-256 mismatch')));

    // 8. Tampered release archive MUST still fail closed before extraction.
    const badFetch = async (url) => {
      if (url.endsWith('/checksums-sha256.txt')) {
        return new Response(`${'0'.repeat(64)}  sahasra-v1.3.3-linux-x86_64.tar.gz\n`, {
          status: 200,
        });
      }
      return new Response(fixture.archiveBytes, { status: 200 });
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

test('bin/sahasra-mcp.mjs honors standalone meta flags without hijacking option values or subcommands', () => {
  if (process.platform === 'win32') {
    return;
  }
  const tmp = mkdtempSync(join(tmpdir(), 'sahasra-mcp-meta-'));
  try {
    // Standalone --help / -h writes help to stderr and keeps stdout completely empty.
    for (const flag of ['--help', '-h']) {
      const res = spawnSync(process.execPath, [binEntrypoint, flag], {
        encoding: 'utf8',
      });
      assert.equal(res.status, 0);
      assert.equal(res.stdout, '');
      assert.match(res.stderr, /stdio MCP launcher for Sahasra/);
    }

    // Standalone --version / -V prints version to stdout and exits 0.
    for (const flag of ['--version', '-V']) {
      const res = spawnSync(process.execPath, [binEntrypoint, flag], {
        encoding: 'utf8',
      });
      assert.equal(res.status, 0);
      assert.match(res.stdout, /^sahasra-mcp \d+\.\d+\.\d+ \(sahasra \d+\.\d+\.\d+\)\n$/);
      assert.equal(res.stderr, '');
    }

    // Stub executable echoes forwarded argv as a single JSON line on stdout.
    const stubBin = join(tmp, 'sahasra-stub');
    writeFileSync(
      stubBin,
      `#!${process.execPath}\nprocess.stdout.write(JSON.stringify(process.argv.slice(2)) + '\\n');\n`,
    );
    chmodSync(stubBin, 0o755);

    const runWithStub = (args) => {
      const res = spawnSync(process.execPath, [binEntrypoint, ...args], {
        encoding: 'utf8',
        env: { ...process.env, SAHASRA_BIN: stubBin },
      });
      assert.equal(res.status, 0, `expected exit 0 for ${JSON.stringify(args)}, stderr=${res.stderr}`);
      assert.equal(res.stderr, '');
      return JSON.parse(res.stdout.trim());
    };

    assert.deepEqual(runWithStub(['--client-name', '-V', '--socket', '/tmp/s.sock']), [
      '--socket',
      '/tmp/s.sock',
      'mcp',
      '--client-name',
      '-V',
    ]);
    assert.deepEqual(runWithStub(['--token', '-h']), ['--token', '-h', 'mcp']);
    assert.deepEqual(runWithStub(['--socket', '/tmp/s.sock', 'print-config', '--help']), [
      '--socket',
      '/tmp/s.sock',
      'mcp',
      'print-config',
      '--help',
    ]);
    assert.deepEqual(runWithStub(['--profile', 'core', '--', '--help']), [
      'mcp',
      '--profile',
      'core',
      '--',
      '--help',
    ]);
    assert.deepEqual(runWithStub(['--socket', '/tmp/s.sock', 'mcp', '--profile', 'core']), [
      '--socket',
      '/tmp/s.sock',
      'mcp',
      '--profile',
      'core',
    ]);
    assert.deepEqual(runWithStub(['--client-name', '--socket']), [
      'mcp',
      '--client-name',
      '--socket',
    ]);
  } finally {
    rmSync(tmp, { recursive: true, force: true });
  }
});

test('spawnSahasra reports binaryPath on both synchronous throw (ENOEXEC) and async error (EACCES)', () => {
  // 1. Synchronous spawn() throw (e.g. macOS posix_spawn ENOEXEC)
  let syncStderr = '';
  let syncFailed = 0;
  const syncChild = spawnSahasra('/tmp/corrupt/sahasra', ['mcp'], {
    spawnImpl: () => {
      const err = new Error('spawn ENOEXEC');
      err.code = 'ENOEXEC';
      throw err;
    },
    stderr: { write: (chunk) => (syncStderr += chunk) },
    onSignalRegister: () => {},
    onSpawnError: () => {
      syncFailed += 1;
    },
  });
  assert.equal(syncChild, null);
  assert.equal(syncFailed, 1);
  assert.match(syncStderr, /\[sahasra-mcp\] Failed to spawn \/tmp\/corrupt\/sahasra: spawn ENOEXEC/);

  // 2. Asynchronous child 'error' event (e.g. EACCES / ENOENT)
  let asyncStderr = '';
  let asyncFailed = 0;
  const fakeChild = new EventEmitter();
  fakeChild.kill = () => {};
  const returned = spawnSahasra('/tmp/noexec/sahasra', ['mcp'], {
    spawnImpl: () => fakeChild,
    stderr: { write: (chunk) => (asyncStderr += chunk) },
    onSignalRegister: () => {},
    onSpawnError: () => {
      asyncFailed += 1;
    },
  });
  assert.equal(returned, fakeChild);
  const eacces = new Error('spawn /tmp/noexec/sahasra EACCES');
  eacces.code = 'EACCES';
  fakeChild.emit('error', eacces);
  assert.equal(asyncFailed, 1);
  assert.match(asyncStderr, /\[sahasra-mcp\] Failed to spawn \/tmp\/noexec\/sahasra: .*EACCES/);
});

test('bin/sahasra-mcp.mjs reports invalid explicit binaries and spawn errors with empty stdout', () => {
  if (process.platform === 'win32') {
    return;
  }
  const tmp = mkdtempSync(join(tmpdir(), 'sahasra-mcp-spawn-err-'));
  try {
    // Reject a non-executable explicit SAHASRA_BIN during resolution.
    const nonExecBin = join(tmp, 'sahasra-chmod-644');
    writeFileSync(nonExecBin, '#!/bin/sh\necho nope\n');
    chmodSync(nonExecBin, 0o644);

    const nonExecRes = spawnSync(process.execPath, [binEntrypoint], {
      encoding: 'utf8',
      env: { ...process.env, SAHASRA_BIN: nonExecBin },
    });
    assert.equal(nonExecRes.status, 1);
    assert.equal(nonExecRes.stdout, '');
    assert.ok(
      nonExecRes.stderr.includes(nonExecBin),
      `expected stderr to include binaryPath ${nonExecBin}, got: ${nonExecRes.stderr}`,
    );
    assert.match(nonExecRes.stderr, /SAHASRA_BIN is not executable/);

    // ENOENT: executable with nonexistent interpreter shebang (cross-platform on macOS + Linux;
    // unlike raw ENOEXEC, glibc execvp() on Linux does NOT fall back to /bin/sh on ENOENT).
    const badInterpBin = join(tmp, 'sahasra-bad-interp');
    writeFileSync(badInterpBin, '#!/nonexistent-sahasra-interpreter-00000\n');
    chmodSync(badInterpBin, 0o755);

    const badInterpRes = spawnSync(process.execPath, [binEntrypoint], {
      encoding: 'utf8',
      env: { ...process.env, SAHASRA_BIN: badInterpBin },
    });
    assert.equal(badInterpRes.status, 1);
    assert.equal(badInterpRes.stdout, '');
    assert.ok(
      badInterpRes.stderr.includes(badInterpBin),
      `expected stderr to include binaryPath ${badInterpBin}, got: ${badInterpRes.stderr}`,
    );
    assert.match(badInterpRes.stderr, /Failed to spawn/);

    // ENOEXEC: on macOS, libuv uses posix_spawn() and throws ENOEXEC synchronously from spawn().
    // (On Linux, libuv calls glibc execvp(), which per POSIX intercepts kernel ENOEXEC and falls
    // back to invoking `/bin/sh <file>`, exiting 127 rather than failing spawn(); the synchronous
    // ENOEXEC throw path itself is tested cross-platform via spawnSahasra above.)
    if (process.platform === 'darwin') {
      const badExecBin = join(tmp, 'sahasra-enoexec');
      writeFileSync(badExecBin, Buffer.from([0x00, 0x01, 0x02, 0x03, 0x04, 0x05]));
      chmodSync(badExecBin, 0o755);

      const enoexecRes = spawnSync(process.execPath, [binEntrypoint], {
        encoding: 'utf8',
        env: { ...process.env, SAHASRA_BIN: badExecBin },
      });
      assert.equal(enoexecRes.status, 1);
      assert.equal(enoexecRes.stdout, '');
      assert.ok(
        enoexecRes.stderr.includes(badExecBin),
        `expected stderr to include binaryPath ${badExecBin}, got: ${enoexecRes.stderr}`,
      );
      assert.match(enoexecRes.stderr, /Failed to spawn/);
      assert.match(enoexecRes.stderr, /ENOEXEC/);
    }
  } finally {
    rmSync(tmp, { recursive: true, force: true });
  }
});

test('bin/sahasra-mcp.mjs ignores Cargo builds, prefers PATH, and heals corrupt cache', async () => {
  if (process.platform === 'win32') {
    return;
  }
  const tmp = mkdtempSync(join(tmpdir(), 'sahasra-mcp-e2e-heal-'));
  let server = null;
  try {
    const pkg = JSON.parse(readFileSync(join(pkgRoot, 'package.json'), 'utf8'));
    const binaryVersion = pkg.sahasraVersion || pkg.version;
    const asset = resolvePlatformAsset(binaryVersion, process.platform, process.arch);

    const project = join(tmp, 'project');
    const packageParent = join(tmp, 'npm-project');
    const isolatedPkg = join(packageParent, 'node_modules', 'sahasra-mcp');
    mkdirSync(isolatedPkg, { recursive: true });
    cpSync(join(pkgRoot, 'package.json'), join(isolatedPkg, 'package.json'));
    cpSync(join(pkgRoot, 'bin'), join(isolatedPkg, 'bin'), { recursive: true });
    cpSync(join(pkgRoot, 'lib'), join(isolatedPkg, 'lib'), { recursive: true });
    const isolatedBinEntrypoint = join(isolatedPkg, 'bin', 'sahasra-mcp.mjs');

    for (const root of [project, packageParent]) {
      for (const profile of ['debug', 'release']) {
        const unrelatedBuild = join(root, 'target', profile, asset.binaryName);
        mkdirSync(dirname(unrelatedBuild), { recursive: true });
        writeFileSync(unrelatedBuild, '#!/bin/sh\necho unrelated-build\n', { mode: 0o755 });
      }
    }
    const installedDir = join(tmp, 'bin');
    mkdirSync(installedDir);
    writeFileSync(join(installedDir, asset.binaryName), '#!/bin/sh\necho installed\n', { mode: 0o755 });

    const stubContent = [
      `#!${process.execPath}`,
      'const frame = { jsonrpc: "2.0", id: 1, result: { ok: true, argv: process.argv.slice(2) } };',
      'process.stdout.write(JSON.stringify(frame) + "\\n");',
      '',
    ].join('\n');
    const fixture = buildTarGzFixture(tmp, asset.archiveName, stubContent);

    let downloadHits = 0;
    server = createServer((req, res) => {
      if (req.url === '/checksums-sha256.txt') {
        res.writeHead(200, { 'content-type': 'text/plain' });
        res.end(fixture.manifestText);
        return;
      }
      if (req.url === `/${asset.archiveName}`) {
        downloadHits += 1;
        res.writeHead(200, { 'content-type': 'application/octet-stream' });
        res.end(fixture.archiveBytes);
        return;
      }
      res.writeHead(404);
      res.end('not found');
    });
    await new Promise((resolveListen) => server.listen(0, '127.0.0.1', resolveListen));
    const { port } = server.address();
    const baseUrl = `http://127.0.0.1:${port}`;

    const cacheDir = join(tmp, 'cache');
    const cachedBin = join(
      cacheDir,
      `v${binaryVersion.replace(/^v/, '')}`,
      asset.target,
      asset.binaryName,
    );
    const cleanPath = (process.env.PATH || '')
      .split(delimiter)
      .filter((dir) => dir && !existsSync(join(dir, asset.binaryName)))
      .join(delimiter);

    const runLauncher = (extraArgs, path = cleanPath) =>
      new Promise((resolveRun, rejectRun) => {
        const child = spawn(process.execPath, [isolatedBinEntrypoint, ...extraArgs], {
          cwd: project,
          stdio: ['ignore', 'pipe', 'pipe'],
          env: {
            ...process.env,
            PATH: path,
            SAHASRA_BIN: '',
            SAHASRA_MCP_CACHE_DIR: cacheDir,
            SAHASRA_RELEASE_BASE_URL: baseUrl,
          },
        });
        let stdout = '';
        let stderr = '';
        child.stdout.on('data', (d) => {
          stdout += d.toString('utf8');
        });
        child.stderr.on('data', (d) => {
          stderr += d.toString('utf8');
        });
        child.on('error', rejectRun);
        child.on('close', (code) => resolveRun({ code, stdout, stderr }));
      });

    // Pre-seed a corrupt 0-byte cached binary, then verify self-healing & pure JSON-RPC stdout.
    mkdirSync(dirname(cachedBin), { recursive: true });
    writeFileSync(cachedBin, '');
    const installed = await runLauncher([], installedDir);
    assert.deepEqual(installed, { code: 0, stdout: 'installed\n', stderr: '' });
    assert.equal(downloadHits, 0);

    const first = await runLauncher(['--profile', 'core']);
    assert.equal(first.code, 0, `stderr=${first.stderr}`);
    assert.equal(downloadHits, 1);
    assert.match(first.stderr, /Cached binary validation failed/);
    const firstFrame = JSON.parse(first.stdout.trim());
    assert.equal(firstFrame.jsonrpc, '2.0');
    assert.deepEqual(firstFrame.result.argv, ['mcp', '--profile', 'core']);

    const warm = await runLauncher(['--profile', 'core']);
    assert.deepEqual(warm, { code: 0, stdout: first.stdout, stderr: '' });
    assert.equal(downloadHits, 1);

    // Corrupt with chmod 644 and verify self-healing again with pure JSON-RPC stdout.
    chmodSync(cachedBin, 0o644);
    const second = await runLauncher(['--socket', '/tmp/s.sock', 'mcp', '--profile', 'core']);
    assert.equal(second.code, 0, `stderr=${second.stderr}`);
    assert.equal(downloadHits, 2);
    assert.match(second.stderr, /X_OK/);
    const secondFrame = JSON.parse(second.stdout.trim());
    assert.equal(secondFrame.jsonrpc, '2.0');
    assert.deepEqual(secondFrame.result.argv, [
      '--socket',
      '/tmp/s.sock',
      'mcp',
      '--profile',
      'core',
    ]);

    // Corrupt with garbage bytes and verify self-healing again with pure JSON-RPC stdout.
    writeFileSync(cachedBin, 'not-a-binary');
    chmodSync(cachedBin, 0o755);
    const third = await runLauncher(['--client-name', '-V']);
    assert.equal(third.code, 0, `stderr=${third.stderr}`);
    assert.equal(downloadHits, 3);
    assert.match(third.stderr, /SHA-256 mismatch/);
    const thirdFrame = JSON.parse(third.stdout.trim());
    assert.equal(thirdFrame.jsonrpc, '2.0');
    assert.deepEqual(thirdFrame.result.argv, ['mcp', '--client-name', '-V']);
  } finally {
    if (server) {
      await new Promise((resolveClose) => server.close(resolveClose));
    }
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

async function runStdioRpc(extraArgs, home) {
  return new Promise((resolvePromise, rejectPromise) => {
    const child = spawn(process.execPath, [binEntrypoint, ...extraArgs], {
      cwd: repoRoot,
      stdio: ['pipe', 'pipe', 'pipe'],
      env: { ...process.env, SAHASRA_HOME: home },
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
  const local = resolveLocalBinary({ cwd: repoRoot });
  if (!local) {
    t.skip('No executable set by SAHASRA_BIN or found on PATH');
    return;
  }

  const home = mkdtempSync(join(tmpdir(), 'sahasra-mcp-rpc-'));
  t.after(() => rmSync(home, { recursive: true, force: true }));
  const socketArgs = ['--socket', join(home, 's.sock')];
  const fullResponses = await runStdioRpc(socketArgs, home);
  assert.equal(fullResponses[0].result.protocolVersion, '2025-03-26');
  assert.equal(fullResponses[1].result.tools.length, 25);

  const coreResponses = await runStdioRpc([...socketArgs, '--profile', 'core'], home);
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
