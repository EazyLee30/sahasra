import { expect, test } from 'bun:test';
import { observeGridStreams } from '../gates/bg05.ts';

const sample = { daemonPid: 111, deskPid: 222, intervalMs: 10, windowMs: 100 };

test('a duplicate or empty Hand ID prevents all subscriptions and CPU attribution', async () => {
  let calls = 0;
  const client = { subscribeScreencast() { calls++; throw Error('unexpected connection'); } };
  for (const ids of [[], ['a', 'a'], ['a', ' ']]) {
    const result = await observeGridStreams(client, ids, null, sample);
    expect(result.note).toContain('SKIP');
    expect(result.metrics).toEqual({});
  }
  expect(calls).toBe(0);
});

test('replayed, invalid and misdirected frames do not inflate stream coverage', async () => {
  const result = await observeGridStreams({
    async *subscribeScreencast(id) {
      if (id === 'c') throw Error('private stream detail');
      for (const seq of [-1, 0, 0, 1.5, 2, 1]) {
        yield {
          hand_id: 'a', seq, format: 'jpeg' as const, data_base64: 'YWJj',
          width: 640, height: 360, fps_target: 2, timestamp_ms: Date.now(),
        };
      }
    },
  }, ['a', 'b', 'c'], null, { ...sample, commandRunner: () => '2.5' });
  expect(result.metrics.grid6_streams_with_frames?.value).toBe(1);
  expect(result.note).toContain('2 frames in');
  expect(result.note).toContain('10 rejected');
  expect(result.note).toContain('2 early closes');
  expect(result.note).toContain('1 error');
  expect(result.note).not.toContain('private stream detail');
  expect(result.metrics.grid6_desk_cpu_pct).toBeUndefined();
});

test('a failed CPU sample aborts and drains every open stream', async () => {
  let closed = 0;
  let message = '';
  try {
    await observeGridStreams({
      async *subscribeScreencast(_id, opts) {
        try {
          await new Promise<void>(resolve => opts?.signal?.addEventListener('abort', () => resolve()));
        } finally {
          closed++;
        }
      },
    }, ['a', 'b'], null, {
      ...sample,
      sleep: async () => {},
      commandRunner: () => { throw Error('sample failed'); },
    });
  } catch (error) {
    if (error instanceof Error) message = error.message;
  }
  expect(message).toBe('sample failed');
  expect(closed).toBe(2);
});
