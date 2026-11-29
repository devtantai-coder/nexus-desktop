import { resolve } from "node:path";
import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";

const root = __dirname;
const packages = resolve(root, "../../packages");

const alias: Record<string, string> = {
  "@nexus/shared/constants": resolve(packages, "shared/src/constants.ts"),
  "@nexus/shared": resolve(packages, "shared/src/index.ts"),
  "@nexus/core": resolve(packages, "core/src/index.ts"),
};

export default defineConfig({
  root: resolve(root, "src/renderer"),
  plugins: [react(), tailwindcss()],
  resolve: { alias, dedupe: ["react", "react-dom"] },
  build: {
    outDir: resolve(root, "dist/renderer"),
    emptyOutDir: true,
    minify: true,
    cssMinify: true,
    rollupOptions: {
      input: resolve(root, "src/renderer/index.html"),
    },
  },
  server: { port: 5273 },
});