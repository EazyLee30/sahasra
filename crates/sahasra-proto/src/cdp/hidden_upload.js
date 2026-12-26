// Run only against the original Document in an isolated world. Never call
// onclick, synthesize a click or wait for the next file chooser on the page.
function boundUploadControls(expectedInput, expectedTrigger, expectedMetadata) {
  const denied = expectedInput ? null : [];
  const loopback = /^127\.\d+\.\d+\.\d+$/.test(location.hostname) ||
                   location.hostname === '[::1]' || location.hostname === 'localhost';
  if (this !== document || window.top !== window || window.origin !== location.origin ||
      !(location.protocol === 'https:' || (location.protocol === 'http:' && loopback))) {
    return denied;
  }
  const inputs = document.querySelectorAll('input[type=file i]');
  if (!inputs.length || inputs.length > 32) return denied;
  const buttonSelector = 'button[aria-controls],button[onclick],[role="button"][aria-controls],[role="button"][onclick]';
  const buttons = document.querySelectorAll(buttonSelector);
  if (buttons.length > 512) return denied;
  const visible = el => {
    if (!el || !el.isConnected || el.ownerDocument !== document ||
        el.matches(':disabled') || el.closest('[inert],[aria-hidden="true" i],[aria-disabled="true" i],[hidden]')) return false;
    for (let p = el; p; p = p.parentElement) {
      const s = getComputedStyle(p);
      if (s.display === 'none' || s.visibility !== 'visible' || s.opacity === '0' || s.contentVisibility === 'hidden') return false;
    }
    return true;
  };
  const triggerSelector = 'label,' + buttonSelector;
  const clickable = el => {
    if (!visible(el) || getComputedStyle(el).pointerEvents === 'none') return false;
    // A nested button and its label can share the same hit point while
    // activating different controls. Neither is a standalone trigger.
    if (el.parentElement?.closest(triggerSelector) || el.querySelector(triggerSelector)) return false;
    const r = el.getBoundingClientRect();
    if (!r.width || !r.height) return false;
    const hit = document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2);
    return hit && el.contains(hit);
  };
  // aria-controls is an ID reference list. Only a single ID is unambiguous.
  const controlsId = el => {
    const ids = el.getAttribute('aria-controls');
    if (ids === null) return null;
    const id = ids.trim();
    return /\s/.test(id) ? '' : id;
  };
  const matches = [];
  const linked = new Map();
  for (const button of buttons) {
    const controls = controlsId(button);
    const handler = button.getAttribute('onclick');
    // Recognize only an exact literal, never execute or interpret arbitrary handlers.
    const literal = handler && handler.length <= 256 &&
      handler.match(/^\s*document\.getElementById\(\s*(['"])([\w:.-]+)\1\s*\)\.click\(\s*\)\s*;?\s*$/);
    if (handler !== null && (!literal || (controls !== null && controls !== literal[2]))) continue;
    const key = controls || (literal && literal[2]);
    if (!key || key.length > 128 || button.hasAttribute('formaction')) continue;
    if (!linked.has(key)) linked.set(key, []);
    linked.get(key).push(button);
  }
  // Named form controls can shadow form.action even in an isolated world.
  const formAction = Object.getOwnPropertyDescriptor(HTMLFormElement.prototype, 'action').get;
  for (const input of inputs) {
    if ((expectedInput && input !== expectedInput) || !(input instanceof HTMLInputElement) ||
        input.type !== 'file' || !input.isConnected || input.matches(':disabled,[inert],[aria-disabled="true" i],[webkitdirectory],[directory]') ||
        !visible(input.parentElement)) continue;
    const style = getComputedStyle(input);
    if (style.display !== 'none' && style.visibility !== 'hidden') continue;
    if (input.form) {
      try {
        const action = new URL(formAction.call(input.form));
        if (action.protocol !== location.protocol || action.origin !== location.origin) continue;
      } catch { continue; }
    }
    if (input.id && (input.id.length > 128 || document.querySelectorAll('#' + CSS.escape(input.id)).length !== 1)) continue;
    const triggers = new Set();
    for (const label of input.labels || []) {
      if (label.control === input && !label.hasAttribute('onclick') && clickable(label)) triggers.add(label);
    }
    for (const button of linked.get(input.id) || []) {
      if (button.form && input.form !== button.form) continue;
      if (clickable(button)) triggers.add(button);
    }
    if (triggers.size !== 1) continue;
    const [trigger] = triggers;
    if (expectedTrigger && expectedTrigger !== trigger) continue;
    // Check both directions even when revalidating just one expected input.
    // A label with role=button may also be in the ARIA or literal-handler map.
    const controls = controlsId(trigger);
    if (controls !== null && (!controls || controls !== input.id)) continue;
    if (trigger instanceof HTMLLabelElement && (trigger.control || trigger.hasAttribute('for')) &&
        trigger.control !== input) continue;
    const label = (trigger.getAttribute('aria-label') || trigger.innerText || '').replace(/\s+/g, ' ').trim();
    const name = (input.getAttribute('aria-label') || label).replace(/\s+/g, ' ').trim();
    if (!name || !label || name.length > 180 || label.length > 180 || input.accept.length > 1024) continue;
    const metadata = {origin: location.origin, name, label, accept: input.accept, multiple: input.multiple};
    if (!expectedInput) {
      matches.push(input, trigger, JSON.stringify(metadata));
      continue;
    }
    if (!expectedMetadata || Object.keys(metadata).some(k => metadata[k] !== expectedMetadata[k])) return null;
    // Setting the same file again dispatches cancel while the old FileList
    // still looks correct. Keep only event counters in this isolated closure.
    const controller = new AbortController();
    const opts = {capture: true, signal: controller.signal};
    let changes = 0, cancelled = false;
    input.addEventListener('change', event => {
      if (event.isTrusted && event.target === input) changes++;
    }, opts);
    input.addEventListener('cancel', event => {
      if (event.isTrusted && event.target === input) cancelled = true;
    }, opts);
    const timer = setTimeout(() => controller.abort(), 30000);
    return () => {
      clearTimeout(timer);
      controller.abort();
      return !cancelled && changes === 1 && input.isConnected && input.ownerDocument === document &&
        input.type === 'file' && Array.from(input.files, file => [file.name, file.size]);
    };
  }
  return expectedInput ? null : matches;
}
