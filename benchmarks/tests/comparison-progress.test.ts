import { expect, spyOn, test } from 'bun:test';
import { existsSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { checkB5Page, comparisonProgress } from '../head-to-head/progress.ts';
import { SahasraTestDaemon, runB5MemoryFootprint } from '../head-to-head/runner.ts';

test('a B5 snapshot failure preserves completed suites and closes its MCP and daemon', async () => {
  const dir = mkdtempSync(join(tmpdir(), 'comparison-test-'));
  const prefix = join(dir, 'trial');
  const stopped: string[] = [];
  const daemon = {
    pid: 42,
    spawnMcp: () => ({
      pid: 43,
      async initialize() {},
      async callTool(name: string) {
        if (name === 'hand_create') {
          return { content: [{ type: 'text', text: '{"hand_id":"h1"}' }] };
        }
        throw new Error(`${name} timed out, private detail`);
      },
      async close() { stopped.push('mcp'); },
    }),
    async stop() { stopped.push('daemon'); },
  };
  const start = spyOn(SahasraTestDaemon, 'start')
    .mockReturnValue(Promise.resolve(daemon as unknown as SahasraTestDaemon));
  try {
    const metadata = { suites: ['B2', 'B4', 'B5'], gitSha: 'test' };
    const run = comparisonProgress(metadata, prefix);
    const cold = [{ samplesMs: [21] }];
    const warm = [{ samplesMs: [10], verifiedMutation: true }];
    expect(await run('B2', 'cold', async () => cold)).toBe(cold);
    expect(await run('B3', 'unused', async () => { throw new Error('unexpected'); })).toEqual([]);
    expect(await run('B4', 'warm', async () => warm)).toBe(warm);
    await expect(run('B5', 'memory', () => runB5MemoryFootprint({
      chromePath: 'mock', sahasraCli: 'mock', sahasraDaemon: 'mock', playwrightMcp: null,
      chromeDevtoolsMcp: null, agentBrowser: null, cuaDriver: null,
    }, 'http://fixture.invalid'))).rejects.toThrow('B5 Sahasra full page 1/1 failed. Error: hand_snapshot timed out');
    expect(stopped).toEqual(['mcp', 'daemon']);
    const files = readdirSync(dir);
    expect(files).toHaveLength(1);
    expect(files[0]).toMatch(/^trial\.incomplete-/);
    const raw = readFileSync(join(dir, files[0]!, 'partial.json'), 'utf8');
    expect(raw).not.toContain('private detail');
    expect(JSON.parse(raw)).toEqual({
      status: 'INCOMPLETE', failedSuite: 'B5', failedPage: { adapter: 'Sahasra full', page: 1, total: 1 },
      metadata, completed: { B2: cold, B4: warm },
    });
  } finally {
    start.mockRestore();
    rmSync(dir, { recursive: true, force: true });
  }
});

test('interrupted runs cannot replace a successful report or another partial result', async () => {
  const dir = mkdtempSync(join(tmpdir(), 'comparison-retry-'));
  try {
    const prefix = join(dir, 'retry');
    writeFileSync(prefix + '.json', 'previous');
    const run = () => comparisonProgress({ suites: ['B5'] }, prefix);
    expect(await run()('B5', 'ok', async () => [1])).toEqual([1]);
    expect(readdirSync(dir)).toHaveLength(1);
    for (let i = 0; i < 2; i++) {
      await expect(run()('B5', 'retry', () =>
        checkB5Page('Sahasra eco', 3, 5, async () => { throw new Error('timeout'); }),
      )).rejects.toThrow('B5 Sahasra eco page 4/5 failed');
    }
    expect(readFileSync(prefix + '.json', 'utf8')).toBe('previous');
    expect(readdirSync(dir).filter(name => name.startsWith('retry.incomplete-'))).toHaveLength(2);
    expect(existsSync(prefix + '.md')).toBe(false);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('no output or an unwritable destination still propagates the original suite error', async () => {
  const dir = mkdtempSync(join(tmpdir(), 'comparison-failure-'));
  try {
    const file = join(dir, 'file');
    writeFileSync(file, 'unchanged');
    for (const prefix of [null, join(file, 'output')]) {
      const run = comparisonProgress({ suites: ['B2'] }, prefix);
      const failure = new Error('interrupted cold start');
      const cause = await run('B2', 'cold', async () => { throw failure; }).catch(error => error);
      expect(cause).toBe(failure);
    }
    expect(readdirSync(dir)).toEqual(['file']);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
