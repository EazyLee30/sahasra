import { expect, test } from 'bun:test';
import { assess, counts, modes, parseSettings, type Group, type Trial } from './metrics.ts';

function trial(i: number): Trial {
  return { hand: 'h' + i, ms: 10, observed: true, confirmed: true, errors: [] };
}

const opts = parseSettings(['--gate', '--widths', '5', '--queue-rounds', '1', '--receipt-rounds', '1']);
function successfulRun() {
  const groups: Group[] = [];
  for (let restart = 1; restart <= opts.restarts; restart++) {
    for (const mode of modes) {
      const row = { restart, round: 0, mode };
      groups.push({ ...row, suite: 'queue', width: 2, wallMs: 4, items: [trial(2)] });
      for (let round = -opts.warmup; round < opts.rounds; round++) {
        groups.push({
          ...row, round, suite: 'b4', width: 5, wallMs: round < 0 ? 500 : 27,
          items: Array.from({ length: 5 }, (_, i) => trial(i)),
        });
      }
      groups.push({
        ...row, suite: 'receipt', width: 5, wallMs: 180,
        items: Array.from({ length: 5 }, (_, i) => ({
          ...trial(i), record: { expected: '上海', receipt: '回执', saved: '上海', posts: 1, reads: 1 },
        })),
      });
    }
  }
  return groups;
}

test('gate validates widths and sample budgets before launching a browser', () => {
  expect(() => parseSettings(['--gate', '--widths', '1,2,8,10'])).toThrow('width 5');
  expect(() => parseSettings(['--gate', '--rounds', '33'])).toThrow('100');
  expect(() => parseSettings(['--gate', '--restarts', '2', '--rounds', '100'])).toThrow('three daemon');
  expect(() => parseSettings(['--widths', '5,5'])).toThrow('distinct');
  expect(() => parseSettings(['--queue-rounds', '0'])).toThrow('Invalid count');
  expect(parseSettings(['--widths', '8,10', '--warmup', '0'])).toMatchObject({
    widths: [8, 10], warmup: 0, rounds: 12, restarts: 1, queueRounds: 12, receiptRounds: 8,
  });
});

test('a short exploratory run reports correctness without a latency verdict', () => {
  const groups = successfulRun().slice(0, 1);
  groups[0]!.items[0]!.observed = false;
  const result = assess(groups, parseSettings([]), 1);
  expect(result.gate).toEqual({ requested: false, passed: null, failures: [] });
  expect(result.totals.failed).toBe(1);
});

test('each mode has its own gate and warmups stay out of wall-time summaries', () => {
  const groups = successfulRun();
  const report = assess(groups, opts, opts.restarts);
  expect(report.gate.passed).toBe(true);
  const shared = report.summary.find(r => r.mode === 'shared' && r.suite === 'b4');
  expect(shared?.wallMs).toMatchObject({ count: 102, p50: 27, p95: 27 });
  for (const g of groups) if (g.suite === 'b4' && g.mode === 'shared') g.wallMs = 60;
  const { gate } = assess(groups, opts, opts.restarts);
  expect(gate.failures).toEqual(['b4/5/shared P95 must be below 60 ms']);
});

test('failed requests retain their duration and independent late readbacks', () => {
  const groups = successfulRun();
  const late = groups.find(g => g.suite === 'b4' && g.round === 1)!;
  late.wallMs = 8_001;
  late.items[0]!.errors.push('timed out');
  late.items[0]!.observed = false;
  const report = assess(groups, opts, opts.restarts);
  expect(report.gate.passed).toBe(false);
  expect(report.totals).toMatchObject({ failed: 1, mismatches: 1, timeouts: 1, unconfirmed: 0 });
  expect(report.summary.some(row => row.wallMs.max === 8_001)).toBe(true);
});

test('duplicate writes and different persisted values fail even after a positive UI receipt', () => {
  const record = { expected: '上海', saved: '上海', posts: 3, reads: 1, receipt: '回执' };
  expect(counts([{ ...trial(0), record }])).toMatchObject({ failed: 1, duplicateWrites: 2 });
  expect(counts([{ ...trial(0), record: { ...record, posts: 1, saved: 'wrong' } }]))
    .toMatchObject({ failed: 1, incorrectRecords: 1, mismatches: 1 });
});

test('incomplete runs, missing groups and failed warmups cannot pass', () => {
  const groups = successfulRun();
  expect(assess(groups, opts, 2).gate.passed).toBe(false);
  expect(assess(groups.slice(1), opts, 3).gate.passed).toBe(false);
  groups.find(g => g.round === -1)!.items[0]!.confirmed = false;
  const report = assess(groups, opts, 3);
  expect(report.gate.passed).toBe(false);
  expect(report.warmup.failed).toBe(1);
  expect(report.totals.failed).toBe(0);
});
