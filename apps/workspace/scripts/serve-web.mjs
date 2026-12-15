import { createReadStream } from "node:fs";
import { stat } from "node:fs/promises";
import { createServer } from "node:http";
import { extname, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("../packages/app/dist", import.meta.url));
const port = Number(process.env.PILSNER_WEB_PORT ?? 8081);
const mime = {
  ".html": "text/html; charset=utf-8", ".js": "text/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8", ".json": "application/json", ".svg": "image/svg+xml",
  ".png": "image/png", ".woff": "font/woff", ".woff2": "font/woff2", ".wasm": "application/wasm",
};
if (!(await stat(resolve(root, "index.html"))).isFile()) throw new Error("Build the workspace first.");
const server = createServer(async (req, res) => {
  if (req.method !== "GET" && req.method !== "HEAD") {
    res.writeHead(405, { allow: "GET, HEAD" }).end();
    return;
  }
  try {
    const pathname = decodeURIComponent(new URL(req.url, "http://localhost").pathname);
    let path = resolve(root, `.${pathname}`);
    if (path !== root && !path.startsWith(`${root}${sep}`)) {
      res.writeHead(404).end();
      return;
    }
    const info = await stat(path).catch(() => null);
    if (!info?.isFile()) {
      if (extname(pathname)) {
        res.writeHead(404).end();
        return;
      }
      path = resolve(root, "index.html");
    }
    const headers = { "content-type": mime[extname(path)] ?? "application/octet-stream",
      "x-content-type-options": "nosniff" };
    res.writeHead(200, headers);
    if (req.method === "HEAD") res.end();
    else createReadStream(path).on("error", (error) => res.destroy(error)).pipe(res);
  } catch {
    res.writeHead(400).end();
  }
}).listen(port, "127.0.0.1");
server.on("listening", () => {
  const { port } = server.address();
  console.log(`Pilsner workspace: http://127.0.0.1:${port}`);
  process.send?.({ port });
});
