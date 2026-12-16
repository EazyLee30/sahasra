// Run against an isolated daemon and a local Desk production build.
// Requires Node 22+, Playwright, SAHASRAD_BIN and SAHASRA_CHROMIUM_BIN.
const assert = require('node:assert/strict');
const { spawn } = require('node:child_process');
const { once } = require('node:events');
const { mkdtempSync, rmSync } = require('node:fs');
const http = require('node:http');
const path = require('node:path');
const { setTimeout: delay } = require('node:timers/promises');
const { chromium } = require('playwright');

const desk = path.resolve(__dirname, '../../apps/sahasra-desk');
const daemon = process.env.SAHASRAD_BIN;
const chrome = process.env.SAHASRA_CHROMIUM_BIN;
assert(daemon && chrome, 'Set SAHASRAD_BIN and SAHASRA_CHROMIUM_BIN');
const colors = [[197, 42, 46], [25, 167, 81], [65, 92, 199], [217, 165, 29],
  [149, 56, 187], [30, 177, 180], [229, 102, 55]];
const loopback = '127.0.0.1';

async function start(server) {
  server.listen(0, loopback);
  await once(server, 'listening');
  return server.address().port;
}

async function freePort() {
  const server = http.createServer();
  const port = await start(server);
  await new Promise(resolve => server.close(resolve));
  return port;
}

async function waitFor(check, message) {
  const deadline = Date.now() + 30000;
  do {
    if (await check()) return;
    await delay(150);
  } while (Date.now() < deadline);
  throw Error(message);
}

async function stop(child) {
  if (!child?.pid || child.exitCode != null || child.signalCode) return;
  const done = once(child, 'exit');
  const timeout = setTimeout(() => child.kill('SIGKILL'), 10000);
  try { child.kill('SIGTERM'); await done; } finally { clearTimeout(timeout); }
}

async function run() {
  const home = mkdtempSync('/tmp/desk-grid-');
  const server = http.createServer((req, res) => {
    const index = Number(req.url.slice(1));
    if (!colors[index]) { res.writeHead(404).end(); return; }
    res.writeHead(200, { 'Content-Type': 'text/html', 'Cache-Control': 'no-store' });
    res.end(`<!doctype html><title>Tile ${index}</title>
      <style>body { background:rgb(${colors[index].join(',')}); color:white; font: bold 70px sans-serif }</style>
      Tile ${index} <output id="counter">0</output>
      <script>setInterval(() => { counter.textContent = Number(counter.textContent) + 1 }, 250)</script>`);
  });
  const env = Object.fromEntries(Object.entries(process.env).filter(
    ([key]) => !/^(SAHASRA_|VITE_|TAURI_)/.test(key)));
  const active = new Set();
  let backend, vite, browser, page;
  const events = [];
  const observe = value => {
    events.push([Date.now(), value]);
    if (events.length > 20) events.shift();
  };
  let base;
  async function api(endpoint, method = 'GET', body) {
    const response = await fetch(base + '/v1/' + endpoint, {
      method, signal: AbortSignal.timeout(35000),
      headers: { 'Content-Type': 'application/json' },
      body: body ? JSON.stringify(body) : undefined,
    });
    const reply = await response.json();
    if (!response.ok || !reply.ok) throw Error(endpoint + ' ' + JSON.stringify(reply.error));
    return reply.data;
  }

  try {
    const fixture = 'http://' + loopback + ':' + await start(server);
    const addr = loopback + ':' + await freePort();
    base = 'http://' + addr;
    backend = spawn(daemon, ['--driver', 'chromium', '--listen-tcp', addr,
      '--ram-budget', '4096', '--max-hands', '12'], {
      env: { ...env, SAHASRA_HOME: home, SAHASRA_SOCKET: path.join(home, 'd.sock'),
        SAHASRA_CHROMIUM_BIN: chrome },
      stdio: ['ignore', 'ignore', 'inherit'],
    });
    await once(backend, 'spawn');
    await waitFor(async () => {
      const status = await api('health').catch(() => null);
      return status && status.pid === backend.pid && status.driver === 'chromium';
    }, 'Isolated daemon was not ready');
    for (let i = 0; i < colors.length; i++) {
      const h = await api('hands', 'POST', { name: 'tile-' + i, url: fixture + '/' + i,
        engine_mode: 'full', interaction_mode: 'headless', enclave: 'default' });
      active.add(h.hand_id);
    }
    assert.equal(active.size, 7);
    const port = await freePort();
    const web = 'http://' + loopback + ':' + port;
    vite = spawn(process.execPath, ['node_modules/vite/bin/vite.js', 'preview', '--host',
      loopback, '--strictPort', '--port', String(port)], {
      cwd: desk, env: { ...env, VITE_SAHASRA_DAEMON_URL: base },
      stdio: ['ignore', 'ignore', 'inherit'],
    });
    await once(vite, 'spawn');
    await waitFor(async () => (await fetch(web + '/v1/health').then(r => r.json())
      .catch(() => null))?.data?.pid === backend.pid, 'Vite preview did not connect to the test daemon');
    browser = await chromium.launch({ executablePath: chrome, headless: true, timeout: 45000 });
    page = await browser.newPage({ viewport: { width: 1440, height: 1050 } });
    const errors = [], sockets = new Set();
    page.on('pageerror', error => { errors.push(error.message); observe(error.message); });
    page.on('requestfailed', req => {
      const { pathname } = new URL(req.url());
      if (pathname.startsWith('/v1/')) observe([pathname, req.failure()?.errorText]);
    });
    page.on('response', res => {
      const { pathname } = new URL(res.url());
      if (pathname.startsWith('/v1/') && (!res.ok() || pathname === '/v1/health')) {
        observe([pathname, res.status()]);
      }
    });
    page.on('websocket', socket => {
      if (!new URL(socket.url()).pathname.endsWith('/stream')) return;
      sockets.add(socket);
      observe(['open', sockets.size]);
      socket.on('close', () => { sockets.delete(socket); observe(['close', sockets.size]); });
    });
    await page.goto(web);
    const button = name => page.getByRole('button', { name, exact: typeof name === 'string' });
    await button('Live').click();
    const toggle = button(/^Live previews/);
    const images = page.locator('.hand-preview img');
    await toggle.waitFor();
    assert.equal(await toggle.getAttribute('aria-pressed'), 'false');
    assert.equal(await images.count(), 0);
    assert.equal(sockets.size, 0);

    async function verify(count) {
      await page.waitForFunction(n => {
        const imgs = [...document.querySelectorAll('.hand-preview img')];
        return imgs.length === n && imgs.every(img => img.complete && img.naturalWidth > 0);
      }, count);
      const samples = await images.evaluateAll(async imgs => {
        await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
        return imgs.map(img => {
          const c = document.createElement('canvas');
          c.width = c.height = 1;
          const ctx = c.getContext('2d');
          ctx.drawImage(img, img.naturalWidth / 2, img.naturalHeight / 2, 1, 1, 0, 0, 1, 1);
          return { text: img.closest('article').querySelector('.hand-name').textContent,
            rgb: [...ctx.getImageData(0, 0, 1, 1).data].slice(0, 3) };
        });
      });
      const seen = new Set();
      for (const sample of samples) {
        const id = Number(/tile-(\d+)/.exec(sample.text)?.[1]);
        assert(colors[id] && sample.rgb.every((v, i) => Math.abs(v - colors[id][i]) <= 15),
          'Wrong preview on ' + JSON.stringify(sample));
        seen.add(id);
      }
      assert.equal(seen.size, count);
      return seen;
    }

    await toggle.click();
    assert.equal(await toggle.getAttribute('aria-pressed'), 'true');
    const first = await verify(6);
    const refreshed = await images.evaluateAll(imgs => Promise.all(imgs.map(img => new Promise(resolve => {
      const tile = img.closest('.hand-preview');
      const firstURL = img.currentSrc;
      const finish = result => {
        clearTimeout(deadline);
        img.removeEventListener('load', check);
        resolve(result);
      };
      const deadline = setTimeout(() => finish(null), 20000);
      function check() {
        if (!img.naturalWidth || img.currentSrc === firstURL) return;
        requestAnimationFrame(() => requestAnimationFrame(() => {
          if (img.isConnected) finish(tile.dataset.handId);
        }));
      }
      img.addEventListener('load', check);
    }))));
    assert.equal(refreshed.length, 6);
    assert.equal(new Set(refreshed).size, 6);
    assert(refreshed.every(id => active.has(id)), 'A preview did not update ' + JSON.stringify(refreshed));
    assert.equal(sockets.size, 6);
    if (process.env.GRID_SCREENSHOT) await page.screenshot({ path: process.env.GRID_SCREENSHOT });
    console.log('PASS six matching previews each decoded a different second frame, active sockets', sockets.size);

    // Trigger the visibility listener independently of headless window occlusion behavior.
    await page.evaluate(() => {
      Object.defineProperty(document, 'hidden', { configurable: true, value: true });
      document.dispatchEvent(new Event('visibilitychange'));
    });
    await waitFor(async () => sockets.size === 0 && await images.count() === 0, 'Hidden page retained streams');
    await page.evaluate(() => {
      delete document.hidden;
      document.dispatchEvent(new Event('visibilitychange'));
    });
    assert.deepEqual(await verify(6), first);
    console.log('PASS visibility pause and resubscription');
    // Leave the next upgrade open without a frame. Only that Hand should
    // fall back to screenshot polling, with its transport clearly labelled.
    let silent = 0;
    const remaining = [...active].filter(id => !refreshed.includes(id));
    assert.equal(remaining.length, 1);
    await page.routeWebSocket(url => url.pathname === '/v1/hands/' + remaining[0] + '/stream',
      () => { silent++; });
    await button('Next').click();
    const last = await verify(1);
    assert.equal(new Set([...first, ...last]).size, 7);
    assert.equal(silent, 1);
    assert.equal(await page.locator('.hand-preview').getAttribute('data-source'), 'screenshot');
    assert.equal(await page.locator('.hand-preview span').textContent(), 'Screenshot');
    await waitFor(() => sockets.size === 0, 'Previous page subscriptions were retained');
    console.log('PASS silent socket falls back to the correct screenshot');
    await toggle.click();
    await waitFor(async () => sockets.size === 0 && await images.count() === 0, 'Previews did not stop');
    await toggle.click();
    await verify(1);
    await button('Demo').click();
    await waitFor(async () => sockets.size === 0 && await images.count() === 0, 'Demo retained live previews');
    await button('Live').click();
    await toggle.waitFor();
    assert.equal(await toggle.getAttribute('aria-pressed'), 'false');
    console.log('PASS pagination, subscription teardown, Demo and reconnect');

    // Interrupt a required inventory request. Clear old pictures and wait for
    // a deliberate second opt-in even when the same daemon returns.
    await toggle.click();
    await verify(6);
    const inventory = web + '/v1/hands';
    await page.route(inventory, route => route.abort('connectionfailed'));
    await page.getByRole('heading', { name: 'Daemon connection unavailable' }).waitFor();
    await waitFor(async () => sockets.size === 0 && await images.count() === 0, 'Live data survived disconnect');
    await page.unroute(inventory);
    await toggle.waitFor();
    assert.equal(await toggle.getAttribute('aria-pressed'), 'false');
    assert.equal(await images.count(), 0);
    assert.equal(sockets.size, 0);
    assert.deepEqual(errors, []);
    console.log('PASS interrupted inventory clears previews and reconnect requires explicit opt-in');
  } catch (error) {
    console.error('Recent grid events', JSON.stringify(events));
    if (page && process.env.GRID_SCREENSHOT) {
      await page.screenshot({ path: process.env.GRID_SCREENSHOT }).catch(() => {});
    }
    throw error;
  } finally {
    await browser?.close();
    await stop(vite);
    for (const id of active) await api('hands/' + encodeURIComponent(id), 'DELETE').catch(() => {});
    await stop(backend);
    server.close();
    rmSync(home, { recursive: true, force: true });
  }
}

run().catch(error => { console.error(error); process.exitCode = 1; });
