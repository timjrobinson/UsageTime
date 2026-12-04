import preact from "@preact/preset-vite";
import { defineConfig } from "vite";

// `npm run dev` serves the UI with hot reload and forwards API calls to a
// locally running usagetime-server.
export default defineConfig({
  plugins: [preact()],
  build: { outDir: "dist", emptyOutDir: true, chunkSizeWarningLimit: 600 },
  server: { proxy: { "/api": "http://127.0.0.1:7878", "/mcp": "http://127.0.0.1:7878" } },
});
