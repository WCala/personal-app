import { defineConfig, type Plugin, type Connect } from "vite";
import react from "@vitejs/plugin-react";
import fs from "node:fs";
import path from "node:path";

const host = process.env.TAURI_DEV_HOST;

const TYPES: Record<string, string> = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".json": "application/json; charset=utf-8",
  ".svg": "image/svg+xml",
  ".png": "image/png",
  ".md": "text/plain; charset=utf-8",
};

/**
 * Solo per l'anteprima nel browser (senza Tauri): espone su /demo-registry, come se fosse
 * il repository online, la prima cartella indicata in PERSONAL_REGISTRY (la stessa
 * variabile di `npm run tauri dev`). Senza una cartella, l'anteprima vede un catalogo
 * vuoto. Non finisce nella build dell'app.
 *
 * Il server è raggiungibile da ogni pagina aperta nel browser (e dalla rete, con
 * TAURI_DEV_HOST): serve quindi solo ciò che un catalogo pubblica (`index.json`,
 * `catalog.json`, `skills/…`), mai file nascosti come `.git/`, e non segue collegamenti
 * simbolici fuori dalla cartella.
 */
function demoRegistry(): Plugin {
  const folder = (process.env.PERSONAL_REGISTRY ?? "")
    .split(";")
    .map((s) => s.trim())
    // Come l'app (crates/core/src/registry.rs), solo percorsi assoluti.
    .find((s) => path.isAbsolute(s) && fs.existsSync(s) && fs.statSync(s).isDirectory());
  const root = folder ? fs.realpathSync(folder) : null;
  const empty = JSON.stringify({ schema: 1, name: "Catalogo vuoto", skills: [] });
  const serve: Connect.NextHandleFunction = (req, res, next) => {
    let rel: string;
    try {
      rel = decodeURIComponent((req.url ?? "/").split("?")[0]);
    } catch {
      res.statusCode = 400;
      res.end();
      return;
    }
    if (!root) {
      if (rel !== "/index.json") return next();
      res.setHeader("Content-Type", TYPES[".json"]);
      res.setHeader("Cache-Control", "no-cache");
      res.end(empty);
      return;
    }
    const parts = rel.split("/").filter(Boolean);
    const published =
      (parts.length === 1 && (parts[0] === "index.json" || parts[0] === "catalog.json")) ||
      (parts.length > 1 && parts[0] === "skills");
    if (!published || parts.some((p) => p.startsWith(".") || p.includes("\\"))) return next();
    let file: string;
    try {
      file = fs.realpathSync(path.join(root, ...parts));
    } catch {
      return next();
    }
    if (!file.startsWith(root + path.sep) || !fs.statSync(file).isFile()) return next();
    res.setHeader("Content-Type", TYPES[path.extname(file)] ?? "application/octet-stream");
    // I riquadri delle skill hanno origine `null`: per i loro file (font compresi) serve il CORS.
    if (parts[0] === "skills") res.setHeader("Access-Control-Allow-Origin", "*");
    res.setHeader("Cache-Control", "no-cache");
    fs.createReadStream(file).pipe(res);
  };
  return {
    name: "demo-registry",
    configureServer: (server) => void server.middlewares.use("/demo-registry", serve),
    configurePreviewServer: (server) => void server.middlewares.use("/demo-registry", serve),
  };
}

// Only for the browser preview, `npm run dev` or `npm run preview` on their own: not when the
// Tauri CLI runs `dev` for `tauri dev` (it sets TAURI_ENV_PLATFORM), nor when the e2e scripts
// start Vite directly. There the real app is running, and a skill could bring the catalog's
// other skills into its frame from here.
const browserPreview =
  ["dev", "preview"].includes(process.env.npm_lifecycle_event ?? "") && !process.env.TAURI_ENV_PLATFORM;

export default defineConfig({
  plugins: [react(), ...(browserPreview ? [demoRegistry()] : [])],
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    host: host || false,
    hmr: host ? { protocol: "ws", host, port: 1421 } : undefined,
    watch: { ignored: ["**/src-tauri/**", "**/target/**"] },
  },
  preview: { port: 1420, strictPort: true },
  build: { target: "es2022", chunkSizeWarningLimit: 700 },
});
