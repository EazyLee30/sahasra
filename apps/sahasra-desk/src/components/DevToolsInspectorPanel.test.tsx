// @ts-expect-error -- `bun:test` is a built-in Bun runtime module without @types/bun in package.json
import { describe, expect, test } from 'bun:test';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { INITIAL_DEMO_HANDS } from '../data/demo-fixtures';
import { createDaemonClient } from '../lib/daemon-client';
import type { ConsoleEntry, NetworkEntry } from '../types/control-plane';
import {
  buildPdfFilename,
  buildScreenshotFilename,
  countConsoleErrors,
  countConsoleWarnings,
  countNetworkErrors,
  decodeBase64ToBytes,
  DevToolsInspectorPanel,
  executePdfExport,
  executeScreenshotExport,
  filterConsoleEntries,
  filterNetworkEntries,
  formatConsoleEntryLocation,
} from './DevToolsInspectorPanel';
import { TakeoverModal } from './TakeoverModal';

const SAMPLE_CONSOLE_ENTRIES: ConsoleEntry[] = [
  {
    level: 'info',
    text: 'CDP DevTools attached',
    timestamp_ms: 1700000001000,
    url: 'https://shop.example.com/bootstrap.js',
    line: 12,
  },
  {
    level: 'warn',
    text: 'Deprecated API called',
    timestamp_ms: 1700000002000,
    url: 'https://shop.example.com/vendor.js',
    line: 88,
  },
  {
    level: 'warning',
    text: 'Legacy storage partition warning',
    timestamp_ms: 1700000002500,
  },
  {
    level: 'error',
    text: 'Uncaught TypeError: missing token',
    timestamp_ms: 1700000003000,
    url: 'https://shop.example.com/checkout.js',
    line: 247,
  },
  {
    level: 'error',
    text: 'HTTP 503 on session verify',
    timestamp_ms: 1700000004000,
    url: 'https://shop.example.com/api/verify',
    line: 1,
  },
];

const SAMPLE_NETWORK_ENTRIES: NetworkEntry[] = [
  {
    request_id: 'req-1',
    method: 'GET',
    url: 'https://shop.example.com/checkout',
    status: 200,
    mime_type: 'text/html',
    resource_type: 'Document',
    duration_ms: 118,
    failed: false,
    timestamp_ms: 1700000001000,
  },
  {
    request_id: 'req-2',
    method: 'GET',
    url: 'https://shop.example.com/api/flags',
    status: 404,
    mime_type: 'application/json',
    resource_type: 'Fetch',
    duration_ms: 34,
    failed: false,
    timestamp_ms: 1700000002000,
  },
  {
    request_id: 'req-3',
    method: 'POST',
    url: 'https://shop.example.com/api/verify',
    status: 503,
    mime_type: 'application/json',
    resource_type: 'XHR',
    duration_ms: 312,
    failed: true,
    error_text: 'HTTP 503 Service Unavailable',
    timestamp_ms: 1700000003000,
  },
  {
    request_id: 'req-4',
    method: 'GET',
    url: 'https://metrics.example.com/beacon',
    status: null,
    duration_ms: 1200,
    failed: true,
    error_text: 'net::ERR_CONNECTION_TIMED_OUT',
    timestamp_ms: 1700000004000,
  },
];

describe('DevToolsInspectorPanel — pure filtering & download helpers', () => {
  test('counts and filters console entries by All / Errors / Warn (including warning alias)', () => {
    expect(countConsoleErrors(SAMPLE_CONSOLE_ENTRIES)).toBe(2);
    expect(countConsoleWarnings(SAMPLE_CONSOLE_ENTRIES)).toBe(2);
    expect(filterConsoleEntries(SAMPLE_CONSOLE_ENTRIES, 'all')).toHaveLength(5);
    expect(filterConsoleEntries(SAMPLE_CONSOLE_ENTRIES, 'error')).toHaveLength(2);
    expect(filterConsoleEntries(SAMPLE_CONSOLE_ENTRIES, 'warn')).toHaveLength(2);
  });

  test('counts and filters network entries by 4xx/5xx & Failed and case-insensitive URL search', () => {
    expect(countNetworkErrors(SAMPLE_NETWORK_ENTRIES)).toBe(3);
    expect(filterNetworkEntries(SAMPLE_NETWORK_ENTRIES, 'all', '')).toHaveLength(4);
    expect(filterNetworkEntries(SAMPLE_NETWORK_ENTRIES, 'failed', '')).toHaveLength(3);
    expect(filterNetworkEntries(SAMPLE_NETWORK_ENTRIES, 'all', 'API/')).toHaveLength(2);
    expect(filterNetworkEntries(SAMPLE_NETWORK_ENTRIES, 'failed', 'verify')).toHaveLength(1);
    expect(filterNetworkEntries(SAMPLE_NETWORK_ENTRIES, 'failed', 'beacon')).toHaveLength(1);
  });

  test('formats console source locations, download filenames, and base64 byte decoding', () => {
    expect(
      formatConsoleEntryLocation({ url: 'https://shop.example.com/app.js', line: 42 })
    ).toBe('https://shop.example.com/app.js:42');
    expect(formatConsoleEntryLocation({ url: 'https://shop.example.com/app.js' })).toBe(
      'https://shop.example.com/app.js'
    );
    expect(formatConsoleEntryLocation({})).toBeNull();

    expect(buildScreenshotFilename('h3', 'png')).toBe('sahasra-h3-screenshot.png');
    expect(buildScreenshotFilename('h3', 'jpeg')).toBe('sahasra-h3-screenshot.jpg');
    expect(buildPdfFilename('h3')).toBe('sahasra-h3.pdf');

    const decoded = decodeBase64ToBytes(btoa('Sahasra'));
    expect(Array.from(decoded)).toEqual(Array.from('Sahasra').map((c) => c.charCodeAt(0)));
  });

  test('executeScreenshotExport and executePdfExport format exact inline confirmations and surface errors', async () => {
    const client = createDaemonClient();

    const shotOutcome = await executeScreenshotExport('h3', (id, req) =>
      client.captureScreenshot(id, req)
    );
    expect(shotOutcome.status.kind).toBe('success');
    expect(shotOutcome.status.message).toBe('Saved 1280×720 PNG');
    expect(shotOutcome.filename).toBe('sahasra-h3-screenshot.png');

    const pdfOutcome = await executePdfExport('h3', (id, req) => client.capturePdf(id, req));
    expect(pdfOutcome.status.kind).toBe('success');
    expect(pdfOutcome.status.message).toBe('Saved PDF');
    expect(pdfOutcome.filename).toBe('sahasra-h3.pdf');

    const failedShot = await executeScreenshotExport('h3', async () => {
      throw new Error('CDP session closed');
    });
    expect(failedShot.status.kind).toBe('error');
    expect(failedShot.status.message).toContain('CDP session closed');

    const failedPdf = await executePdfExport('h3', async () => {
      throw new Error('Print engine unavailable');
    });
    expect(failedPdf.status.kind).toBe('error');
    expect(failedPdf.status.message).toContain('Print engine unavailable');
  });
});

describe('DevToolsInspectorPanel & TakeoverModal — rendering & backward compatibility', () => {
  test('renders collapsed by default with live error badge and one-click export toolbar buttons', () => {
    const client = createDaemonClient();
    const html = renderToStaticMarkup(
      createElement(DevToolsInspectorPanel, {
        handId: 'h3',
        connectionMode: 'demo-simulation',
        onGetConsoleLogs: (id, q) => client.getConsoleLogs(id, q),
        onGetNetworkLogs: (id, q) => client.getNetworkLogs(id, q),
        onCaptureScreenshot: (id, r) => client.captureScreenshot(id, r),
        onCapturePdf: (id, r) => client.capturePdf(id, r),
        initialOpen: false,
        initialConsoleEntries: SAMPLE_CONSOLE_ENTRIES,
      })
    );

    expect(html).toContain('DevTools &amp; Export');
    expect(html).toContain('aria-expanded="false"');
    expect(html).toContain('2 errs');
    expect(html).toContain('Screenshot PNG');
    expect(html).toContain('Export PDF');
    // Drawer body remains closed until toggled open
    expect(html).not.toContain('id="takeover-devtools-drawer"');
  });

  test('renders expanded Console tab with All/Errors/Warn filters, Refresh/Clear, and [LEVEL] text (url:line)', () => {
    const client = createDaemonClient();
    const html = renderToStaticMarkup(
      createElement(DevToolsInspectorPanel, {
        handId: 'h3',
        connectionMode: 'live-http',
        onGetConsoleLogs: (id, q) => client.getConsoleLogs(id, q),
        onGetNetworkLogs: (id, q) => client.getNetworkLogs(id, q),
        onCaptureScreenshot: (id, r) => client.captureScreenshot(id, r),
        onCapturePdf: (id, r) => client.capturePdf(id, r),
        initialOpen: true,
        initialTab: 'console',
        initialConsoleEntries: SAMPLE_CONSOLE_ENTRIES,
        initialNetworkEntries: SAMPLE_NETWORK_ENTRIES,
      })
    );

    expect(html).toContain('id="takeover-devtools-drawer"');
    expect(html).toContain('aria-expanded="true"');
    expect(html).toContain('All (5)');
    expect(html).toContain('Errors (2)');
    expect(html).toContain('Warn (2)');
    expect(html).toContain('Refresh');
    expect(html).toContain('Clear');
    expect(html).toContain('[ERROR]');
    expect(html).toContain('[WARN]');
    expect(html).toContain('Uncaught TypeError: missing token');
    expect(html).toContain('(https://shop.example.com/checkout.js:247)');
  });

  test('renders expanded Network tab with 4xx/5xx & Failed filter, URL search, and METHOD STATUS URL (duration_ms)', () => {
    const client = createDaemonClient();
    const html = renderToStaticMarkup(
      createElement(DevToolsInspectorPanel, {
        handId: 'h3',
        connectionMode: 'live-http',
        onGetConsoleLogs: (id, q) => client.getConsoleLogs(id, q),
        onGetNetworkLogs: (id, q) => client.getNetworkLogs(id, q),
        onCaptureScreenshot: (id, r) => client.captureScreenshot(id, r),
        onCapturePdf: (id, r) => client.capturePdf(id, r),
        initialOpen: true,
        initialTab: 'network',
        initialConsoleEntries: SAMPLE_CONSOLE_ENTRIES,
        initialNetworkEntries: SAMPLE_NETWORK_ENTRIES,
      })
    );

    expect(html).toContain('4xx/5xx &amp; Failed (3)');
    expect(html).toContain('Filter URL…');
    expect(html).toContain('POST');
    expect(html).toContain('503');
    expect(html).toContain('https://shop.example.com/api/verify');
    expect(html).toContain('(312ms)');
    expect(html).toContain('ERR');
    expect(html).toContain('net::ERR_CONNECTION_TIMED_OUT');
  });

  test('TakeoverModal renders cleanly without optional daemonClient or DevTools callback props', () => {
    const pausedHand = INITIAL_DEMO_HANDS[2]!;
    const html = renderToStaticMarkup(
      createElement(TakeoverModal, {
        hand: pausedHand,
        connectionMode: 'demo-simulation',
        onResume: () => {},
        onDismiss: () => {},
      })
    );

    expect(html).toContain('HUMAN TAKEOVER ACTIVE');
    expect(html).toContain('DevTools &amp; Export');
    expect(html).toContain('Screenshot PNG');
    expect(html).toContain('Export PDF');
    expect(html).not.toContain('id="takeover-devtools-drawer"');
  });
});
