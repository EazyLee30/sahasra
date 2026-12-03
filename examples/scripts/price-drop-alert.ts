#!/usr/bin/env bun
/**
 * Sahasra Zero-Browser Price-Drop Alert Script (Bun / TypeScript).
 *
 * Monitors a structured JSON price API directly over HTTP (0 Chromium RAM,
 * 0 DOM rendering) and emits a single structured JSON directive to stdout:
 *
 * - `{"action": "handoff_payment", "checkout_url": "...", "order_id": null, ...}`
 *   when the observed price drops at or below `target_price` and handoff is enabled.
 * - `{"action": "halt_verification", "reason": "...", "url": "..."}`
 *   immediately upon HTTP 403 or CAPTCHA / anti-bot challenge detection (fail-closed).
 * - `{"action": "done", "price_dropped": false | true, ...}`
 *   when exiting cleanly without spawning a browser.
 *
 * Environment variables injected by `sahasrad`:
 * - `SAHASRA_VARS_JSON`: JSON object containing:
 *   - `price_url` (required): structured JSON price endpoint.
 *   - `target_price` (required): numeric price threshold (in same unit as API `price` or `price_cents`).
 *   - `price_field` (optional, default `"price_cents"` or `"price"`).
 *   - `sku` (optional, default `"SAHASRA-ITEM-01"`).
 *   - `currency` (optional, default `"USD"`).
 *   - `checkout_url` (optional): checkout/product URL for `handoff_payment`.
 *   - `auto_handoff_payment` (optional, default `true`).
 *   - `poll_interval_ms` (optional, default `2000`, enforced floor `>= 500`).
 *   - `max_attempts` (optional, default `10`).
 * - `SAHASRA_SESSION_COOKIES_FILE`: optional Vault Cookie Bridge JSON file (never logged).
 */

import { existsSync, readFileSync } from 'node:fs';

interface SessionCookie {
  name?: string;
  value?: string;
  domain?: string;
  path?: string;
  secure?: boolean;
}

interface PriceAlertVars {
  price_url?: string;
  target_price?: number | string;
  price_field?: string;
  sku?: string;
  currency?: string;
  checkout_url?: string;
  auto_handoff_payment?: boolean;
  poll_interval_ms?: number;
  max_attempts?: number;
  timeout_ms?: number;
}

const MIN_POLL_INTERVAL_MS = 500;
const MAX_RETRY_AFTER_MS = 300_000;
const CAPTCHA_GUARD_KEYWORDS = [
  'captcha',
  'recaptcha',
  'hcaptcha',
  'turnstile',
  'verify you are human',
  'robot check',
  '验证码',
  '滑块',
  '人机验证',
  '安全验证',
] as const;

function emit(payload: Record<string, unknown>): void {
  process.stdout.write(`${JSON.stringify(payload)}\n`);
}

function loadVars(): PriceAlertVars {
  const raw = (process.env['SAHASRA_VARS_JSON'] ?? '{}').trim();
  if (!raw) {
    return {};
  }
  const parsed = JSON.parse(raw) as unknown;
  if (typeof parsed !== 'object' || parsed === null || Array.isArray(parsed)) {
    throw new Error('SAHASRA_VARS_JSON must be a JSON object');
  }
  return parsed as PriceAlertVars;
}

function loadCookies(): SessionCookie[] {
  const cookieFile = (process.env['SAHASRA_SESSION_COOKIES_FILE'] ?? '').trim();
  if (!cookieFile || !existsSync(cookieFile)) {
    return [];
  }
  const parsed = JSON.parse(readFileSync(cookieFile, 'utf8')) as unknown;
  if (Array.isArray(parsed)) {
    return parsed as SessionCookie[];
  }
  if (
    typeof parsed === 'object' &&
    parsed !== null &&
    Array.isArray((parsed as { cookies?: unknown }).cookies)
  ) {
    return (parsed as { cookies: SessionCookie[] }).cookies;
  }
  return [];
}

function buildCookieHeader(cookies: SessionCookie[], targetUrl: string): string | undefined {
  const url = new URL(targetUrl);
  const host = url.hostname.toLowerCase();
  const isHttps = url.protocol === 'https:';
  const pairs: string[] = [];

  for (const entry of cookies) {
    if (!entry.name || typeof entry.value !== 'string') {
      continue;
    }
    if (entry.secure && !isHttps) {
      continue;
    }
    const domain = (entry.domain ?? '').replace(/^\./, '').toLowerCase();
    if (domain && host !== domain && !host.endsWith(`.${domain}`)) {
      continue;
    }
    const cookiePath = entry.path ?? '/';
    if (!url.pathname.startsWith(cookiePath)) {
      continue;
    }
    pairs.push(`${entry.name}=${entry.value}`);
  }
  return pairs.length > 0 ? pairs.join('; ') : undefined;
}

function parseRetryAfterMs(headerValue: string | null, fallbackMs: number): number {
  if (!headerValue) {
    return fallbackMs;
  }
  const trimmed = headerValue.trim();
  const asSeconds = Number(trimmed);
  if (Number.isFinite(asSeconds) && asSeconds > 0) {
    return Math.min(Math.max(500, Math.round(asSeconds * 1000)), MAX_RETRY_AFTER_MS);
  }
  const dateMs = Date.parse(trimmed);
  if (Number.isFinite(dateMs)) {
    return Math.min(Math.max(500, dateMs - Date.now()), MAX_RETRY_AFTER_MS);
  }
  return fallbackMs;
}

function detectVerificationChallenge(
  status: number,
  headers: Headers,
  bodyText: string,
): string | null {
  if (status === 403) {
    return 'http_403_forbidden_or_anti_bot';
  }
  if ((headers.get('cf-mitigated') ?? '').toLowerCase() === 'challenge') {
    return 'cloudflare_challenge_header';
  }
  const captchaHdr = (headers.get('x-captcha-required') ?? '').toLowerCase();
  if (captchaHdr === '1' || captchaHdr === 'true' || captchaHdr === 'yes') {
    return 'captcha_required_header';
  }
  const lowered = bodyText.toLowerCase();
  for (const kw of CAPTCHA_GUARD_KEYWORDS) {
    if (lowered.includes(kw)) {
      return `captcha_guard_keyword:${kw}`;
    }
  }
  return null;
}

function extractNumericPrice(payload: unknown, preferredField?: string): number | null {
  if (typeof payload !== 'object' || payload === null || Array.isArray(payload)) {
    return null;
  }
  const root = payload as Record<string, unknown>;
  const source =
    typeof root['data'] === 'object' && root['data'] !== null && !Array.isArray(root['data'])
      ? (root['data'] as Record<string, unknown>)
      : root;

  const candidates = preferredField
    ? [preferredField, 'price_cents', 'price', 'sale_price', 'current_price']
    : ['price_cents', 'price', 'sale_price', 'current_price'];

  for (const key of candidates) {
    const raw = source[key];
    if (typeof raw === 'number' && Number.isFinite(raw)) {
      return raw;
    }
    if (typeof raw === 'string' && raw.trim().length > 0) {
      const parsed = Number(raw);
      if (Number.isFinite(parsed)) {
        return parsed;
      }
    }
  }
  return null;
}

function extractStringField(payload: unknown, key: string): string | null {
  if (typeof payload !== 'object' || payload === null || Array.isArray(payload)) {
    return null;
  }
  const root = payload as Record<string, unknown>;
  const direct = root[key];
  if (typeof direct === 'string' && direct.trim().length > 0) {
    return direct.trim();
  }
  const nested = root['data'];
  if (typeof nested === 'object' && nested !== null && !Array.isArray(nested)) {
    const val = (nested as Record<string, unknown>)[key];
    if (typeof val === 'string' && val.trim().length > 0) {
      return val.trim();
    }
  }
  return null;
}

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

async function main(): Promise<number> {
  let vars: PriceAlertVars;
  try {
    vars = loadVars();
  } catch (err) {
    emit({
      action: 'done',
      ok: false,
      error: `invalid SAHASRA_VARS_JSON: ${err instanceof Error ? err.message : String(err)}`,
    });
    return 1;
  }

  const priceUrl = (vars.price_url ?? '').trim();
  const targetPrice = Number(vars.target_price);
  if (!priceUrl || !Number.isFinite(targetPrice)) {
    emit({
      action: 'done',
      ok: false,
      error: 'missing required variables `price_url` and numeric `target_price`',
    });
    return 1;
  }

  const sku = (vars.sku ?? 'SAHASRA-ITEM-01').trim();
  const currency = (vars.currency ?? 'USD').trim();
  const autoHandoff = vars.auto_handoff_payment !== false;
  const pollIntervalMs = Math.max(
    MIN_POLL_INTERVAL_MS,
    Number.isFinite(Number(vars.poll_interval_ms)) ? Number(vars.poll_interval_ms) : 2000,
  );
  const maxAttempts = Math.max(
    1,
    Number.isFinite(Number(vars.max_attempts)) ? Math.floor(Number(vars.max_attempts)) : 10,
  );
  const timeoutMs = Math.max(
    1000,
    Number.isFinite(Number(vars.timeout_ms)) ? Number(vars.timeout_ms) : 10_000,
  );

  const cookies = loadCookies();
  let etag: string | null = null;
  let lastObservedPrice: number | null = null;

  for (let attempt = 1; attempt <= maxAttempts; attempt += 1) {
    const headers: Record<string, string> = {
      Accept: 'application/json',
      'User-Agent': 'SahasraPriceDropAlert/1.0',
    };
    const cookieHeader = buildCookieHeader(cookies, priceUrl);
    if (cookieHeader) {
      headers['Cookie'] = cookieHeader;
    }
    if (etag) {
      headers['If-None-Match'] = etag;
    }

    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), timeoutMs);
    let response: Response;
    try {
      response = await fetch(priceUrl, {
        method: 'GET',
        headers,
        signal: controller.signal,
      });
    } finally {
      clearTimeout(timer);
    }

    if (response.status === 304) {
      if (attempt < maxAttempts) {
        await sleep(pollIntervalMs);
      }
      continue;
    }

    const bodyText = await response.text();
    const challenge = detectVerificationChallenge(response.status, response.headers, bodyText);
    if (challenge !== null) {
      emit({
        action: 'halt_verification',
        reason: challenge,
        url: priceUrl,
        attempts: attempt,
      });
      return 0;
    }

    if (response.status === 429 || response.status === 503) {
      const waitMs = parseRetryAfterMs(response.headers.get('retry-after'), pollIntervalMs);
      if (attempt < maxAttempts) {
        await sleep(waitMs);
      }
      continue;
    }

    const nextEtag = response.headers.get('etag');
    if (nextEtag) {
      etag = nextEtag;
    }

    if (response.ok) {
      let parsed: unknown = {};
      try {
        parsed = JSON.parse(bodyText);
      } catch {
        parsed = {};
      }
      const observedPrice = extractNumericPrice(parsed, vars.price_field);
      if (observedPrice !== null) {
        lastObservedPrice = observedPrice;
        if (observedPrice <= targetPrice) {
          const checkoutUrl =
            extractStringField(parsed, 'checkout_url') ??
            extractStringField(parsed, 'item_url') ??
            vars.checkout_url ??
            null;
          const orderId = extractStringField(parsed, 'order_id');

          if (autoHandoff && checkoutUrl) {
            emit({
              action: 'handoff_payment',
              checkout_url: checkoutUrl,
              order_id: orderId,
              sku,
              currency,
              current_price: observedPrice,
              target_price: targetPrice,
              attempts: attempt,
            });
          } else {
            emit({
              action: 'done',
              ok: true,
              price_dropped: true,
              sku,
              currency,
              current_price: observedPrice,
              target_price: targetPrice,
              checkout_url: checkoutUrl,
              attempts: attempt,
            });
          }
          return 0;
        }
      }
    }

    if (attempt < maxAttempts) {
      await sleep(pollIntervalMs);
    }
  }

  emit({
    action: 'done',
    ok: true,
    price_dropped: false,
    sku,
    currency,
    current_price: lastObservedPrice,
    target_price: targetPrice,
    attempts: maxAttempts,
  });
  return 0;
}

const exitCode = await main();
process.exit(exitCode);
