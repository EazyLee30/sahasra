import { execFileSync } from 'node:child_process';
import { crc32, inflateSync } from 'node:zlib';
import { estimateTokens } from '../stats.ts';
import type { McpToolCallResult } from './mcp_client.ts';

/** Prefer exact local counts on publication runs. Keep the default dependency-free. */
export function countTokens(text: string, exact: boolean): number {
  if (!exact) return estimateTokens(text);
  const output = execFileSync('python3', ['-c',
    'import sys,tiktoken; print(len(tiktoken.get_encoding("o200k_base").encode_ordinary(sys.stdin.read())))',
  ], { input: text, encoding: 'utf8', timeout: 30_000 });
  const count = Number(output.trim());
  if (!Number.isSafeInteger(count) || (text && count <= 0)) {
    throw new Error('Invalid tiktoken result');
  }
  return count;
}

export function readViewport(text: string): string {
  const value = /Viewport ([1-9]\d*x[1-9]\d*)\b/.exec(text)?.[1];
  if (!value) throw new Error('No rendered CSS viewport in probe snapshot');
  return value;
}

/** Check the 8-bit, non-interlaced images emitted by headless Chrome.
 * Run after timing the response. This checks data integrity, not visual fidelity.
 */
export function pngBytes(shot: McpToolCallResult, expected: string): number {
  const item = shot.content?.find(c => c.type === 'image');
  if (!item?.data || item.mimeType !== 'image/png') throw new Error('Expected a PNG image');
  if (item.data.length > 24 * 1024 * 1024) throw new Error('Oversized benchmark PNG');
  const binary = atob(item.data);
  if (binary.length < 33 || !binary.startsWith('\x89PNG\r\n\x1a\n') || binary.slice(12, 16) !== 'IHDR') {
    throw new Error('Invalid PNG header');
  }
  const bytes = Uint8Array.from(binary, c => c.charCodeAt(0));
  const view = new DataView(bytes.buffer);
  const width = view.getUint32(16);
  const height = view.getUint32(20);
  if (`${width}x${height}` !== expected) throw new Error(`Expected PNG ${expected}, got ${width}x${height}`);
  const channels = [1, 0, 3, 0, 2, 0, 4][bytes[25]!];
  if (!width || !height || !channels || view.getUint32(8) !== 13 || bytes[24] !== 8 ||
      bytes[26] !== 0 || bytes[27] !== 0 || bytes[28] !== 0) throw new Error('Unsupported PNG format');
  const stride = 1 + width * channels;
  const expectedLength = stride * height;
  if (expectedLength > 32 * 1024 * 1024) throw new Error('Oversized benchmark image');

  const compressed = new Uint8Array(bytes.length);
  let length = 0;
  for (let offset = 8; offset + 12 <= bytes.length;) {
    const size = view.getUint32(offset);
    const kind = binary.slice(offset + 4, offset + 8);
    const end = offset + 8 + size;
    if (end + 4 > bytes.length || crc32(bytes.subarray(offset + 4, end)) !== view.getUint32(end)) {
      throw new Error(`Invalid PNG chunk ${kind}`);
    }
    if (kind === 'IDAT') {
      compressed.set(bytes.subarray(offset + 8, end), length);
      length += size;
    }
    if (kind === 'IEND') {
      if (size || end + 4 !== bytes.length || !length) throw new Error('Incomplete PNG image');
      const scanlines = inflateSync(compressed.subarray(0, length), { maxOutputLength: expectedLength });
      if (scanlines.length !== expectedLength) throw new Error('Unexpected PNG scanline length');
      for (let row = 0; row < expectedLength; row += stride) {
        if (scanlines[row]! > 4) throw new Error('Invalid PNG row filter');
      }
      return bytes.length;
    }
    offset = end + 4;
  }
  throw new Error('Incomplete PNG image');
}

export function sessionPid(info: string, expected: string): number {
  const { data } = JSON.parse(info) as { data?: {
    active?: boolean; pid?: number; runtime?: { session?: string; browserLaunched?: boolean };
  } };
  if (!data?.active || !data.runtime?.browserLaunched || data.runtime.session !== expected ||
      !Number.isSafeInteger(data.pid) || !data.pid || data.pid < 1) {
    throw new Error(`Could not identify agent-browser session ${expected}`);
  }
  return data.pid;
}

const PAGE_MARKERS: Record<string, string> = {
  '/docs': 'Search documentation',
  '/spa': 'Increment Counter',
  '/checkout': 'Promo code',
  '/stress': 'Cluster 1 concurrency limit',
};

export function verifyPage(text: string, url: string): void {
  const path = new URL(url).pathname;
  const marker = PAGE_MARKERS[path];
  if (!marker || !text.includes(marker)) throw new Error(`Missing ${marker} on ${path}`);
}

export function verifyInitial(text: string): void {
  if (!/Live events: 0\b/.test(text) || !text.includes('Showing 8 of 8 hands')) {
    throw new Error('SPA did not start with a fresh counter and eight unfiltered hands');
  }
}

/** Require both expected state changes in the response being timed. */
export function verifyMutation(text: string): void {
  if (!/Live events: 1\b/.test(text) || !text.includes('Showing 4 of 8 hands (filter=eco)')) {
    throw new Error('SPA response did not confirm the exact Eco filter, row count and counter');
  }
}

/** Count the hosts actually used. Pool creation can fail and fall back to dedicated Chrome. */
export function countHandHosts(
  ids: readonly string[],
  hosts: readonly unknown[],
  owned: readonly number[],
): number {
  if (ids.length !== 5 || ids.some(id => !id) || new Set(ids).size !== 5 || hosts.length !== 5) {
    throw new Error('Expected five distinct Full Hands');
  }
  const live = new Set(owned);
  for (const pid of hosts) {
    if (typeof pid !== 'number' || !Number.isSafeInteger(pid) || pid <= 0 || !live.has(pid)) {
      throw new Error('Unverified Full Hand browser host PID');
    }
  }
  return new Set(hosts).size;
}
