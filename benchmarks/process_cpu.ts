/**
 * OS process discovery and `%CPU` sampling helpers for Sahasra live benchmarks.
 *
 * Uses `ps` and `pgrep` via `execFileSync` (overridable for deterministic unit tests)
 * and never fabricates process telemetry when a process is absent.
 */

import { execFileSync } from 'node:child_process';
import { summarizeSamples, type StatisticalSummary } from './stats.ts';

export type ProcessCommandRunner = (
  command: string,
  args: readonly string[],
) => string | null;

export interface ProcessDiscoveryOptions {
  env?: Record<string, string | undefined>;
  commandRunner?: ProcessCommandRunner;
}

export interface ProcessCpuSampleSummary {
  pid: number;
  samples: number[];
  summary: StatisticalSummary;
  meanPct: number;
}

export interface DualProcessCpuWindowOptions {
  daemonPid: number | null;
  deskPid: number | null;
  windowMs: number;
  intervalMs: number;
  signal?: AbortSignal;
  commandRunner?: ProcessCommandRunner;
  sleep?: (ms: number, signal?: AbortSignal) => Promise<void>;
}

export interface DualProcessCpuWindowResult {
  elapsedMs: number;
  ticks: number;
  daemon: ProcessCpuSampleSummary | null;
  desk: ProcessCpuSampleSummary | null;
}

function defaultProcessCommandRunner(
  command: string,
  args: readonly string[],
): string | null {
  try {
    return execFileSync(command, args, {
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'ignore'],
      timeout: 2000,
    });
  } catch {
    return null;
  }
}

/**
 * Parses a positive integer process ID from a number or trimmed string.
 */
export function parsePositivePid(
  raw: string | number | null | undefined,
): number | null {
  if (typeof raw === 'number') {
    return Number.isSafeInteger(raw) && raw > 0 ? raw : null;
  }
  if (typeof raw !== 'string') {
    return null;
  }
  const trimmed = raw.trim();
  if (!/^\d+$/.test(trimmed)) {
    return null;
  }
  const parsed = Number.parseInt(trimmed, 10);
  return Number.isSafeInteger(parsed) && parsed > 0 ? parsed : null;
}

function parsePgrepFirstPid(stdout: string): number | null {
  const lines = stdout.split(/\r?\n/);
  for (const line of lines) {
    const pid = parsePositivePid(line);
    if (pid !== null) {
      return pid;
    }
  }
  return null;
}

/**
 * Parses `ps -o %cpu= -p <pid>` output across macOS and Linux, handling optional
 * `%CPU` / `CPU` headers, whitespace, and comma decimal separators.
 *
 * Returns `null` when empty, header-only, negative, or non-numeric.
 */
export function parsePsCpuOutput(stdout: string): number | null {
  const lines = stdout
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((line) => line.length > 0);

  const firstLine = lines[0];
  if (firstLine === undefined) {
    return null;
  }

  const dataLines = /^%?cpu$/i.test(firstLine) ? lines.slice(1) : lines;
  if (dataLines.length === 0) {
    return null;
  }

  let total = 0;
  for (const line of dataLines) {
    const normalized = line.replace(',', '.');
    if (!/^(?:\d+(?:\.\d+)?|\.\d+)$/.test(normalized)) {
      return null;
    }
    const value = Number(normalized);
    if (!Number.isFinite(value) || value < 0) {
      return null;
    }
    total += value;
  }

  return total;
}

/**
 * Samples OS `%CPU` for a single PID using `ps -o %cpu= -p <pid>`.
 */
export function sampleProcessCpuPct(
  pid: number,
  commandRunner: ProcessCommandRunner = defaultProcessCommandRunner,
): number | null {
  if (!Number.isSafeInteger(pid) || pid <= 0) {
    return null;
  }
  const stdout = commandRunner('ps', ['-o', '%cpu=', '-p', String(pid)]);
  return stdout === null ? null : parsePsCpuOutput(stdout);
}

/**
 * Discovers a running `sahasra-desk` GUI process PID from `SAHASRA_BENCH_DESK_PID`
 * or `pgrep -x sahasra-desk` / `pgrep -x "Sahasra Desk"`.
 */
export function discoverRunningDeskPid(
  options: ProcessDiscoveryOptions = {},
): number | null {
  const env = options.env ?? process.env;
  const commandRunner = options.commandRunner ?? defaultProcessCommandRunner;

  const envPid = parsePositivePid(env['SAHASRA_BENCH_DESK_PID']);
  if (envPid !== null) {
    return envPid;
  }

  for (const processName of ['sahasra-desk', 'Sahasra Desk']) {
    const stdout = commandRunner('pgrep', ['-x', processName]);
    if (stdout !== null) {
      const pid = parsePgrepFirstPid(stdout);
      if (pid !== null) {
        return pid;
      }
    }
  }

  return null;
}

/**
 * Discovers a running `sahasrad` PID via `pgrep -x sahasrad`.
 */
export function discoverDaemonPidFromProcessList(
  commandRunner: ProcessCommandRunner = defaultProcessCommandRunner,
): number | null {
  const stdout = commandRunner('pgrep', ['-x', 'sahasrad']);
  return stdout === null ? null : parsePgrepFirstPid(stdout);
}

/**
 * Resolves the live `sahasrad` PID with priority:
 * `SAHASRA_BENCH_DAEMON_PID` > `healthPid` (`GET /v1/health`) > `pgrep -x sahasrad`.
 */
export function resolveDaemonPid(
  healthPid: number | null | undefined,
  options: ProcessDiscoveryOptions = {},
): number | null {
  const env = options.env ?? process.env;
  const commandRunner = options.commandRunner ?? defaultProcessCommandRunner;

  const envPid = parsePositivePid(env['SAHASRA_BENCH_DAEMON_PID']);
  if (envPid !== null) {
    return envPid;
  }

  const normalizedHealthPid = parsePositivePid(healthPid);
  if (normalizedHealthPid !== null) {
    return normalizedHealthPid;
  }

  return discoverDaemonPidFromProcessList(commandRunner);
}

/**
 * Aggregates finite non-negative CPU% samples for a PID.
 */
export function aggregateProcessCpuSamples(
  pid: number,
  samples: readonly number[],
): ProcessCpuSampleSummary | null {
  const valid = samples.filter((value) => Number.isFinite(value) && value >= 0);
  if (valid.length === 0) {
    return null;
  }
  const summary = summarizeSamples(valid);
  return {
    pid,
    samples: valid,
    summary,
    meanPct: summary.mean,
  };
}

/**
 * Sleeps for up to `ms` milliseconds, resolving immediately if `signal` aborts.
 */
export function sleepAbortable(ms: number, signal?: AbortSignal): Promise<void> {
  if (ms <= 0 || signal?.aborted) {
    return Promise.resolve();
  }
  return new Promise((resolve) => {
    let settled = false;
    const finish = (): void => {
      if (settled) {
        return;
      }
      settled = true;
      clearTimeout(timer);
      signal?.removeEventListener('abort', finish);
      resolve();
    };
    const timer = setTimeout(finish, ms);
    signal?.addEventListener('abort', finish, { once: true });
  });
}

/**
 * Periodically samples OS `%CPU` for `sahasrad` and (optionally) `sahasra-desk`
 * across a timed sampling window, stopping early if `signal` aborts.
 */
export async function sampleDualProcessCpuWindow(
  options: DualProcessCpuWindowOptions,
): Promise<DualProcessCpuWindowResult> {
  const startedAt = performance.now();
  const effectiveWindowMs = Math.max(0, options.windowMs);
  const effectiveIntervalMs = Math.max(10, options.intervalMs);
  const commandRunner = options.commandRunner ?? defaultProcessCommandRunner;
  const sleep = options.sleep ?? sleepAbortable;

  const daemonSamples: number[] = [];
  const deskSamples: number[] = [];
  let ticks = 0;
  let simulatedElapsedMs = 0;

  while (!options.signal?.aborted) {
    const elapsed = Math.max(performance.now() - startedAt, simulatedElapsedMs);
    const remaining = effectiveWindowMs - elapsed;
    if (remaining <= 0) {
      break;
    }

    const stepMs = Math.min(effectiveIntervalMs, remaining);
    await sleep(stepMs, options.signal);
    simulatedElapsedMs += stepMs;
    if (options.signal?.aborted) {
      break;
    }

    ticks += 1;
    if (options.daemonPid !== null) {
      const cpu = sampleProcessCpuPct(options.daemonPid, commandRunner);
      if (cpu !== null) {
        daemonSamples.push(cpu);
      }
    }
    if (options.deskPid !== null) {
      const cpu = sampleProcessCpuPct(options.deskPid, commandRunner);
      if (cpu !== null) {
        deskSamples.push(cpu);
      }
    }
  }

  return {
    elapsedMs: performance.now() - startedAt,
    ticks,
    daemon:
      options.daemonPid !== null
        ? aggregateProcessCpuSamples(options.daemonPid, daemonSamples)
        : null,
    desk:
      options.deskPid !== null
        ? aggregateProcessCpuSamples(options.deskPid, deskSamples)
        : null,
  };
}
