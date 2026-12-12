import { defineConfig, loadEnv, type ProxyOptions } from 'vite';
import react from '@vitejs/plugin-react';

export default defineConfig(({ mode }) => {
  const env = loadEnv(mode, '.', ['TAURI_', 'VITE_']);
  const host = env.TAURI_DEV_HOST || undefined;
  const target = new URL(env.VITE_SAHASRA_DAEMON_URL?.trim() || 'http://127.0.0.1:47821');
  const loopback = (hostname: string) =>
    ['127.0.0.1', 'localhost', '[::1]'].includes(hostname);
  // v1.3.4 serves no CORS headers. Keep browser requests same-origin and
  // forward only to the configured local daemon, never to a request-supplied target.
  const proxy: Record<string, ProxyOptions> | undefined = target.protocol === 'http:' && loopback(target.hostname)
    ? {
        '/v1/': {
          target: target.origin,
          ws: true,
          bypass({ headers }) {
            const { host: authority, origin, 'sec-fetch-site': site } = headers;
            try {
              if (authority && loopback(new URL(`http://${authority}`).hostname) &&
                  (!origin || origin === `http://${authority}`) &&
                  (!site || site === 'same-origin' || site === 'none')) return;
            } catch {
              // Malformed Host headers are rejected as well.
            }
            return false;
          },
        },
      }
    : undefined;

  return {
    plugins: [react()],
    clearScreen: false,
    envPrefix: ['VITE_', 'TAURI_ENV_'],
    server: {
      port: 1420,
      strictPort: true,
      host: host ?? '127.0.0.1',
      proxy,
      hmr: host
        ? {
            protocol: 'ws',
            host,
            port: 1421,
          }
        : undefined,
      watch: {
        ignored: ['**/src-tauri/**'],
      },
    },
    preview: { host: '127.0.0.1', proxy },
    build: {
      target: 'es2022',
      sourcemap: false,
      outDir: 'dist',
    },
  };
});
