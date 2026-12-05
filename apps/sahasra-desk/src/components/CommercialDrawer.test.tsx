// @ts-expect-error -- `bun:test` is a built-in Bun runtime module without @types/bun in package.json
import { afterEach, describe, expect, test } from 'bun:test';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { buildLicenseStatus, EDITION_CATALOG } from '../data/demo-fixtures';
import { createDaemonClient } from '../lib/daemon-client';
import type { LicenseVerifyResponseDto } from '../types/control-plane';
import {
  CommercialDrawer,
  runCommercialLicenseActivate,
  runCommercialLicenseVerify,
} from './CommercialDrawer';

const originalFetch = globalThis.fetch;

function makeJsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'Content-Type': 'application/json' },
  });
}

async function connectLiveHttpClient(
  licenseHandler: (
    url: string,
    method: string,
    body: Record<string, unknown> | null
  ) => Response | Promise<Response>
) {
  const requests: { url: string; method: string; body: Record<string, unknown> | null }[] = [];

  globalThis.fetch = (async (input: string | URL | Request, init?: RequestInit) => {
    const url =
      typeof input === 'string' ? input : input instanceof URL ? input.toString() : input.url;
    const method = (init?.method ?? 'GET').toUpperCase();
    let parsedBody: Record<string, unknown> | null = null;
    if (typeof init?.body === 'string' && init.body.trim().length > 0) {
      parsedBody = JSON.parse(init.body) as Record<string, unknown>;
    }
    requests.push({ url, method, body: parsedBody });

    if (url.endsWith('/v1/health')) {
      return makeJsonResponse({
        ok: true,
        data: {
          status: 'ok',
          version: '0.4.0-http',
          pid: 4100,
          uptime_secs: 45,
          total_rss_mb: 256,
          max_ram_mb: 2048,
          active_hands: 1,
          max_hands: 12,
          edition: 'community',
        },
        error: null,
      });
    }
    if (url.endsWith('/v1/hands') && method === 'GET') {
      return makeJsonResponse({ ok: true, data: { hands: [] }, error: null });
    }
    if (url.endsWith('/v1/license') && method === 'GET') {
      return makeJsonResponse({ ok: true, data: { edition: 'community' }, error: null });
    }
    if (url.includes('/v1/audit')) {
      return makeJsonResponse({ ok: true, data: { records: [] }, error: null });
    }

    return licenseHandler(url, method, parsedBody);
  }) as unknown as typeof fetch;

  const client = createDaemonClient({ baseUrl: 'http://127.0.0.1:47821', bearerToken: '' });
  const snap = await client.fetchSnapshot(true);
  expect(snap.mode).toBe('live-http');
  return { client, requests };
}

afterEach(() => {
  globalThis.fetch = originalFetch;
});

describe('CommercialDrawer — live vs demo rendering', () => {
  test('renders empty markup when closed', () => {
    const client = createDaemonClient();
    const html = renderToStaticMarkup(
      createElement(CommercialDrawer, {
        open: false,
        connectionMode: 'live-http',
        daemonClient: client,
        licenseStatus: buildLicenseStatus('community'),
        onClose: () => {},
        onPreviewEdition: () => {},
        onLicenseActivated: () => {},
      })
    );

    expect(html).toBe('');
  });

  test('live-http renders real Ed25519 Verify & Activate controls without demo preview spoofing', () => {
    const client = createDaemonClient();
    const html = renderToStaticMarkup(
      createElement(CommercialDrawer, {
        open: true,
        connectionMode: 'live-http',
        daemonClient: client,
        licenseStatus: buildLicenseStatus('community'),
        onClose: () => {},
        onPreviewEdition: () => {},
        onLicenseActivated: () => {},
      })
    );

    expect(html).toContain('Ed25519 Offline License Verify &amp; Activate');
    expect(html).toContain('Verify Key');
    expect(html).toContain('Activate License');
    expect(html).toContain('SAHASRA-LIC-V1');
    expect(html).toContain('REQUIRES LICENSE');
    expect(html).toContain('Live daemon (HTTP)');

    expect(html).not.toContain('Preview Pro');
    expect(html).not.toContain('Preview Team');
    expect(html).not.toContain('Reset to Community');
    expect(html).not.toContain('Quick test keys');
    expect(html).not.toContain('Pro Sample');
  });

  test('live-tauri renders Tauri UDS verification controls without demo preview controls', () => {
    const client = createDaemonClient();
    const html = renderToStaticMarkup(
      createElement(CommercialDrawer, {
        open: true,
        connectionMode: 'live-tauri',
        daemonClient: client,
        licenseStatus: buildLicenseStatus('pro'),
        onClose: () => {},
        onPreviewEdition: () => {},
        onLicenseActivated: () => {},
      })
    );

    expect(html).toContain('Live daemon Ed25519 verification (Tauri UDS)');
    expect(html).toContain('Live daemon (Tauri UDS)');
    expect(html).toContain('Verify Key');
    expect(html).toContain('Activate License');
    expect(html).not.toContain('Preview Team');
    expect(html).not.toContain('Reset to Community');
  });

  test('demo-simulation retains preview switcher, quick test keys, and reset controls', () => {
    const client = createDaemonClient();
    const html = renderToStaticMarkup(
      createElement(CommercialDrawer, {
        open: true,
        connectionMode: 'demo-simulation',
        daemonClient: client,
        licenseStatus: buildLicenseStatus('community'),
        onClose: () => {},
        onPreviewEdition: () => {},
        onLicenseActivated: () => {},
      })
    );

    expect(html).toContain('Preview Pro');
    expect(html).toContain('Preview Team');
    expect(html).toContain('Preview Cloud Hybrid');
    expect(html).toContain('Reset to Community');
    expect(html).toContain('Quick test keys');
    expect(html).toContain('Verify Offline Key');
    expect(html).toContain('Pro Sample');
    expect(html).not.toContain('Activate License');
  });
});

describe('CommercialDrawer — live license verify & activate actions', () => {
  const sampleProKey = EDITION_CATALOG.find((t) => t.id === 'pro')?.sample_key!;

  test('rejects empty input immediately without hitting the daemon', async () => {
    const { client, requests } = await connectLiveHttpClient(() => {
      throw new Error('Daemon should not be called for blank key');
    });

    const verifyOutcome = await runCommercialLicenseVerify(client, '   ');
    expect(verifyOutcome.ok).toBe(false);
    expect(verifyOutcome.result).toBeNull();
    expect(verifyOutcome.activated).toBe(false);
    expect(verifyOutcome.message).toContain('SAHASRA-LIC-V1');

    let activatedCalls = 0;
    const activateOutcome = await runCommercialLicenseActivate(client, '\n\t', () => {
      activatedCalls += 1;
    });
    expect(activateOutcome.ok).toBe(false);
    expect(activateOutcome.result).toBeNull();
    expect(activateOutcome.activated).toBe(false);
    expect(activatedCalls).toBe(0);

    expect(
      requests.filter(
        (r) => r.url.endsWith('/v1/license/verify') || r.url.endsWith('/v1/license/activate')
      )
    ).toHaveLength(0);
  });

  test('verify calls POST /v1/license/verify, surfaces verified metadata and daemon rejections', async () => {
    const { client, requests } = await connectLiveHttpClient((url, method, body) => {
      if (url.endsWith('/v1/license/verify') && method === 'POST') {
        const key = String(body?.license_key ?? '');
        if (key === 'SAHASRA-LIC-V1.k1.payload.valid') {
          return makeJsonResponse({
            ok: true,
            data: {
              valid: true,
              edition: 'team',
              license_id: 'LIC-TEAM-99',
              holder: 'Acme Ops',
              seats: 12,
              expires_at: '2028-06-01T00:00:00Z',
              enabled_features: ['rbac_isolation', 'team_governance'],
              error: null,
            },
            error: null,
          });
        }
        return makeJsonResponse(
          {
            ok: false,
            data: null,
            error: {
              code: 'INVALID_LICENSE',
              message: 'Untrusted signing key_id k_unknown',
              retryable: false,
            },
          },
          401
        );
      }
      return makeJsonResponse({ ok: false, data: null, error: { message: 'Not found' } }, 404);
    });

    const okOutcome = await runCommercialLicenseVerify(client, '  SAHASRA-LIC-V1.k1.payload.valid  ');
    expect(okOutcome.ok).toBe(true);
    expect(okOutcome.activated).toBe(false);
    expect(okOutcome.result?.edition).toBe('team');
    expect(okOutcome.result?.holder).toBe('Acme Ops');
    expect(okOutcome.result?.license_id).toBe('LIC-TEAM-99');
    expect(okOutcome.result?.seats).toBe(12);
    expect(okOutcome.result?.expires_at).toBe('2028-06-01T00:00:00Z');
    expect(okOutcome.result?.enabled_features).toEqual(['rbac_isolation', 'team_governance']);

    const errOutcome = await runCommercialLicenseVerify(client, 'SAHASRA-LIC-V1.k_unknown.bad.sig');
    expect(errOutcome.ok).toBe(false);
    expect(errOutcome.activated).toBe(false);
    expect(errOutcome.result?.valid).toBe(false);
    expect(errOutcome.message).toBe('Untrusted signing key_id k_unknown');

    const verifyReqs = requests.filter((r) => r.url.endsWith('/v1/license/verify'));
    expect(verifyReqs).toHaveLength(2);
    expect(verifyReqs[0]?.body).toEqual({ license_key: 'SAHASRA-LIC-V1.k1.payload.valid' });
  });

  test('activate invokes onLicenseActivated once on success and suppresses callback on HTTP 401 rejection', async () => {
    let rejectActivate = false;
    const { client, requests } = await connectLiveHttpClient((url, method) => {
      if (url.endsWith('/v1/license/activate') && method === 'POST') {
        if (rejectActivate) {
          return makeJsonResponse(
            {
              ok: false,
              data: null,
              error: {
                code: 'INVALID_LICENSE',
                message: 'Signature mismatch (real daemon rejection)',
                retryable: false,
              },
            },
            401
          );
        }
        return makeJsonResponse({
          ok: true,
          data: {
            valid: true,
            edition: 'cloud_hybrid',
            license_id: 'LIC-CLOUD-77',
            holder: 'Cloud Corp',
            seats: 25,
            expires_at: '2029-03-15T00:00:00Z',
            license_path: '/Users/test/.sahasra/license.key',
            enabled_features: ['cloud_hand_pool_overflow', 'rbac_isolation'],
          },
          error: null,
        });
      }
      return makeJsonResponse({ ok: false, data: null, error: { message: 'Not found' } }, 404);
    });

    const activatedPayloads: LicenseVerifyResponseDto[] = [];
    const okOutcome = await runCommercialLicenseActivate(
      client,
      'SAHASRA-LIC-V1.k1.cloud.sig',
      (res) => activatedPayloads.push(res)
    );
    expect(okOutcome.ok).toBe(true);
    expect(okOutcome.activated).toBe(true);
    expect(okOutcome.result?.edition).toBe('cloud_hybrid');
    expect(okOutcome.result?.license_path).toBe('/Users/test/.sahasra/license.key');
    expect(activatedPayloads).toHaveLength(1);
    expect(activatedPayloads[0]?.license_id).toBe('LIC-CLOUD-77');

    // Even with a demo-valid SHSR key, HTTP 401 rejection must surface real error & skip callback
    rejectActivate = true;
    const rejectedOutcome = await runCommercialLicenseActivate(client, sampleProKey, (res) =>
      activatedPayloads.push(res)
    );
    expect(rejectedOutcome.ok).toBe(false);
    expect(rejectedOutcome.activated).toBe(false);
    expect(rejectedOutcome.result?.valid).toBe(false);
    expect(rejectedOutcome.message).toBe('Signature mismatch (real daemon rejection)');
    expect(activatedPayloads).toHaveLength(1);

    const activateReqs = requests.filter((r) => r.url.endsWith('/v1/license/activate'));
    expect(activateReqs).toHaveLength(2);
  });
});
