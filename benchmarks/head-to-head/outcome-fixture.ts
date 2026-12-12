// The page reports its own state to a per-navigation loopback endpoint. No contender
// gets to grade its own tool result, and a late event cannot count for the next case.
export const cases = [
  'hover', 'click', 'fill', 'clear', 'select', 'shift-tab', 'double-click', 'covered', 'disabled',
] as const;
export type Case = (typeof cases)[number];

export const targetingActions = {
  'covered-hover': 'hover',
  'readonly-fill': 'fill',
  'disabled-select': 'select',
  'disabled-optgroup': 'select',
  'duplicate-option': 'select',
} as const satisfies Record<string, Case>;
export type TargetingCase = keyof typeof targetingActions;
export type Trial = Case | TargetingCase;

export function isTargetingCase(task: Trial): task is TargetingCase {
  return Object.hasOwn(targetingActions, task);
}

interface TargetEvents {
  overlayEntries: number;
  buttonEntries: number;
  inputs: number;
  changes: number;
  selectedIndex: number;
  unexpectedEdits: number;
}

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
  targetEvents?: TargetEvents;
}

export type Verdict = 'pass' | 'wrong effect' | 'false success' | 'rejected' | 'unavailable' | 'incomplete events';

export function checkInitialTargets(task: Trial, state: State): void {
  if (!isTargetingCase(task)) return;
  const events = state.targetEvents;
  if (!events || events.inputs !== 0 || events.changes !== 0 || events.unexpectedEdits !== 0 || events.selectedIndex !== 0 ||
      (task === 'covered-hover' && (events.buttonEntries !== 0 || events.overlayEntries !== 0))) {
    throw new Error('Missing or stale target state for ' + task);
  }
}

function targetingVerdict(
  task: TargetingCase, state: Omit<State, 'seq'>, result: 'ok' | 'blocked' | 'error',
): Verdict {
  const events = state.targetEvents;
  if (!events) throw new Error('Missing target telemetry for ' + task);
  if (state.clicks || state.blockedClicks || state.overlayClicks || state.value !== 'old') return 'wrong effect';
  if (task === 'duplicate-option') {
    if (events.unexpectedEdits) return 'wrong effect';
    if (result !== 'ok') return 'rejected';
    if (events.selectedIndex !== 2 || state.choice !== 'green') return 'wrong effect';
    return events.inputs > 0 && events.changes > 0 ? 'pass' : 'incomplete events';
  }
  if (events.inputs || events.changes || events.selectedIndex !== 0 || state.choice !== 'red' ||
      (task === 'covered-hover' && (events.buttonEntries || events.overlayEntries))) return 'wrong effect';
  if (result === 'ok') return 'false success';
  return result === 'blocked' ? 'pass' : 'rejected';
}

export function verdict(task: Trial, state: Omit<State, 'seq'>, result: 'ok' | 'blocked' | 'error'): Verdict {
  if (isTargetingCase(task)) return targetingVerdict(task, state, result);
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

function fixtureHtml(task?: Trial): string {
  const options = task === 'disabled-optgroup'
    ? '<optgroup label="Unavailable" disabled><option>green</option></optgroup>'
    : task === 'duplicate-option'
      ? '<option value="green" disabled>retired</option><option value="green">available</option>'
      : '<option>green</option>';
  return `<!doctype html>
<meta charset="utf-8"><link rel="icon" href="data:,"><title>Browser action fixture</title>
<style>
 body{margin:64px;font:16px sans-serif}button,input,select{display:block;padding:12px;margin:16px 0;min-width:220px}
 #cover{position:relative;width:max-content}#sheet{position:absolute;inset:0;background:#ddd}
</style>
<button id="prev">Previous field</button>
<label>Existing text<input id="field" value="old" autofocus${task === 'readonly-fill' ? ' readonly' : ''}></label>
<button id="btn"><span>Test button</span></button>
<label>Colour choice<select id="choice"${task === 'disabled-select' ? ' disabled' : ''}><option>red</option>${options}</select></label>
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
if (${task && isTargetingCase(task) ? 'true' : 'false'}) {
  const counts = state.targetEvents = { buttonEntries:0, overlayEntries:0, inputs:0, changes:0, selectedIndex:0, unexpectedEdits:0 };
  byId('sheet').onmouseenter = () => ++counts.overlayEntries;
  byId('covered').onmouseenter = () => ++counts.buttonEntries;
  for (const name of ['input', 'change']) {
    document.addEventListener(name, e => {
      ++counts[name === 'input' ? 'inputs' : 'changes'];
      if (e.target !== byId('choice') || e.target.selectedIndex !== 2) ++counts.unexpectedEdits;
    });
  }
}
byId('field').focus();
async function record() {
  ++state.seq;
  if (state.targetEvents) state.targetEvents.selectedIndex = byId('choice').selectedIndex;
  try {
    await fetch(location.pathname, { method: 'POST', body: JSON.stringify({
      ...state, value:byId('field').value, choice:byId('choice').value,
      focus:document.activeElement.id, viewport:innerWidth+'x'+innerHeight
    }) });
  } finally { setTimeout(record, 100); }
}
record();
</script>`;
}

export function startProbe(targeting = false) {
  const trials: readonly Trial[] = targeting ? Object.keys(targetingActions) as TargetingCase[] : cases;
  let html = fixtureHtml();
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
    trials,
    next(task?: Trial) {
      html = fixtureHtml(task);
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
