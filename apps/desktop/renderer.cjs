const { createReadStream } = require("node:fs");
const { realpath, stat } = require("node:fs/promises");
const { extname, isAbsolute, relative, resolve, sep } = require("node:path");
const { Readable } = require("node:stream");

const scheme = "pilsner-app";
const local = new URL(scheme + "://workspace/");

function desktopRoute(args) {
  const read = (prefix) => {
    const values = args.filter(arg => arg.startsWith(prefix));
    if (values.length !== 1) return null;
    const id = values[0].slice(prefix.length);
    return /^[A-Za-z0-9][A-Za-z0-9_.-]{0,127}$/.test(id) ? id : null;
  };
  const server = read("--open-server=");
  const targets = args.filter(arg => /^--open-(?:agent|workspace)=/.test(arg));
  if (!server || targets.length !== 1) return null;
  const kind = targets[0].startsWith("--open-agent=") ? "agent" : "workspace";
  const id = read(`--open-${kind}=`);
  return id ? `/h/${server}/${kind}/${id}` : null;
}

function matchesRenderer(value, expected) {
  try {
    const url = new URL(value);
    // Node returns the opaque origin "null" for all custom schemes.
    return url.protocol === expected.protocol && url.host === expected.host &&
      !url.username && !url.password;
  } catch {
    return false;
  }
}

function inside(root, path) {
  const name = relative(root, path);
  return name !== ".." && !name.startsWith(".." + sep) && !isAbsolute(name);
}

const types = {
  ".html": "text/html; charset=utf-8", ".js": "text/javascript; charset=utf-8",
  ".mjs": "text/javascript; charset=utf-8", ".css": "text/css; charset=utf-8",
  ".json": "application/json", ".wasm": "application/wasm", ".svg": "image/svg+xml",
  ".png": "image/png", ".jpg": "image/jpeg", ".webp": "image/webp",
  ".woff": "font/woff", ".woff2": "font/woff2", ".ttf": "font/ttf",
};

async function assets(directory) {
  const root = await realpath(directory);
  const index = resolve(root, "index.html");
  if (!(await stat(index)).isFile()) throw new Error("Build the workspace first.");
  const missing = () => new Response(null, { status: 404 });
  return async function respond(request) {
    if (!matchesRenderer(request.url, local)) return missing();
    if (!["GET", "HEAD"].includes(request.method)) {
      return new Response(null, { status: 405, headers: { allow: "GET, HEAD" } });
    }
    try {
      const route = decodeURIComponent(new URL(request.url).pathname);
      if (route.includes("\\") || route.includes("\0")) return missing();
      const path = resolve(root, "." + route);
      if (!inside(root, path)) return missing();
      const isRoute = path === root || !extname(path) || /^\/h\/[^/]+\/(?:agent|workspace)\/[^/]+$/.test(route);
      const file = await realpath(isRoute ? index : path);
      if (!inside(root, file) || !(await stat(file)).isFile()) return missing();
      const body = request.method === "HEAD" ? null : Readable.toWeb(createReadStream(file));
      return new Response(body, { headers: {
        "content-type": types[extname(file)] ?? "application/octet-stream",
        "x-content-type-options": "nosniff",
        "cache-control": "no-store",
      } });
    } catch {
      return missing();
    }
  };
}

module.exports = { desktopRoute, assets, local, matchesRenderer, scheme };
