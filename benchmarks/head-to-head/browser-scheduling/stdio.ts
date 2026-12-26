import type { McpToolCallResult } from '../mcp_client.ts';
import type { SahasraTestDaemon } from '../runner.ts';

export type Id = number | string;
export interface Request {
  id?: Id;
  method: string;
  params?: Record<string, unknown>;
}

interface Reply {
  jsonrpc: string;
  id: Id;
  result?: McpToolCallResult & { protocolVersion?: string };
  error?: { code: number; data?: { execution?: string } };
}

/** The regular MCP benchmark client generates IDs, ignores unexpected frames
 * and terminates on close. Here we must inspect every ID and close stdin only. */
export function schedulingStream(cli: string, daemon: SahasraTestDaemon, limit?: number) {
  const proc = Bun.spawn({
    cmd: [cli, '--socket', daemon.socketPath, 'mcp'],
    env: {
      ...process.env, SAHASRA_HOME: daemon.tmpDir, SAHASRA_CONFIG: undefined, SAHASRA_TOKEN: undefined,
      SAHASRA_MCP_MAX_IN_FLIGHT: limit?.toString(),
    },
    stdin: 'pipe', stdout: 'pipe', stderr: 'ignore',
  });
  const replies = new Map<Id, Reply>();
  let exited: number | undefined;
  let failure: unknown;
  let complete = false;

  async function read() {
    const reader = proc.stdout.getReader();
    const decoder = new TextDecoder('utf-8', { fatal: true });
    let buffer = '';
    while (true) {
      const { done, value } = await reader.read();
      if (done) break;
      buffer += decoder.decode(value, { stream: true });
      let newline: number;
      while ((newline = buffer.indexOf('\n')) >= 0) {
        const frame = JSON.parse(buffer.slice(0, newline)) as Reply;
        buffer = buffer.slice(newline + 1);
        if (frame.jsonrpc !== '2.0' || !['string', 'number'].includes(typeof frame.id) ||
            !!frame.result === !!frame.error || replies.has(frame.id)) {
          throw new Error('Unexpected or duplicate response ID ' + JSON.stringify(frame.id));
        }
        replies.set(frame.id, frame);
      }
    }
    if ((buffer + decoder.decode()).length) throw new Error('Truncated JSON-RPC reply on EOF');
    complete = true;
  }
  const drain = read().catch(e => { failure = e; });
  void proc.exited.then(code => { exited = code; });

  async function until(ready: () => boolean, description: string) {
    const deadline = performance.now() + 5_000;
    while (!ready()) {
      if (failure) throw failure;
      if ((complete && exited !== undefined) || performance.now() >= deadline) {
        throw new Error(`Missing ${description}, exit=${exited}, replies=${JSON.stringify([...replies.keys()])}`);
      }
      await Bun.sleep(3);
    }
    if (failure) throw failure;
  }

  return {
    replies,
    until,
    async send(messages: Request[], eof = false) {
      const lines = messages.map(request => JSON.stringify({ jsonrpc: '2.0', ...request }));
      // The final request at EOF deliberately has no terminating newline.
      proc.stdin.write(lines.join('\n') + (eof ? '' : '\n'));
      await proc.stdin.flush();
      if (eof) await proc.stdin.end();
    },
    async finish() {
      await until(() => complete && exited !== undefined, 'clean EOF and exit');
      if (exited !== 0) throw new Error('Scheduling MCP exit ' + exited);
    },
    async dispose() {
      if (exited === undefined) {
        try { proc.kill('SIGKILL'); } catch { /* Already exited. */ }
      }
      await Promise.all([proc.exited, drain]);
    },
  };
}
