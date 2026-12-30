import { defineConfig } from 'vite'

export default defineConfig({
  build: {
    // Tauri CSP forbids data: URLs in img-src; emit SVG logos as standalone 'self' files.
    assetsInlineLimit: 0,
  },
})
