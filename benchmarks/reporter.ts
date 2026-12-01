import { execFileSync } from 'node:child_process';
import { arch as osArch, cpus, platform as osPlatform, release as osRelease, totalmem } from 'node:os';
import {
  BENCHMARK_GATES,
  type GateEvaluationResult,
  type GateStatus,
  type MetricComparator,
} from './gates.ts';

export type BenchmarkRunMode = 'synthetic-harness' | 'live-daemon';

export interface BenchmarkEnvironment {
  os: string;
  arch: string;
  bunVersion: string;
  cpuCount: number;
  totalMemoryMb: number;
}

export interface BenchmarkReportSummary {
  total: number;
  passed: number;
  warned: number;
  failed: number;
  skipped: number;
  overallStatus: GateStatus;
}

export interface BenchmarkReport {
  schemaVersion: 1;
  mode: BenchmarkRunMode;
  disclaimer: string;
  gitSha: string;
  measuredAt: string;
  environment: BenchmarkEnvironment;
  summary: BenchmarkReportSummary;
  gates: GateEvaluationResult[];
}

export interface CreateBenchmarkReportInput {
  mode: BenchmarkRunMode;
  gates: GateEvaluationResult[];
  gitSha?: string;
  measuredAt?: string;
  environment?: BenchmarkEnvironment;
  disclaimer?: string;
}

/**
 * Mandatory §4.1 Iron Rule disclaimers (`docs/04-project-plan-and-roadmap.md`).
 */
export const IRON_RULE_DISCLAIMERS: Record<BenchmarkRunMode, string> = {
  'synthetic-harness':
    'IRON RULE WARNING (docs/04-project-plan-and-roadmap.md §4.1): Measurements in synthetic-harness mode come from an offline local fixture server and protocol microbenchmark harness — NOT a real Chromium, Obscura, Moli, or Lightpanda browser engine. These results validate harness determinism, offline token-compression fixtures, and gate-evaluation logic only, and MUST NOT be quoted externally as real browser engine performance claims.',
  'live-daemon':
    'IRON RULE NOTICE (docs/04-project-plan-and-roadmap.md §4.1): Measurements in live-daemon mode were collected against a live sahasrad control plane on the exact hardware, OS, and git commit recorded in this report. Results apply strictly to that recorded configuration and must be reproduced on Reference Machines before external publication.',
};

/**
 * Collects host OS, architecture, Bun runtime version, CPU count, and total RAM.
 */
export function collectEnvironment(): BenchmarkEnvironment {
  const cpuList = cpus();
  const bunVersion =
    typeof Bun !== 'undefined' && typeof Bun.version === 'string' ? Bun.version : 'unknown';

  return {
    os: `${osPlatform()} ${osRelease()}`,
    arch: osArch(),
    bunVersion,
    cpuCount: Math.max(1, cpuList.length),
    totalMemoryMb: Math.round(totalmem() / (1024 * 1024)),
  };
}

/**
 * Resolves the current repository short commit SHA, or `'unknown'` if git is unavailable.
 */
export function resolveGitSha(): string {
  try {
    const output = execFileSync('git', ['rev-parse', '--short=12', 'HEAD'], {
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'ignore'],
      timeout: 3000,
    }).trim();
    return output.length > 0 ? output : 'unknown';
  } catch {
    return 'unknown';
  }
}

function summarizeGates(gates: readonly GateEvaluationResult[]): BenchmarkReportSummary {
  let passed = 0;
  let warned = 0;
  let failed = 0;
  let skipped = 0;

  for (const gate of gates) {
    switch (gate.status) {
      case 'PASS':
        passed += 1;
        break;
      case 'WARN':
        warned += 1;
        break;
      case 'FAIL':
        failed += 1;
        break;
      case 'SKIP':
        skipped += 1;
        break;
    }
  }

  const total = gates.length;
  let overallStatus: GateStatus;
  if (failed > 0) {
    overallStatus = 'FAIL';
  } else if (total === 0 || skipped === total) {
    overallStatus = 'SKIP';
  } else if (warned > 0) {
    overallStatus = 'WARN';
  } else {
    overallStatus = 'PASS';
  }

  return {
    total,
    passed,
    warned,
    failed,
    skipped,
    overallStatus,
  };
}

/**
 * Builds a schema v1 BenchmarkReport with mandatory §4.1 Iron Rule disclaimer and
 * aggregated gate summary counts.
 */
export function createBenchmarkReport(input: CreateBenchmarkReportInput): BenchmarkReport {
  return {
    schemaVersion: 1,
    mode: input.mode,
    disclaimer: input.disclaimer ?? IRON_RULE_DISCLAIMERS[input.mode],
    gitSha: input.gitSha ?? resolveGitSha(),
    measuredAt: input.measuredAt ?? new Date().toISOString(),
    environment: input.environment ?? collectEnvironment(),
    summary: summarizeGates(input.gates),
    gates: [...input.gates],
  };
}

/**
 * Serializes a BenchmarkReport as pretty-printed JSON.
 */
export function formatReportJson(report: BenchmarkReport): string {
  return `${JSON.stringify(report, null, 2)}\n`;
}

function comparatorSymbol(comparator: MetricComparator): string {
  switch (comparator) {
    case 'lte':
      return '<=';
    case 'lt':
      return '<';
    case 'gte':
      return '>=';
    case 'gt':
      return '>';
    case 'eq':
      return '=';
  }
}

function formatNumber(value: number): string {
  if (!Number.isFinite(value)) {
    return 'N/A';
  }
  if (Number.isInteger(value)) {
    return String(value);
  }
  return Number(value.toFixed(2)).toString();
}

function escapeCell(value: string): string {
  return value.replace(/\|/g, '\\|').replace(/\r?\n/g, ' ');
}

/**
 * Formats a BenchmarkReport as GitHub-flavored Markdown with a prominent §4.1 Iron Rule
 * alert, environment metadata, gate summary table, and per-gate metric details.
 */
export function formatReportMarkdown(report: BenchmarkReport): string {
  const lines: string[] = [];
  const alertKind = report.mode === 'synthetic-harness' ? 'CAUTION' : 'IMPORTANT';

  lines.push('# Sahasra Benchmark Report');
  lines.push('');
  lines.push(`> [!${alertKind}]`);
  lines.push(`> ${report.disclaimer}`);
  lines.push('');

  lines.push('## Run Metadata');
  lines.push('');
  lines.push('| Field | Value |');
  lines.push('| :--- | :--- |');
  lines.push(`| Mode | \`${report.mode}\` |`);
  lines.push(`| Overall Status | **${report.summary.overallStatus}** |`);
  lines.push(`| Schema Version | \`${report.schemaVersion}\` |`);
  lines.push(`| Git SHA | \`${escapeCell(report.gitSha)}\` |`);
  lines.push(`| Measured At | \`${escapeCell(report.measuredAt)}\` |`);
  lines.push(`| OS | ${escapeCell(report.environment.os)} |`);
  lines.push(`| Arch | \`${escapeCell(report.environment.arch)}\` |`);
  lines.push(`| Bun Version | \`${escapeCell(report.environment.bunVersion)}\` |`);
  lines.push(`| CPU Count | ${report.environment.cpuCount} |`);
  lines.push(`| Total Memory | ${report.environment.totalMemoryMb} MiB |`);
  lines.push('');

  lines.push('## Gate Summary');
  lines.push('');
  lines.push(
    `Total: **${report.summary.total}** | PASS: **${report.summary.passed}** | WARN: **${report.summary.warned}** | FAIL: **${report.summary.failed}** | SKIP: **${report.summary.skipped}**`,
  );
  lines.push('');
  lines.push('| Gate | Name | Primary Milestone | Status | Checks (P/W/F/S) | Duration (ms) |');
  lines.push('| :--- | :--- | :---: | :---: | :---: | ---: |');

  for (const gate of report.gates) {
    let checkPass = 0;
    let checkWarn = 0;
    let checkFail = 0;
    let checkSkip = 0;
    for (const check of gate.checks) {
      switch (check.status) {
        case 'PASS':
          checkPass += 1;
          break;
        case 'WARN':
          checkWarn += 1;
          break;
        case 'FAIL':
          checkFail += 1;
          break;
        case 'SKIP':
          checkSkip += 1;
          break;
      }
    }

    lines.push(
      `| \`${gate.gateId}\` | ${escapeCell(gate.name)} | \`${gate.primaryMilestone}\` | **${gate.status}** | ${checkPass}/${checkWarn}/${checkFail}/${checkSkip} | ${formatNumber(gate.durationMs)} |`,
    );
  }
  lines.push('');

  lines.push('## Per-Gate Details');
  lines.push('');

  for (const gate of report.gates) {
    const def = BENCHMARK_GATES[gate.gateId];
    lines.push(`### ${gate.gateId}: ${gate.name} (${gate.status})`);
    lines.push('');
    lines.push(
      `- **Subtitle**: ${def.subtitle}`,
    );
    lines.push(
      `- **Milestones**: ${def.bindingMilestones.map((m) => `\`${m}\``).join(', ')} (primary: \`${gate.primaryMilestone}\`)`,
    );
    lines.push(`- **Spec Reference**: \`${def.docRef}\``);
    lines.push(`- **Duration**: ${formatNumber(gate.durationMs)} ms`);
    lines.push('');
    lines.push('| Metric | Measured | Target | Warn | Unit | Status | Detail |');
    lines.push('| :--- | ---: | :---: | :---: | :--- | :---: | :--- |');

    for (const check of gate.checks) {
      const sym = comparatorSymbol(check.comparator);
      const measuredCell = check.measured === null ? '—' : formatNumber(check.measured);
      const targetCell = `${sym} ${formatNumber(check.target)}`;
      const warnCell =
        check.warnTarget === undefined ? '—' : `${sym} ${formatNumber(check.warnTarget)}`;
      const metricMeta = gate.metrics[check.metric];
      const detailParts: string[] = [check.message];
      if (metricMeta?.note) {
        detailParts.push(metricMeta.note);
      }

      lines.push(
        `| \`${check.metric}\` | ${measuredCell} | \`${targetCell}\` | ${warnCell === '—' ? '—' : `\`${warnCell}\``} | ${escapeCell(check.unit)} | **${check.status}** | ${escapeCell(detailParts.join(' — '))} |`,
      );
    }

    if (gate.notes.length > 0) {
      lines.push('');
      lines.push('**Notes:**');
      for (const note of gate.notes) {
        lines.push(`- ${note}`);
      }
    }

    lines.push('');
  }

  return `${lines.join('\n').trimEnd()}\n`;
}
