/**
 * Pure statistical and token-estimation utilities for Sahasra benchmarks.
 *
 * Zero external runtime dependencies.
 */

export interface StatisticalSummary {
  count: number;
  min: number;
  max: number;
  mean: number;
  p50: number;
  p95: number;
  p99: number;
  stddev: number;
}

/**
 * Human-readable label for the offline BPE-like token estimator so reports
 * remain explicit about offline approximation vs `tiktoken o200k_base`.
 */
export const OFFLINE_TOKENIZER_LABEL =
  'approx-bpe-4char-offline (deterministic offline approximation of tiktoken o200k_base)';

/**
 * Computes the p-th percentile (0..100) using linear interpolation (R-7 method)
 * over a finite, ascending-sorted copy of `sortedValues`.
 *
 * Returns `0` when the input contains no finite numbers.
 */
export function percentile(sortedValues: readonly number[], p: number): number {
  const clean = sortedValues.filter((value) => Number.isFinite(value));
  if (clean.length === 0) {
    return 0;
  }

  const sorted = [...clean].sort((a, b) => a - b);
  if (sorted.length === 1) {
    return sorted[0] ?? 0;
  }

  const clampedP = Number.isFinite(p) ? Math.min(100, Math.max(0, p)) : 0;
  const rank = (clampedP / 100) * (sorted.length - 1);
  const lowerIndex = Math.floor(rank);
  const upperIndex = Math.ceil(rank);

  const lower = sorted[lowerIndex] ?? 0;
  const upper = sorted[upperIndex] ?? lower;
  if (lowerIndex === upperIndex) {
    return lower;
  }

  const weight = rank - lowerIndex;
  return lower + (upper - lower) * weight;
}

/**
 * Computes count, min, max, arithmetic mean, p50/p95/p99 percentiles, and
 * population standard deviation over finite values in `samples`.
 *
 * Returns an all-zero summary when `samples` has no finite numbers.
 */
export function summarizeSamples(samples: readonly number[]): StatisticalSummary {
  const clean = samples.filter((value) => Number.isFinite(value));
  if (clean.length === 0) {
    return {
      count: 0,
      min: 0,
      max: 0,
      mean: 0,
      p50: 0,
      p95: 0,
      p99: 0,
      stddev: 0,
    };
  }

  const sorted = [...clean].sort((a, b) => a - b);
  const count = sorted.length;
  const min = sorted[0] ?? 0;
  const max = sorted[count - 1] ?? 0;

  let sum = 0;
  for (const value of sorted) {
    sum += value;
  }
  const mean = sum / count;

  let squaredDiffSum = 0;
  for (const value of sorted) {
    const diff = value - mean;
    squaredDiffSum += diff * diff;
  }
  const stddev = Math.sqrt(squaredDiffSum / count);

  return {
    count,
    min,
    max,
    mean,
    p50: percentile(sorted, 50),
    p95: percentile(sorted, 95),
    p99: percentile(sorted, 99),
    stddev,
  };
}

/**
 * Computes percentage token reduction from `baselineTokens` to `compressedTokens`.
 *
 * Returns `0` when `baselineTokens <= 0` or inputs are non-finite.
 * Preserves negative values if `compressedTokens > baselineTokens` so regressions
 * are never silently masked.
 */
export function tokenReductionPct(baselineTokens: number, compressedTokens: number): number {
  if (
    !Number.isFinite(baselineTokens) ||
    !Number.isFinite(compressedTokens) ||
    baselineTokens <= 0
  ) {
    return 0;
  }

  return ((baselineTokens - compressedTokens) / baselineTokens) * 100;
}

const TOKEN_CHUNK_PATTERN =
  /[A-Za-z0-9]+|[\u4e00-\u9fff\u3040-\u30ff\uac00-\ud7af]|[^\sA-Za-z0-9]+|\n+/gu;

/**
 * Deterministic, zero-dependency approximate BPE-like token estimator.
 *
 * Splits text into alphanumeric subwords (~4 chars/token heuristic for words > 5 chars),
 * CJK ideographs (1 token each), punctuation/markup clusters (~2 chars/token), and
 * newline delimiters.
 *
 * IMPORTANT: This is an offline deterministic approximation intended for reproducible
 * zero-dependency harness benchmarks; official publication runs for BG-04 should also
 * cross-check with `tiktoken` (`o200k_base`) as noted in
 * `docs/04-project-plan-and-roadmap.md` §4.2.
 */
export function estimateTokens(text: string): number {
  if (text.length === 0) {
    return 0;
  }

  let total = 0;
  const matches = text.match(TOKEN_CHUNK_PATTERN);
  if (!matches) {
    return 0;
  }

  for (const chunk of matches) {
    if (chunk.startsWith('\n')) {
      total += chunk.length;
      continue;
    }

    const firstCode = chunk.charCodeAt(0);
    const isAsciiAlphaNum =
      (firstCode >= 48 && firstCode <= 57) ||
      (firstCode >= 65 && firstCode <= 90) ||
      (firstCode >= 97 && firstCode <= 122);

    if (isAsciiAlphaNum) {
      total += chunk.length <= 5 ? 1 : Math.ceil(chunk.length / 4);
    } else if (
      (firstCode >= 0x4e00 && firstCode <= 0x9fff) ||
      (firstCode >= 0x3040 && firstCode <= 0x30ff) ||
      (firstCode >= 0xac00 && firstCode <= 0xd7af)
    ) {
      total += chunk.length;
    } else {
      total += Math.ceil(chunk.length / 2);
    }
  }

  return total;
}
