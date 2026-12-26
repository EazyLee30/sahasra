// @ts-expect-error -- Bun provides the test API at runtime.
import { describe, expect, test } from 'bun:test';
import { heldStageButton, mapClientPointToFrame } from './TakeoverModal';

describe('takeover image coordinates', () => {
  const stage = { left: 20, top: 40, width: 600, height: 300 };

  test('only forwards held buttons whose press originated in the viewport', () => {
    expect(heldStageButton(new Set(), 1)).toBe('none');
    expect(heldStageButton(new Set(['left']), 0)).toBe('none');
    expect(heldStageButton(new Set(['left']), 1)).toBe('left');
    expect(heldStageButton(new Set(['right']), 2)).toBe('right');
    expect(heldStageButton(new Set(['middle']), 4)).toBe('middle');
    expect(heldStageButton(new Set(['middle']), 2)).toBe('none');
  });

  test('rejects both side bars and keeps the last visible pixel in bounds', () => {
    const point = (x: number, y: number) => mapClientPointToFrame(x, y, stage, stage, 800, 600);
    expect(point(119.99, 190)).toBeNull();
    expect(point(120, 40)).toMatchObject({ x: 0, y: 0 });
    expect(point(320, 190)).toEqual({ x: 400, y: 300, xPct: 50, yPct: 50 });
    expect(point(519.99, 339.99)).toMatchObject({ x: 799, y: 599 });
    expect(point(520, 190)).toBeNull();
    expect(point(320, 340)).toBeNull();
  });

  test('uses the decoded image aspect for letterboxing and the viewport for dispatch', () => {
    const image = { left: 120, top: 90, width: 400, height: 200 };
    const point = (y: number) => mapClientPointToFrame(320, y, stage, image, 1280, 713, 4);
    expect(point(139.9)).toBeNull();
    expect(point(140)).toMatchObject({ x: 640, y: 0 });
    expect(point(190)).toMatchObject({ x: 640, y: 357 });
    expect(point(239.99)).toMatchObject({ x: 640, y: 712 });
    expect(point(240)).toBeNull();
  });

  test('does not dispatch for nonfinite coordinates or a collapsed viewport', () => {
    expect(mapClientPointToFrame(NaN, 100, stage, stage, 20, 10)).toBeNull();
    expect(mapClientPointToFrame(100, 100, stage, stage, 20, 0)).toBeNull();
    expect(mapClientPointToFrame(100, 100, stage, { ...stage, width: 0 }, 40, 20)).toBeNull();
  });
});
