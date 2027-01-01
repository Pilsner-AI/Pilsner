#!/usr/bin/env python3
"""Verify a reviewed Windows portable ZIP; optionally run it on native Windows x64."""

import argparse
import base64
from contextlib import contextmanager, closing
import hashlib
import http.client
import json
import os
from pathlib import Path
import platform
import re
import sqlite3
import stat
import struct
import subprocess
import tempfile
import time
from urllib.parse import quote
import zipfile

EXECUTABLES = {
    "pilsner.exe", "pilsner-terminal-worker.exe", "pilsner-mcp.exe",
    "pilsner-automation.exe", "pilsner-hub.exe", "pilsner-hub-connector.exe",
    "pilsner-relay.exe",
}
MEMBERS = EXECUTABLES | {"README.md", "LICENSE", "LICENSE-APACHE", "NOTICE"}
LICENSED = {"pilsner-enterprise.exe", "pilsner-managed-host.exe"}
UNIFIED_MODE = "unsigned-unified-portable-candidate"
EMBEDDED = "WINDOWS-PAYLOAD.json"
UNIFIED_REQUIRED = MEMBERS | LICENSED | {
    "apps/workspace/LICENSE", "web/index.html", "web/pilsner-engine.wasm",
    "notices/enterprise/RUST-ATTRIBUTION.tsv", "notices/enterprise/THIRD-PARTY-NOTICES.md",
    "notices/enterprise/pilsner-enterprise-LICENSE", "notices/enterprise/pilsner-managed-host-LICENSE",
    "notices/browser/NPM-ATTRIBUTION.tsv", "notices/host/RUST-ATTRIBUTION.tsv",
    "notices/toolchain/THIRD-PARTY-NOTICES.md", "notices/toolchain/rust-std/COPYRIGHT",
    "notices/toolchain/rust-std/COPYRIGHT-library.html", "notices/toolchain/rust-std/LICENSE-MIT",
    "notices/toolchain/rust-std/LICENSE-APACHE", "notices/toolchain/mingw-w64/COPYRIGHT",
    "notices/toolchain/gcc-runtime/COPYRIGHT", "notices/toolchain/gcc-runtime/GPL-3",
}
HEX = re.compile(r"[0-9a-f]{64}")
VERSION = re.compile(r"[0-9]+\.[0-9]+\.[0-9]+(?:-beta\.[0-9]+)?")
REF = re.compile(r"[0-9a-f]{40}")
DEVICES = {"con", "prn", "aux", "nul", *(f"{x}{i}" for x in ("com", "lpt") for i in range(1, 10))}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def sha256(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def load_json(raw):
    def unique(items):
        result = {}
        for key, value in items:
            require(key not in result, "duplicate manifest key")
            result[key] = value
        return result
    return json.loads(raw, object_pairs_hook=unique)


def unified_paths(names):
    require(UNIFIED_REQUIRED <= names, "missing required unified manifest members")
    trees = ("web/", "notices/browser/", "notices/host/", "notices/enterprise/")
    aliases = {}
    for name in names:
        require(name in UNIFIED_REQUIRED or name == "INSTALL-WINDOWS.md" or name.startswith(trees),
                f"unexpected unified member: {name}")
        parts = name.split("/")
        require(all(re.fullmatch(r"[A-Za-z0-9_.@+-]+", part)
                    and not part.endswith(".") and part.split(".")[0].lower() not in DEVICES
                    for part in parts), f"unsafe Windows path: {name}")
        if name.startswith("web/"):
            require(not name.lower().endswith((".map", ".exe", ".dll", ".node")), "unexpected web asset type")
        for i in range(1, len(parts) + 1):
            path = "/".join(parts[:i])
            require(aliases.setdefault(path.lower(), path) == path, "case-colliding Windows paths")
            if i != len(parts):
                require(path not in names, "Windows file/directory collision")


def check_pe(path):
    # Native Windows readback does not need a separately installed objdump.
    with path.open("rb") as image:
        start = image.read(64)
        require(start[:2] == b"MZ" and len(start) == 64, f"missing PE header: {path.name}")
        offset, = struct.unpack_from("<I", start, 60)
        require(64 <= offset <= path.stat().st_size - 176, f"invalid PE offset: {path.name}")
        image.seek(offset)
        header = image.read(176)
    require(header[:6] == b"PE\0\0\x64\x86" and header[24:26] == b"\x0b\x02"
            and struct.unpack_from("<H", header, 20)[0] >= 152
            and struct.unpack_from("<I", header, 132)[0] >= 5
            and header[92:94] == b"\x03\0" and header[168:176] == b"\0" * 8,
            f"expected unsigned x64 console PE: {path.name}")


def inspect_image(objdump, path):
    from windows_cross_release import inspect_image as inspect

    return inspect(objdump, path)


def verify(manifest, destination, *, objdump=None, manifest_sha256=None):
    require(manifest.is_file() and not manifest.is_symlink()
            and manifest.stat().st_size <= 2 * 1024**2, "invalid manifest input")
    raw = manifest.read_bytes()
    if manifest_sha256 is not None:
        require(hashlib.sha256(raw).hexdigest() == manifest_sha256, "reviewed manifest SHA-256 differs")
    record = load_json(raw)
    unified = "payload" in record
    payload = record["payload"] if unified else record
    version, commit = payload["version"], payload["source_commit" if unified else "commit"]
    require(VERSION.fullmatch(version) and REF.fullmatch(commit), "invalid version or commit")
    name = record["package"] if unified else Path(record["package"].replace("\\", "/")).name
    tag = "-unified" if unified else ""
    require(name == f"pilsner-windows-x64-{version}-{commit[:8]}{tag}.zip", "unexpected archive name")
    require(payload["platform"] == "windows-x64" and payload["target"] == "x86_64-pc-windows-gnu",
            "unexpected Windows package target")
    require(payload["mode"] == (UNIFIED_MODE if unified else "cross-compiled-candidate")
            and payload["signed"] is False and payload["publishable"] is False,
            "expected an unsigned candidate package")
    files = payload["files"]
    members = set(files)
    executables = EXECUTABLES | LICENSED if unified else EXECUTABLES
    if unified:
        require(payload["schema"] == 1 and payload["native_execution"] == "not-run"
                and all(REF.fullmatch(payload[key]) for key in ("source_tree", "browser_commit", "browser_tree"))
                and all(HEX.fullmatch(payload[key]) for key in ("approval_sha256", "input_core_archive_sha256")),
                "invalid unified source or verification metadata")
        require(0 < len(members) <= 10_000, "unexpected unified member count")
        unified_paths(members)
    else:
        require(members == MEMBERS, "unexpected manifest members")
    archive = manifest.with_name(name)
    require(archive.is_file() and not archive.is_symlink(), "expected a regular candidate ZIP")
    require(archive.stat().st_size <= 2 * 1024**3 and sha256(archive) == record["sha256"],
            "package size or SHA-256 differs from reviewed manifest")
    destination.mkdir()
    with zipfile.ZipFile(archive) as bundle:
        entries = bundle.infolist()
        expected_names = members | ({EMBEDDED} if unified else set())
        require(len(entries) == len(expected_names) and {entry.filename for entry in entries} == expected_names,
                "ZIP contains missing, extra, or duplicate paths")
        require(sum(entry.file_size for entry in entries) <= 2 * 1024**3, "ZIP exceeds size limit")
        if unified:
            info = bundle.getinfo(EMBEDDED)
            require(info.file_size <= 2 * 1024**2 and load_json(bundle.read(info)) == payload,
                    "embedded payload differs from reviewed sidecar")
        for entry in entries:
            require(stat.S_ISREG(entry.external_attr >> 16) and not entry.flag_bits & 1,
                    f"invalid ZIP member type: {entry.filename}")
            if entry.filename == EMBEDDED:
                continue
            expected = files[entry.filename]
            require(0 < entry.file_size <= 512 * 1024**2 and entry.file_size == expected["bytes"],
                    f"invalid member size: {entry.filename}")
            target = destination / entry.filename
            target.parent.mkdir(parents=True, exist_ok=True)
            with bundle.open(entry) as source, target.open("xb") as output:
                for packet in iter(lambda: source.read(1 << 20), b""):
                    output.write(packet)
            require(sha256(target) == expected["sha256"], f"invalid member hash: {entry.filename}")
            if entry.filename in executables:
                if unified:
                    check_pe(target)
                if objdump is not None:
                    imports = inspect_image(objdump, target)
                    if not unified or "imported_dlls" in expected:
                        require(imports == expected.get("imported_dlls"),
                                f"PE imports differ from manifest: {entry.filename}")
    result = {"version": version, "commit": commit, "archive_sha256": record["sha256"]}
    if unified:
        result.update(browser_commit=payload["browser_commit"], browser_files=sum(p.startswith("web/") for p in members))
    return result


def response_bytes(port, url, limit):
    with closing(http.client.HTTPConnection("127.0.0.1", port, timeout=5)) as connection:
        connection.request("GET", url, headers={"Accept-Encoding": "identity"})
        response = connection.getresponse()
        require(response.status == 200, f"unexpected HTTP status for {url}: {response.status}")
        body = response.read(limit + 1)
        require(len(body) <= limit, f"unexpected HTTP response size for {url}")
        return body


def browser_readback(port, web):
    installed = (web / "index.html").read_bytes()
    served = response_bytes(port, "/", len(installed) + 4096)
    injection = (b'<script>(()=>{const useTls=false||location.protocol==="https:";'
                 b'window.__PASEO_INITIAL_DAEMON_CONNECTION__={listen:location.hostname+":"'
                 b'+(location.port||(useTls?"443":"80")),useTls}})()</script>')
    head = installed.lower().find(b"</head>")
    expected = installed if head < 0 else installed[:head] + injection + installed[head:]
    require(served == expected, "served browser index differs from installed index")
    paths = [web / "pilsner-engine.wasm"]
    scripts = sorted(web.glob("_expo/static/js/**/*.js"))
    require(scripts, "installed browser has no scripts")
    paths.append(scripts[0])
    for path in paths:
        data = path.read_bytes()
        url = "/" + quote(path.relative_to(web).as_posix(), safe="/")
        require(response_bytes(port, url, len(data)) == data, f"served browser asset differs: {url}")


def enterprise_first_run(command, package, root):
    """Exercise the packaged administration tools without a license or machine credential."""
    state = root / "Enterprise First Run"
    state.mkdir(mode=0o700)
    database = state / "Host Policy.sqlite"
    trust = state / "Public Trust.json"
    # Separate RFC 8032 test public keys match the production trust layout.
    trust.write_text(json.dumps({
        "license_keys": {"fixture-license": "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"},
        "policy_keys": {"fixture-policy": "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c"},
        "max_lease_seconds": 86400,
    }), encoding="utf-8")
    output = command(package / "pilsner-enterprise.exe", "--db", database, "--trust-file", trust,
                     "status", "fixture-org", "fixture-machine")
    require(load_json(output) == {"edition": "community", "reason": "missing", "expires_at": None, "revision": None},
            "fresh Enterprise status did not report a missing license")
    require(database.is_file() and not database.is_symlink(), "Enterprise did not initialize the fixture database")
    with closing(sqlite3.connect(database.as_uri() + "?mode=ro", uri=True)) as db:
        require(db.execute("PRAGMA integrity_check").fetchone() == ("ok",), "Enterprise fixture database is invalid")
    invalid = state / "Invalid Deployment.json"
    invalid.write_text("{}", encoding="utf-8")
    home = state / "Managed Home"
    command(package / "pilsner-managed-host.exe", "--home", home, "--deployment", invalid,
            "--listen", "127.0.0.1:0", reject="Could not open the managed host deployment")
    require(not home.exists(), "invalid managed deployment created a host home")


def setup_port(line):
    match = re.fullmatch(rb"Open http://127\.0\.0\.1:([1-9][0-9]{0,4}) in a browser on this machine\."
                         rb" Setup closes in 15 minutes or when you stop it\.\r?\n", line)
    require(match and 0 < int(match[1]) <= 65535, "unexpected local setup announcement")
    return int(match[1])


@contextmanager
def setup_server(binary, root, env):
    state = root / "Enterprise First Run"
    key = state / "Machine.key"
    log = state / "Setup.log"
    require(not os.path.lexists(key), "not a fresh machine setup")
    args = [binary, "--db", state / "Host Policy.sqlite", "--trust-file", state / "Public Trust.json",
            "setup", "fixture-org", "fixture-machine", "--management-origin", "https://management.invalid",
            "--key-file", key]
    with log.open("xb") as output:
        worker = subprocess.Popen(args, env=env, cwd=root, stdin=subprocess.DEVNULL,
                                  stdout=subprocess.DEVNULL, stderr=output)
    try:
        deadline = time.monotonic() + 45
        with log.open("rb") as stream:
            while True:
                require(worker.poll() is None and time.monotonic() < deadline, "local setup did not start")
                stream.seek(0)
                line = stream.readline(512)
                if line.endswith(b"\n"):
                    break
                require(len(line) < 512, "unexpected local setup output")
                time.sleep(0.05)
        yield setup_port(line)
        require(worker.poll() is None, "setup stopped during readback")
    finally:
        if worker.poll() is None:
            worker.terminate()
        worker.wait(timeout=15)
    require(not os.path.lexists(key), "a rejected invitation created a machine key")


def setup_readback(binary, port):
    """Read only the freshly announced loopback service. Never use a valid invitation."""
    def request(route, post=False):
        with closing(http.client.HTTPConnection("127.0.0.1", port, timeout=5)) as conn:
            if post:
                conn.request("POST", route, b'{"invitation":"not-an-invitation"}',
                             {"Origin": f"http://127.0.0.1:{port}", "Content-Type": "application/json"})
            else:
                conn.request("GET", route)
            response = conn.getresponse()
            require(response.status == (400 if post else 200), f"unexpected setup response: {route}")
            require(response.getheader("Cache-Control") == "no-store"
                    and response.getheader("Referrer-Policy") == "no-referrer"
                    and "connect-src 'self'" in (response.getheader("Content-Security-Policy") or ""),
                    f"missing local setup response protection: {route}")
            data = response.read(512 * 1024 + 1)
            require(0 < len(data) <= 512 * 1024, f"unexpected setup asset size: {route}")
            return data

    require(load_json(request("/setup")) == {
        "version": 1, "organization_id": "fixture-org", "machine_id": "fixture-machine",
        "management_origin": "https://management.invalid",
    }, "unexpected setup target")
    image = binary.read_bytes()
    page, script, css = (request(route) for route in ("/", "/setup.js", "/site.css"))
    require(all(asset in image for asset in (page, script, css)), "setup assets differ from packaged helper")
    require(all(marker in page for marker in (b'src="/setup.js"', b'href="/site.css"', b'id="setup-target"',
                b'id="invitation" type="password"', b'id="activate-button"', b'Activate machine'))
            and b'fetch("/setup"' in script and b'fetch("/activate"' in script,
            "local setup page is missing activation controls")
    require(load_json(request("/activate", post=True)) == {"version": 1, "error": "invalid_invitation"},
            "malformed invitation was not rejected")


def signed_managed_policy(openssl, command, cli, host, package, root, env):
    """Exercise local signed policy without an issuer, invitation or real deployment."""
    state = root / "Signed Managed Policy"
    state.mkdir(mode=0o700)
    trust, deployment, database = (state / name for name in
                                   ("Public Trust.json", "Deployment.json", "Host Policy.sqlite"))
    organization, machine, subject = "fixture-org", "fixture-machine", "fixture-owner"
    enterprise = package / "pilsner-enterprise.exe"

    def tool(*args):
        return subprocess.check_output([openssl, *args], env=env, cwd=state,
                                       stdin=subprocess.DEVNULL, stderr=subprocess.PIPE, timeout=15)

    def manage(*args):
        return command(enterprise, "--db", database, "--trust-file", trust, *args)

    def encode(data):
        return base64.urlsafe_b64encode(data).rstrip(b"=").decode("ascii")

    with tempfile.TemporaryDirectory(prefix="fixture-issuer-", dir=state) as issuer:
        issuer = Path(issuer)
        keys = {}
        for kind in ("license", "policy"):
            key = issuer / (kind + ".pem")
            tool("genpkey", "-algorithm", "ED25519", "-out", key)
            public = tool("pkey", "-in", key, "-pubout", "-outform", "DER")
            require(len(public) == 44 and public[:12] == bytes.fromhex("302a300506032b6570032100"),
                    "unexpected Ed25519 fixture public key format")
            keys[kind + "_keys"] = {"fixture-" + kind: public[12:].hex()}
        require(keys["license_keys"]["fixture-license"] != keys["policy_keys"]["fixture-policy"],
                "fixture issuer reused the license key for policy")
        trust.write_text(json.dumps(keys), encoding="utf-8")
        deployment.write_text(json.dumps({**keys, "organization": organization, "machine": machine,
                                          "database": str(database), "local_subject": subject}), encoding="utf-8")

        def install(kind, key_kind, document, *args):
            key_id = "fixture-" + key_kind
            payload = json.dumps(document).encode("utf-8")
            message, envelope = issuer / "Signing Input", issuer / "Envelope.json"
            message.write_bytes(f"pilsner-enterprise/{kind}/v1\0{key_id}\0".encode("ascii") + payload)
            signature = tool("pkeyutl", "-sign", "-rawin", "-inkey", issuer / (key_kind + ".pem"), "-in", message)
            require(len(signature) == 64, "unexpected fixture signature length")
            envelope.write_text(json.dumps({"key_id": key_id, "payload": encode(payload),
                                            "signature": encode(signature)}), encoding="utf-8")
            manage(*args, envelope)

        now = int(time.time())
        expires = now + 3600
        install("license", "license", {"schema": 1, "license_id": "fixture-license", "organization_id": organization,
                "revision": 1, "not_before": now - 60, "expires_at": expires, "max_machines": 1,
                "machine_ids": [machine], "revoked": False}, "install-license", organization)
        require(load_json(manage("status", organization, machine)) == {
            "edition": "enterprise", "reason": "active", "expires_at": expires, "revision": 1,
        }, "signed fixture did not activate the licensed machine")

        def lease(revision, effect):
            rule = {"subject": subject, "action": "workspace_create", "effect": effect,
                    "resource": f"machine/{machine}/workspace_create"}
            install("policy-lease", "policy", {"schema": 1, "organization_id": organization, "machine_id": machine,
                    "license_id": "fixture-license", "license_revision": 1, "revision": revision,
                    "issued_at": now - 20, "expires_at": now + 1800, "rules": [rule]},
                    "install-policy", organization, machine)

        lease(1, "deny")
        home, project = state / "Managed Home", state / "Fixture Workspace"
        project.mkdir()
        create = ("--key", "windows-managed-fixture", "workspace", "create", project)
        with host(package, home, fresh=True, deployment=deployment):
            cli(package, home, *create, reject="organization policy does not allow workspace_create")
            lease(2, "allow")
            receipt = cli(package, home, *create)
            require(isinstance(receipt.get("id"), str) and receipt["id"],
                    "signed policy did not permit creation of the fixture workspace")


def windows_fixture(root):
    env = {key: value for key, value in os.environ.items()
           if key.upper() in {"SYSTEMROOT", "WINDIR", "COMSPEC"}}
    require("SYSTEMROOT" in {key.upper() for key in env}, "missing Windows system directory")
    env.update({
        "HOME": str(root), "USERPROFILE": str(root), "TEMP": str(root), "TMP": str(root),
        "APPDATA": str(root / "roaming"), "LOCALAPPDATA": str(root / "local"),
        "PATH": str(Path(os.environ["SYSTEMROOT"]) / "System32"),
        "TOKIO_WORKER_THREADS": "2", "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull,
    })

    def command(binary, *args, reject=None):
        done = subprocess.run([binary, *args], env=env, cwd=root, capture_output=True,
                              text=True, stdin=subprocess.DEVNULL, timeout=45)
        if reject is not None:
            require(done.returncode != 0 and reject in done.stderr,
                    f"{binary.name} {args}: expected rejection containing {reject!r}: {done.stderr.strip()}")
            return None
        require(done.returncode == 0, f"{binary.name} {args}: {done.stderr.strip()}")
        return done.stdout

    def cli(package, home, *args, reject=None):
        output = command(package / "pilsner.exe", "--home", home, "--json", *args, reject=reject)
        return json.loads(output) if output is not None else None

    @contextmanager
    def host(package, home, *, fresh=False, deployment=None):
        if fresh:
            home.mkdir()
            (home / "config.json").write_text(json.dumps({
                "listen": "127.0.0.1:0", "relayEnabled": False,
                "providers": {name: {"disabled": True, "probe": False} for name in
                              ("claude", "codex", "copilot", "omp", "opencode", "pi")},
            }), encoding="utf-8")
        endpoint = home / "runtime/endpoint.json"
        require(not endpoint.exists(), "fixture home has a live or stale endpoint")
        web = package / "web"
        if deployment is None:
            args = [package / "pilsner.exe", "--home", home, "daemon", "run"]
        else:
            args = [package / "pilsner-managed-host.exe", "--home", home, "--deployment", deployment]
        args.extend(("--listen", "127.0.0.1:0"))
        if web.is_dir():
            args.extend(("--web", web))
        with (root / (home.name + ".log")).open("a+b") as log:
            worker = subprocess.Popen(
                args,
                env=env, cwd=root, stdin=subprocess.DEVNULL, stdout=log, stderr=log,
            )
            try:
                deadline = time.monotonic() + 25
                while not endpoint.is_file():
                    require(worker.poll() is None and time.monotonic() < deadline,
                            "fixture daemon did not start")
                    time.sleep(0.05)
                address = json.loads(endpoint.read_bytes())
                require(address["pid"] == worker.pid and re.fullmatch(r"127\.0\.0\.1:[0-9]+", address["listen"]),
                        "unexpected fixture endpoint")
                status = cli(package, home, "daemon", "status")
                require(status["status"] == "running" and status["pid"] == worker.pid
                        and status["serverId"] == address["serverId"], "daemon readiness did not match fixture")
                port = int(address["listen"].rsplit(":", 1)[1])
                require(load_json(response_bytes(port, "/healthz", 4096)) == {"status": "ok"},
                        "unexpected daemon health response")
                if web.is_dir():
                    browser_readback(port, web)
                yield address["serverId"]
                cli(package, home, "daemon", "stop")
                require(worker.wait(timeout=15) == 0, "fixture daemon did not exit successfully")
                require(not endpoint.exists(), "fixture daemon left a stale endpoint")
            finally:
                if worker.poll() is None:
                    worker.kill()
                    worker.wait(timeout=15)

    def binary_smoke(package, version):
        binaries = EXECUTABLES | LICENSED if (package / "web").is_dir() else EXECUTABLES
        for binary in sorted(binaries):
            output = command(package / binary, "--version").strip()
            require(output == f"{Path(binary).stem} {version}", f"unexpected version from {binary}: {output}")

    def snapshot(home):
        database = home / "data/pilsner.db"
        with closing(sqlite3.connect(database.as_uri() + "?mode=ro", uri=True)) as db:
            schema, = db.execute("PRAGMA user_version").fetchone()
            host_id, = db.execute("SELECT id FROM host").fetchone()
            require(db.execute("PRAGMA integrity_check").fetchone() == ("ok",), "SQLite integrity failed")
            return schema, host_id

    def licensed_smoke(package):
        enterprise_first_run(command, package, root)
        binary = package / "pilsner-enterprise.exe"
        with setup_server(binary, root, env) as port:
            setup_readback(binary, port)

    def managed_smoke(package, openssl):
        signed_managed_policy(openssl, command, cli, host, package, root, env)

    return cli, host, binary_smoke, snapshot, licensed_smoke, managed_smoke


def recovery_smoke(root, current, previous, cli, host, snapshot, candidate, baseline, report):
    home, project = root / "Portable State", root / "Fixture Workspace"
    project.mkdir()
    initial = previous if baseline else current
    create = ("--key", "windows-fixture", "workspace", "create", project)
    before_title, live_title = "Workspace before upgrade", "Workspace in live backup"

    def assert_workspace(package, state, title):
        # An idempotent creation receipt can survive independently of live data.
        record = cli(package, state, "workspace", "inspect", workspace_id)
        require(record["id"] == workspace_id and record["title"] == title
                and Path(record["cwd"]).samefile(project), f"recovered workspace differs: expected {title!r}")

    with host(initial, home, fresh=True) as server:
        workspace_id = cli(initial, home, *create)["id"]
        cli(initial, home, "workspace", "rename", workspace_id, before_title)
        assert_workspace(initial, home, before_title)
    before, host_id = snapshot(home)
    require(host_id == server, "fixture host identity mismatch")
    with host(current, home) as reused:
        require(reused == server and cli(current, home, *create)["id"] == workspace_id,
                "workspace creation returned a different ID after restart")
        assert_workspace(current, home, before_title)
        cli(current, home, "workspace", "rename", workspace_id, live_title)
        assert_workspace(current, home, live_title)
        live = Path(cli(current, home, "daemon", "backup")["path"])
        require(live.is_file() and live.parent.samefile(home / "backups"),
                "live backup escaped the fixture home")
        # Move live state on so a restore of the latest state cannot pass.
        cli(current, home, "workspace", "rename", workspace_id, "Workspace after live backup")
        assert_workspace(current, home, "Workspace after live backup")
        cli(current, home, "daemon", "restore", live, reject="another daemon")
    after, host_id = snapshot(home)
    require(host_id == server, "fixture host identity changed")
    report["workspace_restart"] = "passed"
    if baseline:
        require(candidate["commit"] != baseline["commit"] and after > before,
                "the baseline must use an older database schema")
        backup, = (home / "backups").glob(f"before-v{before}-to-v{after}-*.db")
        restored = root / "restored"
        restored.mkdir()
        (restored / "config.json").write_bytes((home / "config.json").read_bytes())
        require(cli(previous, restored, "daemon", "restore", backup)["serverId"] == server,
                "restored backup belongs to another host")
        with host(previous, restored) as recovered:
            require(recovered == server and cli(previous, restored, *create)["id"] == workspace_id,
                    "previous executable did not restore the original receipt")
            assert_workspace(previous, restored, before_title)
        require(snapshot(restored) == (before, server), "restored schema or identity changed")
        report["host_upgrade"] = {"status": "passed", "from": before, "to": after}
    backup_home = root / "Live Backup Recovery"
    broken = root / "invalid.db"
    broken.write_bytes(b"not a SQLite database")
    cli(current, backup_home, "daemon", "restore", broken, reject="not a database")
    data = backup_home / "data"
    require(not list(data.iterdir()), "invalid backup wrote destination data")
    sidecar = data / "pilsner.db-wal"
    sidecar.write_bytes(b"unrelated fixture")
    cli(current, backup_home, "daemon", "restore", live, reject="empty data")
    require(sidecar.read_bytes() == b"unrelated fixture", "failed restore replaced sidecar")
    sidecar.unlink()
    require(cli(current, backup_home, "daemon", "restore", live)["serverId"] == server,
            "live backup belongs to another host")
    cli(current, backup_home, "daemon", "restore", live, reject="empty data")
    require(snapshot(backup_home) == (after, server), "live backup schema or identity changed")
    (backup_home / "config.json").write_bytes((home / "config.json").read_bytes())
    with host(current, backup_home) as recovered:
        require(recovered == server and cli(current, backup_home, *create)["id"] == workspace_id,
                "live backup did not restore the original receipt")
        assert_workspace(current, backup_home, live_title)
    report["backup_recovery"] = "passed"
    report["workspace_state_recovery"] = "passed"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--candidate", required=True, type=Path, help="reviewed candidate manifest next to ZIP")
    parser.add_argument("--baseline", type=Path, help="optional older candidate for schema upgrade and restore")
    parser.add_argument("--candidate-manifest-sha256", help="trusted SHA-256 of the candidate sidecar")
    parser.add_argument("--baseline-manifest-sha256", help="trusted SHA-256 of the baseline sidecar")
    parser.add_argument("--scratch", required=True, type=Path, help="existing disposable work volume directory")
    parser.add_argument("--evidence", required=True, type=Path, help="write a new evidence JSON on success")
    parser.add_argument("--verify-only", action="store_true", help="verify the archive without running PE programs")
    parser.add_argument("--objdump", type=Path,
                        help="trusted MinGW objdump to independently check extracted PE headers and imports")
    parser.add_argument("--fixture-openssl", type=Path,
                        help="trusted OpenSSL 3 executable for a disposable signed managed-policy test on Windows")
    args = parser.parse_args()
    if args.fixture_openssl and args.verify_only:
        parser.error("--fixture-openssl requires native execution")
    if not args.verify_only and not (os.name == "nt" and platform.machine().lower() in {"amd64", "x86_64"}):
        parser.error("execution requires native Windows x64; use --verify-only on other hosts")
    openssl = None
    if args.fixture_openssl:
        require(args.fixture_openssl.is_absolute(), "use an absolute path to the trusted OpenSSL executable")
        openssl = args.fixture_openssl.resolve(strict=True)
        require(openssl.is_file() and openssl.suffix.lower() == ".exe", "expected a trusted OpenSSL executable")
    scratch = args.scratch.resolve(strict=True)
    objdump = args.objdump.resolve(strict=True) if args.objdump else None
    with tempfile.TemporaryDirectory(prefix="pilsner-win-", dir=scratch) as directory:
        root = Path(directory)
        current, previous = root / "Current Portable", root / "Previous Portable"
        candidate = verify(args.candidate, current, objdump=objdump,
                           manifest_sha256=args.candidate_manifest_sha256)
        baseline = verify(args.baseline, previous, objdump=objdump,
                          manifest_sha256=args.baseline_manifest_sha256) if args.baseline else None
        report = {"candidate": candidate, "baseline": baseline,
                  "mode": "archive-verification" if args.verify_only else "native-windows-x64",
                  "pe_inspection": "passed" if objdump else "not-run",
                  "native_execution": "not-run", "host_upgrade": "not-run",
                  "backup_recovery": "not-run", "workspace_state_recovery": "not-run",
                  "browser_readback": "not-run",
                  "enterprise_first_run": "not-run", "enterprise_setup_page": "not-run",
                  "signed_managed_policy": "not-run", "managed_activation": "not-run"}
        if not args.verify_only:
            if "browser_commit" in candidate or baseline and "browser_commit" in baseline:
                require(args.candidate_manifest_sha256 and (not baseline or args.baseline_manifest_sha256),
                        "native unified smoke requires trusted sidecar SHA-256 for every input")
            require(not openssl or "browser_commit" in candidate, "signed managed policy needs a unified candidate")
            cli, host, binary_smoke, snapshot, licensed_smoke, managed_smoke = windows_fixture(root)
            binary_smoke(current, candidate["version"])
            if baseline:
                binary_smoke(previous, baseline["version"])
            if "browser_commit" in candidate:
                licensed_smoke(current)
                report["enterprise_first_run"] = "passed"
                report["enterprise_setup_page"] = "passed"
                if openssl:
                    managed_smoke(current, openssl)
                    report["signed_managed_policy"] = "passed"
            report["native_execution"] = "passed"
            recovery_smoke(root, current, previous, cli, host, snapshot, candidate, baseline, report)
            if "browser_commit" in candidate:
                report["browser_readback"] = "passed"
        with args.evidence.open("x", encoding="utf-8") as output:
            json.dump(report, output, indent=2)
            output.write("\n")
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
