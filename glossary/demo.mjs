#!/usr/bin/env node
// Serves the built dashboard with made-up data, so that the glossary can photograph every state
// without a provider, a sign-in, or a second machine. Requests change nothing.
//
//   node glossary/demo.mjs [port]      then open http://127.0.0.1:47911/?scene=hub
//
// The scene is kept in a cookie, because the dashboard asks for /api/... without the page's query.
import { existsSync } from "node:fs";
import { readFile } from "node:fs/promises";
import { createServer } from "node:http";
import { extname, join, normalize } from "node:path";
import { fileURLToPath } from "node:url";
import { NotFound, scenes } from "./scenes.mjs";

const ui = fileURLToPath(new URL("../src/dashboard/ui/", import.meta.url));
const port = Number(process.argv[2] ?? 47911);
const types = {
  ".css": "text/css",
  ".ico": "image/x-icon",
  ".js": "text/javascript",
  ".svg": "image/svg+xml",
  ".woff2": "font/woff2",
};

function json(response, status, body) {
  response.writeHead(status, { "content-type": "application/json" }).end(JSON.stringify(body));
}

function sceneOf(request, url) {
  const cookie = /(?:^|;\s*)scene=([\w-]+)/.exec(request.headers.cookie ?? "")?.[1];
  const name = url.searchParams.get("scene") ?? cookie ?? "machine";
  return { name, scene: Object.hasOwn(scenes, name) ? scenes[name] : undefined };
}

async function page(response, name, scene) {
  const html = await readFile(join(ui, "dist/index.html"), "utf8");
  response.writeHead(200, { "content-type": "text/html", "set-cookie": `scene=${name}; Path=/` });
  // The hub serves the same page with this attribute.
  response.end(scene.isHub ? html.replace("<body>", '<body data-mode="hub">') : html);
}

async function file(response, path) {
  const root = path.startsWith("/assets/") ? join(ui, "dist") : ui;
  const type = types[extname(path)];
  const body = type && (await readFile(join(root, normalize(path))).catch(() => undefined));
  if (!body) return json(response, 404, { error: { message: "not found" } });
  response.writeHead(200, { "content-type": type }).end(body);
}

function events(response, scene) {
  if (scene.isDisconnected) return json(response, 503, { error: { message: "unavailable" } });
  response.writeHead(200, { "content-type": "text/event-stream", "cache-control": "no-cache" });
  response.write(": connected\n\n");
}

async function api(request, response, path, scene) {
  let text = "";
  for await (const part of request) text += part;
  try {
    const { status = 200, body } = await scene.answer(request.method, path, text ? JSON.parse(text) : {});
    if (status === 204) return response.writeHead(204).end();
    json(response, status, body);
  } catch (error) {
    if (!(error instanceof NotFound)) throw error;
    json(response, 404, { error: { message: error.message } });
  }
}

const server = createServer((request, response) => {
  const url = new URL(request.url, "http://demo");
  const { name, scene } = sceneOf(request, url);
  let work;
  if (!scene) work = json(response, 404, { error: { message: `no scene ${name}` } });
  else if (url.pathname === "/") work = page(response, name, scene);
  else if (url.pathname === "/api/events") work = events(response, scene);
  else if (url.pathname.startsWith("/api/")) work = api(request, response, url.pathname, scene);
  else work = file(response, url.pathname);
  Promise.resolve(work).catch((error) => {
    console.error(error);
    response.destroy();
  });
});

if (!existsSync(join(ui, "dist/index.html"))) {
  console.error("The dashboard is not built. Run `just ui-build` first.");
  process.exit(1);
}
server.on("error", (error) => {
  console.error(error.message);
  process.exit(1);
});
server.listen(port, "127.0.0.1", () => {
  console.log(`http://127.0.0.1:${port}/?scene=machine`);
  console.log(`Scenes: ${Object.keys(scenes).join(", ")}`);
});
