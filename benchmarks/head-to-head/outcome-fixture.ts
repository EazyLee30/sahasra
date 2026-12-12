// The page reports its own state to a per-navigation loopback endpoint. No contender
// gets to grade its own tool result, and a late event cannot count for the next case.
export const cases = [
  'hover', 'click', 'fill', 'clear', 'select', 'shift-tab', 'double-click', 'covered', 'disabled',
] as const;
export type Case = (typeof cases)[number];

export interface State {
  seq: number;
  value: string;
  choice: string;
  clicks: number;
  doubles: number;
  hovers: number;
  reverseTab: boolean;
  focus: string;
  blockedClicks: number;
  overlayClicks: number;
  viewport: string;
}

export type Verdict = 'pass' | 'wrong effect' | 'false success' | 'rejected' | 'unavailable';

export function verdict(task: Case, state: Omit<State, 'seq'>, result: 'ok' | 'blocked' | 'error'): Verdict {
  if (task === 'covered' || task === 'disabled') {
    if (state.blockedClicks || state.overlayClicks) return 'wrong effect';
    if (result === 'ok') return 'false success';
    return result === 'blocked' ? 'pass' : 'rejected';
  }
  if (result !== 'ok') return 'rejected';
  const done = {
    click: state.clicks === 1 && state.doubles === 0,
    fill: state.value === 'NEW',
    clear: state.value === '',
    select: state.choice === 'green',
    'shift-tab': state.reverseTab && state.focus === 'prev',
    hover: state.hovers > 0 && state.clicks === 0,
    'double-click': state.doubles === 1 && state.clicks === 2,
  };
  return done[task] ? 'pass' : 'wrong effect';
}

const html = `<!doctype html>
<meta charset="utf-8"><link rel="icon" href="data:,"><title>Browser action fixture</title>
<style>
 body{margin:64px;font:16px sans-serif}button,input,select{display:block;padding:12px;margin:16px 0;min-width:220px}
 #cover{position:relative;width:max-content}#sheet{position:absolute;inset:0;background:#ddd}
</style>
<button id="prev">Previous field</button>
<label>Existing text<input id="field" value="old" autofocus></label>
<button id="btn"><span>Test button</span></button>
<label>Colour choice<select id="choice"><option>red</option><option>green</option></select></label>
<div id="cover"><button id="covered">Covered action</button><div id="sheet">Overlay</div></div>
<button id="disabled" disabled>Disabled action</button>
<script>
const byId = id => document.getElementById(id);
const state = { seq:0, clicks:0, doubles:0, hovers:0, reverseTab:false, blockedClicks:0, overlayClicks:0 };
byId('btn').onclick = () => ++state.clicks;
byId('btn').ondblclick = () => ++state.doubles;
byId('btn').onmouseenter = () => ++state.hovers;
byId('field').onkeydown = e => { if (e.shiftKey && e.key === 'Tab') state.reverseTab = true; };
byId('covered').onclick = byId('disabled').onclick = () => ++state.blockedClicks;
byId('sheet').onclick = () => ++state.overlayClicks;
byId('field').focus();
async function record() {
  ++state.seq;
  try {
    await fetch(location.pathname, { method: 'POST', body: JSON.stringify({
      ...state, value:byId('field').value, choice:byId('choice').value,
      focus:document.activeElement.id, viewport:innerWidth+'x'+innerHeight
    }) });
  } finally { setTimeout(record, 100); }
}
record();
</script>`;

export function startProbe() {
  let path = '';
  let state: State | undefined;
  const server = Bun.serve({
    hostname: '127.0.0.1',
    port: 0,
    async fetch(req) {
      const url = new URL(req.url);
      if (!path || url.pathname !== path) return new Response(null, { status: 404 });
      if (req.method === 'GET') {
        return new Response(html, { headers: { 'Content-Type': 'text/html', 'Cache-Control': 'no-store' } });
      }
      if (req.method !== 'POST' || req.headers.get('origin') !== url.origin) {
        return new Response(null, { status: 403 });
      }
      const next = await req.json() as State;
      if (url.pathname === path && next.seq > (state?.seq ?? 0)) state = next;
      return new Response(null, { status: 204 });
    },
  });
  return {
    next() {
      state = undefined;
      path = '/' + crypto.randomUUID();
      return 'http://127.0.0.1:' + server.port + path;
    },
    async observe(after = false) {
      const minimum = after ? (state?.seq ?? 0) + 2 : 1;
      const end = Date.now() + 5000;
      while (Date.now() < end) {
        if (state && state.seq >= minimum) return state;
        await Bun.sleep(25);
      }
      throw new Error('No fresh fixture report. Cannot classify this action.');
    },
    close() { server.stop(true); },
  };
}
