import { defineConfig, loadEnv } from 'vite';
import react from '@vitejs/plugin-react';

export default defineConfig(({ mode }) => {
  const env = loadEnv(mode, '.', ['TAURI_', 'VITE_']);
  const host = env.TAURI_DEV_HOST || undefined;

  return {
    plugins: [react()],
    clearScreen: false,
    envPrefix: ['VITE_', 'TAURI_ENV_'],
    server: {
      port: 1420,
      strictPort: true,
      host: host ?? '127.0.0.1',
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
    build: {
      target: 'es2022',
      sourcemap: false,
      outDir: 'dist',
    },
  };
});
