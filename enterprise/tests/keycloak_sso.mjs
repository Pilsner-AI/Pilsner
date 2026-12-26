// Run with meshify-run against a built Enterprise binary and the pinned local image.
import assert from "node:assert/strict";
import { execFile, spawn } from "node:child_process";
import { createHash, generateKeyPairSync, randomBytes, sign, X509Certificate } from "node:crypto";
import { chmod, mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { request as httpRequest } from "node:http";
import { createServer as httpsServer, request as httpsRequest } from "node:https";
import { createRequire } from "node:module";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { setTimeout as pause } from "node:timers/promises";
import { promisify } from "node:util";
import { inflateRawSync } from "node:zlib";

const image = "quay.io/keycloak/keycloak@sha256:9409c59bdfb65dbffa20b11e6f18b8abb9281d480c7ca402f51ed3d5977e6007";
assert.ok(process.argv[2], "Pass the compiled pilsner-enterprise executable");
assert.ok(process.env.PILSNER_BUILD_SLOT, "Use the Meshify storage launcher");
assert.equal(process.env.DOCKER_HOST, "unix:///srv/meshify/.meshify-work/cache/pilsner/docker/run/docker.sock");
const binary = resolve(process.argv[2]);
const { chromium } = createRequire(import.meta.url)(process.env.PILSNER_PLAYWRIGHT_MODULE ?? "playwright");
const run = promisify(execFile);
process.umask(0o077);
const temp = await mkdtemp(join(tmpdir(), "pilsner-keycloak-"));
const name = "pilsner-sso-" + randomBytes(8).toString("hex");
const org = "keycloak-fixture";
const realm = "pilsner";
const clientId = "pilsner-enterprise";
const root = "/v1/organizations/" + org;
const oidc = "oidc";
const saml = "saml";
const provider = (protocol) => "local-keycloak-" + protocol;
const callback = (protocol) => root + "/sso/" + provider(protocol) + "/" + protocol;
const spEntityId = "urn:pilsner:keycloak:saml";
const samlEndpoint = "/realms/" + realm + "/protocol/saml";
const session = root + "/sso/session";
const scim = root + "/scim/v2";
const keyId = "keycloak-fixture";
const administrator = randomBytes(32).toString("hex");
const secret = randomBytes(32).toString("hex");
const password = randomBytes(32).toString("hex");
const linked = { id: "bb4210c3-5021-4b31-962c-af92d92259d4", username: "subject-link" };
const unlinked = { id: "7a428ec8-cef1-423e-960a-b71b654a1fa7", username: "same-name" };
const backend = { keycloak: 0, app: 0 };
const servers = [];
const trust = join(temp, "trust.json");
const credentials = join(temp, "credentials.json");
const sso = join(temp, "sso.json");
const ca = join(temp, "ca.pem");
const database = join(temp, "management.sqlite");
const env = { HOME: temp, TMPDIR: temp, LANG: "C.UTF-8", PATH: "/usr/bin:/bin" };
let created = false;
let service;
let serviceClosed;
let browser;

async function local(command, args, options = {}) {
  return run(command, args, { cwd: temp, timeout: 25_000, ...options });
}

async function docker(...args) {
  return (await local("docker", args)).stdout.trim();
}

async function privateJson(file, object) {
  await writeFile(file, JSON.stringify(object), { mode: 0o600, flag: "wx" });
}

async function provisionLicense() {
  const { privateKey, publicKey } = generateKeyPairSync("ed25519");
  const key = publicKey.export({ format: "der", type: "spki" }).subarray(-32).toString("hex");
  await privateJson(trust, { license_keys: { [keyId]: key }, policy_keys: { [keyId]: key } });
  await privateJson(credentials, [{ organization_id: org, role: "administrator",
    token_sha256: createHash("sha256").update(administrator).digest("hex") }]);
  const now = Math.floor(Date.now() / 1000);
  const payload = Buffer.from(JSON.stringify({
    schema: 1, license_id: "keycloak-test", organization_id: org, revision: 1,
    not_before: now - 60, expires_at: now + 900, max_machines: 1,
    machine_ids: ["keycloak-test-host"], revoked: false,
  }));
  const message = Buffer.concat([Buffer.from("pilsner-enterprise/license/v1\0" + keyId + "\0"), payload]);
  const license = join(temp, "license.json");
  await privateJson(license, {
    key_id: keyId, payload: payload.toString("base64url"),
    signature: sign(null, message, privateKey).toString("base64url"),
  });
  await local(binary, ["--db", database, "--trust-file", trust, "install-license", org, license], { env });
}

async function testTls() {
  await local("openssl", ["req", "-x509", "-new", "-newkey", "ec",
    "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes", "-days", "1",
    "-subj", "/CN=Pilsner local test CA", "-addext", "basicConstraints=critical,CA:TRUE",
    "-addext", "keyUsage=critical,keyCertSign", "-keyout", "ca.key", "-out", ca]);
  await local("openssl", ["req", "-new", "-newkey", "ec",
    "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes",
    "-subj", "/CN=Loopback SSO", "-keyout", "tls.key", "-out", "tls.csr"]);
  await writeFile(join(temp, "tls.ext"), [
    "subjectAltName=IP:127.0.0.1,IP:127.0.0.2", "basicConstraints=critical,CA:FALSE",
    "keyUsage=critical,digitalSignature", "extendedKeyUsage=serverAuth", "",
  ].join("\n"));
  await local("openssl", ["x509", "-req", "-in", "tls.csr", "-CA", ca, "-CAkey", "ca.key",
    "-CAcreateserial", "-days", "1", "-extfile", "tls.ext", "-out", "tls.pem"]);
  return {
    key: await readFile(join(temp, "tls.key")),
    cert: await readFile(join(temp, "tls.pem")),
  };
}

// Only the proxies receive browser traffic; both backends bind to loopback-facing ports.
async function proxy(ip, target, tls) {
  const server = httpsServer(tls, (request, response) => {
    const upstream = httpRequest({
      hostname: "127.0.0.1", port: backend[target], method: request.method, path: request.url,
      headers: {
        ...request.headers,
        "x-forwarded-host": request.headers.host,
        "x-forwarded-port": String(server.address().port),
        "x-forwarded-proto": "https",
      },
    }, (result) => {
      response.writeHead(result.statusCode, result.headers);
      result.pipe(response);
    });
    upstream.on("error", () => response.writeHead(502).end());
    request.pipe(upstream);
  });
  await new Promise((ok, fail) => server.once("error", fail).listen(0, ip, ok));
  servers.push(server);
  return "https://" + ip + ":" + server.address().port;
}

async function getText(url, caBundle) {
  return new Promise((ok, fail) => {
    const req = httpsRequest(url, { ca: caBundle, timeout: 1000 }, async (response) => {
      try {
        assert.equal(response.statusCode, 200);
        const chunks = [];
        for await (const chunk of response) chunks.push(chunk);
        ok(Buffer.concat(chunks).toString("utf8"));
      } catch (error) {
        fail(error);
      }
    });
    req.on("timeout", () => req.destroy(new Error("Timed out")));
    req.on("error", fail);
    req.end();
  });
}

async function ready(label, check, tries = 180) {
  for (let attempt = 0; attempt < tries; attempt += 1) {
    try {
      const result = await check();
      if (result) return result;
    } catch {
      // Startup connections are expected to fail until the service listens.
    }
    await pause(500);
  }
  throw new Error(label + " did not become ready");
}

async function freePort() {
  const probe = createServer();
  await new Promise((ok, fail) => probe.once("error", fail).listen(0, "127.0.0.1", ok));
  const port = probe.address().port;
  await new Promise((ok) => probe.close(ok));
  return port;
}

async function startKeycloak(idp, origin) {
  const imports = join(temp, "import");
  await mkdir(imports);
  await chmod(imports, 0o755);
  const realmFile = join(imports, "pilsner-realm.json");
  await writeFile(realmFile, JSON.stringify({
    realm, enabled: true, sslRequired: "all",
    clients: [{
      clientId, enabled: true, protocol: "openid-connect", publicClient: false,
      secret, clientAuthenticatorType: "client-secret", standardFlowEnabled: true,
      directAccessGrantsEnabled: false, redirectUris: [origin + callback(oidc)],
      defaultClientScopes: ["profile", "email"],
      attributes: { "pkce.code.challenge.method": "S256" },
    }, {
      clientId: spEntityId, enabled: true, protocol: "saml",
      redirectUris: [origin + callback(saml)],
      attributes: {
        "saml.force.post.binding": "true", "saml.server.signature": "true",
        "saml.assertion.signature": "true", "saml.client.signature": "false",
        "saml.signature.algorithm": "RSA_SHA256", "saml_name_id_format": "username",
        "saml.force.name.id.format": "true", "saml_assertion_consumer_url_post": origin + callback(saml),
      },
    }],
    users: [linked, unlinked].map((account) => ({
      ...account, enabled: true, emailVerified: true,
      firstName: "Synthetic", lastName: "Account", email: account.username + "@fixture.invalid",
      credentials: [{ type: "password", value: password, temporary: false }],
    })),
  }));
  await chmod(realmFile, 0o644);
  // Docker copies this restricted test directory into the disposable image as root.
  await docker("image", "inspect", image);
  // The private engine has no bridge. Keycloak listens on an ephemeral host loopback port.
  backend.keycloak = await freePort();
  await docker("create", "--pull", "never", "--name", name, "--label", "pilsner.fixture=keycloak-sso",
    "--cap-drop", "ALL", "--security-opt", "no-new-privileges", "--network", "host",
    "--env", "JAVA_OPTS_KC_HEAP=-Xms128m -Xmx512m",
    image, "start-dev", "--import-realm", "--hostname", idp, "--proxy-headers", "xforwarded",
    "--http-host", "127.0.0.1", "--http-port", String(backend.keycloak));
  created = true;
  await docker("cp", imports, name + ":/opt/keycloak/data");
  await docker("start", name);
  const caBundle = await readFile(ca);
  const issuer = idp + "/realms/" + realm;
  const info = JSON.parse(await ready("Keycloak OIDC HTTPS discovery",
    () => getText(issuer + "/.well-known/openid-configuration", caBundle)));
  assert.equal(info.issuer, issuer);
  for (const key of ["jwks_uri", "authorization_endpoint", "token_endpoint"]) {
    assert.equal(new URL(info[key]).origin, idp);
  }
  const jwks = JSON.parse(await getText(info.jwks_uri, caBundle));
  assert.ok(jwks.keys.some((key) => key.kty === "RSA" && key.use === "sig"));
  const idpSsoUrl = idp + samlEndpoint;
  const metadata = await getText(idpSsoUrl + "/descriptor", caBundle);
  assert.ok(metadata.includes('entityID="' + issuer + '"'));
  assert.ok(metadata.includes('Location="' + idpSsoUrl + '"'));
  const signingKeys = [...metadata.matchAll(/<(?:[\w-]+:)?KeyDescriptor\b[^>]*\buse="signing"[^>]*>(.*?)<\/(?:[\w-]+:)?KeyDescriptor>/gs)];
  const certificates = signingKeys.map(([, entry]) => {
    const [, base64] = entry.match(/<(?:[\w-]+:)?X509Certificate>([\sA-Za-z0-9+/=]+)<\//) ?? [];
    assert.ok(base64, "Keycloak signing certificate in SAML metadata");
    new X509Certificate(Buffer.from(base64, "base64"));
    return base64.replace(/\s/g, "");
  });
  assert.ok(certificates.length > 0);
  await privateJson(sso, [{
    organization_id: org, id: provider(oidc), protocol: {
      protocol: oidc, issuer, authorization_url: info.authorization_endpoint,
      token_url: info.token_endpoint, redirect_url: origin + callback(oidc),
      client_id: clientId, client_secret: secret, jwks,
    },
  }, {
    organization_id: org, id: provider(saml), protocol: {
      protocol: saml, idp_entity_id: issuer, idp_sso_url: idpSsoUrl,
      sp_entity_id: spEntityId, acs_url: origin + callback(saml), idp_certificates: certificates,
    },
  }]);
  console.log("PASS Keycloak 26.4.7 OIDC discovery and SAML metadata over HTTPS");
}

async function startEnterprise(origin, usePrivateCa = true) {
  backend.app = await freePort();
  service = spawn(binary, ["--db", database, "--trust-file", trust, "serve",
    "--listen", "127.0.0.1:" + backend.app, "--credentials-file", credentials,
    "--sso-file", sso, ...(usePrivateCa ? ["--sso-ca-file", ca] : [])], { cwd: temp, env, stdio: "inherit" });
  serviceClosed = new Promise((ok) => service.once("close", ok));
  await ready("Enterprise HTTPS console", async () => {
    if (service.exitCode !== null) return false;
    return (await getConsole(origin)) === 200;
  }, 40);
}

async function stopEnterprise() {
  if (service && service.exitCode === null && service.signalCode === null) {
    service.kill("SIGTERM");
    await serviceClosed;
  }
}

async function getConsole(origin) {
  const caBundle = await readFile(ca);
  return new Promise((ok, fail) => {
    const req = httpsRequest(origin + "/console", { ca: caBundle, timeout: 1000 }, (response) => {
      response.resume();
      ok(response.statusCode);
    });
    req.on("timeout", () => req.destroy());
    req.on("error", fail);
    req.end();
  });
}

async function login(context, origin, idp, account, protocol = oidc, malformed = false) {
  const page = await context.newPage();
  await page.goto(origin + "/console");
  const form = page.locator("#sso");
  await form.getByLabel("Organization").fill(org);
  await form.getByLabel("SSO provider").fill(provider(protocol));
  const authorizationPath = protocol === oidc ? "/realms/" + realm + "/protocol/openid-connect/auth" : samlEndpoint;
  const query = page.waitForResponse((response) => new URL(response.url()).origin === idp &&
    new URL(response.url()).pathname === authorizationPath);
  await form.getByRole("button", { name: "Sign in with SSO" }).click();
  const params = new URL((await query).url()).searchParams;
  const state = (await context.cookies(origin)).find((cookie) => cookie.name === "pilsner_sso_state");
  assert.ok(state?.secure && state.httpOnly && state.sameSite === "None");

  const callbackUrl = origin + callback(protocol);
  let requestId;
  if (protocol === oidc) {
    assert.equal(params.get("response_type"), "code");
    assert.equal(params.get("code_challenge_method"), "S256");
    assert.equal(params.get("code_challenge").length, 43);
    assert.match(params.get("nonce"), /^[A-Za-z0-9_-]{43,}$/);
    assert.equal(params.get("state"), state.value);
  } else {
    assert.equal(params.get("RelayState"), state.value);
    const authn = inflateRawSync(Buffer.from(params.get("SAMLRequest"), "base64")).toString("utf8");
    assert.ok(authn.includes('AssertionConsumerServiceURL="' + callbackUrl + '"'));
    assert.ok(authn.includes(">" + spEntityId + "</"));
    requestId = authn.match(/\bID="([_A-Za-z0-9-]+)"/)?.[1];
    assert.ok(requestId, "SAML AuthnRequest has an ID");
    if (malformed) {
      await page.route(callbackUrl, async (route) => {
        const fields = new URLSearchParams(route.request().postData());
        fields.set("SAMLResponse", "not-base64!");
        await route.continue({ postData: fields.toString() });
      }, { times: 1 });
    }
  }

  await page.locator("#username").fill(account.username);
  await page.locator("#password").fill(password);
  const [response] = await Promise.all([
    page.waitForResponse((result) => protocol === oidc ? result.url().startsWith(callbackUrl + "?")
      : result.url() === callbackUrl && result.request().method() === "POST"),
    page.locator("#kc-login").click(),
  ]);
  let samlPost;
  if (protocol === saml && !malformed) {
    samlPost = response.request().postData();
    const fields = new URLSearchParams(samlPost);
    assert.equal(fields.get("RelayState"), state.value);
    const assertion = Buffer.from(fields.get("SAMLResponse"), "base64").toString("utf8");
    assert.ok(assertion.includes('InResponseTo="' + requestId + '"'));
    assert.ok(assertion.includes(">" + account.username + "</saml:NameID>"));
    assert.match(assertion, /<(?:[\w-]+:)?Signature\b/);
  }
  await page.waitForURL((url) => url.origin === origin &&
    (url.pathname === callback(protocol) ||
      (url.pathname === "/console" && url.searchParams.get("org") === org)),
  { waitUntil: "domcontentloaded" });
  return { page, status: response.status(), state, samlPost };
}

async function browserRequest(page, path, method = "GET", headers = {}, data) {
  return page.evaluate(async ({ path, method, headers, data }) => {
    const response = await fetch(path, {
      method, headers, body: data === undefined ? undefined : JSON.stringify(data),
    });
    const body = response.headers.get("content-type")?.includes("json") ? await response.json() : null;
    return { status: response.status, body, cacheControl: response.headers.get("cache-control") };
  }, { path, method, headers, data });
}

const userSchema = "urn:ietf:params:scim:schemas:core:2.0:User";
const groupSchema = "urn:ietf:params:scim:schemas:core:2.0:Group";

async function qualify(origin, idp, tls) {
  const spki = new X509Certificate(tls.cert).publicKey.export({ type: "spki", format: "der" });
  browser = await chromium.launch({
    executablePath: process.env.PILSNER_CHROMIUM_EXECUTABLE,
    args: ["--no-proxy-server", "--disable-background-networking",
      "--ignore-certificate-errors-spki-list=" + createHash("sha256").update(spki).digest("base64")],
  });
  const context = async () => {
    const created = await browser.newContext({ serviceWorkers: "block" });
    await created.route("**/*", (route) => {
      const requestOrigin = new URL(route.request().url()).origin;
      return [origin, idp].includes(requestOrigin) ? route.continue() : route.abort();
    });
    return created;
  };
  const admin = await (await context()).newPage();
  await admin.goto(origin + "/console");
  const adminHeaders = { authorization: "Bearer " + administrator, "content-type": "application/json" };
  async function manage(path, method, status, data) {
    const answer = await browserRequest(admin, path, method, adminHeaders, data);
    assert.equal(answer.status, status, method + " " + path);
    return answer.body;
  }
  const directory = await manage(scim + "/Users", "POST", 201, {
    schemas: [userSchema], userName: unlinked.username,
    emails: [{ value: unlinked.username + "@fixture.invalid" }], active: true,
  });
  const group = await manage(scim + "/Groups", "POST", 201, {
    schemas: [groupSchema], displayName: "SSO fixture group", members: [{ value: directory.id }],
  });
  await manage(root + "/identity-links", "POST", 200, {
    provider: provider(oidc), subject: linked.id, user_id: directory.id,
  });
  await manage(root + "/identity-links", "POST", 200, {
    provider: provider(saml), subject: linked.username, user_id: directory.id,
  });

  const incorrect = await context();
  const refused = await login(incorrect, origin, idp, unlinked);
  assert.equal(refused.status, 401);
  assert.equal((await browserRequest(refused.page, session)).status, 401);
  assert.ok(!(await incorrect.cookies(origin)).some((cookie) => cookie.name === "pilsner_session"));
  console.log("PASS signed but unlinked subject cannot sign in using a matching directory username");

  async function linkedSession(protocol = oidc) {
    const signedIn = await context();
    const { page, status, state, samlPost } = await login(signedIn, origin, idp, linked, protocol);
    assert.equal(status, 303);
    await page.waitForURL(origin + "/console?org=" + org);
    const note = page.locator("#sso-session");
    await note.waitFor({ state: "visible" });
    assert.match(await note.textContent(), /as same-name/);
    const cookies = await signedIn.cookies(origin);
    assert.ok(!cookies.some((cookie) => cookie.name === "pilsner_sso_state"));
    const cookie = cookies.find((cookie) => cookie.name === "pilsner_session");
    assert.ok(cookie?.secure && cookie.httpOnly && cookie.sameSite === "Lax");
    const response = await browserRequest(page, session);
    assert.equal(response.status, 200);
    assert.equal(response.cacheControl, "no-store");
    const identity = response.body;
    assert.equal(identity.organization_id, org);
    assert.equal(identity.user.id, directory.id);
    assert.equal(identity.user.user_name, unlinked.username);
    assert.deepEqual(identity.groups, [group.id]);
    return { signedIn, cookie, page, state, samlPost };
  }

  const { signedIn, cookie, page } = await linkedSession();
  console.log("PASS Chromium authorization code with S256 PKCE resolves verified subject to SCIM user and group");
  assert.equal((await browserRequest(page, session, "DELETE")).status, 403);
  assert.equal((await browserRequest(page, session)).status, 200);
  const [signout] = await Promise.all([
    page.waitForResponse((response) => response.url() === origin + session &&
      response.request().method() === "DELETE"),
    page.getByRole("button", { name: "Sign out", exact: true }).click(),
  ]);
  assert.equal(signout.status(), 204);
  await page.waitForURL(origin + "/console");
  assert.ok(!(await signedIn.cookies(origin)).some((entry) => entry.name === "pilsner_session"));
  const replay = await context();
  await replay.addCookies([cookie]);
  const replayPage = await replay.newPage();
  await replayPage.goto(origin + "/console");
  assert.equal((await browserRequest(replayPage, session)).status, 401);
  console.log("PASS Enterprise sign-out clears the browser cookie and invalidates the server session");

  const another = await linkedSession();
  const revoked = await manage(root + "/users/" + directory.id + "/sessions", "DELETE", 200);
  assert.equal(revoked.revoked, 1);
  assert.equal((await browserRequest(another.page, session)).status, 401);
  console.log("PASS scoped administrator revocation invalidates an already issued OIDC session");

  const samlUnlinked = await login(await context(), origin, idp, unlinked, saml);
  assert.equal(samlUnlinked.status, 401);
  assert.equal((await browserRequest(samlUnlinked.page, session)).status, 401);
  console.log("PASS signed but unlinked SAML NameID cannot sign in using a matching directory username");

  const invalid = await login(await context(), origin, idp, linked, saml, true);
  assert.equal(invalid.status, 401);
  assert.equal((await browserRequest(invalid.page, session)).status, 401);
  console.log("PASS malformed SAML response is refused even with a current browser state");

  const linkedSaml = await linkedSession(saml);
  console.log("PASS Keycloak signed SAML POST resolves the linked NameID to the expected SCIM user and group");
  const samlReplay = await context();
  await samlReplay.addCookies([linkedSaml.state]);
  const samlReplayPage = await samlReplay.newPage();
  await samlReplayPage.goto(origin + "/console");
  const replayStatus = await samlReplayPage.evaluate(async ({ path, body }) => (await fetch(path, {
    method: "POST", body: new URLSearchParams(body),
  })).status, { path: callback(saml), body: linkedSaml.samlPost });
  assert.equal(replayStatus, 401);
  assert.equal((await browserRequest(samlReplayPage, session)).status, 401);
  console.log("PASS consumed SAML request rejects a replay of the signed response and original state");

  const samlRevoked = await manage(root + "/users/" + directory.id + "/sessions", "DELETE", 200);
  assert.equal(samlRevoked.revoked, 1);
  assert.equal((await browserRequest(linkedSaml.page, session)).status, 401);
  console.log("PASS scoped administrator revocation invalidates an already issued SAML session");

  await stopEnterprise();
  await startEnterprise(origin, false);
  const noCa = await context();
  const denied = await login(noCa, origin, idp, linked);
  assert.equal(denied.status, 502);
  assert.equal((await browserRequest(denied.page, session)).status, 401);
  console.log("PASS OIDC private CA is opt-in; an untrusted token endpoint cannot issue a session");
}

try {
  const tls = await testTls();
  const [idp, origin] = await Promise.all([
    proxy("127.0.0.1", "keycloak", tls), proxy("127.0.0.2", "app", tls),
  ]);
  await startKeycloak(idp, origin);
  await provisionLicense();
  await startEnterprise(origin);
  await qualify(origin, idp, tls);
} catch (error) {
  const redact = (message) => message.replaceAll(password, "[fixture password]")
    .replaceAll(secret, "[fixture client secret]").replaceAll(administrator, "[fixture token]");
  if (created) {
    const { stdout, stderr } = await local("docker", ["logs", "--tail", "20", name]).catch(() => ({}));
    console.error(redact([stdout, stderr].filter(Boolean).join("\n")));
  }
  console.error(redact(error.stack ?? String(error)));
  process.exitCode = 1;
} finally {
  try {
    await browser?.close();
    await stopEnterprise();
  } finally {
    for (const server of servers) {
      server.close();
      server.closeAllConnections();
    }
    try {
      if (created) await docker("rm", "-f", name);
    } finally {
      await rm(temp, { force: true, recursive: true });
    }
  }
}
