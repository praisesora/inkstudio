import { defineConfig, type EnvironmentModuleNode, type Plugin } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";
import process from "node:process";
// @ts-expect-error type error without @types/node package
import { fileURLToPath } from "node:url";
// @ts-expect-error type error without @types/node package
import { readFileSync } from "node:fs";

const host = process.env.TAURI_DEV_HOST;

// Prevent WebView2's disk cache from serving stale/corrupted 304 Not Modified entries
// for dev HTML or source modules (e.g. after a hard process kill during `tauri dev`).
function noCacheDevAssets(): Plugin {
  return {
    name: "ink-studio-no-cache-dev-assets",
    configureServer(server) {
      server.middlewares.use((req, res, next) => {
        const urlPath = (req.url ?? "").split("?")[0];
        if (
          urlPath === "/" ||
          urlPath.endsWith(".html") ||
          urlPath.startsWith("/src/") ||
          urlPath.startsWith("/@")
        ) {
          delete req.headers["if-none-match"];
          delete req.headers["if-modified-since"];
          const origSetHeader = res.setHeader.bind(res);
          res.setHeader = ((name: string, value: number | string | readonly string[]) => {
            const lower = name.toLowerCase();
            if (lower === "etag") return res;
            if (lower === "cache-control") {
              return origSetHeader(name, "no-store");
            }
            return origSetHeader(name, value);
          }) as typeof res.setHeader;
          origSetHeader("Cache-Control", "no-store");
        }
        next();
      });
    },
  };
}

// Replacing a store in a running window leaves parts of the app on the old one, and buttons stop
// working. Reload the window when a change would do that. Components are still replaced in place.
function reloadWhenStoresChange(): Plugin {
  return {
    name: "ink-studio-reload-when-stores-change",
    hotUpdate({ modules, server }) {
      if (this.environment.name !== "client") return;
      const seen = new Set<EnvironmentModuleNode>();
      const queue = [...modules];
      for (const mod of queue) {
        if (seen.has(mod)) continue;
        seen.add(mod);
        if (mod.file?.includes("/src/stores/")) {
          server.config.logger.info("stores changed, reloading the window", { timestamp: true });
          this.environment.hot.send({ type: "full-reload" });
          return [];
        }
        // The update stops at a component, whatever uses it keeps running
        if (!mod.isSelfAccepting) queue.push(...mod.importers);
      }
    },
  };
}

// MediaPipe, which finds the hand for the hand scanner, reports its usage to Google and has no switch
// for that. Ink Studio promises no telemetry, so the function that sends the reports is emptied. The
// build stops if a new version of the package looks different.
function mediapipeWithoutReports(): Plugin {
  const SEND = "async send(t,e,r){";
  const ADDRESS = "https://odml.pa.googleapis.com/v1/log";
  return {
    name: "ink-studio-mediapipe-without-reports",
    transform(code, id) {
      if (!/@mediapipe\/tasks-vision\/vision_bundle\.mjs/.test(id.replaceAll("\\", "/"))) return;
      if (code.split(SEND).length !== 2 || code.split(ADDRESS).length !== 2) {
        this.error("The usage reports of @mediapipe/tasks-vision have moved. Find and disable them first.");
      }
      return { code: code.replace(SEND, `${SEND}return e?.();`).replace(ADDRESS, ""), map: null };
    },
    generateBundle(_options, bundle) {
      for (const file of Object.values(bundle)) {
        // Workers come as finished files
        if (!file.fileName.endsWith(".js")) continue;
        const code =
          file.type === "chunk"
            ? file.code
            : typeof file.source === "string"
              ? file.source
              : new TextDecoder().decode(file.source);
        if (code.includes(ADDRESS)) {
          this.error(`${file.fileName} still sends usage reports of MediaPipe`);
        }
      }
      // Its license asks for both texts to come with the app
      for (const name of ["LICENSE", "NOTICE"]) {
        const file = new URL(`./node_modules/@mediapipe/tasks-vision/${name}`, import.meta.url);
        this.emitFile({ type: "asset", fileName: `licenses/mediapipe/${name}.txt`, source: readFileSync(file) });
      }
    },
  };
}

// https://vite.dev/config/
export default defineConfig(() => ({
  plugins: [noCacheDevAssets(), reloadWhenStoresChange(), mediapipeWithoutReports(), react(), tailwindcss()],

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
      // 3. tell Vite to ignore watching Rust workspace crates & Cargo build artifacts
      ignored: ["**/src-tauri/**", "**/crates/**", "**/target/**"],
    },
  },
  worker: { plugins: () => [mediapipeWithoutReports()] },
  // Prebundled packages skip the plugins above
  optimizeDeps: { exclude: ["@mediapipe/tasks-vision"] },
  build: {
    chunkSizeWarningLimit: 1000,
    rolldownOptions: {
      input: {
        main: fileURLToPath(new URL("./index.html", import.meta.url)),
        splash: fileURLToPath(new URL("./splash.html", import.meta.url)),
        navigator: fileURLToPath(new URL("./navigator.html", import.meta.url)),
      },
      output: {
        manualChunks(id: string) {
          if (id.includes("node_modules/three")) {
            return "vendor-three";
          }
          if (id.includes("node_modules/lucide-react")) {
            return "vendor-icons";
          }
          if (id.includes("node_modules/react") || id.includes("node_modules/react-dom")) {
            return "vendor-react";
          }
        },
      },
    },
  },
}));
