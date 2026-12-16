import { expect, spyOn, test } from 'bun:test';
import { McpStdioClient } from '../head-to-head/mcp_client.ts';
import { runB4InteractionLatency } from '../head-to-head/runner.ts';

for (const [phase, expected] of [
  ['setup', 'setup failed'],
  ['warmup', 'failed at warmup 1/1'],
  ['sample', 'failed at sample 1/2'],
  ['browser_close', 'browser_close failed'],
]) {
  test(`B4 identifies Playwright MCP during ${phase}`, async () => {
    let iteration = 0;
    const fake = {
      async initialize() {
        if (phase === 'setup') throw new Error('interrupted');
      },
      async callTool(name: string) {
        if (name === 'browser_navigate') iteration++;
        if ((name === 'browser_click' && phase === (iteration === 1 ? 'warmup' : 'sample')) ||
            name === phase) throw new Error('interrupted');
        const text = name === 'browser_snapshot'
          ? 'Live events: 0 Showing 8 of 8 hands'
          : 'Live events: 1 Showing 4 of 8 hands (filter=eco)';
        return { content: [{ type: 'text', text }] };
      },
      async close() {},
    };
    const spawn = spyOn(McpStdioClient, 'spawn').mockReturnValue(fake as unknown as McpStdioClient);
    try {
      await expect(runB4InteractionLatency({
        chromePath: 'fake', playwrightMcp: 'fake', chromeDevtoolsMcp: null,
        sahasraCli: null, sahasraDaemon: null, agentBrowser: null, cuaDriver: null,
      }, 'http://fixture.invalid', { warmup: 1, rounds: 2 })).rejects.toThrow(
        `B4 Playwright MCP ${expected}. Error: interrupted`,
      );
    } finally {
      spawn.mockRestore();
    }
  });
}

test('closed MCP stdout identifies each pending request without arguments or stale stderr', async () => {
  const mcp = McpStdioClient.spawn(['bun', '-e', `
    console.error('stale-output');
    let count = 0;
    for await (const line of console) if (++count === 2) process.exit(0);
  `]);
  try {
    const errors = await Promise.all([
      mcp.request('initialize', { value: 'secret' }, 1500),
      mcp.callTool('browser_click', { target: 'secret' }, 1500),
    ].map(request => request.then(() => 'unexpected success', String)));
    expect(errors[0]).toMatch(/closed stdout.*initialize/);
    expect(errors[0]).not.toContain('browser_click');
    expect(errors[1]).toMatch(/closed stdout.*tools\/call.*browser_click/);
    expect(errors.join(' ')).not.toMatch(/secret|stale-output|stderr=/);
  } finally {
    await mcp.close();
  }
});
