import { readFileSync } from "node:fs";
import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";

// Una sola fuente para la versión que muestra el pie de la app.
const { version } = JSON.parse(readFileSync(new URL("./package.json", import.meta.url), "utf8")) as {
  version: string;
};

// Puerto fijo: tauri.conf.json apunta a http://localhost:1421 en desarrollo.
export default defineConfig({
  plugins: [react(), tailwindcss()],
  define: { __APP_VERSION__: JSON.stringify(version) },
  clearScreen: false,
  server: {
    port: 1421,
    strictPort: true,
    // Rust se recompila con su propio watcher; Vite no debe vigilarlo.
    watch: { ignored: ["**/src-tauri/**"] },
  },
  build: {
    // WebView2 (Chromium) en Windows.
    target: "chrome110",
  },
});
