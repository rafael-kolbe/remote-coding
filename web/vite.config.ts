// Build of the phone's PWA. `npm run dev` proxies the WebSocket to a daemon
// on the default port, so the page can be worked on with hot reload.
import { defineConfig } from "vitest/config";

export default defineConfig({
  build: {
    outDir: "dist",
    emptyOutDir: true,
    // The daemon's CSP allows only same-origin scripts: no inlined chunks.
    assetsInlineLimit: 0,
  },
  server: {
    proxy: {
      "/ws": { target: "ws://127.0.0.1:8084", ws: true },
    },
  },
  test: {
    include: ["src/**/*.test.ts"],
  },
});
