import { svelte } from "@sveltejs/vite-plugin-svelte";
import { defineConfig } from "vite";

export default defineConfig({
  plugins: [svelte()],
  build: {
    // No inline scripts or data: files, because the server's rules refuse them.
    assetsInlineLimit: 0,
    modulePreload: { polyfill: false },
  },
});
