import { mkdir, rm, writeFile } from "node:fs/promises";
import path from "node:path";
import tailwindPlugin from "bun-plugin-tailwind";

const WEB_ROOT = path.resolve(import.meta.dir, "..");
const DIST_DIR = path.resolve(WEB_ROOT, "../src/dashboard/ui/dist");
const ASSETS_DIR = path.join(DIST_DIR, "assets");
const ENTRY_TSX = path.join(WEB_ROOT, "src/main.tsx");

await rm(DIST_DIR, { recursive: true, force: true });
await mkdir(ASSETS_DIR, { recursive: true });

const result = await Bun.build({
  entrypoints: [ENTRY_TSX],
  outdir: ASSETS_DIR,
  target: "browser",
  format: "esm",
  minify: true,
  banner: `/*! fzf\n${await Bun.file(path.join(WEB_ROOT, "node_modules/fzf/license.txt")).text()} */`,
  sourcemap: "none",
  reactCompiler: true,
  external: ["/fonts/*"],
  plugins: [tailwindPlugin],
  naming: {
    entry: "app.[ext]",
    chunk: "[name]-[hash].[ext]",
    asset: "[name].[ext]",
  },
  define: {
    "process.env.NODE_ENV": JSON.stringify("production"),
  },
});

for (const log of result.logs) {
  console.error(log);
}

if (!result.success) {
  process.exit(1);
}

const html = `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="referrer" content="no-referrer">
<title>agent-auth dashboard</title>
<link rel="icon" type="image/svg+xml" href="/favicon.svg">
<link rel="icon" href="/favicon.ico" sizes="any">
<link rel="preload" href="/fonts/maple-mono-7.9-400.woff2" as="font" type="font/woff2" crossorigin>
<link rel="preload" href="/fonts/maple-mono-7.9-600.woff2" as="font" type="font/woff2" crossorigin>
<link rel="stylesheet" href="/assets/app.css">
</head>
<body>
<div id="root"></div>
<script type="module" src="/assets/app.js"></script>
</body>
</html>
`;

await writeFile(path.join(DIST_DIR, "index.html"), html, "utf8");
console.log(`Built dashboard UI into ${DIST_DIR}`);
