// Minimal ambient declarations for standalone `tsc --noEmit` with zero `node_modules`.
// Kept intentionally lean and non-conflicting with standard ES2022 + DOM libs.

interface RequestInit {
  /** Bun native Unix Domain Socket path for HTTP-over-UDS requests. */
  unix?: string;
}

declare const process: {
  readonly env: Record<string, string | undefined>;
  readonly argv: string[];
  readonly platform: string;
  readonly arch: string;
  readonly pid: number;
  cwd(): string;
  exit(code?: number): never;
};

declare namespace Bun {
  interface ServerWebSocket<T = unknown> {
    data: T;
    readonly readyState: number;
    send(data: string | ArrayBuffer | ArrayBufferView, compress?: boolean): number;
    close(code?: number, reason?: string): void;
    terminate(): void;
    subscribe(topic: string): void;
    unsubscribe(topic: string): void;
    publish(topic: string, data: string | ArrayBuffer | ArrayBufferView): number;
  }

  interface WebSocketHandler<T = unknown> {
    open?(ws: ServerWebSocket<T>): void | Promise<void>;
    message?(ws: ServerWebSocket<T>, message: string | Uint8Array): void | Promise<void>;
    close?(ws: ServerWebSocket<T>, code: number, reason: string): void | Promise<void>;
    drain?(ws: ServerWebSocket<T>): void | Promise<void>;
    error?(ws: ServerWebSocket<T>, error: Error): void | Promise<void>;
  }

  interface Server<T = unknown> {
    readonly port: number;
    readonly hostname: string;
    readonly url: URL;
    readonly development: boolean;
    readonly pendingRequests: number;
    readonly pendingWebSockets: number;
    stop(closeActiveConnections?: boolean): void | Promise<void>;
    upgrade(
      req: Request,
      options?: {
        headers?: HeadersInit;
        data?: T;
      },
    ): boolean;
    publish(topic: string, data: string | ArrayBuffer | ArrayBufferView): number;
    ref(): void;
    unref(): void;
  }

  interface ServeTcpOptions<T = unknown> {
    hostname?: string;
    port?: number;
    fetch(
      this: Server<T>,
      req: Request,
      server: Server<T>,
    ): Response | undefined | void | Promise<Response | undefined | void>;
    websocket?: WebSocketHandler<T>;
    error?(this: Server<T>, error: Error): Response | Promise<Response>;
    idleTimeout?: number;
  }

  interface ServeUnixOptions<T = unknown> {
    unix: string;
    fetch(
      this: Server<T>,
      req: Request,
      server: Server<T>,
    ): Response | undefined | void | Promise<Response | undefined | void>;
    websocket?: WebSocketHandler<T>;
    error?(this: Server<T>, error: Error): Response | Promise<Response>;
    idleTimeout?: number;
  }

  const version: string;
  function serve<T = unknown>(options: ServeTcpOptions<T>): Server<T>;
  function serve<T = unknown>(options: ServeUnixOptions<T>): Server<T>;
  function sleep(ms: number): Promise<void>;
}

declare module 'bun:test' {
  interface Matchers<T> {
    readonly not: Matchers<T>;
    readonly resolves: PromiseMatchers<Awaited<T>>;
    readonly rejects: PromiseMatchers<unknown>;
    toBe(expected: unknown): void;
    toEqual(expected: unknown): void;
    toStrictEqual(expected: unknown): void;
    toMatchObject(expected: Record<string, unknown>): void;
    toContain(expected: unknown): void;
    toContainEqual(expected: unknown): void;
    toHaveLength(expected: number): void;
    toBeDefined(): void;
    toBeUndefined(): void;
    toBeNull(): void;
    toBeTruthy(): void;
    toBeFalsy(): void;
    toBeNaN(): void;
    toBeGreaterThan(expected: number): void;
    toBeGreaterThanOrEqual(expected: number): void;
    toBeLessThan(expected: number): void;
    toBeLessThanOrEqual(expected: number): void;
    toBeCloseTo(expected: number, precision?: number): void;
    toMatch(expected: string | RegExp): void;
    toThrow(expected?: string | RegExp | Error | (new (...args: never[]) => Error)): void;
    toBeInstanceOf(expected: new (...args: never[]) => unknown): void;
    toHaveProperty(path: string | readonly string[], value?: unknown): void;
    toHaveBeenCalled(): void;
    toHaveBeenCalledTimes(expected: number): void;
    toHaveBeenCalledWith(...args: unknown[]): void;
  }

  interface PromiseMatchers<T> {
    readonly not: PromiseMatchers<T>;
    toBe(expected: unknown): Promise<void>;
    toEqual(expected: unknown): Promise<void>;
    toStrictEqual(expected: unknown): Promise<void>;
    toMatchObject(expected: Record<string, unknown>): Promise<void>;
    toContain(expected: unknown): Promise<void>;
    toBeDefined(): Promise<void>;
    toBeUndefined(): Promise<void>;
    toBeNull(): Promise<void>;
    toBeTruthy(): Promise<void>;
    toBeFalsy(): Promise<void>;
    toMatch(expected: string | RegExp): Promise<void>;
    toThrow(expected?: string | RegExp | Error | (new (...args: never[]) => Error)): Promise<void>;
    toBeInstanceOf(expected: new (...args: never[]) => unknown): Promise<void>;
  }

  interface TestFn {
    (name: string, fn: () => void | Promise<void>, timeout?: number): void;
    skip(name: string, fn: () => void | Promise<void>, timeout?: number): void;
    only(name: string, fn: () => void | Promise<void>, timeout?: number): void;
  }

  interface DescribeFn {
    (name: string, fn: () => void): void;
    skip(name: string, fn: () => void): void;
    only(name: string, fn: () => void): void;
  }

  interface ExpectFn {
    <T>(actual: T): Matchers<T>;
    any(constructor: unknown): unknown;
    anything(): unknown;
    objectContaining(expected: Record<string, unknown>): unknown;
    arrayContaining(expected: readonly unknown[]): unknown;
    stringContaining(expected: string): unknown;
    stringMatching(expected: string | RegExp): unknown;
  }

  export const describe: DescribeFn;
  export const test: TestFn;
  export const it: TestFn;
  export const expect: ExpectFn;
  export function beforeAll(fn: () => void | Promise<void>, timeout?: number): void;
  export function afterAll(fn: () => void | Promise<void>, timeout?: number): void;
  export function beforeEach(fn: () => void | Promise<void>, timeout?: number): void;
  export function afterEach(fn: () => void | Promise<void>, timeout?: number): void;
  export function mock<T extends (...args: never[]) => unknown>(fn?: T): T;
}

declare module 'node:crypto' {
  export function randomUUID(): string;
}

declare module 'node:fs' {
  export function mkdtempSync(prefix: string): string;
  export function mkdirSync(path: string, options?: { recursive?: boolean; mode?: number }): string | undefined;
  export function rmSync(path: string, options?: { recursive?: boolean; force?: boolean }): void;
  export function unlinkSync(path: string): void;
  export function existsSync(path: string): boolean;
  export function readFileSync(path: string, encoding: 'utf8' | 'utf-8'): string;
  export function writeFileSync(path: string, data: string | Uint8Array): void;
}

declare module 'node:fs/promises' {
  export function mkdtemp(prefix: string): Promise<string>;
  export function mkdir(path: string, options?: { recursive?: boolean; mode?: number }): Promise<string | undefined>;
  export function rm(path: string, options?: { recursive?: boolean; force?: boolean }): Promise<void>;
  export function unlink(path: string): Promise<void>;
  export function readFile(path: string, encoding: 'utf8' | 'utf-8'): Promise<string>;
  export function writeFile(path: string, data: string | Uint8Array): Promise<void>;
}

declare module 'node:os' {
  export function tmpdir(): string;
  export function homedir(): string;
  export function platform(): string;
  export function arch(): string;
}

declare module 'node:path' {
  export function join(...paths: string[]): string;
  export function resolve(...paths: string[]): string;
  export function dirname(path: string): string;
  export function basename(path: string, suffix?: string): string;
}
