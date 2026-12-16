import { mkdirSync, mkdtempSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';

type Suite = 'B1' | 'B2' | 'B3' | 'B4' | 'B5';
type Adapter = 'Sahasra full' | 'Sahasra eco' | 'Playwright MCP' | 'Chrome DevTools MCP' | 'agent-browser';
interface PageCheck {
  adapter: Adapter;
  page: number;
  total: number;
}

class PageCheckError extends Error {
  constructor(readonly check: PageCheck, cause: unknown) {
    super(`B5 ${check.adapter} page ${check.page}/${check.total} failed. ${String(cause)}`, { cause });
  }
}

export async function checkB5Page<T>(
  adapter: Adapter, index: number, total: number, read: () => Promise<T>,
): Promise<T> {
  try {
    return await read();
  } catch (cause) {
    throw new PageCheckError({ adapter, page: index + 1, total }, cause);
  }
}

/**
 * Only completed suites can be compared. On failure preserve them separately,
 * outside the measured intervals, without serializing error text or the failed row.
 */
export function comparisonProgress(metadata: { suites: readonly string[] }, outputPrefix: string | null) {
  const completed: Partial<Record<Suite, unknown[]>> = {};
  return async function run<T>(suite: Suite, title: string, measure: () => Promise<T[]>): Promise<T[]> {
    if (!metadata.suites.includes(suite)) return [];
    process.stderr.write(`[h2h] Running ${suite}: ${title}...\n`);
    try {
      const rows = await measure();
      completed[suite] = rows;
      return rows;
    } catch (cause) {
      if (outputPrefix) {
        try {
          const prefix = resolve(outputPrefix);
          mkdirSync(dirname(prefix), { recursive: true });
          const path = join(mkdtempSync(prefix + '.incomplete-'), 'partial.json');
          const diagnostic = {
            status: 'INCOMPLETE', failedSuite: suite,
            failedPage: cause instanceof PageCheckError ? cause.check : undefined,
            metadata, completed,
          };
          writeFileSync(path, JSON.stringify(diagnostic, null, 2) + '\n', 'utf8');
          process.stderr.write(`[h2h] Incomplete comparison saved to ${path}\n`);
        } catch (writeError) {
          process.stderr.write(`[h2h] Could not save incomplete comparison. ${String(writeError)}\n`);
        }
      }
      throw cause;
    }
  };
}
