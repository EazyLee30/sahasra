/**
 * Deterministic local offline HTTP fixture server for Sahasra benchmarks.
 *
 * Uses `Bun.serve` bound to `127.0.0.1` with zero external runtime dependencies
 * or outbound network requests.
 */

import {
  B5_STATIC_FILTERED_SPA_PATH,
  B5_STATIC_FILTERED_SPA_TITLE,
  FIXTURE_PAGES,
  getFixturePage,
  renderCheckoutStepHtml,
  renderSpaStateHtml,
} from './pages.ts';

export interface FixtureServerOptions {
  enableB5StorageProbe?: boolean;
  port?: number;
  hostname?: string;
}

export interface FixtureServerHandle {
  readonly url: string;
  readonly port: number;
  readonly hostname: string;
  readonly routes: readonly string[];
  stop(): void;
}

const FIXTURE_ROUTES: readonly string[] = [
  '/',
  '/health',
  '/docs',
  '/spa',
  '/checkout',
  '/stress',
  '/api/session',
  '/api/echo',
] as const;

const SESSION_COOKIE_NAME = 'sahasra_bench_session';

/** Instrument only B5 pages in the benchmark's temporary browser profiles.
 * The marker key is unique to this server. Never put stored values in the DOM.
 */
function probeStorage(html: string, url: URL): string {
  const slot = url.searchParams.get('b5probe');
  if (!slot || !/^[1-5]$/.test(slot)) return html;
  return html.replace('</body>', `<script>
    (() => {
      const key = 'sahasra_b5_' + location.port;
      const slot = '${slot}';
      function check(read, write) {
        try {
          const previous = read();
          write(slot);
          if (read() !== slot) return 'unavailable';
          if (previous == null) return 'fresh';
          return previous === slot ? 'repeated' : 'shared';
        } catch { return 'unavailable'; }
      }
      const cookie = check(
        () => document.cookie.split('; ').find(item => item.startsWith(key + '='))?.slice(key.length + 1),
        value => { document.cookie = key + '=' + value + '; Path=/; SameSite=Strict'; }
      );
      const storage = check(() => localStorage.getItem(key), value => localStorage.setItem(key, value));
      const marker = document.createElement('h2');
      marker.textContent = 'B5 page ' + slot + ' cookie ' + cookie + ' storage ' + storage;
      document.body.prepend(marker);
    })();
  </script></body>`);
}

function htmlResponse(html: string, status = 200): Response {
  return new Response(html, {
    status,
    headers: {
      'content-type': 'text/html; charset=utf-8',
      'cache-control': 'no-store',
    },
  });
}

function jsonResponse(
  body: unknown,
  status = 200,
  extraHeaders?: Record<string, string>,
): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: {
      'content-type': 'application/json; charset=utf-8',
      'cache-control': 'no-store',
      ...extraHeaders,
    },
  });
}

function parseCookieHeader(header: string | null): Record<string, string> {
  const cookies: Record<string, string> = {};
  if (!header) {
    return cookies;
  }
  const pairs = header.split(';');
  for (const rawPair of pairs) {
    const trimmed = rawPair.trim();
    if (!trimmed) {
      continue;
    }
    const eqIdx = trimmed.indexOf('=');
    if (eqIdx <= 0) {
      continue;
    }
    const key = trimmed.slice(0, eqIdx).trim();
    const value = trimmed.slice(eqIdx + 1).trim();
    if (key.length > 0) {
      cookies[key] = value;
    }
  }
  return cookies;
}

function renderIndexHtml(): string {
  const items = FIXTURE_PAGES.map(
    (page) => `      <li class="card">
        <div class="card-head">
          <a href="${page.path}">${page.title}</a>
          <code>${page.path}</code>
        </div>
        <div class="meta">${page.category} &middot; ${page.interactiveNodes.length} interactive controls</div>
        <p>${page.description}</p>
      </li>`,
  ).join('\n');

  return `<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <title>Sahasra Benchmark Fixture Server</title>
  <style>
    :root { --bg: #0b1120; --panel: #111827; --border: #334155; --text: #f8fafc; --muted: #94a3b8; --accent: #38bdf8; }
    * { box-sizing: border-box; }
    body { margin: 0; font-family: ui-sans-serif, system-ui, -apple-system, sans-serif; background: var(--bg); color: var(--text); line-height: 1.55; }
    main { max-width: 960px; margin: 0 auto; padding: 2rem 1.5rem 3rem; }
    h1 { margin: 0 0 0.4rem; font-size: 1.7rem; }
    .lead { margin: 0 0 1.5rem; color: var(--muted); }
    ul.cards { list-style: none; margin: 0; padding: 0; display: grid; gap: 0.9rem; }
    li.card { padding: 1.1rem 1.25rem; border-radius: 0.7rem; background: var(--panel); border: 1px solid var(--border); }
    .card-head { display: flex; justify-content: space-between; align-items: baseline; gap: 1rem; }
    .card-head a { color: var(--accent); text-decoration: none; font-weight: 700; font-size: 1.05rem; }
    .meta { margin-top: 0.25rem; font-size: 0.82rem; color: var(--muted); }
    li.card p { margin: 0.5rem 0 0; color: #cbd5e1; font-size: 0.9rem; }
    .variants { margin-top: 1.5rem; padding: 1rem 1.25rem; border-radius: 0.7rem; background: var(--panel); border: 1px solid var(--border); }
    .variants a { color: var(--accent); margin-right: 1rem; text-decoration: none; }
  </style>
</head>
<body>
  <main>
    <h1>Sahasra Local Benchmark Fixtures</h1>
    <p class="lead">Deterministic, zero-external-network pages and protocol endpoints for BG-01 through BG-07.</p>
    <ul class="cards">
${items}
    </ul>
    <section class="variants" aria-label="Fixture state variants and API endpoints">
      <strong>State Variants &amp; API Endpoints:</strong>
      <div style="margin-top: 0.5rem;">
        <a href="/spa?state=filtered">/spa?state=filtered</a>
        <a href="/checkout?step=auth">/checkout?step=auth</a>
        <a href="/checkout?step=mfa">/checkout?step=mfa</a>
        <a href="/checkout?step=confirm">/checkout?step=confirm</a>
        <a href="/health">/health</a>
        <a href="/api/session">/api/session</a>
        <a href="/api/echo">/api/echo</a>
      </div>
    </section>
  </main>
</body>
</html>`;
}

const INDEX_HTML = renderIndexHtml();

function sanitizeSessionToken(raw: string): string {
  const cleaned = raw.replace(/[^a-zA-Z0-9._-]/g, '');
  return cleaned.length > 0 ? cleaned.slice(0, 64) : 'bench_session_default';
}

export function startFixtureServer(
  options?: FixtureServerOptions,
): FixtureServerHandle {
  const requestedHostname = options?.hostname ?? '127.0.0.1';
  const requestedPort = options?.port ?? 0;
  let sessionSequence = 0;

  const server = Bun.serve({
    hostname: requestedHostname,
    port: requestedPort,
    async fetch(request: Request): Promise<Response> {
      const url = new URL(request.url);
      const pathname =
        url.pathname.length > 1
          ? url.pathname.replace(/\/+$/, '')
          : url.pathname;
      const method = request.method.toUpperCase();
      const page = (html: string) => htmlResponse(options?.enableB5StorageProbe ? probeStorage(html, url) : html);

      if (pathname === '/' && (method === 'GET' || method === 'HEAD')) {
        return htmlResponse(INDEX_HTML);
      }

      if (pathname === '/health' && (method === 'GET' || method === 'HEAD')) {
        return jsonResponse({
          ok: true,
          fixtures: FIXTURE_PAGES.map((page) => page.id),
          routes: [...FIXTURE_ROUTES],
        });
      }

      if (pathname === '/viewport') {
        // The headless browser's outer window size is not necessarily its CSS viewport.
        return htmlResponse(
          '<!doctype html><title>Probe</title><h1></h1><script>' +
          'document.querySelector("h1").textContent = "Viewport " + innerWidth + "x" + innerHeight' +
          '</script>',
        );
      }

      if (pathname === '/docs' && (method === 'GET' || method === 'HEAD')) {
        return page(getFixturePage('static-docs').html);
      }

      if (pathname === '/spa' && (method === 'GET' || method === 'HEAD')) {
        const state = url.searchParams.get('state');
        const html =
          state !== null && state.length > 0
            ? renderSpaStateHtml(state)
            : getFixturePage('interactive-spa').html;
        return page(html);
      }

      if (pathname === B5_STATIC_FILTERED_SPA_PATH && (method === 'GET' || method === 'HEAD')) {
        return htmlResponse(renderSpaStateHtml('filtered', B5_STATIC_FILTERED_SPA_TITLE));
      }

      if (pathname === '/checkout' && (method === 'GET' || method === 'HEAD')) {
        const step = url.searchParams.get('step');
        const html =
          step !== null && step.length > 0
            ? renderCheckoutStepHtml(step)
            : getFixturePage('auth-checkout').html;
        return page(html);
      }

      if (pathname === '/stress' && (method === 'GET' || method === 'HEAD')) {
        return page(getFixturePage('high-dom-stress').html);
      }

      if (pathname === '/api/session' && (method === 'GET' || method === 'POST')) {
        const rawCookieHeader = request.headers.get('cookie');
        const receivedCookies = parseCookieHeader(rawCookieHeader);

        let parsedBody: unknown = null;
        let requestedToken: string | undefined;
        if (method === 'POST') {
          const textBody = await request.text();
          if (textBody.trim().length > 0) {
            try {
              parsedBody = JSON.parse(textBody) as unknown;
              if (
                parsedBody !== null &&
                typeof parsedBody === 'object' &&
                !Array.isArray(parsedBody)
              ) {
                const record = parsedBody as Record<string, unknown>;
                if (typeof record.sessionId === 'string') {
                  requestedToken = record.sessionId;
                } else if (typeof record.token === 'string') {
                  requestedToken = record.token;
                }
              }
            } catch {
              parsedBody = textBody;
            }
          }
        }

        const queryToken = url.searchParams.get('id') ?? undefined;
        const existingToken = receivedCookies[SESSION_COOKIE_NAME];
        let sessionValue: string;
        if (requestedToken) {
          sessionValue = sanitizeSessionToken(requestedToken);
        } else if (queryToken) {
          sessionValue = sanitizeSessionToken(queryToken);
        } else if (existingToken) {
          sessionValue = sanitizeSessionToken(existingToken);
        } else {
          sessionSequence += 1;
          sessionValue = `sahasra_sess_${String(sessionSequence).padStart(4, '0')}`;
        }

        const setCookieHeader = `${SESSION_COOKIE_NAME}=${sessionValue}; HttpOnly; Path=/`;

        return jsonResponse(
          {
            ok: true,
            method,
            sessionId: sessionValue,
            cookieName: SESSION_COOKIE_NAME,
            hasSessionCookie: existingToken !== undefined,
            receivedCookieHeader: rawCookieHeader ?? '',
            cookies: receivedCookies,
            body: parsedBody,
            timestamp: new Date().toISOString(),
          },
          200,
          { 'set-cookie': setCookieHeader },
        );
      }

      if (pathname === '/api/echo' && (method === 'GET' || method === 'POST' || method === 'HEAD')) {
        const headers: Record<string, string> = {};
        request.headers.forEach((value, key) => {
          headers[key] = value;
        });
        return jsonResponse({
          ok: true,
          method,
          path: url.pathname,
          query: Object.fromEntries(url.searchParams.entries()),
          headers,
          timestamp: new Date().toISOString(),
        });
      }

      return jsonResponse({ ok: false, error: 'not_found' }, 404);
    },
  });

  const boundPort = server.port;
  const boundHostname = server.hostname || requestedHostname;
  const url = `http://${boundHostname}:${boundPort}`;
  let stopped = false;

  return {
    url,
    port: boundPort,
    hostname: boundHostname,
    routes: FIXTURE_ROUTES,
    stop(): void {
      if (!stopped) {
        stopped = true;
        server.stop(true);
      }
    },
  };
}
