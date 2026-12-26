/** Run the live suite against an isolated local Chromium daemon, including WebSocket gates. */
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { discoverBinaries } from './head-to-head/mcp_client.ts';
import { parseCliArgs, runBenchmarks } from './runner.ts';
import { formatReportJson, formatReportMarkdown } from './reporter.ts';

async function main(): Promise<number> {
  const args = process.argv.slice(2);
  const options = parseCliArgs(args);
  if (options.help) {
    process.stdout.write('bun run benchmarks/run-local.ts [--gate all|BG-01,...] [--rounds N] [--warmup N] [--format json|markdown|both] [--output PREFIX]\n');
    return 0;
  }
  if (args.some(arg => /^--(mode|socket|token|base-url)(=|$)/.test(arg))) {
    throw new Error('Use runner.ts to specify a mode or an existing daemon');
  }
  const bins = discoverBinaries(process.cwd());
  if (!bins.sahasraDaemon || !bins.chromePath) throw new Error('Install sahasrad and Chrome first');
  // Ask the OS for a free port. Verify the owner again after startup and before any write.
  const reserve = Bun.serve({ hostname: '127.0.0.1', port: 0, fetch: () => new Response(null) });
  const addr = '127.0.0.1:' + reserve.port;
  const baseUrl = 'http://' + addr;
  reserve.stop(true);
  const home = mkdtempSync(join(tmpdir(), 'sahasra-live-'));
  let child: BunSubprocess | undefined;
  let verified = false;
  try {
    child = Bun.spawn({
      cmd: [
        bins.sahasraDaemon, '--driver', 'chromium', '--listen-tcp', addr,
        '--ram-budget', '4096', '--max-hands', '32',
      ],
      env: {
        ...process.env, SAHASRA_HOME: home, SAHASRA_SOCKET: join(home, 'daemon.sock'),
        SAHASRA_CHROMIUM_BIN: bins.chromePath, SAHASRA_CONFIG: undefined, SAHASRA_TOKEN: undefined,
        SAHASRA_LISTEN_TCP: undefined, NO_PROXY: '127.0.0.1,localhost', no_proxy: '127.0.0.1,localhost',
      },
      stdin: 'ignore', stdout: 'ignore', stderr: 'inherit',
    });
    for (let i = 0; i < 150; i += 1) {
      const health = await fetch(baseUrl + '/v1/health', { signal: AbortSignal.timeout(500) }).catch(() => null);
      if (health?.ok) {
        const { data } = await health.json() as { data?: { pid: number; driver: string } };
        if (data?.pid !== child.pid || data.driver !== 'chromium') throw new Error('Wrong daemon or driver');
        verified = true;
        break;
      }
      await Bun.sleep(50);
    }
    if (!verified) throw new Error('Isolated Chromium daemon did not become ready');
    const report = await runBenchmarks({
      ...options, mode: 'daemon', baseUrl,
      processEnv: { SAHASRA_BENCH_DAEMON_PID: String(child.pid) },
    });
    if (options.format !== 'json') process.stdout.write(formatReportMarkdown(report) + '\n');
    if (options.format !== 'markdown') process.stdout.write(formatReportJson(report) + '\n');
    return report.summary.overallStatus === 'FAIL' || !report.summary.passed && !report.summary.warned ? 1 : 0;
  } finally {
    if (child) {
      if (verified) {
        await fetch(baseUrl + '/v1/shutdown', {
          method: 'POST', signal: AbortSignal.timeout(3000),
        }).catch(() => undefined);
      } else {
        try { child.kill('SIGTERM'); } catch { /* Exited before binding */ }
      }
      const kill = setTimeout(() => child?.kill('SIGKILL'), 5000);
      try { await child.exited; } finally { clearTimeout(kill); }
    }
    rmSync(home, { force: true, recursive: true });
  }
}

if (import.meta.main) process.exit(await main());
