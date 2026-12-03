import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// Tauri dev server: fixed port 1420 with strictPort so `devUrl` always matches.
export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
  },
  build: {
    outDir: "dist",
    rolldownOptions: {
      output: {
        // Keep the Markdown pipeline in its own cacheable static chunk.
        // Use the installed Rolldown API, not Rollup's manualChunks object.
        codeSplitting: {
          groups: [
            {
              name: "markdown",
              test: /[\\/]node_modules[\\/](react-markdown|remark-gfm)[\\/]/,
              includeDependenciesRecursively: true,
            },
          ],
        },
      },
    },
  },
});
