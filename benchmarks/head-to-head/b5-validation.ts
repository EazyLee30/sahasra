import { B5_STATIC_FILTERED_SPA_PATH, B5_STATIC_FILTERED_SPA_TITLE } from '../fixtures/pages.ts';
import { extractToolText, type McpToolCallResult, type McpToolDef } from './mcp_client.ts';
import { verifyPage } from './validation.ts';

const unfilteredIds = [1, 2, 3, 4, 5, 6, 7, 8];
const filteredIds = [3, 7];

export function verifyB5Fixture(text: string, url: string): void {
  const page = new URL(url);
  const isStaticFiltered = page.pathname === B5_STATIC_FILTERED_SPA_PATH;
  if (!isStaticFiltered) verifyPage(text, url);
  if (page.pathname !== '/spa' && !isStaticFiltered) return;

  const filtered = isStaticFiltered || page.searchParams.get('state') === 'filtered';
  const expectedIds = filtered ? filteredIds : unfilteredIds;
  const observedIds = [...new Set(Array.from(text.matchAll(/\bObserve hand-(\d+)\b/g),
    (match) => Number(match[1])))].sort((a, b) => a - b);
  const stateMarker = isStaticFiltered ? B5_STATIC_FILTERED_SPA_TITLE
    : filtered ? 'Showing 2 of 8 hands (filtered)' : 'Showing 8 of 8 hands';
  if (!text.includes(stateMarker) || observedIds.join(',') !== expectedIds.join(',')) {
    throw new Error(`Unexpected B5 fixture state at ${page.pathname}${page.search}: expected "${stateMarker}" and rows ${expectedIds.join(', ')}`);
  }
}

type Marker = 'fresh' | 'shared' | 'repeated' | 'unavailable';
export interface B5StorageSample {
  page: number;
  cookie: Marker;
  localStorage: Marker;
}

/** A context name alone cannot show whether two pages see the same state.
 * Check a fresh, synthetic key at page load. Keep non-fresh observations.
 */
export class B5StorageProbe {
  private readonly samples = new Map<number, B5StorageSample>();

  observe(text: string, url: string): void {
    verifyB5Fixture(text, url);
    const page = Number(new URL(url).searchParams.get('b5probe'));
    const marker = /\bB5 page ([1-5]) cookie (fresh|shared|repeated|unavailable) storage (fresh|shared|repeated|unavailable)\b/.exec(text);
    if (!marker || Number(marker[1]) !== page) {
      throw new Error(`Missing or mismatched storage probe on page ${page}`);
    }
    const cookie = marker[2] as Marker;
    const localStorage = marker[3] as Marker;
    const previous = this.samples.get(page);
    if (previous && (previous.cookie !== cookie || previous.localStorage !== localStorage)) {
      throw new Error(`Storage probe changed on page ${page}`);
    }
    this.samples.set(page, { page, cookie, localStorage });
  }

  results(): B5StorageSample[] {
    if (this.samples.size !== 5) throw new Error('Missing B5 storage observations');
    return [...this.samples.values()].sort((a, b) => a.page - b.page);
  }
}

export function b5StorageNote(samples: readonly B5StorageSample[]): string {
  const counts = (key: 'cookie' | 'localStorage') =>
    ['fresh', 'shared', 'repeated', 'unavailable'].map(marker =>
      `${samples.filter(sample => sample[key] === marker).length} ${marker}`).join(', ');
  return `At load, cookie had ${counts('cookie')}. localStorage had ${counts('localStorage')}.`;
}

interface PageEntry {
  id: number;
  url: string;
  isolatedContext?: string;
  crashed?: boolean;
}

export function playwrightB5Pages(response: McpToolCallResult): PageEntry[] {
  return extractToolText(response).split(/\r?\n/).map(line => line.trim())
    .filter(line => /^- \d+:/.test(line)).map(line => {
      const match = /^- (\d+):(?: \(current\))? \[.*\]\((\S+)\)(.*)$/.exec(line);
      if (!match) throw new Error('Malformed B5 tab entry');
      const suffix = match[3]!;
      return {
        id: Number(match[1]),
        url: match[2]!,
        crashed: suffix.includes('[crashed]'),
        isolatedContext: /\[isolatedContext: ([^\]]+)\]/.exec(suffix)?.[1],
      };
    });
}

export function devtoolsB5Pages(response: McpToolCallResult): PageEntry[] {
  const structured = response.structuredContent as { pages?: PageEntry[] } | undefined;
  if (Array.isArray(structured?.pages)) return structured.pages;
  return extractToolText(response).split(/\r?\n/).map(line => line.trim())
    .filter(line => /^\d+:/.test(line)).map(line => {
      const match = /^(\d+): (?:.* \((\S+)\)|(\S+))(.*)$/.exec(line);
      if (!match) throw new Error('Malformed B5 page entry');
      const suffix = match[4]!;
      return {
        id: Number(match[1]),
        url: match[2] ?? match[3]!,
        crashed: suffix.includes('[crashed]'),
        isolatedContext: /\bisolatedContext=([^\s]+)/.exec(suffix)?.[1],
      };
    });
}

export function devtoolsStartupBlank(pages: readonly PageEntry[]): number | undefined {
  if (!pages.length) return undefined;
  return matchB5Pages(pages, ['about:blank'])[0]!.id;
}

export function matchB5Pages(pages: readonly PageEntry[], expectedUrls: readonly string[]): PageEntry[] {
  const matched = expectedUrls.map(url => {
    const entries = pages.filter(page => page.url === url);
    const page = entries[0];
    if (entries.length !== 1 || !page || !Number.isSafeInteger(page.id) || page.id < 0 || page.crashed) {
      throw new Error(`Expected one live B5 page for ${url}`);
    }
    return page;
  });
  if (new Set(matched.map(page => page.id)).size !== expectedUrls.length) {
    throw new Error('Expected distinct B5 page IDs');
  }
  if (pages.length !== matched.length) throw new Error('Unexpected extra B5 pages');
  return matched;
}

export function b5ContextNote(pages: readonly PageEntry[], requested: boolean): string {
  if (!requested) return 'Per-page isolation was unavailable in the tool schema';
  const named = pages.flatMap(page => page.isolatedContext ? [page.isolatedContext] : []);
  const distinct = new Set(named).size;
  return `Isolated contexts requested. The tool reported ${distinct} distinct context ${distinct === 1 ? 'name' : 'names'} across ${named.length} of ${pages.length} pages`;
}

export function b5ToolProperty(tool: McpToolDef | undefined, property: string): unknown {
  const fields = tool?.inputSchema?.properties;
  return fields && typeof fields === 'object' ? (fields as Record<string, unknown>)[property] : undefined;
}

export interface B5Hand {
  hand_id: string;
  url?: string;
  state?: string;
  pid?: number | null;
}

export function verifyB5Hands(
  hands: readonly B5Hand[], ids: readonly string[], urls: readonly string[], state = 'running',
): B5Hand[] {
  if (ids.length !== urls.length || hands.length !== ids.length || new Set(ids).size !== ids.length ||
      new Set(hands.map(hand => hand.hand_id)).size !== hands.length) {
    throw new Error(`Expected ${urls.length} distinct B5 Hands`);
  }
  return ids.map((id, index) => {
    const hand = hands.find(item => item.hand_id === id);
    if (!id || !hand || hand.state?.toLowerCase() !== state ||
        (state === 'running' && hand.url !== urls[index])) {
      throw new Error(`Expected B5 Hand ${id} to be ${state} at ${urls[index]}`);
    }
    return hand;
  });
}
