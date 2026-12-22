import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";

// Puerto fijo: tauri.conf.json apunta a http://localhost:1420 en desarrollo.
export default defineConfig({
  plugins: [react(), tailwindcss()],
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    // Rust se recompila con su propio watcher; Vite no debe vigilarlo.
    watch: { ignored: ["**/src-tauri/**"] },
  },
  build: {
    // WebView2 (Chromium) en Windows.
    target: "chrome110",
  },
});
