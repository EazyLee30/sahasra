import { execFileSync } from 'node:child_process';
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

/** Reject empty/error images, unexpected formats, and silently resized output. */
export function pngBytes(shot: McpToolCallResult, expected: string): number {
  const item = shot.content?.find(c => c.type === 'image');
  if (!item?.data || item.mimeType !== 'image/png') throw new Error('Expected a PNG image');
  const binary = atob(item.data);
  if (binary.length < 33 || !binary.startsWith('\x89PNG\r\n\x1a\n') || binary.slice(12, 16) !== 'IHDR') {
    throw new Error('Invalid PNG header');
  }
  const view = new DataView(Uint8Array.from(binary.slice(16, 24), c => c.charCodeAt(0)).buffer);
  const measured = `${view.getUint32(0)}x${view.getUint32(4)}`;
  if (measured !== expected) throw new Error(`Expected PNG ${expected}, got ${measured}`);
  return binary.length;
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
