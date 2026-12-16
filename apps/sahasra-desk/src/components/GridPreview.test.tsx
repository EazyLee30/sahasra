// @ts-expect-error -- Bun provides the test API at runtime.
import { describe, expect, test } from 'bun:test';
import { renderToStaticMarkup } from 'react-dom/server';
import { INITIAL_DEMO_HANDS } from '../data/demo-fixtures';
import type { HandSummary, ScreencastWireFrameDto } from '../types/control-plane';
import { connectPreview, GridPreview, previewSlots, type PreviewSubscription } from './GridPreview';

function hand(id: string, changes: Partial<HandSummary> = {}): HandSummary {
  return {
    ...INITIAL_DEMO_HANDS[0]!, hand_id: id, state: 'Running', kind: 'browser',
    engine_mode: 'full', engine: 'chromium', ...changes,
  };
}

function frame(overrides: Partial<ScreencastWireFrameDto> = {}): ScreencastWireFrameDto {
  return {
    hand_id: 'h1', seq: 1, format: 'jpeg', data_base64: 'YWJj', source: 'ws',
    width: 640, height: 360, fps_target: 2, measured_fps: 2, timestamp_ms: 42, ...overrides,
  };
}

describe('live Hand previews', () => {
  test('only the first six distinct, running Full Chromium Hands on the page are eligible', () => {
    const roster = [
      hand('cli', { kind: 'cli', engine_mode: 'cli' }),
      hand('eco', { engine_mode: 'eco' }),
      hand('other', { engine: 'obscura' }),
      hand('paused', { state: 'Paused' }),
      hand('closed', { state: 'Hibernated' }),
      hand('a'), hand('a'), hand('b', { engine: undefined }), hand('c'),
      hand('d'), hand('e'), hand('f'), hand('g'),
    ];
    expect(previewSlots(roster).get('a')).toBe(5);
    expect(previewSlots([hand('   '), hand('h'), hand('h')]).size).toBe(1);
    expect([...previewSlots(roster).keys()]).toEqual(['a', 'b', 'c', 'd', 'e', 'f']);
    expect([...previewSlots(roster.slice(-2)).keys()]).toEqual(['f', 'g']);
    expect(previewSlots([]).size).toBe(0);
  });

  test('waiting preview has no synthetic image and does not connect during static render', () => {
    let calls = 0;
    const view = renderToStaticMarkup(<GridPreview hand={hand('h1')} subscribe={() => {
      calls += 1;
      return () => {};
    }} />);
    expect(calls).toBe(0);
    expect(view).toContain('Waiting for preview');
    expect(view).not.toContain('<img');
  });

  test('uses the grid limits and ignores unrelated and late frames on either transport', () => {
    const seen: unknown[] = [];
    let emit!: Parameters<PreviewSubscription>[2];
    let fail!: Parameters<PreviewSubscription>[3];
    let stops = 0;
    const stop = connectPreview('h1', (id, opts, onFrame, onError) => {
      expect(id).toBe('h1');
      expect(opts).toEqual({ fps: 2, quality: 50, max_width: 640, max_height: 360, profile: 'grid' });
      emit = onFrame;
      fail = onError;
      return () => { stops += 1; };
    }, value => seen.push(value));
    emit(frame({ hand_id: 'h2' }));
    emit(frame());
    emit(frame({ source: 'screenshot', format: 'png' }));
    stop();
    stop();
    fail('late');
    emit(frame());
    expect(stops).toBe(1);
    expect(seen).toEqual([
      { src: 'data:image/jpeg;base64,YWJj', source: 'ws' },
      { src: 'data:image/png;base64,YWJj', source: 'screenshot' },
    ]);
  });

  test('a synchronous error or invalid frame tears down once and clears stale pixels', () => {
    for (const input of [null, frame({ source: 'demo' }), frame({ format: 'svg' }), frame({ data_base64: '' })]) {
      const seen: unknown[] = [];
      let stops = 0;
      const stop = connectPreview('h1', (_, __, onFrame, onError) => {
        onFrame(frame());
        if (input) onFrame(input);
        else onError('private transport detail');
        onFrame(frame());
        return () => { stops += 1; };
      }, value => seen.push(value));
      expect(stops).toBe(1);
      expect(seen).toEqual([{ src: 'data:image/jpeg;base64,YWJj', source: 'ws' }, null]);
      stop();
      expect(stops).toBe(1);
    }
  });

  test('failed construction reports an unavailable preview without exposing error details', () => {
    const seen: unknown[] = [];
    const stop = connectPreview('h1', () => { throw new Error('private'); }, value => seen.push(value));
    expect(seen).toEqual([null]);
    stop();
  });
});
