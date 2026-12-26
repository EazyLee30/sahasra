/** Real form controls, a React controlled input and a separate HTTP ledger.
 * All callbacks are restricted to this run's private loopback origin. */
import { join } from 'node:path';
import { writeFileSync } from 'node:fs';

export type Observation = {
  seq: number; clicks: number; right: number; shift: number; inputs: number;
  changes: number; value?: string; react?: string; checked?: string;
  filename?: string; bytes?: string; saved?: string;
};

export async function bundleReact(dir: string, modules: string) {
  const entry = join(dir, 'react-fixture.js');
  writeFileSync(entry, `
    import React, {useState} from ${JSON.stringify(join(modules, 'react'))};
    import {createRoot} from ${JSON.stringify(join(modules, 'react-dom/client'))};
    import {flushSync} from ${JSON.stringify(join(modules, 'react-dom'))};
    function Editor() {
      const [value, set] = useState('old');
      window.react = value;
      return React.createElement('input', {
        id: 't', 'aria-label': 'Target', value, onChange: e => set(e.target.value),
        onBlur: () => { if (window.rollback) setTimeout(() => set('old'), 90); }
      });
    }
    const root = createRoot(document.querySelector('#root'));
    flushSync(() => root.render(React.createElement(Editor)));
  `);
  const result = await Bun.build({
    entrypoints: [entry], target: 'browser', format: 'iife',
    define: { 'process.env.NODE_ENV': '"production"' },
  });
  if (!result.success || !result.outputs[0]) {
    throw new Error('Install the Desk dependencies or point REACT_DIR at React and ReactDOM. ' + result.logs.join(' '));
  }
  return result.outputs[0].text();
}

const headers = { 'Content-Type': 'text/html;charset=UTF-8', 'Cache-Control': 'no-store' };

export function startCases(react: string) {
  const pages = new Map<string, string>();
  const state = new Map<string, Observation>();
  const writes = new Map<string, number>();
  const server = Bun.serve({
    hostname: '127.0.0.1', port: 0, development: false,
    async fetch(req) {
      const { pathname, origin } = new URL(req.url);
      if (pathname === '/react.js') return new Response(react, { headers: { 'Content-Type': 'text/javascript' } });
      const [, operation, id] = pathname.split('/');
      if (!id || !pages.has(id)) return new Response(null, { status: 404 });
      if (operation === 'page' && req.method === 'GET') return new Response(pages.get(id), { headers });
      if (operation === 'read' && req.method === 'GET') {
        return new Response('<p>Number of writes ' + (writes.get(id) ?? 0) + '</p>', { headers });
      }
      if (req.method !== 'POST' || req.headers.get('origin') !== origin) return new Response(null, { status: 403 });
      if (operation === 'observe') {
        const sample = await req.json() as Observation;
        if (sample.seq > (state.get(id)?.seq ?? 0)) state.set(id, sample);
        return new Response(null, { status: 204 });
      }
      if (operation === 'save') {
        writes.set(id, (writes.get(id) ?? 0) + 1);
        await Bun.sleep(120);
        return new Response('Receipt-' + id);
      }
      return new Response(null, { status: 404 });
    },
  });
  const origin = 'http://127.0.0.1:' + server.port;

  function page(controls: string, script = '') {
    const id = crypto.randomUUID();
    pages.set(id, `<!doctype html><meta charset="utf-8"><title>Browser P0</title>
      <style>body{margin:40px}input, button, td {padding:12px; margin:6px}</style>
      <body>${controls}
      <script>
        const counts = {seq:0, clicks:0, inputs:0, changes:0, right:0, shift:0};
        const target = () => document.querySelector('#t');
        for (const event of ['click', 'contextmenu', 'input', 'change']) {
          document.addEventListener(event, async e => {
            if (e.target.id !== 't' || !e.isTrusted) return;
            if (event === 'click') { counts.clicks++; if (e.shiftKey) counts.shift++; }
            if (event === 'input') counts.inputs++;
            if (event === 'contextmenu') { e.preventDefault(); counts.right++; }
            if (event === 'change') {
              counts.changes++;
              const file = target().files?.[0];
              if (file) { counts.filename = file.name; counts.bytes = await file.text(); }
            }
          }, true);
        }
        const save = async () => {
          const response = await fetch('/save/${id}', {method:'POST'});
          document.querySelector('output').textContent = counts.saved = await response.text();
        };
        ${script}
        function report() {
          counts.seq++;
          const node = target();
          const sample = {...counts, value:node?.value, react:window.react, checked:node?.getAttribute('aria-checked')};
          fetch('/observe/${id}', {method:'POST', body:JSON.stringify(sample)}).catch(() => {});
        }
        report(); setInterval(report, 25);
      </script></body>`);
    return {
      url: origin + '/page/' + id, read: origin + '/read/' + id,
      receipt: 'Receipt-' + id, writes: () => writes.get(id) ?? 0,
      // Require a fresh observation after the MCP reply. A negative test
      // cannot pass just because the initial sample said zero.
      async observe(predicate: (s: Observation) => boolean = () => true) {
        const minimum = (state.get(id)?.seq ?? 0) + 2;
        const deadline = performance.now() + 2_500;
        do {
          const sample = state.get(id);
          if (sample && sample.seq >= minimum && predicate(sample)) return sample;
          await Bun.sleep(12);
        } while (performance.now() < deadline);
        throw new Error('No matching independent page observation');
      },
      dispose() { pages.delete(id); state.delete(id); writes.delete(id); },
    };
  }
  return { page, stop: () => server.stop(true) };
}
