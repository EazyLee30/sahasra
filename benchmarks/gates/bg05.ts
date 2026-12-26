import type { SahasraClient } from '../../sdk/typescript/src/index.ts';
import type { MeasuredMetric } from '../gates.ts';
import {
  sampleDualProcessCpuWindow,
  type DualProcessCpuWindowOptions,
  type DualProcessCpuWindowResult,
  type ProcessCpuSampleSummary,
} from '../process_cpu.ts';

export const GRID6_TARGET_HANDS = 6;
const FPS = 2;
const QUALITY = 50;

function round2(value: number): number {
  return Math.round(value * 100) / 100;
}

function processMetric(metric: string, cpu: ProcessCpuSampleSummary, note: string): MeasuredMetric {
  return {
    metric, value: round2(cpu.meanPct), unit: '%', samples: cpu.samples.length,
    p50: round2(cpu.summary.p50), p95: round2(cpu.summary.p95), note,
  };
}

// These sockets belong to the benchmark. Their frames cannot demonstrate that
// any native webview decoded or displayed the same Hands.
export async function observeGridStreams(
  client: Pick<SahasraClient, 'subscribeScreencast'>,
  handIds: readonly string[],
  capReason: string | null,
  options: Omit<DualProcessCpuWindowOptions, 'signal'>,
): Promise<{ metrics: Record<string, MeasuredMetric>; note: string }> {
  const metrics: Record<string, MeasuredMetric> = {};
  const ids = new Set(handIds);
  const skip = 'grid6_desk_cpu_pct left SKIP';
  const roster = `${ids.size}/${GRID6_TARGET_HANDS} hands` + (capReason ? ` (${capReason})` : '');
  if (!ids.size) return { metrics, note: `${skip} because the probe created ${roster}.` };
  if (ids.size !== handIds.length || handIds.some(id => !id.trim())) {
    return { metrics, note: `${skip} because the probe received ${roster} with missing or duplicate IDs.` };
  }

  const streams = new AbortController();
  const sampling = new AbortController();
  let remaining = ids.size;
  let early = 0;
  let errors = 0;
  let rejected = 0;
  let frames = 0;
  let reporting = 0;
  const tasks = handIds.map(async id => {
    let last = -1;
    try {
      const stream = client.subscribeScreencast(id, { fps: FPS, quality: QUALITY, signal: streams.signal });
      for await (const frame of stream) {
        if (streams.signal.aborted) break;
        if (frame.hand_id !== id || !Number.isSafeInteger(frame.seq) || frame.seq <= last ||
            !frame.data_base64.trim() || !(frame.width > 0 && frame.height > 0)) {
          rejected++;
          continue;
        }
        if (last < 0) reporting++;
        last = frame.seq;
        frames++;
      }
      if (!streams.signal.aborted) early++;
    } catch {
      if (!streams.signal.aborted) errors++;
    } finally {
      if (--remaining === 0) sampling.abort();
    }
  });

  const { daemonPid, deskPid } = options;
  const samePid = deskPid !== null && daemonPid === deskPid;
  let cpuWindow: DualProcessCpuWindowResult;
  try {
    cpuWindow = await sampleDualProcessCpuWindow({
      ...options, deskPid: samePid ? null : deskPid, signal: sampling.signal,
    });
  } finally {
    streams.abort();
    await Promise.allSettled(tasks);
  }

  const coverage = `${reporting}/${ids.size} streams with matching frames (${roster}, ` +
    `${frames ? frames + ' frames' : 'yielded 0 frames'} in ${round2(cpuWindow.elapsedMs)} ms, ` +
    `${rejected} rejected, ${early} early close${early === 1 ? '' : 's'}, ${errors} error${errors === 1 ? '' : 's'}, fps=${FPS}, quality=${QUALITY})`;
  metrics.grid6_streams_with_frames = {
    metric: 'grid6_streams_with_frames', value: reporting, unit: 'streams',
    samples: ids.size, note: coverage,
  };
  let daemon = 'No sahasrad CPU samples with matching frames';
  if (frames > 0 && cpuWindow.daemon) {
    const cpu = cpuWindow.daemon;
    daemon = `sahasrad (pid=${cpu.pid}) mean CPU=${round2(cpu.meanPct)}% (${cpu.samples.length} samples)`;
    metrics.grid6_daemon_stream_cpu_pct = processMetric('grid6_daemon_stream_cpu_pct', cpu,
      `${daemon} during the probe with ${coverage}`);
  }

  let desk = 'No sahasra-desk process sample';
  if (samePid) desk = 'The sahasra-desk candidate PID matches the daemon';
  if (cpuWindow.desk) {
    const cpu = cpuWindow.desk;
    desk = `Unverified sahasra-desk candidate (pid=${cpu.pid}) mean CPU=${round2(cpu.meanPct)}% ` +
      `(${cpu.samples.length} samples, single process only)`;
    metrics.desk_candidate_cpu_pct = processMetric('desk_candidate_cpu_pct', cpu, desk);
  }
  return { metrics, note: `${skip} with native rendering unverified. ${desk}. ${coverage}. ${daemon}.` };
}
