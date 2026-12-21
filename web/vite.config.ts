import { fileURLToPath } from 'node:url';
import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';

// `vite build --mode demo` builds the recorded replay demo served at /demo/ on the landing site.
// It swaps the API client's fetch for src/demo/transport.ts; normal builds fold that branch away.
export default defineConfig(({ mode }) => {
  // `vite build --mode play` builds the WebAssembly playground served at /play/: the demo layer
  // with crates/iceage-playground (wasm-bindgen output in pkg/web) as its transport.
  const play = mode === 'play';
  const demo = mode === 'demo' || play;
  return {
    plugins: [
      react(),
      {
        // Demo builds start in the light theme; set it in the HTML too, so there is no dark flash.
        name: 'iceage-demo-theme',
        transformIndexHtml: (html: string) =>
          demo ? html.replace('data-theme="dark"', 'data-theme="light"') : html,
      },
    ],
    base: play ? '/play/' : demo ? '/demo/' : '/',
    define: {
      __ICEAGE_DEMO__: JSON.stringify(demo),
      __ICEAGE_PLAY__: JSON.stringify(play),
      __ICEAGE_DEMO_THEME__: JSON.stringify('light'),
    },
    resolve: play
      ? {
          alias: {
            'iceage-playground-wasm': fileURLToPath(
              new URL('../crates/iceage-playground/pkg/web/iceage_playground.js', import.meta.url),
            ),
          },
        }
      : undefined,
    server: {
      port: 5173,
      proxy: {
        '/api': {
          target: 'http://127.0.0.1:18095',
          changeOrigin: true,
        },
      },
    },
    build: {
      outDir: play ? '../site/play' : demo ? '../site/demo' : 'dist',
      emptyOutDir: true,
      sourcemap: false,
    },
  };
});
