// Loopback-only TLS termination for the packaged-client smoke, never shipped.
const assert = require("node:assert/strict");
const { execFileSync } = require("node:child_process");
const { createHash, X509Certificate } = require("node:crypto");
const { once } = require("node:events");
const { readFileSync, writeFileSync } = require("node:fs");
const { connect } = require("node:net");
const { join } = require("node:path");
const { createServer } = require("node:tls");

async function startLoopbackTls(root, listen, openssl = "/usr/bin/openssl") {
  const target = /^127\.0\.0\.1:([1-9]\d{0,4})$/.exec(listen);
  assert(target && Number(target[1]) <= 65535, "TLS smoke needs a loopback daemon");
  const config = join(root, "tls.cnf");
  const key = join(root, "tls.key");
  const cert = join(root, "tls.crt");
  writeFileSync(config, [
    "[req]", "prompt=no", "distinguished_name=dn", "x509_extensions=extensions",
    "[dn]", "CN=127.0.0.1", "[extensions]", "subjectAltName=IP:127.0.0.1", "",
  ].join("\n"), { mode: 0o600 });
  execFileSync(openssl, ["req", "-new", "-x509", "-newkey", "rsa:2048", "-nodes",
    "-days", "1", "-config", config, "-keyout", key, "-out", cert], { stdio: "pipe", timeout: 15000 });
  const certificate = readFileSync(cert);
  const publicKey = new X509Certificate(certificate).publicKey.export({ type: "spki", format: "der" });
  const pin = createHash("sha256").update(publicKey).digest("base64");
  const sockets = new Set();
  const track = socket => {
    sockets.add(socket);
    socket.once("close", () => sockets.delete(socket));
  };
  const proxy = createServer({ key: readFileSync(key), cert: certificate, minVersion: "TLSv1.2" }, client => {
    const upstream = connect({ host: "127.0.0.1", port: Number(target[1]) });
    track(upstream);
    client.on("error", () => upstream.destroy());
    upstream.on("error", () => client.destroy());
    client.once("close", () => upstream.destroy());
    upstream.once("close", () => client.destroy());
    client.pipe(upstream);
    upstream.pipe(client);
  });
  proxy.on("connection", track);
  const ready = once(proxy, "listening");
  proxy.listen({ host: "127.0.0.1", port: 0 });
  await ready;
  return {
    port: proxy.address().port,
    pin,
    close: () => new Promise((resolve, reject) => {
      proxy.close(error => error ? reject(error) : resolve());
      for (const socket of sockets) socket.destroy();
    }),
  };
}

module.exports = { startLoopbackTls };
