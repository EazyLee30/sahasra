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

async function verifyPointerBounds(page, clicks, drags) {
  const sent = [];
  page.on('request', request => {
    if (request.method() === 'POST' && new URL(request.url()).pathname.endsWith('/input')) {
      sent.push(request.postDataJSON());
    }
  });
  await page.locator('article').filter({ hasText: 'tile-0' })
    .getByRole('button', { name: 'Takeover', exact: true }).click();
  // Force horizontal blank bars independently of host window decorations.
  await page.addStyleTag({ content:
    '.screencast-viewport {width:610px!important;height:250px!important;flex:none!important;}' });
  await page.waitForFunction(() => {
    const img = document.querySelector('img.screencast-frame-img');
    return img?.complete && img.naturalWidth > 0;
  });
  const { x, y, left, top } = await page.locator('img.screencast-frame-img').evaluate(img => {
    const rect = img.getBoundingClientRect();
    const width = rect.height * img.naturalWidth / img.naturalHeight;
    if (rect.width - width < 40) throw Error('Fixture needs visible side bars');
    return { x: rect.left + rect.width / 2, y: rect.top + rect.height / 2,
      left: rect.left, top: rect.top };
  });

  await page.mouse.click(left + 4, y);
  await page.mouse.wheel(0, 50);
  await delay(250);
  assert.deepEqual(sent, [], 'Input reached the page through the side bar');

  await page.mouse.click(x, y);
  await waitFor(() => clicks.length === 1 && sent.some(e => e.event === 'up'),
    'Center button did not receive a trusted click');
  assert.deepEqual(clicks, [0]);
  const buttons = () => sent.filter(e => e.event === 'down' || e.event === 'up');
  assert.deepEqual(buttons().map(e => e.event), ['down', 'up']);

  await page.mouse.move(x, y);
  await page.mouse.down();
  await page.mouse.move(left - 25, top + 2, { steps: 4 });
  await page.mouse.up();
  await waitFor(() => buttons().length === 4, 'Pointer stayed pressed after leaving the stage');
  assert.deepEqual(buttons().slice(-2).map(e => e.event), ['down', 'up']);
  assert(buttons()[3].x > buttons()[2].x * 1.9, 'Mouseup should clear the button away from the image');
  await page.mouse.click(x, y);
  await waitFor(() => clicks.length >= 2, 'Next click did not reach the page');
  await delay(150);
  assert.deepEqual(clicks, [0, 0], 'Unexpected click while releasing outside the stage');
  assert.deepEqual(buttons().map(e => e.event), ['down', 'up', 'down', 'up', 'down', 'up']);
  console.log('PASS takeover bars, trusted center click, off-stage release and subsequent click');

  // Starting over text selected in Desk previously cancelled remote drags.
  await page.mouse.move(x + 105, y);
  await page.mouse.down();
  await waitFor(() => drags.includes('start/0'), 'Missing remote pointerdown');
  await page.mouse.move(x + 58, y + 10);
  await waitFor(() => drags.includes('move/0'), 'Missing trusted movement with left button held');
  await page.mouse.move(x - 26, y + 45);
  await page.mouse.up();
  await waitFor(() => drags.includes('end/0'), 'Missing remote drag release');
  assert.deepEqual(buttons().slice(-2).map(e => e.event), ['down', 'up']);
  assert.deepEqual(clicks, [0, 0]);
  console.log('PASS trusted held-button movement and remote pointer release');

  for (const interrupt of ['blur', 'pointercancel']) {
    const before = buttons().length;
    await page.mouse.move(x, y);
    await page.mouse.down();
    await waitFor(() => buttons().length === before + 1, 'Missing press before ' + interrupt);
    await page.evaluate(name => window.dispatchEvent(new Event(name)), interrupt);
    await waitFor(() => buttons().length === before + 2, 'Missing release after ' + interrupt);
    await page.mouse.up();
    await delay(150);
    assert.equal(buttons().length, before + 2);
    assert.equal(buttons().at(-1).event, 'up');
    assert(buttons().at(-1).x > buttons()[0].x * 1.9);
    assert.deepEqual(clicks, [0, 0]);
  }
  console.log('PASS focus loss and pointer cancellation each release exactly once');
}

async function run() {
  const clicks = [], drags = [];
  const home = mkdtempSync('/tmp/desk-grid-');
  const server = http.createServer((req, res) => {
    if (req.url.startsWith('/drag/')) {
      drags.push(req.url.slice('/drag/'.length));
      res.writeHead(204).end();
      return;
    }
    if (req.url.startsWith('/click/')) {
      clicks.push(Number(req.url.slice('/click/'.length)));
      res.writeHead(204).end();
      return;
    }
    const index = Number(req.url.slice(1));
    if (!colors[index]) { res.writeHead(404).end(); return; }
    res.writeHead(200, { 'Content-Type': 'text/html', 'Cache-Control': 'no-store' });
    res.end(`<!doctype html><title>Tile ${index}</title>
      <style>body { background:rgb(${colors[index].join(',')}); color:white; font: bold 70px sans-serif }</style>
      Tile ${index} <output id="counter">0</output>
      <button aria-label="Fixture click" style="position:fixed;left:45%;top:45%;width:10%;height:10%;border:0;background:transparent"
        onclick="if (event.isTrusted) fetch('/click/${index}', {cache:'no-store'})"></button>
      <script>
        setInterval(() => { counter.textContent = Number(counter.textContent) + 1 }, 250);
        let dragging = false;
        const record = kind => fetch('/drag/' + kind + '/${index}', { cache: 'no-store' });
        window.addEventListener('pointerdown', e => {
          dragging = e.isTrusted && e.buttons === 1 && e.clientX > innerWidth * .68;
          if (dragging) record('start');
        });
        window.addEventListener('pointermove', e => {
          if (dragging && e.isTrusted && e.buttons === 1 && e.clientX < innerWidth * .67) record('move');
        });
        window.addEventListener('pointerup', e => {
          if (dragging && e.isTrusted && e.buttons === 0 &&
              e.clientX > innerWidth * .2 && e.clientX < innerWidth * .6) record('end');
          dragging = false;
        });
      </script>`);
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
    await verifyPointerBounds(page, clicks, drags);
    await button('Keep Frozen').click();
    await waitFor(() => sockets.size === 0, 'Takeover stream still connected after dismissal');
    assert.deepEqual(errors, []);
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
