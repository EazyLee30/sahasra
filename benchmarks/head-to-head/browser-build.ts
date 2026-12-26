import { existsSync } from 'node:fs';
import { resolve } from 'node:path';
import { discoverBinaries, probeVersion } from './mcp_client.ts';

async function buildHash(path: string) {
  const digest = await crypto.subtle.digest('SHA-256', await Bun.file(path).arrayBuffer());
  return Array.from(new Uint8Array(digest), b => b.toString(16).padStart(2, '0')).join('');
}

/** Keep the three browser gates pinned to this checkout unless explicitly overridden.
 * A development binary and an installed release can have identical version strings. */
export async function browserBuild(root: string) {
  const bins = {
    ...discoverBinaries(root),
    sahasraCli: process.env.SAHASRA_BIN ?? resolve(root, 'target/release/sahasra'),
    sahasraDaemon: process.env.SAHASRAD_BIN ?? resolve(root, 'target/release/sahasrad'),
  };
  if (!existsSync(bins.sahasraCli) || !existsSync(bins.sahasraDaemon) || !bins.chromePath) {
    throw new Error('Build local binaries or set SAHASRA_BIN, SAHASRAD_BIN and SAHASRA_CHROMIUM_BIN');
  }
  const metadata = {
    startedAt: new Date().toISOString(), bun: Bun.version, chrome: probeVersion([bins.chromePath]),
    sha256: { cli: await buildHash(bins.sahasraCli), daemon: await buildHash(bins.sahasraDaemon) },
  };
  return { bins, metadata };
}
