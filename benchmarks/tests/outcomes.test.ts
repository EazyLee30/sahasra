import { describe, expect, test } from 'bun:test';
import { checkInitialTargets, startProbe, verdict, type State } from '../head-to-head/outcome-fixture.ts';
import { ToolActionError } from '../head-to-head/mcp_client.ts';
import { classifyRejection, failedOutcomes, findReference, rejectionEvidence } from '../head-to-head/outcomes.ts';

const initial: State = {
  seq: 1, value: 'old', choice: 'red', clicks: 0, doubles: 0, hovers: 0,
  reverseTab: false, focus: 'field', blockedClicks: 0, overlayClicks: 0, viewport: '1280x713',
};

describe('Browser outcomes', () => {
  test('the optional gate reports every failing tool and case, including missing controls', () => {
    const success = { tool: 'Sahasra', task: 'disabled', verdict: 'pass' } as const;
    expect(failedOutcomes([success])).toEqual([]);
    expect(failedOutcomes([
      success,
      { tool: 'Sahasra', task: 'fill', verdict: 'wrong effect' },
      { tool: 'Sahasra', task: 'covered', verdict: 'false success' },
      { tool: 'Other', task: 'clear', verdict: 'unavailable' },
      { tool: 'Other', task: 'click', verdict: 'rejected' },
    ])).toEqual([
      'Sahasra fill (wrong effect)', 'Sahasra covered (false success)',
      'Other clear (unavailable)', 'Other click (rejected)',
    ]);
  });

  test('pick a control by its role, even when a static text label precedes it', () => {
    const devtools = 'uid=1_2 StaticText "Existing text"\nuid=1_3 textbox "Existing text" value="old"';
    expect(findReference(devtools, 'Existing text', true)).toBe('1_3');
    expect(findReference('- button "Disabled action" [disabled, ref=e4]', 'Disabled action')).toBe('e4');
    expect(findReference('- combobox "Colour choice" [expanded=false, ref=e5]: red', 'Colour choice')).toBe('e5');
    expect(findReference('- textbox "Existing text" [ref=f1e8]', 'Existing text')).toBe('f1e8');
    expect(findReference('- StaticText "Existing text" [ref=f1e7]', 'Existing text')).toBe('');
  });

  test('require the actual replacement, click count and focus change', () => {
    expect(verdict('fill', { ...initial, value: 'NEWold' }, 'ok')).toBe('wrong effect');
    expect(verdict('fill', { ...initial, value: 'NEW' }, 'ok')).toBe('pass');
    expect(verdict('clear', initial, 'ok')).toBe('wrong effect');
    expect(verdict('double-click', { ...initial, clicks: 2 }, 'ok')).toBe('wrong effect');
    expect(verdict('double-click', { ...initial, clicks: 2, doubles: 1 }, 'ok')).toBe('pass');
    expect(verdict('shift-tab', { ...initial, reverseTab: true }, 'ok')).toBe('wrong effect');
    expect(verdict('shift-tab', { ...initial, reverseTab: true, focus: 'prev' }, 'ok')).toBe('pass');
  });

  test('only a target-specific rejection with no stray clicks passes a blocked case', () => {
    expect(verdict('disabled', initial, 'ok')).toBe('false success');
    expect(verdict('covered', { ...initial, overlayClicks: 1 }, 'blocked')).toBe('wrong effect');
    expect(verdict('covered', initial, 'blocked')).toBe('pass');
    expect(verdict('covered', initial, 'error')).toBe('rejected');
    for (const message of ['Overlay intercepts pointer events', 'target does not receive pointer events at its center',
      'Element is covered by div']) {
      const evidence = rejectionEvidence(new ToolActionError(message));
      expect(classifyRejection('covered', evidence)).toBe('blocked');
      expect(classifyRejection('disabled', evidence)).toBe('error');
    }
    for (const message of ['element is not enabled', 'Element is disabled']) {
      const evidence = rejectionEvidence(new ToolActionError(message));
      expect(classifyRejection('disabled', evidence)).toBe('blocked');
      expect(classifyRejection('covered-hover', evidence)).toBe('error');
      expect(classifyRejection('readonly-fill', evidence)).toBe('error');
    }
  });

  test('a transport failure cannot borrow a reason from stale stderr', () => {
    for (const message of ['MCP request "tools/call" timed out. stderr=Element is disabled',
      'MCP server closed stdout. stderr=Element is covered by div',
      'MCP JSON-RPC error -32603: target is read-only']) {
      expect(rejectionEvidence(new Error(message))).toBe('request error');
    }
    for (const message of ['The element did not become interactive', 'Transport timed out',
      'Could not find "Disabled action"', 'Bad RPC method', 'target is not actionable']) {
      expect(rejectionEvidence(new ToolActionError(message))).toBe('unspecified');
    }
    const error = new ToolActionError('Timeout 5000ms exceeded. Call log: element is not editable');
    expect(classifyRejection('readonly-fill', rejectionEvidence(error))).toBe('blocked');
    expect(classifyRejection('disabled-select', rejectionEvidence(error))).toBe('error');
  });

  test('blocked targets need a relevant error and no intermediate events', () => {
    const targetEvents = { overlayEntries: 0, buttonEntries: 0, inputs: 0, changes: 0, selectedIndex: 0, unexpectedEdits: 0 };
    const state = { ...initial, targetEvents };
    for (const task of ['covered-hover', 'readonly-fill', 'disabled-select', 'disabled-optgroup'] as const) {
      checkInitialTargets(task, state);
      expect(verdict(task, state, 'blocked')).toBe('pass');
      expect(verdict(task, state, 'ok')).toBe('false success');
      expect(verdict(task, state, 'error')).toBe('rejected');
      expect(verdict(task, { ...state, targetEvents: { ...targetEvents, inputs: 1 } }, 'blocked')).toBe('wrong effect');
    }
    const hovered = { ...state, targetEvents: { ...targetEvents, overlayEntries: 1 } };
    expect(() => checkInitialTargets('covered-hover', hovered)).toThrow();
    expect(() => checkInitialTargets('disabled-select', initial)).toThrow();
    expect(verdict('covered-hover', hovered, 'blocked')).toBe('wrong effect');
    expect(verdict('readonly-fill', { ...state, value: 'NEW' }, 'blocked')).toBe('wrong effect');
    const readOnly = new ToolActionError('Element @e13 (<input>) is readonly and cannot be filled');
    expect(classifyRejection('readonly-fill', rejectionEvidence(readOnly))).toBe('blocked');
    expect(rejectionEvidence(new ToolActionError('Read-only MCP session'))).toBe('unspecified');
    expect(rejectionEvidence(new ToolActionError('Could not find option with text "green"'))).toBe('unspecified');
  });

  test('choice of the enabled duplicate is confirmed by index and value together', () => {
    const targetEvents = { overlayEntries: 0, buttonEntries: 0, inputs: 1, changes: 1, selectedIndex: 1, unexpectedEdits: 0 };
    const state = { ...initial, choice: 'green', targetEvents };
    expect(verdict('duplicate-option', state, 'ok')).toBe('wrong effect');
    const enabled = { ...state, targetEvents: { ...targetEvents, selectedIndex: 2 } };
    expect(verdict('duplicate-option', enabled, 'ok')).toBe('pass');
    const stray = { ...enabled, targetEvents: { ...enabled.targetEvents, unexpectedEdits: 1 } };
    expect(verdict('duplicate-option', stray, 'ok')).toBe('wrong effect');
    for (const bad of [{ inputs: 0 }, { changes: 0 }]) {
      const edited = { ...enabled, targetEvents: { ...enabled.targetEvents, ...bad } };
      expect(verdict('duplicate-option', edited, 'ok')).toBe('incomplete events');
    }
    expect(verdict('duplicate-option', enabled, 'blocked')).toBe('rejected');
    expect(verdict('duplicate-option', { ...enabled, choice: 'red' }, 'ok')).toBe('wrong effect');
  });

  test('targeting cases use fresh pages and leave the default nine cases intact', async () => {
    const basic = startProbe();
    const targets = startProbe(true);
    try {
      expect(basic.trials.length).toBe(9);
      expect(targets.trials.length).toBe(5);
      expect(await (await fetch(targets.next('readonly-fill'))).text()).toContain('autofocus readonly');
      expect(await (await fetch(targets.next('disabled-select'))).text()).toContain('id="choice" disabled');
      expect(await (await fetch(targets.next('disabled-optgroup'))).text()).toContain('label="Unavailable" disabled');
      const duplicate = await (await fetch(targets.next('duplicate-option'))).text();
      expect(duplicate).toContain('value="green" disabled>retired');
      expect(duplicate).toContain('value="green">available');
      expect(duplicate).not.toContain('>green</option>');
      expect(await (await fetch(basic.next('select'))).text()).toContain('<option>red</option><option>green</option>');
    } finally {
      basic.close();
      targets.close();
    }
  });

  test('the starting observation discards reports queued before the snapshot finished', async () => {
    const probe = startProbe(true);
    try {
      const url = probe.next('covered-hover');
      const post = (seq: number) => fetch(url, {
        method: 'POST', headers: { origin: new URL(url).origin },
        body: JSON.stringify({ ...initial, seq, targetEvents: {
          overlayEntries: seq < 3 ? 0 : 1, buttonEntries: 0, inputs: 0, changes: 0,
          selectedIndex: 0, unexpectedEdits: 0,
        } }),
      });
      await post(1);
      const beforeAction = probe.observe(true);
      await post(2);
      await post(3);
      const report = await beforeAction;
      expect(report.seq).toBe(3);
      expect(() => checkInitialTargets('covered-hover', report)).toThrow();
    } finally {
      probe.close();
    }
  });

  test('the fixture rejects stale and cross-origin reports', async () => {
    const probe = startProbe();
    try {
      const oldUrl = probe.next();
      const url = probe.next();
      const post = (target: string, origin: string) => fetch(target, {
        method: 'POST', headers: { origin }, body: JSON.stringify(initial),
      });
      const origin = new URL(url).origin;
      expect((await post(oldUrl, origin)).status).toBe(404);
      expect((await post(url, 'https://example.invalid')).status).toBe(403);
      expect((await post(url, origin)).status).toBe(204);
      expect(await probe.observe()).toEqual(initial);
    } finally {
      probe.close();
    }
  });
});
