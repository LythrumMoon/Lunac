import { resolve } from "node:path";
import react from "@vitejs/plugin-react";
import { defineConfig } from "vitest/config";

/** Coarse vendor chunk families. Order matters: first match wins. */
const VENDOR_CHUNKS: ReadonlyArray<{ chunk: string; packages: readonly string[] }> = [
  { chunk: "vendor-monaco", packages: ["monaco-editor"] },
  { chunk: "vendor-xterm", packages: ["@xterm/"] },
  { chunk: "vendor-react", packages: ["react", "react-dom", "scheduler"] },
];

/**
 * Coarse-grained vendor splitting: only the three heavy library families leave
 * the entry chunk; business code stays together so the browser does not pay for
 * dozens of tiny requests.
 */
function manualChunkFor(id: string): string | undefined {
  const normalized = id.replace(/\\/g, "/");
  const marker = "/node_modules/";
  // Last index wins: nested `node_modules/a/node_modules/react` maps to `react`.
  const index = normalized.lastIndexOf(marker);
  if (index < 0) {
    return undefined;
  }
  const specifier = normalized.slice(index + marker.length);
  for (const group of VENDOR_CHUNKS) {
    for (const pkg of group.packages) {
      const matches = pkg.endsWith("/")
        ? specifier.startsWith(pkg)
        : specifier === pkg || specifier.startsWith(`${pkg}/`);
      if (matches) {
        return group.chunk;
      }
    }
  }
  return undefined;
}

export default defineConfig({
  root: __dirname,
  base: "./",
  plugins: [react()],
  server: {
    proxy: {
      "/api": "http://127.0.0.1:18789",
      "/health": "http://127.0.0.1:18789",
      "/ws": { target: "ws://127.0.0.1:18789", ws: true },
    },
  },
  build: {
    outDir: resolve(__dirname, "dist/renderer"),
    emptyOutDir: true,
    rollupOptions: {
      input: resolve(__dirname, "index.html"),
      output: {
        manualChunks: (id: string) => manualChunkFor(id),
      },
    },
  },
  test: {
    environment: "node",
    include: ["tests/**/*.test.{ts,tsx}"],
  },
});
