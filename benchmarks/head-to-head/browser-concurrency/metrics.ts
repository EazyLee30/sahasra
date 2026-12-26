import { summarizeSamples } from '../../stats.ts';

export const modes = ['shared', 'separate'] as const;
export type Mode = typeof modes[number];
export type Suite = 'queue' | 'b4' | 'receipt';

export interface Settings {
  widths: number[];
  restarts: number;
  rounds: number;
  queueRounds: number;
  receiptRounds: number;
  warmup: number;
  gate: boolean;
  output?: string;
}

export function parseSettings(argv: string[]): Settings {
  const gate = argv.includes('--gate');
  const opts: Settings = {
    gate, widths: [1, 2, 5], restarts: gate ? 3 : 1, rounds: gate ? 34 : 12,
    queueRounds: 12, receiptRounds: 8, warmup: 1,
  };
  for (let i = 0; i < argv.length; i++) {
    const option = argv[i];
    if (option === '--gate') continue;
    const arg = argv[++i];
    if (!arg || arg.startsWith('--')) throw new Error(`Expected a value for ${option}`);
    switch (option) {
      case '--output': opts.output = arg; break;
      case '--widths': {
        const widths = arg.split(',').map(Number);
        if (widths.some(n => ![1, 2, 5, 8, 10].includes(n)) || new Set(widths).size !== widths.length) {
          throw new Error('Use a comma-separated subset of 1,2,5,8,10 with distinct widths');
        }
        opts.widths = widths;
        break;
      }
      case '--restarts': case '--rounds': case '--queue-rounds': case '--receipt-rounds': case '--warmup': {
        const n = Number(arg);
        if (!Number.isSafeInteger(n) || n < (option === '--warmup' ? 0 : 1)) {
          throw new Error(`Invalid count for ${option}`);
        }
        const key = option === '--queue-rounds' ? 'queueRounds' : option === '--receipt-rounds'
          ? 'receiptRounds' : option === '--rounds' ? 'rounds' : option === '--restarts' ? 'restarts' : 'warmup';
        opts[key] = n;
        break;
      }
      default: throw new Error(`Unknown option ${option}`);
    }
  }
  if (gate && !opts.widths.includes(5)) throw new Error('--gate requires width 5');
  if (gate && (opts.restarts < 3 || opts.rounds * opts.restarts < 100)) {
    throw new Error('--gate requires at least three daemon starts and 100 five-Hand B4 groups per mode');
  }
  return opts;
}

export interface RecordState {
  expected: string;
  receipt: string;
  posts: number;
  reads: number;
  saved: string;
}

export interface Trial {
  hand: string;
  ms: number;
  errors: string[];
  observed: boolean;
  confirmed: boolean;
  readyMs?: number;
  receiptMs?: number;
  record?: RecordState;
}

export interface Group {
  restart: number;
  suite: Suite;
  mode: Mode;
  width: number;
  round: number; // Negative rounds are explicit warmups.
  wallMs: number;
  items: Trial[];
  waitMs?: number;
  offsetMs?: number;
  firstShared?: boolean;
}

export function counts(items: Trial[]) {
  const saved = (r: RecordState) => r.saved === r.expected;
  const records = items.flatMap(item => item.record ? [item.record] : []);
  const ok = (t: Trial) => !t.errors.length && t.observed && t.confirmed &&
    (!t.record || (saved(t.record) && t.record.posts === 1 && t.record.reads === 1));
  return {
    tasks: items.length,
    failed: items.filter(t => !ok(t)).length,
    errors: items.filter(t => t.errors.length > 0).length,
    timeouts: items.filter(t => t.errors.some(e => /timed out|timeout|deadline/i.test(e))).length,
    unobserved: items.filter(t => !t.observed).length,
    unconfirmed: items.filter(t => !t.confirmed).length,
    mismatches: items.filter(t => t.confirmed !== t.observed ||
      (t.record && t.confirmed !== saved(t.record))).length,
    records: records.length,
    writes: records.reduce((sum, r) => sum + r.posts, 0),
    reads: records.reduce((sum, r) => sum + r.reads, 0),
    duplicateWrites: records.reduce((sum, r) => sum + Math.max(0, r.posts - 1), 0),
    incorrectRecords: records.filter(r => !saved(r)).length,
  };
}

/** R-7 over group wall clocks, including failures. Never replace a timeout by a successful recheck. */
export function summarize(groups: Group[]) {
  const slices = new Map<string, Group[]>();
  for (const group of groups) {
    if (group.round < 0) continue;
    const key = [group.suite, group.width, group.mode].join('/');
    if (!slices.has(key)) slices.set(key, []);
    slices.get(key)!.push(group);
  }
  return [...slices.values()].map(rows => {
    const { suite, mode, width } = rows[0]!;
    const items = rows.flatMap(g => g.items);
    return {
      suite, mode, width, stress: width > 5,
      restarts: new Set(rows.map(g => g.restart)).size,
      wallMs: summarizeSamples(rows.map(g => g.wallMs)),
      participantMs: summarizeSamples(items.map(t => t.ms)),
      ...counts(items),
    };
  });
}

export function assess(groups: Group[], opts: Settings, completed: number) {
  const summary = summarize(groups);
  const totals = counts(groups.filter(g => g.round >= 0).flatMap(g => g.items));
  const warmup = counts(groups.filter(g => g.round < 0).flatMap(g => g.items));
  const failures: string[] = [];
  if (!opts.gate) {
    // Correctness is still checked by the runner on every trial. A short run
    // has no timing verdict and should never look like a failed release gate.
    return { summary, totals, warmup, gate: { requested: false, passed: null, failures } };
  }
  if (completed !== opts.restarts || completed < 3) failures.push('Need at least three complete daemon runs');
  if (totals.failed || warmup.failed) failures.push('One or more tasks failed validation, including warmups');
  for (const mode of modes) {
    for (const [suite, width, rounds, limit] of [
      ['queue', 2, opts.queueRounds, 20],
      ['b4', 5, opts.rounds, 60],
      ['receipt', 5, opts.receiptRounds, 350],
    ] as const) {
      const row = summary.find(s => s.suite === suite && s.width === width && s.mode === mode);
      const name = `${suite}/${width}/${mode}`;
      if (!row || row.restarts !== opts.restarts || row.wallMs.count !== rounds * opts.restarts ||
          (suite === 'b4' && row.wallMs.count < 100)) {
        failures.push(`${name} insufficient groups`);
      } else if (row.wallMs.p95 >= limit) {
        failures.push(`${name} P95 must be below ${limit} ms`);
      }
    }
  }
  return { summary, totals, warmup, gate: { requested: true, passed: !failures.length, failures } };
}
