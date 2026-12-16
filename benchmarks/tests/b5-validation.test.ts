import { describe, expect, test } from 'bun:test';
import {
  B5_STATIC_FILTERED_SPA_PATH, B5_STATIC_FILTERED_SPA_TITLE,
} from '../fixtures/pages.ts';
import { startFixtureServer } from '../fixtures/server.ts';
import {
  B5StorageProbe, b5ContextNote, b5StorageNote, devtoolsStartupBlank, b5ToolProperty, devtoolsB5Pages, matchB5Pages,
  playwrightB5Pages, verifyB5Fixture, verifyB5Hands,
} from '../head-to-head/b5-validation.ts';

const origin = 'http://127.0.0.1:48300';
const initial = origin + '/spa';
const filtered = origin + '/spa?state=filtered';
const urls = [origin + '/stress', origin + '/docs', initial, origin + '/checkout', filtered];
const response = (text: string) => ({ content: [{ type: 'text', text }] });
const initialSnapshot = 'Increment Counter\nShowing 8 of 8 hands\n' + Array.from(
  { length: 8 }, (_, i) => `button "Observe hand-0${i + 1}"`,
).join('\n');
const filteredRows = 'button "Observe hand-03"\nbutton "Observe hand-07"';
const filteredSnapshot = 'Increment Counter\nShowing 2 of 8 hands (filtered)\n' + filteredRows;

describe('B5 inventory and fixture validation', () => {
  test('the storage check is limited to explicitly enabled, numbered browser fixtures', async () => {
    for (const enabled of [false, true]) {
      const server = startFixtureServer({ enableB5StorageProbe: enabled });
      try {
        for (const slot of ['', '0', '1', '5', '6', '1remark']) {
          const html = await (await fetch(server.url + '/docs?b5probe=' + slot)).text();
          const instrumented = enabled && ['1', '5'].includes(slot);
          expect(html.includes('sahasra_b5_')).toBe(instrumented);
          if (instrumented) expect(html).toContain(`const slot = '${slot}'`);
        }
        for (const url of urls) {
          const path = url.replace(origin, '');
          const html = await (await fetch(server.url + path)).text();
          expect(html).not.toContain('sahasra_b5_');
        }
      } finally {
        server.stop();
      }
    }
  });

  test('records real marker outcomes separately from requested context names', () => {
    const probe = new B5StorageProbe();
    const page = (n: number) => origin + '/docs?b5probe=' + n;
    const marker = (slot: number, cookie = 'fresh', storage = 'fresh') =>
      `Search documentation\nB5 page ${slot} cookie ${cookie} storage ${storage}`;
    expect(() => probe.observe('Search documentation', page(1))).toThrow('storage probe');
    expect(() => probe.observe(marker(2), page(1))).toThrow('storage probe');
    expect(() => probe.observe(marker(1, 'unknown'), page(1))).toThrow('storage probe');
    probe.observe(marker(1), page(1));
    probe.observe(marker(1), page(1));
    expect(() => probe.observe(marker(1, 'repeated'), page(1))).toThrow('changed');
    expect(() => probe.results()).toThrow('Missing B5');
    probe.observe(marker(3, 'unavailable', 'shared'), page(3));
    probe.observe(marker(2, 'shared', 'fresh'), page(2));
    probe.observe(marker(4, 'repeated', 'unavailable'), page(4));
    probe.observe(marker(5), page(5));
    expect(b5StorageNote(probe.results())).toBe(
      'At load, cookie had 2 fresh, 1 shared, 1 repeated, 1 unavailable. ' +
      'localStorage had 3 fresh, 1 shared, 0 repeated, 1 unavailable.',
    );
    expect(probe.results()).toEqual([
      { page: 1, cookie: 'fresh', localStorage: 'fresh' },
      { page: 2, cookie: 'shared', localStorage: 'fresh' },
      { page: 3, cookie: 'unavailable', localStorage: 'shared' },
      { page: 4, cookie: 'repeated', localStorage: 'unavailable' },
      { page: 5, cookie: 'fresh', localStorage: 'fresh' },
    ]);
  });

  test('requires the SPA state and the exact visible fixture rows', () => {
    expect(() => verifyB5Fixture(initialSnapshot, initial)).not.toThrow();
    expect(() => verifyB5Fixture(filteredSnapshot, filtered)).not.toThrow();
    expect(() => verifyB5Fixture(initialSnapshot, filtered)).toThrow('Unexpected B5 fixture state');
    expect(() => verifyB5Fixture(filteredSnapshot, initial)).toThrow('Unexpected B5 fixture state');
    expect(() => verifyB5Fixture(filteredSnapshot.replace('hand-07', 'hand-05'), filtered)).toThrow();
  });

  test('the Eco path serves filtered rows without a query parameter', async () => {
    const server = startFixtureServer();
    const url = server.url + B5_STATIC_FILTERED_SPA_PATH;
    try {
      const fixture = await fetch(url);
      expect(fixture.status).toBe(200);
      const html = await fixture.text();
      expect(html).toContain(`<h1>${B5_STATIC_FILTERED_SPA_TITLE}</h1>`);
      expect(html).toContain('Showing 2 of 8 hands (filtered)');
      expect(html).toContain('Observe hand-03');
      expect(html).toContain('Observe hand-07');
      expect(html).not.toContain('Observe hand-01');
      expect(() => verifyB5Fixture(B5_STATIC_FILTERED_SPA_TITLE + '\n' + filteredRows, url)).not.toThrow();
      expect(() => verifyB5Fixture(filteredSnapshot, url)).toThrow('Unexpected B5 fixture state');
    } finally {
      server.stop();
    }
  });

  test('rejects missing, crashed, duplicated, or reused tab entries', () => {
    const pages = urls.map((url, id) => ({ id, url }));
    expect(matchB5Pages(pages, urls)).toEqual(pages);
    expect(() => matchB5Pages(pages.slice(0, -1), urls)).toThrow('Expected one live B5 page');
    expect(() => matchB5Pages([...pages, { id: 9, url: filtered }], urls)).toThrow();
    expect(() => matchB5Pages([...pages.slice(0, -1), { id: 2, url: filtered }], urls)).toThrow('distinct');
    expect(() => matchB5Pages([...pages.slice(0, -1), { id: 4, url: filtered, crashed: true }], urls)).toThrow();
  });

  test('reads tab and page inventories with optional context metadata', () => {
    const tabs = playwrightB5Pages(response(
      `### Open tabs\n- 0: (current) [Fleet](${initial})\n- 3: [Fleet (Filtered)](${filtered}) [isolatedContext: pw-ctx-3]`,
    ));
    expect(matchB5Pages(tabs, [initial, filtered]).map(page => page.id)).toEqual([0, 3]);
    expect(b5ContextNote(tabs, true)).toContain('1 distinct context name across 1 of 2 pages');
    expect(b5ContextNote(tabs, false)).toContain('unavailable');

    const devtools = devtoolsB5Pages(response(
      `## Pages\n1: about:blank\n2: ${initial} isolatedContext=cd-ctx-0\n3: Fleet (Filtered) (${filtered}) [selected] isolatedContext=cd-ctx-1`,
    ));
    expect(() => matchB5Pages(devtools, [initial, filtered])).toThrow('extra');
    expect(devtoolsStartupBlank(devtools.slice(0, 1))).toBe(1);
    devtools.shift();
    expect(matchB5Pages(devtools, [initial, filtered]).map(page => page.id)).toEqual([2, 3]);
    expect(b5ContextNote(devtools, true)).toContain('2 distinct context names across 2 of 2 pages');
    expect(devtoolsB5Pages({ structuredContent: { pages: [{ id: 3, url: filtered }] } }))
      .toEqual([{ id: 3, url: filtered }]);
    expect(b5ToolProperty({ name: 'new_page', inputSchema: { properties: { isolatedContext: {} } } }, 'isolatedContext'))
      .toEqual({});
    expect(b5ToolProperty({ name: 'new_page', inputSchema: {} }, 'isolatedContext')).toBeUndefined();
  });

  test('only a sole live startup blank may be closed', () => {
    const blank = { id: 0, url: 'about:blank' };
    expect(devtoolsStartupBlank([])).toBeUndefined();
    expect(devtoolsStartupBlank([blank])).toBe(0);
    expect(() => devtoolsStartupBlank([{ ...blank, crashed: true }])).toThrow();
    expect(() => devtoolsStartupBlank([{ id: 1, url: initial }])).toThrow();
    expect(() => devtoolsStartupBlank([blank, { ...blank, id: 1 }])).toThrow();
    expect(() => devtoolsStartupBlank([blank, { id: 1, url: initial }])).toThrow();
  });

  test('text inventories retain unexpected pages at either sample size', () => {
    for (const expected of [[initial], urls]) {
      for (const extra of ['about:blank', 'chrome://settings/', 'data:text/plain,(x)', origin, initial]) {
        const all = [...expected, extra];
        const tabs = all.map((url, id) => `- ${id}: [Tab](${url})`).join('\n');
        const pages = all.map((url, id) => `${id}: Title (${url}) [selected]`).join('\n');
        expect(() => matchB5Pages(playwrightB5Pages(response(tabs)), expected)).toThrow();
        expect(() => matchB5Pages(devtoolsB5Pages(response(pages)), expected)).toThrow();
      }
    }
    expect(() => playwrightB5Pages(response('- 1: [crashed]'))).toThrow();
    expect(() => matchB5Pages(devtoolsB5Pages(response(`1: ${initial} [crashed]`)), [initial])).toThrow();
  });

  test('requires the live Hand roster before RSS and rejects a false hibernation report', () => {
    const hands = urls.map((url, index) => ({ hand_id: `h${index}`, url, state: 'running', pid: 18 }));
    const ids = hands.map(hand => hand.hand_id);
    expect(verifyB5Hands([...hands].reverse(), ids, urls)).toEqual(hands);
    expect(() => verifyB5Hands(hands.slice(0, -1), ids, urls)).toThrow('5 distinct');
    expect(() => verifyB5Hands([...hands.slice(0, -1), { ...hands[4]!, url: initial }], ids, urls)).toThrow();
    expect(() => verifyB5Hands(hands, ids, urls, 'hibernated')).toThrow();
    const hibernated = hands.map(hand => ({ ...hand, state: 'hibernated', pid: null }));
    expect(verifyB5Hands(hibernated, ids, urls, 'hibernated')).toEqual(hibernated);
  });
});
