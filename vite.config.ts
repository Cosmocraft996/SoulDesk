import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';
import vue from '@vitejs/plugin-vue';
import { fileURLToPath } from 'node:url';
import { gridPatch, readGridSettingsCatalog } from './scripts/desktop-grid-catalog.ts';

export default defineConfig({
  plugins: [react(), vue(), {
    name: 'desktop-grid-settings',
    resolveId(id) { return id === 'virtual:desktop-grid-settings' ? '\0' + id : undefined; },
    load(id) {
      if (id !== '\0virtual:desktop-grid-settings') return;
      this.addWatchFile(gridPatch);
      return 'export default ' + JSON.stringify(readGridSettingsCatalog());
    },
  }],
  server: { port: 1420, strictPort: true, watch: { ignored: ['**/artifacts/**', '**/src-tauri/target/**'] } },
  clearScreen: false,
  build: {
    target: 'es2022',
    assetsInlineLimit: file => file.includes('notification-overlay') ? false : undefined,
    rollupOptions: {
      input: {
        app: fileURLToPath(new URL('./index.html', import.meta.url)),
        island: fileURLToPath(new URL('./island.html', import.meta.url)),
        surface: fileURLToPath(new URL('./surface.html', import.meta.url)),
        detail: fileURLToPath(new URL('./detail.html', import.meta.url)),
      },
    },
  },
});
