import { SahasraApiError } from './errors.ts';
import type { ActRequest, ExecuteRequest, ExecutionProgress } from './types.ts';

const EXECUTION_OPTIONS = new Set([
  'operation_id', 'dispatch_before_unix_ms', 'if_rev', 'if_tab_id', 'if_url', 'expected_rev', 'return_diff',
  'return_snapshot', 'include_text', 'include_iframes', 'expect_text', 'expect_timeout_ms',
]);

function invalid(message: string): never {
  throw new SahasraApiError({ code: 'INVALID_CONFIG', message, httpStatus: 0 });
}

export function executionHandId(value: string): string {
  if (typeof value !== 'string' || !value.trim() || value.trim() === '.' || value.includes('..')
    || /[\/\\\u0000-\u001f\u007f-\u009f]/.test(value)) {
    invalid('Invalid handId');
  }
  return encodeURIComponent(value.trim());
}

export function checkOperationId(id: string): void {
  if (typeof id !== 'string' || !/^[A-Za-z0-9_-]{1,96}$/.test(id)) {
    invalid('operation_id must be 1..96 ASCII letters, digits, dash or underscore');
  }
}

/** Keep execution preconditions off older action routes, even for untyped JS callers. */
export function checkActions(req: ActRequest): void {
  if (Object.keys(req).some(key => key !== 'actions')) {
    invalid('act and batch accept actions only. Use execute for guards and operation IDs.');
  }
  if (!Array.isArray(req.actions) || !req.actions.length) invalid('At least one action is required');
  for (const step of req.actions) {
    if (!step || typeof step !== 'object') invalid('Each action must be an object');
    if (Object.keys(step).some(key => EXECUTION_OPTIONS.has(key))) {
      invalid('Execution options belong on execute');
    }
    if (['pointer_click', 'fill_digits', 'wait_for_value'].includes(step.kind)
      && (!('handle' in step) || typeof step.handle !== 'string' || !step.handle.trim())) {
      invalid('Element handle is required');
    }
    if (step.kind === 'wait_for_value' && typeof step.text !== 'string') invalid('Expected a text value');
    if ('button' in step || 'modifiers' in step) {
      if (step.kind !== 'pointer_click') invalid('button and modifiers require pointer_click');
    }
    if ('normalization' in step) invalid('Use fill or fill_digits on the REST wire');
    if ('stable_ms' in step && step.kind !== 'wait_for_value') invalid('stable_ms requires wait_for_value');
    if (step.kind === 'pointer_click') {
      const { button = 'left', modifiers = [] } = step;
      if (!['left', 'middle', 'right'].includes(button)
        || !Array.isArray(modifiers) || new Set(modifiers).size !== modifiers.length
        || modifiers.some(m => !['Alt', 'Ctrl', 'Meta', 'Shift'].includes(m))
        || (button !== 'left' && modifiers.length)) {
        invalid('Only primary clicks accept unique Alt, Ctrl, Meta or Shift modifiers');
      }
    }
    if (step.kind === 'fill_digits' && (typeof step.text !== 'string' || !/^[0-9]+$/.test(step.text))) {
      invalid('fill_digits requires nonempty ASCII digits');
    }
    if (step.kind === 'wait_for_value') {
      const { stable_ms = 0, timeout_ms = 5000 } = step;
      if (!Number.isInteger(stable_ms) || !Number.isInteger(timeout_ms)
        || timeout_ms < 50 || timeout_ms > 30_000 || stable_ms < 0 || stable_ms >= timeout_ms) {
        invalid('wait_for_value requires a 50..30000 ms timeout and a shorter stability window');
      }
    }
  }
}

export function checkExecution(req: ExecuteRequest): void {
  if (Object.keys(req).some(key => key !== 'actions' && !EXECUTION_OPTIONS.has(key))) {
    invalid('Unknown execution parameter');
  }
  checkActions({ actions: req.actions });
  if (req.return_snapshot && !req.return_diff) invalid('return_snapshot requires return_diff');
  for (const key of ['return_diff', 'return_snapshot', 'include_text', 'include_iframes'] as const) {
    if (req[key] !== undefined && typeof req[key] !== 'boolean') invalid(`${key} must be boolean`);
  }
  if (req.operation_id !== undefined) checkOperationId(req.operation_id);
  for (const key of ['if_url', 'if_tab_id', 'expect_text'] as const) {
    const value = req[key];
    if (value !== undefined && (typeof value !== 'string' || !value.trim())) {
      invalid(`${key} must be a nonempty string`);
    }
  }
  for (const key of ['if_rev', 'expected_rev', 'dispatch_before_unix_ms'] as const) {
    const value = req[key];
    if (value !== undefined && (!Number.isSafeInteger(value) || value < (key === 'if_rev' ? 1 : 0))) {
      invalid(`Invalid integer in ${key}`);
    }
  }
  if (req.expect_timeout_ms !== undefined && (!req.expect_text || !Number.isInteger(req.expect_timeout_ms)
    || req.expect_timeout_ms < 50 || req.expect_timeout_ms > 30_000)) {
    invalid('expect_timeout_ms requires expect_text and 50..30000 ms');
  }
}

export function checkProgress(progress: ExecutionProgress, expectedId?: string): void {
  if (!progress || !['not_started', 'dispatched', 'confirmed', 'partial', 'unknown'].includes(progress.outcome)
    || !Number.isSafeInteger(progress.completed_steps) || progress.completed_steps < 0
    || (expectedId !== undefined && progress.operation_id !== expectedId)) {
    throw new SahasraApiError({
      code: 'PROTOCOL_ERROR', httpStatus: 502, message: 'Missing or inconsistent execution progress',
    });
  }
}
