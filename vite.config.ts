import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// @ts-expect-error process is a nodejs global
const host = process.env.TAURI_DEV_HOST;
// @ts-expect-error process is a nodejs global
const targetIsMac: boolean = process.platform === "darwin";
// @ts-expect-error process is a nodejs global
const targetIsWindows: boolean = process.platform === "win32";

// https://vite.dev/config/
export default defineConfig(async () => ({
  plugins: [react()],

  // Keyboard shortcuts follow platform-specific flows (⌘ on macOS, Alt
  // elsewhere; see src/shortcuts.ts) and the window chrome differs per
  // platform (see src/components/MenuBar.tsx). Tauri builds the frontend on
  // the target OS, so the platform is fixed at build time and the other
  // platforms' branches are eliminated from the bundle.
  define: {
    __EDGETERM_MAC__: JSON.stringify(targetIsMac),
    __EDGETERM_WINDOWS__: JSON.stringify(targetIsWindows),
  },

  // Vite options tailored for Tauri development and only applied in `tauri dev` or `tauri build`
  //
  // 1. prevent Vite from obscuring rust errors
  clearScreen: false,
  // 2. tauri expects a fixed port, fail if that port is not available
  server: {
    port: 1420,
    strictPort: true,
    host: host || false,
    hmr: host
      ? {
          protocol: "ws",
          host,
          port: 1421,
        }
      : undefined,
    watch: {
      // 3. tell Vite to ignore watching `src-tauri`
      ignored: ["**/src-tauri/**"],
    },
  },
  build: {
    rollupOptions: {
      output: {
        // fileIcons.ts is lazy-loaded, but its eager SVG glob otherwise creates
        // one 1 MB chunk. Keep each icon group small without emitting one asset
        // file per icon.
        manualChunks(id) {
          const normalizedId = id.replace(/\\/g, "/");
          if (/\/node_modules\/(?:react|react-dom|scheduler)\//.test(normalizedId)) return "react-vendor";
          if (normalizedId.includes("/node_modules/@xterm/")) return "xterm";

          const iconDirectory = "/node_modules/material-icon-theme/icons/";
          const iconDirectoryIndex = normalizedId.indexOf(iconDirectory);
          if (iconDirectoryIndex === -1) return;
          const iconPath = normalizedId
            .slice(iconDirectoryIndex + iconDirectory.length)
            .split("?")[0];
          if (!iconPath.endsWith(".svg")) return;

          let hash = 0;
          for (const character of iconPath) {
            hash = (hash * 31 + character.charCodeAt(0)) >>> 0;
          }
          return `material-icons-${hash % 8}`;
        },
      },
    },
  },
}));
