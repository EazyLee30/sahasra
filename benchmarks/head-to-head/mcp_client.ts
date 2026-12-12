/**
 * Zero-dependency JSON-RPC 2.0 stdio MCP client, OS process-tree RSS sampler,
 * and local contender binary discovery for Sahasra head-to-head benchmarks.
 */

import { execFileSync } from 'node:child_process';
import { existsSync, readdirSync } from 'node:fs';
import { join, resolve } from 'node:path';

export interface McpToolDef {
  name: string;
  description?: string;
  inputSchema?: Record<string, unknown>;
  annotations?: Record<string, unknown>;
}

export interface McpContentItem {
  type: string;
  text?: string;
  data?: string;
  mimeType?: string;
}

export interface McpToolCallResult {
  isError?: boolean;
  content?: McpContentItem[];
  structuredContent?: unknown;
}

interface PendingRequest {
  resolve: (value: unknown) => void;
  reject: (err: Error) => void;
  timer: ReturnType<typeof setTimeout>;
}

// Only explicit operation failures carry actionability evidence. Transport
// errors can include unrelated stderr from any earlier call in the session.
export class ToolActionError extends Error {}

export class McpStdioClient {
  private readonly proc: BunSubprocess;
  private nextId = 1;
  private readonly pending = new Map<number, PendingRequest>();
  private closed = false;
  private readonly stderrChunks: string[] = [];

  private constructor(proc: BunSubprocess) {
    this.proc = proc;
    void this.readStdoutLoop();
    void this.readStderrLoop();
  }

  static spawn(
    cmd: string[],
    options?: { cwd?: string; env?: Record<string, string | undefined> },
  ): McpStdioClient {
    const proc = Bun.spawn({
      cmd,
      cwd: options?.cwd,
      env: options?.env ?? process.env,
      stdin: 'pipe',
      stdout: 'pipe',
      stderr: 'pipe',
    });
    return new McpStdioClient(proc);
  }

  get pid(): number {
    return this.proc.pid;
  }

  stderrText(): string {
    return this.stderrChunks.join('');
  }

  private async readStderrLoop(): Promise<void> {
    const reader = this.proc.stderr.getReader();
    const decoder = new TextDecoder();
    try {
      while (true) {
        const { done, value } = await reader.read();
        if (done) {
          break;
        }
        if (value) {
          this.stderrChunks.push(decoder.decode(value, { stream: true }));
          if (this.stderrChunks.length > 64) {
            this.stderrChunks.shift();
          }
        }
      }
    } catch {
      // Ignore stream close errors during teardown.
    }
  }

  private async readStdoutLoop(): Promise<void> {
    const reader = this.proc.stdout.getReader();
    const decoder = new TextDecoder();
    let buffer = '';
    try {
      while (true) {
        const { done, value } = await reader.read();
        if (done) {
          break;
        }
        if (!value) {
          continue;
        }
        buffer += decoder.decode(value, { stream: true });
        let nlIdx = buffer.indexOf('\n');
        while (nlIdx >= 0) {
          const rawLine = buffer.slice(0, nlIdx).trim();
          buffer = buffer.slice(nlIdx + 1);
          nlIdx = buffer.indexOf('\n');
          if (!rawLine) {
            continue;
          }
          this.handleLine(rawLine);
        }
      }
    } catch {
      // Ignore stream close errors during teardown.
    } finally {
      const err = new Error(
        `MCP server process (pid=${this.proc.pid}) closed stdout prematurely. stderr=${this.stderrText().slice(-400)}`,
      );
      for (const req of this.pending.values()) {
        clearTimeout(req.timer);
        req.reject(err);
      }
      this.pending.clear();
    }
  }

  private handleLine(rawLine: string): void {
    let parsed: Record<string, unknown>;
    try {
      parsed = JSON.parse(rawLine) as Record<string, unknown>;
    } catch {
      return;
    }
    const id = parsed.id;
    if (typeof id !== 'number') {
      return;
    }
    const waiter = this.pending.get(id);
    if (!waiter) {
      return;
    }
    this.pending.delete(id);
    clearTimeout(waiter.timer);
    if (parsed.error && typeof parsed.error === 'object') {
      const errObj = parsed.error as Record<string, unknown>;
      waiter.reject(
        new Error(
          `MCP JSON-RPC error ${String(errObj.code ?? '?')}: ${String(errObj.message ?? JSON.stringify(errObj))}`,
        ),
      );
      return;
    }
    waiter.resolve(parsed.result);
  }

  request<T = unknown>(
    method: string,
    params?: Record<string, unknown>,
    timeoutMs = 30_000,
  ): Promise<T> {
    if (this.closed) {
      return Promise.reject(new Error('MCP client already closed'));
    }
    const id = this.nextId++;
    const payload = JSON.stringify({
      jsonrpc: '2.0',
      id,
      method,
      params: params ?? {},
    });

    return new Promise<T>((res, rej) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        // Identify the stalled operation without dumping URL or input arguments.
        const tool = method === 'tools/call' && typeof params?.name === 'string'
          ? ` (${params.name})` : '';
        const diagnostic = method === 'tools/call' ? '' : ` stderr=${this.stderrText().slice(-400)}`;
        rej(
          new Error(
            `MCP request "${method}"${tool} timed out after ${timeoutMs}ms.${diagnostic}`,
          ),
        );
      }, timeoutMs);

      this.pending.set(id, {
        resolve: (val) => res(val as T),
        reject: rej,
        timer,
      });

      this.proc.stdin.write(`${payload}\n`);
      void this.proc.stdin.flush();
    });
  }

  notify(method: string, params?: Record<string, unknown>): void {
    if (this.closed) {
      return;
    }
    const payload = JSON.stringify({
      jsonrpc: '2.0',
      method,
      params: params ?? {},
    });
    this.proc.stdin.write(`${payload}\n`);
    void this.proc.stdin.flush();
  }

  async initialize(timeoutMs = 20_000): Promise<Record<string, unknown>> {
    const result = await this.request<Record<string, unknown>>(
      'initialize',
      {
        protocolVersion: '2024-11-05',
        capabilities: {},
        clientInfo: { name: 'sahasra-h2h-bench', version: '1.0.0' },
      },
      timeoutMs,
    );
    this.notify('notifications/initialized', {});
    return result;
  }

  async listTools(timeoutMs = 15_000): Promise<McpToolDef[]> {
    const result = await this.request<{ tools?: McpToolDef[] }>('tools/list', {}, timeoutMs);
    if (!Array.isArray(result.tools) || !result.tools.length) throw new Error('Empty MCP tools/list response');
    return result.tools;
  }

  async callTool(
    name: string,
    args: Record<string, unknown> = {},
    timeoutMs = 30_000,
  ): Promise<McpToolCallResult> {
    const result = await this.request<McpToolCallResult>(
      'tools/call',
      { name, arguments: args },
      timeoutMs,
    );
    if (result.isError) {
      throw new ToolActionError(`MCP tool ${name} failed: ${extractToolText(result).slice(0, 1200)}`);
    }
    return result;
  }

  async close(): Promise<void> {
    if (this.closed) {
      return;
    }
    this.closed = true;
    const descendantPids = collectDescendantPids(this.proc.pid);
    try {
      await this.proc.stdin.end();
    } catch {
      // Ignore
    }
    try {
      this.proc.kill('SIGTERM');
    } catch {
      // Ignore
    }
    const exited = await Promise.race([
      this.proc.exited.then(() => true),
      Bun.sleep(2_000).then(() => false),
    ]);
    if (!exited) {
      try {
        this.proc.kill('SIGKILL');
      } catch {
        // Ignore
      }
      await Promise.race([this.proc.exited, Bun.sleep(1_000)]);
    }
    // Reap any lingering browser subprocesses that were reparented after server exit.
    await Bun.sleep(150);
    const liveAfter = new Set(listOsProcesses().map((r) => r.pid));
    for (const pid of descendantPids) {
      if (liveAfter.has(pid)) {
        try {
          execFileSync('kill', ['-TERM', String(pid)], { stdio: 'ignore', timeout: 1_000 });
        } catch {
          // Already exited
        }
      }
    }
  }
}

export function extractToolText(res: McpToolCallResult): string {
  if (!Array.isArray(res.content)) {
    return '';
  }
  return res.content
    .filter((item) => item.type === 'text' && typeof item.text === 'string')
    .map((item) => item.text ?? '')
    .join('\n');
}

export function extractImageBytes(res: McpToolCallResult): number {
  if (!Array.isArray(res.content)) {
    return 0;
  }
  let total = 0;
  for (const item of res.content) {
    if (item.type === 'image' && typeof item.data === 'string') {
      total += atob(item.data).length;
    }
  }
  return total;
}

interface PsRow {
  pid: number;
  ppid: number;
  rssKb: number;
}

function listOsProcesses(): PsRow[] {
  const raw = execFileSync('ps', ['-axo', 'pid=,ppid=,rss='], {
    encoding: 'utf8',
    timeout: 5_000,
  });
  const rows: PsRow[] = [];
  for (const line of raw.split('\n')) {
    const trimmed = line.trim();
    if (!trimmed) {
      continue;
    }
    const match = /^(\d+)\s+(\d+)\s+(\d+)$/.exec(trimmed);
    if (!match) {
      continue;
    }
    rows.push({
      pid: Number(match[1]),
      ppid: Number(match[2]),
      rssKb: Number(match[3]),
    });
  }
  return rows;
}

export function collectDescendantPids(rootPid: number): number[] {
  const rows = listOsProcesses();
  const childrenByParent = new Map<number, number[]>();
  for (const row of rows) {
    const list = childrenByParent.get(row.ppid);
    if (list) {
      list.push(row.pid);
    } else {
      childrenByParent.set(row.ppid, [row.pid]);
    }
  }
  const visited = new Set<number>([rootPid]);
  const descendants: number[] = [];
  const queue = [...(childrenByParent.get(rootPid) ?? [])];
  while (queue.length > 0) {
    const pid = queue.shift();
    if (pid === undefined || visited.has(pid)) {
      continue;
    }
    visited.add(pid);
    descendants.push(pid);
    for (const child of childrenByParent.get(pid) ?? []) {
      if (!visited.has(child)) {
        queue.push(child);
      }
    }
  }
  return descendants;
}

/**
 * Computes total real resident set size (MiB) across `rootPids` and all of their
 * recursive OS child processes (daemon + browser + renderer/GPU helpers).
 */
export function measureProcessTreeRssMb(rootPids: readonly number[]): {
  totalRssMb: number;
  processCount: number;
} {
  const rows = listOsProcesses();
  const childrenByParent = new Map<number, PsRow[]>();
  const rowByPid = new Map<number, PsRow>();
  for (const row of rows) {
    rowByPid.set(row.pid, row);
    const list = childrenByParent.get(row.ppid);
    if (list) {
      list.push(row);
    } else {
      childrenByParent.set(row.ppid, [row]);
    }
  }

  if (!rootPids.length || rootPids.some(pid => !rowByPid.has(pid))) {
    throw new Error('Could not sample all owned process roots');
  }
  const visited = new Set<number>();
  const queue: number[] = [];
  for (const pid of rootPids) {
    if (pid > 0 && rowByPid.has(pid) && !visited.has(pid)) {
      visited.add(pid);
      queue.push(pid);
    }
  }

  let totalKb = 0;
  while (queue.length > 0) {
    const current = queue.shift();
    if (current === undefined) {
      continue;
    }
    const row = rowByPid.get(current);
    if (row) {
      totalKb += row.rssKb;
    }
    for (const child of childrenByParent.get(current) ?? []) {
      if (!visited.has(child.pid)) {
        visited.add(child.pid);
        queue.push(child.pid);
      }
    }
  }

  return {
    totalRssMb: Math.round((totalKb / 1024) * 10) / 10,
    processCount: visited.size,
  };
}

export interface DiscoveredBinaries {
  chromePath: string | null;
  sahasraCli: string | null;
  sahasraDaemon: string | null;
  playwrightMcp: string | null;
  chromeDevtoolsMcp: string | null;
  agentBrowser: string | null;
  cuaDriver: string | null;
}

function findInPath(binaryName: string): string | null {
  try {
    const out = execFileSync('which', [binaryName], {
      encoding: 'utf8',
      timeout: 3_000,
      stdio: ['ignore', 'pipe', 'ignore'],
    }).trim();
    return out && existsSync(out) ? out : null;
  } catch {
    return null;
  }
}

function findCachedNpxBin(binName: string): string | null {
  const home = process.env.HOME;
  if (!home) {
    return null;
  }
  const npxRoot = join(home, '.npm', '_npx');
  if (!existsSync(npxRoot)) {
    return null;
  }
  let entries: string[];
  try {
    entries = readdirSync(npxRoot);
  } catch {
    return null;
  }
  for (const entry of entries) {
    const candidate = join(npxRoot, entry, 'node_modules', '.bin', binName);
    if (existsSync(candidate)) {
      return candidate;
    }
  }
  return null;
}

function findChromeBinary(): string | null {
  const candidates = [
    process.env.SAHASRA_CHROMIUM_BIN,
    '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
    '/Applications/Chromium.app/Contents/MacOS/Chromium',
    findInPath('google-chrome'),
    findInPath('chromium'),
    findInPath('chromium-browser'),
  ];
  for (const candidate of candidates) {
    if (candidate && existsSync(candidate)) {
      return candidate;
    }
  }
  return null;
}

export function discoverBinaries(repoRoot: string): DiscoveredBinaries {
  const releaseCli = resolve(repoRoot, 'target/release/sahasra');
  const debugCli = resolve(repoRoot, 'target/debug/sahasra');
  const releaseDaemon = resolve(repoRoot, 'target/release/sahasrad');
  const debugDaemon = resolve(repoRoot, 'target/debug/sahasrad');

  return {
    chromePath: findChromeBinary(),
    sahasraCli:
      process.env.SAHASRA_BIN ??
      (existsSync(releaseCli) ? releaseCli : findInPath('sahasra') ?? (existsSync(debugCli) ? debugCli : null)),
    sahasraDaemon:
      process.env.SAHASRAD_BIN ??
      (existsSync(releaseDaemon)
        ? releaseDaemon
        : findInPath('sahasrad') ?? (existsSync(debugDaemon) ? debugDaemon : null)),
    playwrightMcp:
      process.env.PLAYWRIGHT_MCP_BIN ??
      findInPath('playwright-mcp') ??
      findCachedNpxBin('playwright-mcp'),
    chromeDevtoolsMcp:
      process.env.CHROME_DEVTOOLS_MCP_BIN ??
      findInPath('chrome-devtools-mcp') ??
      findCachedNpxBin('chrome-devtools-mcp'),
    agentBrowser:
      process.env.AGENT_BROWSER_BIN ??
      findInPath('agent-browser') ??
      findCachedNpxBin('agent-browser'),
    cuaDriver: process.env.CUA_DRIVER_BIN ?? findInPath('cua-driver'),
  };
}

export function probeVersion(cmd: string[], args: string[] = ['--version']): string {
  try {
    const out = execFileSync(cmd[0] ?? '', [...cmd.slice(1), ...args], {
      encoding: 'utf8',
      timeout: 20_000,
      stdio: ['ignore', 'pipe', 'pipe'],
    }).trim();
    return out.split('\n')[0]?.trim() || 'unknown';
  } catch {
    return 'unknown';
  }
}
