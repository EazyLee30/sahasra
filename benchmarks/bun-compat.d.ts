/**
 * Minimal, non-conflicting ambient declarations for Bun runtime APIs and built-in
 * modules so `tsc --noEmit -p benchmarks/tsconfig.json` succeeds standalone with
 * zero installed `node_modules`.
 */

interface RequestInit {
  unix?: string;
}

interface ImportMeta {
  readonly main: boolean;
}

interface BunFile {
  readonly size: number;
  readonly type: string;
  text(): Promise<string>;
  json<T = unknown>(): Promise<T>;
  arrayBuffer(): Promise<ArrayBuffer>;
  exists(): Promise<boolean>;
}

interface BunServerWebSocket<T = unknown> {
  data: T;
  readonly readyState: number;
  send(data: string | ArrayBuffer | ArrayBufferView, compress?: boolean): number;
  close(code?: number, reason?: string): void;
  subscribe(topic: string): void;
  unsubscribe(topic: string): void;
  publish(topic: string, data: string | ArrayBuffer | ArrayBufferView): number;
}

interface BunWebSocketHandler<T = unknown> {
  open?(ws: BunServerWebSocket<T>): void | Promise<void>;
  message?(ws: BunServerWebSocket<T>, message: string | Uint8Array): void | Promise<void>;
  close?(ws: BunServerWebSocket<T>, code: number, reason: string): void | Promise<void>;
  drain?(ws: BunServerWebSocket<T>): void | Promise<void>;
}

interface BunServer {
  readonly port: number;
  readonly hostname: string;
  readonly url: URL;
  readonly development: boolean;
  readonly pendingRequests: number;
  readonly pendingWebSockets: number;
  stop(closeActiveConnections?: boolean): void;
  upgrade<T = unknown>(req: Request, options?: { data?: T; headers?: HeadersInit }): boolean;
}

interface BunServeBaseOptions<T = unknown> {
  fetch(req: Request, server: BunServer): Response | undefined | Promise<Response | undefined>;
  error?(error: Error): Response | Promise<Response>;
  websocket?: BunWebSocketHandler<T>;
  development?: boolean;
  idleTimeout?: number;
}

interface BunServeTcpOptions<T = unknown> extends BunServeBaseOptions<T> {
  port?: number;
  hostname?: string;
  unix?: undefined;
}

interface BunServeUnixOptions<T = unknown> extends BunServeBaseOptions<T> {
  unix: string;
  port?: undefined;
  hostname?: undefined;
}

interface BunFileSink {
  write(chunk: string | Uint8Array): number;
  flush(): void | Promise<void>;
  end(): void | Promise<void>;
}

interface BunSubprocess {
  readonly pid: number;
  readonly stdin: BunFileSink;
  readonly stdout: ReadableStream<Uint8Array>;
  readonly stderr: ReadableStream<Uint8Array>;
  readonly exited: Promise<number>;
  kill(signal?: number | string): void;
}

interface BunSpawnOptions {
  cmd: string[];
  cwd?: string;
  env?: Record<string, string | undefined>;
  stdin?: 'pipe' | 'ignore' | 'inherit';
  stdout?: 'pipe' | 'ignore' | 'inherit';
  stderr?: 'pipe' | 'ignore' | 'inherit';
}

declare namespace Bun {
  const version: string;
  function build(options: {
    entrypoints: string[];
    target: 'browser';
    format: 'iife';
    define: Record<string, string>;
  }): Promise<{ success: boolean; logs: unknown[]; outputs: Blob[] }>;
  function serve<T = unknown>(options: BunServeTcpOptions<T> | BunServeUnixOptions<T>): BunServer;
  function spawn(options: BunSpawnOptions): BunSubprocess;
  function file(path: string | URL): BunFile;
  function write(
    destination: string | URL | BunFile,
    input: string | ArrayBuffer | ArrayBufferView | Blob | Response,
  ): Promise<number>;
  function sleep(ms: number): Promise<void>;
  function nanoseconds(): number;
}

interface ProcessMemoryUsage {
  rss: number;
  heapTotal: number;
  heapUsed: number;
  external: number;
  arrayBuffers: number;
}

interface ProcessCpuUsage {
  user: number;
  system: number;
}

interface ProcessWritableStream {
  write(chunk: string | Uint8Array): boolean;
}

interface Process {
  exitCode?: number;
  readonly argv: string[];
  readonly env: Record<string, string | undefined>;
  readonly platform: string;
  readonly arch: string;
  readonly pid: number;
  cwd(): string;
  exit(code?: number): never;
  memoryUsage(): ProcessMemoryUsage;
  cpuUsage(previousValue?: ProcessCpuUsage): ProcessCpuUsage;
  readonly stdout: ProcessWritableStream;
  readonly stderr: ProcessWritableStream;
}

declare var process: Process;

declare module 'bun:test' {
  interface MethodSpy<R> {
    mockReturnValue(value: R): this;
    mockRestore(): void;
  }

  export function spyOn<T, K extends keyof T>(
    object: T,
    key: K,
  ): T[K] extends (...args: never[]) => infer R ? MethodSpy<R> : never;

  export interface AsymmetricMatcher {
    asymmetricMatch?(other: unknown): boolean;
  }

  export interface Matchers<T = unknown> {
    readonly not: Matchers<T>;
    readonly resolves: Matchers<Awaited<T>>;
    readonly rejects: Matchers<unknown>;
    toBe(expected: unknown): void;
    toEqual(expected: unknown): void;
    toStrictEqual(expected: unknown): void;
    toMatchObject(expected: Record<string, unknown>): void;
    toBeDefined(): void;
    toBeUndefined(): void;
    toBeNull(): void;
    toBeTruthy(): void;
    toBeFalsy(): void;
    toBeNaN(): void;
    toBeGreaterThan(expected: number | bigint): void;
    toBeGreaterThanOrEqual(expected: number | bigint): void;
    toBeLessThan(expected: number | bigint): void;
    toBeLessThanOrEqual(expected: number | bigint): void;
    toBeCloseTo(expected: number, numDigits?: number): void;
    toContain(item: unknown): void;
    toContainEqual(item: unknown): void;
    toHaveLength(length: number): void;
    toHaveProperty(path: string | readonly string[], value?: unknown): void;
    toMatch(expected: string | RegExp): void;
    toBeInstanceOf(expected: abstract new (...args: never[]) => unknown): void;
    toThrow(expected?: string | RegExp | Error | (abstract new (...args: never[]) => unknown)): void;
    toHaveBeenCalled(): void;
    toHaveBeenCalledTimes(times: number): void;
    toHaveBeenCalledWith(...args: unknown[]): void;
  }

  export function expect<T = unknown>(actual: T): Matchers<T>;
  export function describe(label: string, fn: () => void): void;
  export function it(label: string, fn: () => void | Promise<void>, timeout?: number): void;
  export function test(label: string, fn: () => void | Promise<void>, timeout?: number): void;
  export function beforeAll(fn: () => void | Promise<void>): void;
  export function afterAll(fn: () => void | Promise<void>): void;
  export function beforeEach(fn: () => void | Promise<void>): void;
  export function afterEach(fn: () => void | Promise<void>): void;
}

declare module 'node:zlib' {
  export function crc32(data: Uint8Array): number;
  export function inflateSync(data: Uint8Array, options: { maxOutputLength: number }): Uint8Array;
}

declare module 'node:os' {
  export interface CpuInfo {
    model: string;
    speed: number;
  }
  export function cpus(): CpuInfo[];
  export function totalmem(): number;
  export function freemem(): number;
  export function platform(): string;
  export function arch(): string;
  export function release(): string;
  export function tmpdir(): string;
  export function hostname(): string;
}

declare module 'node:child_process' {
  export interface ExecFileSyncOptions {
    input?: string;
    cwd?: string;
    encoding?: 'utf8' | 'utf-8';
    timeout?: number;
    stdio?: 'pipe' | 'ignore' | 'inherit' | readonly ('pipe' | 'ignore' | 'inherit')[];
  }
  export function execFileSync(
    file: string,
    args?: readonly string[],
    options?: ExecFileSyncOptions,
  ): string;
}

declare module 'node:fs' {
  export function mkdirSync(path: string, options?: { recursive?: boolean }): string | undefined;
  export function mkdtempSync(prefix: string): string;
  export function rmSync(path: string, options?: { recursive?: boolean; force?: boolean }): void;
  export function existsSync(path: string): boolean;
  export function readdirSync(path: string): string[];
  export function readFileSync(path: string, encoding: 'utf8' | 'utf-8'): string;
  export function writeFileSync(path: string, data: string, encoding?: 'utf8' | 'utf-8'): void;
}

declare module 'node:fs/promises' {
  export function mkdir(path: string, options?: { recursive?: boolean }): Promise<string | undefined>;
  export function mkdtemp(prefix: string): Promise<string>;
  export function rm(path: string, options?: { recursive?: boolean; force?: boolean }): Promise<void>;
  export function readFile(path: string, encoding: 'utf8' | 'utf-8'): Promise<string>;
  export function writeFile(path: string, data: string, encoding?: 'utf8' | 'utf-8'): Promise<void>;
}

declare module 'node:path' {
  export function dirname(path: string): string;
  export function basename(path: string, ext?: string): string;
  export function extname(path: string): string;
  export function join(...paths: string[]): string;
  export function resolve(...paths: string[]): string;
}

declare module 'node:net' {
  interface ProbeSocket {
    setTimeout(ms: number, callback: () => void): void;
    on(event: 'data', callback: (chunk: Uint8Array) => void): void;
    on(event: 'error', callback: (error: Error) => void): void;
    on(event: 'close', callback: () => void): void;
    write(data: string): void;
    destroy(): void;
  }
  export function createConnection(port: number, hostname: string, onConnect: () => void): ProbeSocket;
}
